use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bytes::{Buf, Bytes};
use h3::server::RequestStream;
use http::{Method, Request, Response, StatusCode};
#[cfg(desktop)]
use tauri::Manager;
use tauri::{AppHandle, Emitter};
use tauri_plugin_notification::NotificationExt;
use tokio::io::{AsyncWriteExt, BufWriter};
use uuid::Uuid;

use crate::client::models::{DeviceOs, DeviceType};
use crate::host::transfer::history::{DownloadHistoryEntry, DownloadHistoryStore};
use crate::host::transfer::session::{
    PrepareUploadRequest, SessionStore, TransferError, ValidatedUpload,
};
use crate::settings::SettingsStore;
use crate::trust::{
    now_ms, BlockedDevice, ControlRegistry, IncomingTransferCompletedEvent, IncomingTransferFile,
    IncomingTransferRequest, PairCompleteRequest, PairCompleteResponse, PairVerifyError,
    PairingManager, PeerTrustStatus, PendingTransferManager, TransferDecision, TrustStore,
    TrustedDevice,
};

const MAX_PREPARE_BODY_BYTES: usize = 1024 * 1024; // 1 MB
const STREAM_CHUNK_SIZE: usize = 64 * 1024; // 64 KB
const TRANSFER_APPROVAL_TIMEOUT: Duration = Duration::from_secs(60);

type H3Stream = RequestStream<h3_quinn::BidiStream<Bytes>, Bytes>;

#[derive(Clone)]
struct PeerInfo {
    address: String,
    fingerprint: Option<String>,
}

#[derive(Clone)]
struct TransferContext {
    store: Arc<SessionStore>,
    default_dest_dir: PathBuf,
    history: Arc<DownloadHistoryStore>,
    settings: Arc<SettingsStore>,
    trust: Arc<TrustStore>,
    pairing: Arc<PairingManager>,
    pending_transfers: Arc<PendingTransferManager>,
    control_registry: Arc<ControlRegistry>,
    own_fingerprint: String,
    app_handle: Option<AppHandle>,
}

fn extract_peer_info(conn: &quinn::Connection) -> PeerInfo {
    let address = conn.remote_address().ip().to_string();
    let fingerprint = conn.peer_identity().and_then(|id| {
        id.downcast_ref::<Vec<rustls_pki_types::CertificateDer<'static>>>()
            .and_then(|certs| certs.first())
            .map(|cert| crate::identity::fingerprint_from_cert_der(cert.as_ref()))
    });
    PeerInfo {
        address,
        fingerprint,
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_h3_connection(
    conn: quinn::Connection,
    store: Arc<SessionStore>,
    default_dest_dir: PathBuf,
    history: Arc<DownloadHistoryStore>,
    settings: Arc<SettingsStore>,
    trust: Arc<TrustStore>,
    pairing: Arc<PairingManager>,
    pending_transfers: Arc<PendingTransferManager>,
    control_registry: Arc<ControlRegistry>,
    own_fingerprint: String,
    app_handle: Option<AppHandle>,
) {
    let peer = extract_peer_info(&conn);
    let ctx = TransferContext {
        store,
        default_dest_dir,
        history,
        settings,
        trust,
        pairing,
        pending_transfers,
        control_registry,
        own_fingerprint,
        app_handle,
    };
    let conn_watch = conn.clone();
    let mut h3_conn: h3::server::Connection<h3_quinn::Connection, Bytes> =
        match h3::server::Connection::new(h3_quinn::Connection::new(conn)).await {
            Ok(c) => c,
            Err(err) => {
                log::warn!("HTTP/3 handshake failed from {}: {err}", peer.address);
                return;
            }
        };

    loop {
        match h3_conn.accept().await {
            Ok(Some(resolver)) => {
                let ctx = ctx.clone();
                let peer = peer.clone();
                let conn_watch = conn_watch.clone();
                tokio::spawn(async move {
                    let (req, stream) = match resolver.resolve_request().await {
                        Ok(pair) => pair,
                        Err(err) => {
                            log::warn!(
                                "Failed to resolve HTTP/3 request from {}: {err}",
                                peer.address
                            );
                            return;
                        }
                    };
                    handle_request(req, stream, &ctx, &peer, &conn_watch).await;
                });
            }
            Ok(None) => break,
            Err(err) => {
                log::warn!("HTTP/3 accept error from {}: {err}", peer.address);
                break;
            }
        }
    }
}

async fn send_text_response(stream: &mut H3Stream, status: StatusCode, body: &str) {
    let Ok(response) = Response::builder().status(status).body(()) else {
        return;
    };
    if stream.send_response(response).await.is_err() {
        return;
    }
    if !body.is_empty()
        && stream
            .send_data(Bytes::copy_from_slice(body.as_bytes()))
            .await
            .is_err()
    {
        return;
    }
    let _ = stream.finish().await;
}

async fn send_json_response(stream: &mut H3Stream, status: StatusCode, json: String) {
    let Ok(response) = Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(())
    else {
        return;
    };
    if stream.send_response(response).await.is_err() {
        return;
    }
    if stream.send_data(Bytes::from(json)).await.is_err() {
        return;
    }
    let _ = stream.finish().await;
}

async fn send_error_json(stream: &mut H3Stream, status: StatusCode, body: serde_json::Value) {
    send_json_response(stream, status, body.to_string()).await;
}

async fn read_stream_body(
    stream: &mut H3Stream,
    max_bytes: usize,
) -> Result<Vec<u8>, &'static str> {
    let mut body = Vec::new();
    loop {
        match stream.recv_data().await {
            Ok(Some(mut chunk)) => {
                while chunk.has_remaining() {
                    let bytes = chunk.chunk();
                    if body.len() + bytes.len() > max_bytes {
                        return Err("oversized");
                    }
                    body.extend_from_slice(bytes);
                    let len = bytes.len();
                    chunk.advance(len);
                }
            }
            Ok(None) => return Ok(body),
            Err(_) => return Err("read_failed"),
        }
    }
}

async fn handle_request(
    req: Request<()>,
    mut stream: H3Stream,
    ctx: &TransferContext,
    peer: &PeerInfo,
    conn: &quinn::Connection,
) {
    if req.method() != Method::POST {
        log::debug!(
            "Rejected HTTP/3 {} {} from {}",
            req.method(),
            req.uri().path(),
            peer.address
        );
        send_text_response(
            &mut stream,
            StatusCode::METHOD_NOT_ALLOWED,
            "Method Not Allowed",
        )
        .await;
        return;
    }

    let path = req.uri().path();
    let query_str = req.uri().query().unwrap_or("");

    match path {
        "/api/pair/complete" => {
            handle_pair_complete(&mut stream, ctx, peer).await;
        }
        "/api/pair/unpair" => {
            handle_pair_unpair(&mut stream, ctx, peer).await;
        }
        "/api/transfer/prepare-upload" => {
            handle_prepare_upload(&mut stream, ctx, peer, conn).await;
        }
        "/api/transfer/upload" => {
            let params = parse_query(query_str);
            handle_upload(&mut stream, ctx, &params, peer).await;
        }
        "/api/transfer/cancel" => {
            let params = parse_query(query_str);
            handle_cancel(&mut stream, &ctx.store, &params, peer).await;
        }
        _ => {
            log::debug!("Unknown HTTP/3 path '{}' from {}", path, peer.address);
            send_text_response(&mut stream, StatusCode::NOT_FOUND, "Not Found").await;
        }
    }
}

async fn handle_pair_complete(stream: &mut H3Stream, ctx: &TransferContext, peer: &PeerInfo) {
    let Some(peer_fp) = peer.fingerprint.clone() else {
        send_error_json(
            stream,
            StatusCode::UNAUTHORIZED,
            serde_json::json!({ "code": "no_cert", "message": "Client certificate required" }),
        )
        .await;
        return;
    };

    if ctx.trust.status(&peer_fp) == PeerTrustStatus::Blocked {
        send_error_json(
            stream,
            StatusCode::FORBIDDEN,
            serde_json::json!({ "code": "blocked", "message": "This device is blocked" }),
        )
        .await;
        return;
    }

    let body = match read_stream_body(stream, 64 * 1024).await {
        Ok(b) => b,
        Err(_) => {
            send_text_response(stream, StatusCode::BAD_REQUEST, "Invalid request body").await;
            return;
        }
    };

    let parsed: PairCompleteRequest = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(err) => {
            log::warn!("Invalid pair-complete JSON from {}: {err}", peer.address);
            send_text_response(stream, StatusCode::BAD_REQUEST, "Invalid JSON").await;
            return;
        }
    };

    match ctx.pairing.verify_and_consume(&parsed.pin) {
        Ok(()) => {}
        Err(PairVerifyError::NoActiveSession | PairVerifyError::Expired) => {
            send_error_json(
                stream,
                StatusCode::CONFLICT,
                serde_json::json!({
                    "code": "no_session",
                    "message": "Pairing session is not active or has expired"
                }),
            )
            .await;
            return;
        }
        Err(PairVerifyError::InvalidPin { remaining }) => {
            send_error_json(
                stream,
                StatusCode::UNAUTHORIZED,
                serde_json::json!({
                    "code": "invalid_pin",
                    "message": "Invalid PIN",
                    "remainingAttempts": remaining
                }),
            )
            .await;
            return;
        }
        Err(PairVerifyError::LockedOut) => {
            send_error_json(
                stream,
                StatusCode::TOO_MANY_REQUESTS,
                serde_json::json!({
                    "code": "locked_out",
                    "message": "Too many invalid attempts; start a new pairing session"
                }),
            )
            .await;
            return;
        }
    }

    let now = now_ms();
    let trusted = TrustedDevice {
        fingerprint: peer_fp.clone(),
        name: if parsed.device_name.trim().is_empty() {
            peer.address.clone()
        } else {
            parsed.device_name.trim().to_string()
        },
        device_type: parsed.device_type,
        os: parsed.os,
        paired_at_ms: now,
        last_seen_at_ms: now,
    };

    let snapshot = match ctx.trust.pair(trusted.clone()) {
        Ok(s) => s,
        Err(err) => {
            log::error!("Failed to persist paired device: {err}");
            send_text_response(
                stream,
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to save pairing",
            )
            .await;
            return;
        }
    };

    if let Some(app) = ctx.app_handle.as_ref() {
        let _ = app.emit("trust-store-updated", &snapshot);
        let _ = app.emit("pair-session-completed", &trusted);
    }

    log::info!(
        "Pairing completed with '{}' ({}, fp={})",
        trusted.name,
        peer.address,
        crate::logging::short_fp(&peer_fp)
    );

    let own_name = crate::host::effective_device_name(&ctx.settings.get());
    let resp = PairCompleteResponse {
        device_name: own_name,
        device_type: crate::host::current_device_type(),
        os: crate::host::current_os(),
        fingerprint: ctx.own_fingerprint.clone(),
    };
    let json = serde_json::to_string(&resp).unwrap_or_else(|_| "{}".to_string());
    send_json_response(stream, StatusCode::OK, json).await;
}

async fn handle_pair_unpair(stream: &mut H3Stream, ctx: &TransferContext, peer: &PeerInfo) {
    let Some(peer_fp) = peer.fingerprint.as_deref() else {
        send_text_response(stream, StatusCode::UNAUTHORIZED, "Unauthorized").await;
        return;
    };

    if let Ok(snapshot) = ctx.trust.unpair(peer_fp) {
        ctx.control_registry
            .disconnect_peer(peer_fp, 4001, b"not-paired");
        if let Some(app) = ctx.app_handle.as_ref() {
            let _ = app.emit("trust-store-updated", &snapshot);
        }
        log::info!(
            "Peer {} (fp={}) requested unpair",
            peer.address,
            crate::logging::short_fp(peer_fp)
        );
    }
    send_text_response(stream, StatusCode::OK, "").await;
}

fn format_bytes_short(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn show_notification(app: &AppHandle, title: &str, body: &str) {
    if let Err(err) = app.notification().builder().title(title).body(body).show() {
        log::debug!("Failed to show OS notification: {err}");
    }
}

async fn handle_prepare_upload(
    stream: &mut H3Stream,
    ctx: &TransferContext,
    peer: &PeerInfo,
    conn: &quinn::Connection,
) {
    let Some(peer_fp) = peer.fingerprint.clone() else {
        send_error_json(
            stream,
            StatusCode::UNAUTHORIZED,
            serde_json::json!({ "code": "no_cert", "message": "Client certificate required" }),
        )
        .await;
        return;
    };

    let trust_status = ctx.trust.status(&peer_fp);
    if trust_status == PeerTrustStatus::Blocked {
        log::info!(
            "Rejected transfer prepare from blocked peer {} (fp={})",
            peer.address,
            crate::logging::short_fp(&peer_fp)
        );
        send_error_json(
            stream,
            StatusCode::FORBIDDEN,
            serde_json::json!({ "code": "blocked", "message": "This device is blocked" }),
        )
        .await;
        return;
    }

    let body = match read_stream_body(stream, MAX_PREPARE_BODY_BYTES).await {
        Ok(b) => b,
        Err("oversized") => {
            log::warn!(
                "Rejected oversized prepare-upload body from {}",
                peer.address
            );
            send_text_response(stream, StatusCode::BAD_REQUEST, "Invalid request body").await;
            return;
        }
        Err(_) => {
            log::warn!("Failed reading prepare-upload body from {}", peer.address);
            send_text_response(stream, StatusCode::BAD_REQUEST, "Invalid request body").await;
            return;
        }
    };

    let parsed: PrepareUploadRequest = match serde_json::from_slice(&body) {
        Ok(req) => req,
        Err(err) => {
            log::warn!("Invalid prepare-upload JSON from {}: {err}", peer.address);
            send_text_response(stream, StatusCode::BAD_REQUEST, "Invalid JSON").await;
            return;
        }
    };

    if parsed.files.is_empty() {
        log::warn!(
            "Rejected empty prepare-upload request from {}",
            peer.address
        );
        send_text_response(stream, StatusCode::BAD_REQUEST, "No files specified").await;
        return;
    }

    let sender_device_type = parsed.sender_device_type.unwrap_or(DeviceType::Desktop);
    let sender_os = parsed.sender_os.unwrap_or(DeviceOs::Unknown);
    let paired_record = if trust_status == PeerTrustStatus::Paired {
        ctx.trust.get_paired(&peer_fp)
    } else {
        None
    };
    let sender_name = paired_record
        .as_ref()
        .map(|d| d.name.clone())
        .or_else(|| {
            parsed
                .sender_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        })
        .unwrap_or_else(|| peer.address.clone());

    let auto_accepted = trust_status == PeerTrustStatus::Paired;
    if auto_accepted {
        ctx.trust.touch_last_seen(&peer_fp);
    } else {
        let request_id = Uuid::new_v4().to_string();
        let file_count = parsed.files.len();
        let total_bytes: u64 = parsed.files.values().map(|f| f.size).sum();
        let files: Vec<IncomingTransferFile> = parsed
            .files
            .values()
            .map(|f| IncomingTransferFile {
                file_name: f.file_name.clone(),
                size: f.size,
            })
            .collect();

        let rx = ctx.pending_transfers.register(request_id.clone());
        let prompt = IncomingTransferRequest {
            request_id: request_id.clone(),
            sender_name: sender_name.clone(),
            sender_fingerprint: peer_fp.clone(),
            sender_address: peer.address.clone(),
            sender_device_type,
            sender_os,
            file_count,
            total_bytes,
            files,
        };

        if let Some(app) = ctx.app_handle.as_ref() {
            let _ = app.emit("incoming-transfer-request", &prompt);
            #[cfg(desktop)]
            {
                let needs_attention = app
                    .get_webview_window("main")
                    .and_then(|w| w.is_visible().ok())
                    .map(|visible| !visible)
                    .unwrap_or(false);
                if needs_attention {
                    show_notification(
                        app,
                        &format!("Incoming files from {sender_name}"),
                        "Open TwinLink to accept, decline, or block.",
                    );
                }
            }
        }

        let decision = tokio::select! {
            res = rx => res.ok(),
            _ = tokio::time::sleep(TRANSFER_APPROVAL_TIMEOUT) => {
                ctx.pending_transfers.remove(&request_id);
                if let Some(app) = ctx.app_handle.as_ref() {
                    let _ = app.emit("incoming-transfer-request-dismissed", &request_id);
                }
                send_error_json(
                    stream,
                    StatusCode::REQUEST_TIMEOUT,
                    serde_json::json!({
                        "code": "timeout",
                        "message": "Transfer request timed out"
                    }),
                )
                .await;
                return;
            }
            _ = conn.closed() => {
                ctx.pending_transfers.remove(&request_id);
                if let Some(app) = ctx.app_handle.as_ref() {
                    let _ = app.emit("incoming-transfer-request-dismissed", &request_id);
                }
                return;
            }
        };

        match decision {
            Some(TransferDecision::Accept) => {}
            Some(TransferDecision::Decline) => {
                send_error_json(
                    stream,
                    StatusCode::FORBIDDEN,
                    serde_json::json!({
                        "code": "declined",
                        "message": "Transfer declined by receiver"
                    }),
                )
                .await;
                return;
            }
            Some(TransferDecision::Block) => {
                if let Ok(snapshot) = ctx.trust.block(BlockedDevice {
                    fingerprint: peer_fp.clone(),
                    name: sender_name.clone(),
                    device_type: sender_device_type,
                    os: sender_os,
                    blocked_at_ms: now_ms(),
                }) {
                    ctx.control_registry
                        .disconnect_peer(&peer_fp, 4003, b"blocked");
                    if let Some(app) = ctx.app_handle.as_ref() {
                        let _ = app.emit("trust-store-updated", &snapshot);
                    }
                }
                send_error_json(
                    stream,
                    StatusCode::FORBIDDEN,
                    serde_json::json!({
                        "code": "blocked",
                        "message": "This device is blocked"
                    }),
                )
                .await;
                return;
            }
            None => {
                if let Some(app) = ctx.app_handle.as_ref() {
                    let _ = app.emit("incoming-transfer-request-dismissed", &request_id);
                }
                send_error_json(
                    stream,
                    StatusCode::FORBIDDEN,
                    serde_json::json!({
                        "code": "declined",
                        "message": "Transfer request was canceled"
                    }),
                )
                .await;
                return;
            }
        }
    }

    let dest_dir = ctx.settings.resolve_download_dir(&ctx.default_dest_dir);
    if let Err(err) = tokio::fs::create_dir_all(&dest_dir).await {
        log::warn!(
            "Failed to ensure download directory '{}': {err}",
            dest_dir.display()
        );
    }

    let file_count = parsed.files.len();
    let response_payload = ctx.store.create_session(
        &dest_dir,
        parsed,
        Some(peer_fp.clone()),
        sender_name,
        auto_accepted,
    );
    let json = match serde_json::to_string(&response_payload) {
        Ok(j) => j,
        Err(err) => {
            log::error!("Failed to serialize prepare-upload response: {err}");
            send_text_response(
                stream,
                StatusCode::INTERNAL_SERVER_ERROR,
                "Serialization error",
            )
            .await;
            return;
        }
    };

    log::info!(
        "Prepared incoming transfer session {} from {} (fp={}, files={file_count}, auto_accepted={auto_accepted}, dest={})",
        response_payload.session_id,
        peer.address,
        crate::logging::short_fp(&peer_fp),
        dest_dir.display()
    );
    send_json_response(stream, StatusCode::OK, json).await;
}

async fn handle_upload(
    stream: &mut H3Stream,
    ctx: &TransferContext,
    params: &HashMap<String, String>,
    peer: &PeerInfo,
) {
    let (Some(session_id), Some(file_id), Some(token)) = (
        params.get("sessionId"),
        params.get("fileId"),
        params.get("token"),
    ) else {
        log::warn!("Upload request missing parameters from {}", peer.address);
        send_text_response(stream, StatusCode::BAD_REQUEST, "Missing parameters").await;
        return;
    };

    let ValidatedUpload {
        session,
        temp_path,
        final_path,
        safe_name,
        file_type,
        size: _expected_size,
    } = match ctx.store.validate_and_get_file(
        session_id,
        file_id,
        token,
        peer.fingerprint.as_deref(),
    ) {
        Ok(v) => v,
        Err(TransferError::SessionNotFound | TransferError::FileNotFound) => {
            log::warn!(
                "Upload rejected from {}: session '{session_id}' or file '{file_id}' not found",
                peer.address
            );
            send_text_response(stream, StatusCode::NOT_FOUND, "Not Found").await;
            return;
        }
        Err(TransferError::InvalidToken) => {
            log::warn!(
                "Upload rejected from {}: invalid token for session '{session_id}', file '{file_id}'",
                peer.address
            );
            send_text_response(stream, StatusCode::FORBIDDEN, "Forbidden").await;
            return;
        }
        Err(TransferError::SessionCanceled) => {
            log::debug!(
                "Upload rejected from {}: session '{session_id}' already canceled",
                peer.address
            );
            send_text_response(stream, StatusCode::CONFLICT, "Canceled").await;
            return;
        }
        Err(TransferError::AlreadyCompleted) => {
            log::warn!(
                "Upload rejected from {}: file '{file_id}' in session '{session_id}' already completed",
                peer.address
            );
            send_text_response(stream, StatusCode::CONFLICT, "Already uploaded").await;
            return;
        }
    };

    let file = match tokio::fs::File::create(&temp_path).await {
        Ok(f) => f,
        Err(err) => {
            log::error!(
                "Failed to create temp upload file '{}': {err}",
                temp_path.display()
            );
            send_text_response(
                stream,
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to create file",
            )
            .await;
            return;
        }
    };

    let mut writer = BufWriter::with_capacity(STREAM_CHUNK_SIZE, file);
    let mut bytes_received: u64 = 0;

    loop {
        if session.is_canceled() {
            drop(writer);
            let _ = tokio::fs::remove_file(&temp_path).await;
            log::info!("Aborted incoming upload '{safe_name}' (session {session_id} canceled)");
            send_text_response(stream, StatusCode::CONFLICT, "Canceled").await;
            return;
        }

        match stream.recv_data().await {
            Ok(Some(mut chunk)) => {
                while chunk.has_remaining() {
                    let bytes = chunk.chunk();
                    if let Err(err) = writer.write_all(bytes).await {
                        drop(writer);
                        let _ = tokio::fs::remove_file(&temp_path).await;
                        log::error!("Failed writing upload chunk for '{safe_name}': {err}");
                        send_text_response(
                            stream,
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Write failed",
                        )
                        .await;
                        return;
                    }
                    let len = bytes.len();
                    bytes_received = bytes_received.saturating_add(len as u64);
                    chunk.advance(len);
                }
            }
            Ok(None) => break,
            Err(err) => {
                drop(writer);
                let _ = tokio::fs::remove_file(&temp_path).await;
                log::warn!(
                    "Upload stream read failed for '{safe_name}' from {}: {err}",
                    peer.address
                );
                send_text_response(stream, StatusCode::BAD_REQUEST, "Read failed").await;
                return;
            }
        }
    }

    if let Err(err) = writer.flush().await {
        drop(writer);
        let _ = tokio::fs::remove_file(&temp_path).await;
        log::error!("Failed flushing upload file '{safe_name}': {err}");
        send_text_response(stream, StatusCode::INTERNAL_SERVER_ERROR, "Flush failed").await;
        return;
    }
    drop(writer);

    if session.is_canceled() {
        let _ = tokio::fs::remove_file(&temp_path).await;
        log::info!(
            "Aborted incoming upload '{safe_name}' after flush (session {session_id} canceled)"
        );
        send_text_response(stream, StatusCode::CONFLICT, "Canceled").await;
        return;
    }

    let temp_clone = temp_path.clone();
    let final_clone = final_path.clone();
    let safe_name_clone = safe_name.clone();
    let file_type_clone = file_type.clone();
    let finalize_result = tokio::task::spawn_blocking(move || {
        finalize_upload(
            &temp_clone,
            &final_clone,
            &safe_name_clone,
            file_type_clone.as_deref(),
        )
    })
    .await;

    let saved_path = match finalize_result {
        Ok(Ok(path)) => path,
        Ok(Err(err)) => {
            log::error!("Failed to finalize upload '{safe_name}': {err}");
            let _ = tokio::fs::remove_file(&temp_path).await;
            send_text_response(stream, StatusCode::INTERNAL_SERVER_ERROR, "Finalize failed").await;
            return;
        }
        Err(err) => {
            log::error!("Finalize task panicked for '{safe_name}': {err}");
            let _ = tokio::fs::remove_file(&temp_path).await;
            send_text_response(stream, StatusCode::INTERNAL_SERVER_ERROR, "Finalize failed").await;
            return;
        }
    };

    let completed_summary = ctx.store.mark_completed(session_id, file_id);

    let peer_fp = peer
        .fingerprint
        .as_deref()
        .map(crate::logging::short_fp)
        .unwrap_or_else(|| "none".to_string());
    log::info!(
        "Received file '{safe_name}' ({bytes_received} bytes) from {} (fp={peer_fp}, session={session_id})",
        peer.address
    );

    if ctx.settings.get().record_download_history {
        let entry = DownloadHistoryEntry::new(
            safe_name,
            bytes_received,
            file_type,
            saved_path.map(|p| p.to_string_lossy().into_owned()),
            peer.address.clone(),
            peer.fingerprint.clone(),
        );
        match ctx.history.record(entry) {
            Ok(entries) => {
                if let Some(app) = ctx.app_handle.as_ref() {
                    let _ = app.emit("download-history-updated", &entries);
                }
            }
            Err(err) => {
                log::warn!("Failed to record download history: {err}");
            }
        }
    }

    if let Some(summary) = completed_summary {
        if summary.auto_accepted {
            let event = IncomingTransferCompletedEvent {
                sender_name: summary.sender_name.clone(),
                sender_fingerprint: summary.sender_fingerprint.clone(),
                file_count: summary.file_count,
                first_file_name: summary.first_file_name.clone(),
                total_bytes: summary.total_bytes,
            };
            if let Some(app) = ctx.app_handle.as_ref() {
                let _ = app.emit("incoming-transfer-completed", &event);
                let title = if summary.file_count == 1 {
                    "File received"
                } else {
                    "Files received"
                };
                let body = if summary.file_count == 1 {
                    format!(
                        "Received \"{}\" ({}) from {}",
                        summary.first_file_name,
                        format_bytes_short(summary.total_bytes),
                        summary.sender_name
                    )
                } else {
                    format!(
                        "Received {} files ({}) from {}",
                        summary.file_count,
                        format_bytes_short(summary.total_bytes),
                        summary.sender_name
                    )
                };
                show_notification(app, title, &body);
            }
        }
    }

    send_text_response(stream, StatusCode::OK, "").await;
}

fn finalize_upload(
    temp_path: &Path,
    final_path: &Path,
    safe_name: &str,
    file_type: Option<&str>,
) -> io::Result<Option<PathBuf>> {
    #[cfg(target_os = "android")]
    {
        match crate::host::transfer::android_store::publish_to_public_downloads(
            temp_path, safe_name, file_type,
        ) {
            Ok(()) => {
                let _ = fs::remove_file(temp_path);
                return Ok(None);
            }
            Err(err) => {
                log::warn!(
                    "Failed to publish '{safe_name}' to Android public Downloads ({err}); falling back to app downloads"
                );
            }
        }
    }

    #[cfg(not(target_os = "android"))]
    let _ = (safe_name, file_type);

    fs::rename(temp_path, final_path)?;
    Ok(Some(final_path.to_path_buf()))
}

async fn handle_cancel(
    stream: &mut H3Stream,
    store: &SessionStore,
    params: &HashMap<String, String>,
    peer: &PeerInfo,
) {
    let Some(session_id) = params.get("sessionId") else {
        log::warn!("Cancel request missing sessionId from {}", peer.address);
        send_text_response(stream, StatusCode::BAD_REQUEST, "Missing sessionId").await;
        return;
    };

    if store.cancel_session(session_id, peer.fingerprint.as_deref()) {
        log::info!(
            "Canceled transfer session {session_id} (requested by {})",
            peer.address
        );
        send_text_response(stream, StatusCode::OK, "").await;
    } else {
        log::debug!(
            "Cancel requested for unknown session {session_id} by {}",
            peer.address
        );
        send_text_response(stream, StatusCode::NOT_FOUND, "Session not found").await;
    }
}

fn parse_query(query: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(k.to_string(), v.to_string());
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::generate_identity;
    use crate::tls::{build_server_config, connect_quic, ALPN_H3};
    use serde::{Deserialize, Serialize};
    use std::net::{IpAddr, UdpSocket};
    use uuid::Uuid;

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct TestPrepareRequest {
        files: HashMap<String, TestPrepareEntry>,
    }

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct TestPrepareEntry {
        id: String,
        file_name: String,
        size: u64,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct TestPrepareResponse {
        session_id: String,
        files: HashMap<String, String>,
    }

    #[tokio::test]
    async fn h3_prepare_and_upload_roundtrip_over_mtls_quic() {
        use crate::settings::AppSettings;

        let server_id = generate_identity().unwrap();
        let client_id = generate_identity().unwrap();
        let dest_dir = std::env::temp_dir().join(format!("twinlink_h3_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&dest_dir).unwrap();

        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        let port = socket.local_addr().unwrap().port();
        let server_config = build_server_config(&server_id).unwrap();
        let server_ep = quinn::Endpoint::new(
            quinn::EndpointConfig::default(),
            Some(server_config),
            socket,
            Arc::new(quinn::TokioRuntime),
        )
        .unwrap();

        let store = Arc::new(SessionStore::new());
        let history = Arc::new(DownloadHistoryStore::in_memory());
        let settings = Arc::new(SettingsStore::in_memory_with(AppSettings::default()));
        let trust = Arc::new(TrustStore::in_memory());
        trust
            .pair(TrustedDevice {
                fingerprint: client_id.fingerprint.clone(),
                name: "Test Client".to_string(),
                device_type: DeviceType::Desktop,
                os: DeviceOs::Windows,
                paired_at_ms: 0,
                last_seen_at_ms: 0,
            })
            .unwrap();
        let pairing = Arc::new(PairingManager::new());
        let pending = Arc::new(PendingTransferManager::new());
        let control_reg = Arc::new(ControlRegistry::new());
        let accept_ep = server_ep.clone();
        let accept_dest = dest_dir.clone();
        let accept_history = Arc::clone(&history);
        let accept_settings = Arc::clone(&settings);
        let server_fp = server_id.fingerprint.clone();
        tokio::spawn(async move {
            if let Some(incoming) = accept_ep.accept().await {
                if let Ok(conn) = incoming.await {
                    handle_h3_connection(
                        conn,
                        store,
                        accept_dest,
                        accept_history,
                        accept_settings,
                        trust,
                        pairing,
                        pending,
                        control_reg,
                        server_fp,
                        None,
                    )
                    .await;
                }
            }
        });

        let (client_ep, client_conn) = connect_quic(
            IpAddr::from([127, 0, 0, 1]),
            port,
            &client_id,
            Some(&server_id.fingerprint),
            ALPN_H3,
        )
        .await
        .unwrap();

        let (mut driver, mut send_request) =
            h3::client::new(h3_quinn::Connection::new(client_conn.clone()))
                .await
                .unwrap();
        tokio::spawn(async move {
            let _ = std::future::poll_fn(|cx| driver.poll_close(cx)).await;
        });

        let payload_bytes = b"hello http3 quic mtls transfer!";
        let mut files = HashMap::new();
        files.insert(
            "f0".to_string(),
            TestPrepareEntry {
                id: "f0".to_string(),
                file_name: "greeting.txt".to_string(),
                size: payload_bytes.len() as u64,
            },
        );
        let prepare_body = serde_json::to_vec(&TestPrepareRequest { files }).unwrap();

        let prepare_req = Request::builder()
            .method(Method::POST)
            .uri("https://twinlink/api/transfer/prepare-upload")
            .header("content-type", "application/json")
            .body(())
            .unwrap();
        let mut stream = send_request.send_request(prepare_req).await.unwrap();
        stream.send_data(Bytes::from(prepare_body)).await.unwrap();
        stream.finish().await.unwrap();

        let resp = stream.recv_response().await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let mut resp_bytes = Vec::new();
        while let Some(mut chunk) = stream.recv_data().await.unwrap() {
            while chunk.has_remaining() {
                let b = chunk.chunk();
                resp_bytes.extend_from_slice(b);
                let l = b.len();
                chunk.advance(l);
            }
        }
        let prepared: TestPrepareResponse = serde_json::from_slice(&resp_bytes).unwrap();
        let token = prepared.files.get("f0").unwrap();

        let upload_uri = format!(
            "https://twinlink/api/transfer/upload?sessionId={}&fileId=f0&token={}",
            prepared.session_id, token
        );
        let upload_req = Request::builder()
            .method(Method::POST)
            .uri(upload_uri)
            .header("content-type", "application/octet-stream")
            .header("content-length", payload_bytes.len())
            .body(())
            .unwrap();
        let mut upload_stream = send_request.send_request(upload_req).await.unwrap();
        upload_stream
            .send_data(Bytes::from_static(payload_bytes))
            .await
            .unwrap();
        upload_stream.finish().await.unwrap();

        let upload_resp = upload_stream.recv_response().await.unwrap();
        assert_eq!(upload_resp.status(), StatusCode::OK);

        let saved = fs::read(dest_dir.join("greeting.txt")).unwrap();
        assert_eq!(saved, payload_bytes);

        let recorded = history.list();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].file_name, "greeting.txt");
        assert_eq!(recorded[0].size, payload_bytes.len() as u64);
        assert_eq!(
            recorded[0].sender_fingerprint.as_deref(),
            Some(client_id.fingerprint.as_str())
        );

        client_conn.close(0u32.into(), b"done");
        client_ep.wait_idle().await;
        server_ep.close(0u32.into(), b"done");
        let _ = fs::remove_dir_all(&dest_dir);
    }

    #[tokio::test]
    async fn h3_respects_custom_download_dir_and_history_toggle() {
        use crate::settings::AppSettings;

        let server_id = generate_identity().unwrap();
        let client_id = generate_identity().unwrap();
        let default_dir =
            std::env::temp_dir().join(format!("twinlink_h3_default_{}", Uuid::new_v4()));
        let custom_dir =
            std::env::temp_dir().join(format!("twinlink_h3_custom_{}", Uuid::new_v4()));
        fs::create_dir_all(&default_dir).unwrap();

        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        let port = socket.local_addr().unwrap().port();
        let server_config = build_server_config(&server_id).unwrap();
        let server_ep = quinn::Endpoint::new(
            quinn::EndpointConfig::default(),
            Some(server_config),
            socket,
            Arc::new(quinn::TokioRuntime),
        )
        .unwrap();

        let store = Arc::new(SessionStore::new());
        let history = Arc::new(DownloadHistoryStore::in_memory());
        let settings = Arc::new(SettingsStore::in_memory_with(AppSettings {
            download_dir: Some(custom_dir.to_string_lossy().into_owned()),
            record_download_history: false,
            ..AppSettings::default()
        }));

        let trust = Arc::new(TrustStore::in_memory());
        trust
            .pair(TrustedDevice {
                fingerprint: client_id.fingerprint.clone(),
                name: "Test Client".to_string(),
                device_type: DeviceType::Desktop,
                os: DeviceOs::Windows,
                paired_at_ms: 0,
                last_seen_at_ms: 0,
            })
            .unwrap();
        let pairing = Arc::new(PairingManager::new());
        let pending = Arc::new(PendingTransferManager::new());
        let control_reg = Arc::new(ControlRegistry::new());
        let server_fp = server_id.fingerprint.clone();

        let accept_ep = server_ep.clone();
        let accept_default = default_dir.clone();
        let accept_history = Arc::clone(&history);
        let accept_settings = Arc::clone(&settings);
        tokio::spawn(async move {
            if let Some(incoming) = accept_ep.accept().await {
                if let Ok(conn) = incoming.await {
                    handle_h3_connection(
                        conn,
                        store,
                        accept_default,
                        accept_history,
                        accept_settings,
                        trust,
                        pairing,
                        pending,
                        control_reg,
                        server_fp,
                        None,
                    )
                    .await;
                }
            }
        });

        let (client_ep, client_conn) = connect_quic(
            IpAddr::from([127, 0, 0, 1]),
            port,
            &client_id,
            Some(&server_id.fingerprint),
            ALPN_H3,
        )
        .await
        .unwrap();

        let (mut driver, mut send_request) =
            h3::client::new(h3_quinn::Connection::new(client_conn.clone()))
                .await
                .unwrap();
        tokio::spawn(async move {
            let _ = std::future::poll_fn(|cx| driver.poll_close(cx)).await;
        });

        let payload_bytes = b"custom folder payload";
        let mut files = HashMap::new();
        files.insert(
            "f0".to_string(),
            TestPrepareEntry {
                id: "f0".to_string(),
                file_name: "note.txt".to_string(),
                size: payload_bytes.len() as u64,
            },
        );
        let prepare_body = serde_json::to_vec(&TestPrepareRequest { files }).unwrap();

        let prepare_req = Request::builder()
            .method(Method::POST)
            .uri("https://twinlink/api/transfer/prepare-upload")
            .header("content-type", "application/json")
            .body(())
            .unwrap();
        let mut stream = send_request.send_request(prepare_req).await.unwrap();
        stream.send_data(Bytes::from(prepare_body)).await.unwrap();
        stream.finish().await.unwrap();

        let resp = stream.recv_response().await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let mut resp_bytes = Vec::new();
        while let Some(mut chunk) = stream.recv_data().await.unwrap() {
            while chunk.has_remaining() {
                let b = chunk.chunk();
                resp_bytes.extend_from_slice(b);
                let l = b.len();
                chunk.advance(l);
            }
        }
        let prepared: TestPrepareResponse = serde_json::from_slice(&resp_bytes).unwrap();
        let token = prepared.files.get("f0").unwrap();

        let upload_uri = format!(
            "https://twinlink/api/transfer/upload?sessionId={}&fileId=f0&token={}",
            prepared.session_id, token
        );
        let upload_req = Request::builder()
            .method(Method::POST)
            .uri(upload_uri)
            .header("content-type", "application/octet-stream")
            .header("content-length", payload_bytes.len())
            .body(())
            .unwrap();
        let mut upload_stream = send_request.send_request(upload_req).await.unwrap();
        upload_stream
            .send_data(Bytes::from_static(payload_bytes))
            .await
            .unwrap();
        upload_stream.finish().await.unwrap();

        let upload_resp = upload_stream.recv_response().await.unwrap();
        assert_eq!(upload_resp.status(), StatusCode::OK);

        assert!(!default_dir.join("note.txt").exists());
        assert_eq!(
            fs::read(custom_dir.join("note.txt")).unwrap(),
            payload_bytes
        );
        assert!(history.list().is_empty());

        client_conn.close(0u32.into(), b"done");
        client_ep.wait_idle().await;
        server_ep.close(0u32.into(), b"done");
        let _ = fs::remove_dir_all(&default_dir);
        let _ = fs::remove_dir_all(&custom_dir);
    }

    async fn spawn_h3_test_host(
        server_id: &crate::identity::DeviceIdentity,
        dest_dir: PathBuf,
        trust: Arc<TrustStore>,
        pairing: Arc<PairingManager>,
        pending: Arc<PendingTransferManager>,
        control_reg: Arc<ControlRegistry>,
    ) -> (u16, quinn::Endpoint) {
        use crate::settings::AppSettings;

        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        let port = socket.local_addr().unwrap().port();
        let server_config = build_server_config(server_id).unwrap();
        let server_ep = quinn::Endpoint::new(
            quinn::EndpointConfig::default(),
            Some(server_config),
            socket,
            Arc::new(quinn::TokioRuntime),
        )
        .unwrap();

        let store = Arc::new(SessionStore::new());
        let history = Arc::new(DownloadHistoryStore::in_memory());
        let settings = Arc::new(SettingsStore::in_memory_with(AppSettings::default()));
        let accept_ep = server_ep.clone();
        let server_fp = server_id.fingerprint.clone();
        tokio::spawn(async move {
            while let Some(incoming) = accept_ep.accept().await {
                let store = Arc::clone(&store);
                let dest = dest_dir.clone();
                let history = Arc::clone(&history);
                let settings = Arc::clone(&settings);
                let trust = Arc::clone(&trust);
                let pairing = Arc::clone(&pairing);
                let pending = Arc::clone(&pending);
                let control_reg = Arc::clone(&control_reg);
                let server_fp = server_fp.clone();
                tokio::spawn(async move {
                    if let Ok(conn) = incoming.await {
                        handle_h3_connection(
                            conn,
                            store,
                            dest,
                            history,
                            settings,
                            trust,
                            pairing,
                            pending,
                            control_reg,
                            server_fp,
                            None,
                        )
                        .await;
                    }
                });
            }
        });
        (port, server_ep)
    }

    #[tokio::test]
    async fn h3_pair_complete_pairs_peer_and_rejects_wrong_pin() {
        let server_id = generate_identity().unwrap();
        let client_id = generate_identity().unwrap();
        let dest_dir = std::env::temp_dir().join(format!("twinlink_pair_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&dest_dir).unwrap();

        let trust = Arc::new(TrustStore::in_memory());
        let pairing = Arc::new(PairingManager::new());
        let pending = Arc::new(PendingTransferManager::new());
        let control_reg = Arc::new(ControlRegistry::new());
        let (port, server_ep) = spawn_h3_test_host(
            &server_id,
            dest_dir.clone(),
            Arc::clone(&trust),
            Arc::clone(&pairing),
            pending,
            control_reg,
        )
        .await;

        let session = pairing.start_session(&server_id.fingerprint, port, "Host PC");

        let (client_ep, client_conn) = connect_quic(
            IpAddr::from([127, 0, 0, 1]),
            port,
            &client_id,
            Some(&server_id.fingerprint),
            ALPN_H3,
        )
        .await
        .unwrap();
        let (mut driver, mut send_request) =
            h3::client::new(h3_quinn::Connection::new(client_conn.clone()))
                .await
                .unwrap();
        tokio::spawn(async move {
            let _ = std::future::poll_fn(|cx| driver.poll_close(cx)).await;
        });

        let wrong_pin = if session.pin == "000000" {
            "111111".to_string()
        } else {
            "000000".to_string()
        };
        let bad_req = Request::builder()
            .method(Method::POST)
            .uri("https://twinlink/api/pair/complete")
            .header("content-type", "application/json")
            .body(())
            .unwrap();
        let mut s1 = send_request.send_request(bad_req).await.unwrap();
        let bad_body = serde_json::to_vec(&PairCompleteRequest {
            pin: wrong_pin,
            device_name: "Pixel 8".to_string(),
            device_type: DeviceType::Android,
            os: DeviceOs::Android,
        })
        .unwrap();
        s1.send_data(Bytes::from(bad_body)).await.unwrap();
        s1.finish().await.unwrap();
        let r1 = s1.recv_response().await.unwrap();
        assert_eq!(r1.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            trust.status(&client_id.fingerprint),
            PeerTrustStatus::Unknown
        );

        let ok_req = Request::builder()
            .method(Method::POST)
            .uri("https://twinlink/api/pair/complete")
            .header("content-type", "application/json")
            .body(())
            .unwrap();
        let mut s2 = send_request.send_request(ok_req).await.unwrap();
        let ok_body = serde_json::to_vec(&PairCompleteRequest {
            pin: session.pin,
            device_name: "Pixel 8".to_string(),
            device_type: DeviceType::Android,
            os: DeviceOs::Android,
        })
        .unwrap();
        s2.send_data(Bytes::from(ok_body)).await.unwrap();
        s2.finish().await.unwrap();
        let r2 = s2.recv_response().await.unwrap();
        assert_eq!(r2.status(), StatusCode::OK);
        assert_eq!(
            trust.status(&client_id.fingerprint),
            PeerTrustStatus::Paired
        );

        client_conn.close(0u32.into(), b"done");
        client_ep.wait_idle().await;
        server_ep.close(0u32.into(), b"done");
        let _ = fs::remove_dir_all(&dest_dir);
    }

    #[tokio::test]
    async fn h3_unpaired_transfer_honors_accept_decline_and_block() {
        let server_id = generate_identity().unwrap();
        let client_id = generate_identity().unwrap();
        let dest_dir =
            std::env::temp_dir().join(format!("twinlink_unpaired_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&dest_dir).unwrap();

        let trust = Arc::new(TrustStore::in_memory());
        let pairing = Arc::new(PairingManager::new());
        let pending = Arc::new(PendingTransferManager::new());
        let control_reg = Arc::new(ControlRegistry::new());
        let (port, server_ep) = spawn_h3_test_host(
            &server_id,
            dest_dir.clone(),
            Arc::clone(&trust),
            pairing,
            Arc::clone(&pending),
            control_reg,
        )
        .await;

        let (client_ep, client_conn) = connect_quic(
            IpAddr::from([127, 0, 0, 1]),
            port,
            &client_id,
            Some(&server_id.fingerprint),
            ALPN_H3,
        )
        .await
        .unwrap();
        let (mut driver, mut send_request) =
            h3::client::new(h3_quinn::Connection::new(client_conn.clone()))
                .await
                .unwrap();
        tokio::spawn(async move {
            let _ = std::future::poll_fn(|cx| driver.poll_close(cx)).await;
        });

        let mut files = HashMap::new();
        files.insert(
            "f0".to_string(),
            TestPrepareEntry {
                id: "f0".to_string(),
                file_name: "a.txt".to_string(),
                size: 5,
            },
        );
        let prepare_body = serde_json::to_vec(&TestPrepareRequest { files }).unwrap();

        for (decision, expected_status) in [
            (TransferDecision::Accept, StatusCode::OK),
            (TransferDecision::Decline, StatusCode::FORBIDDEN),
            (TransferDecision::Block, StatusCode::FORBIDDEN),
        ] {
            let pending_clone = Arc::clone(&pending);
            let responder = tokio::spawn(async move {
                for _ in 0..100 {
                    let ids = pending_clone.pending_ids();
                    if let Some(id) = ids.into_iter().next() {
                        assert!(pending_clone.respond(&id, decision));
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                panic!("timed out waiting for pending transfer request");
            });

            let req = Request::builder()
                .method(Method::POST)
                .uri("https://twinlink/api/transfer/prepare-upload")
                .header("content-type", "application/json")
                .body(())
                .unwrap();
            let mut s = send_request.send_request(req).await.unwrap();
            s.send_data(Bytes::from(prepare_body.clone()))
                .await
                .unwrap();
            s.finish().await.unwrap();
            let resp = s.recv_response().await.unwrap();
            assert_eq!(resp.status(), expected_status);
            responder.await.unwrap();
        }

        // After Block decision, peer is persisted as Blocked and never prompts again.
        assert_eq!(
            trust.status(&client_id.fingerprint),
            PeerTrustStatus::Blocked
        );

        client_conn.close(0u32.into(), b"done");
        client_ep.wait_idle().await;
        server_ep.close(0u32.into(), b"done");
        let _ = fs::remove_dir_all(&dest_dir);
    }

    #[tokio::test]
    async fn h3_transfer_blocks_blocked_peer_and_respects_unpaired_decisions() {
        let server_id = generate_identity().unwrap();
        let client_id = generate_identity().unwrap();
        let dest_dir = std::env::temp_dir().join(format!("twinlink_gate_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&dest_dir).unwrap();

        let trust = Arc::new(TrustStore::in_memory());
        let pairing = Arc::new(PairingManager::new());
        let pending = Arc::new(PendingTransferManager::new());
        let control_reg = Arc::new(ControlRegistry::new());
        let (port, server_ep) = spawn_h3_test_host(
            &server_id,
            dest_dir.clone(),
            Arc::clone(&trust),
            pairing,
            Arc::clone(&pending),
            control_reg,
        )
        .await;

        // First block the client and confirm immediate 403.
        trust
            .block(BlockedDevice {
                fingerprint: client_id.fingerprint.clone(),
                name: "Blocked Phone".to_string(),
                device_type: DeviceType::Android,
                os: DeviceOs::Android,
                blocked_at_ms: 0,
            })
            .unwrap();

        let (client_ep, client_conn) = connect_quic(
            IpAddr::from([127, 0, 0, 1]),
            port,
            &client_id,
            Some(&server_id.fingerprint),
            ALPN_H3,
        )
        .await
        .unwrap();
        let (mut driver, mut send_request) =
            h3::client::new(h3_quinn::Connection::new(client_conn.clone()))
                .await
                .unwrap();
        tokio::spawn(async move {
            let _ = std::future::poll_fn(|cx| driver.poll_close(cx)).await;
        });

        let mut files = HashMap::new();
        files.insert(
            "f0".to_string(),
            TestPrepareEntry {
                id: "f0".to_string(),
                file_name: "a.txt".to_string(),
                size: 5,
            },
        );
        let prepare_body = serde_json::to_vec(&TestPrepareRequest { files }).unwrap();

        let req = Request::builder()
            .method(Method::POST)
            .uri("https://twinlink/api/transfer/prepare-upload")
            .header("content-type", "application/json")
            .body(())
            .unwrap();
        let mut s = send_request.send_request(req).await.unwrap();
        s.send_data(Bytes::from(prepare_body)).await.unwrap();
        s.finish().await.unwrap();
        let resp = s.recv_response().await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        client_conn.close(0u32.into(), b"done");
        client_ep.wait_idle().await;
        server_ep.close(0u32.into(), b"done");
        let _ = fs::remove_dir_all(&dest_dir);
    }
}
