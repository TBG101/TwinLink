use std::net::UdpSocket;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use tauri::AppHandle;

use crate::client::models::{DeviceOs, DeviceType};
use crate::host::transfer::history::DownloadHistoryStore;
use crate::identity::DeviceIdentity;
use crate::settings::{AppSettings, SettingsStore};
use crate::tls::{build_server_config, negotiated_alpn, ALPN_CONTROL, ALPN_H3};
use crate::trust::{
    ControlRegistry, PairingManager, PeerTrustStatus, PendingTransferManager, TrustStore,
};

pub mod commands;
#[cfg(desktop)]
pub mod control;
pub mod discovery;
pub mod network;
pub mod transfer;

static HOST_QUIC_PORT: OnceLock<u16> = OnceLock::new();

pub fn host_quic_port() -> Option<u16> {
    HOST_QUIC_PORT.get().copied()
}

pub fn current_device_type() -> DeviceType {
    if cfg!(target_os = "android") {
        DeviceType::Android
    } else if cfg!(target_os = "ios") {
        DeviceType::Ios
    } else {
        DeviceType::Desktop
    }
}

pub fn current_os() -> DeviceOs {
    if cfg!(target_os = "windows") {
        DeviceOs::Windows
    } else if cfg!(target_os = "linux") {
        DeviceOs::Linux
    } else if cfg!(target_os = "macos") {
        DeviceOs::Macos
    } else if cfg!(target_os = "android") {
        DeviceOs::Android
    } else if cfg!(target_os = "ios") {
        DeviceOs::Ios
    } else {
        DeviceOs::Unknown
    }
}

pub fn default_device_name() -> String {
    let base = commands::hostname::get_hostname()
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "TwinLink".to_string());

    if crate::is_dev_build() {
        format!("{base} (Dev)")
    } else {
        base
    }
}

pub fn effective_device_name(settings: &AppSettings) -> String {
    settings
        .device_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(default_device_name)
}

pub fn sync_advertisement(settings: &AppSettings, fingerprint: &str) {
    let Some(&quic_port) = HOST_QUIC_PORT.get() else {
        return;
    };

    if !settings.discoverable {
        discovery::advertise::stop();
        return;
    }

    let name = effective_device_name(settings);
    if let Err(err) = discovery::advertise::start_or_update(&name, quic_port, fingerprint) {
        log::error!("Failed to update mDNS advertisement: {err}");
    }
}

#[allow(clippy::too_many_arguments)]
pub fn start_host_daemon(
    default_download_dir: PathBuf,
    identity: DeviceIdentity,
    history: Arc<DownloadHistoryStore>,
    settings: Arc<SettingsStore>,
    trust_store: Arc<TrustStore>,
    pairing: Arc<PairingManager>,
    pending_transfers: Arc<PendingTransferManager>,
    control_registry: Arc<ControlRegistry>,
    app_handle: AppHandle,
) {
    let socket = match UdpSocket::bind(("0.0.0.0", discovery::advertise::COMMAND_PORT))
        .or_else(|_| UdpSocket::bind(("0.0.0.0", 0)))
    {
        Ok(s) => s,
        Err(err) => {
            log::error!("Failed to bind host QUIC UDP socket: {err}");
            return;
        }
    };

    if let Err(err) = socket.set_nonblocking(true) {
        log::error!("Failed to set host QUIC socket nonblocking: {err}");
        return;
    }

    let quic_port = match socket.local_addr() {
        Ok(addr) => addr.port(),
        Err(err) => {
            log::error!("Failed to read host QUIC socket address: {err}");
            return;
        }
    };

    let _ = HOST_QUIC_PORT.set(quic_port);

    let server_config = match build_server_config(&identity) {
        Ok(cfg) => cfg,
        Err(err) => {
            log::error!("Failed to build host QUIC TLS server config: {err}");
            return;
        }
    };

    let initial_settings = settings.get();
    sync_advertisement(&initial_settings, &identity.fingerprint);

    tauri::async_runtime::spawn(async move {
        let endpoint = match quinn::Endpoint::new(
            quinn::EndpointConfig::default(),
            Some(server_config),
            socket,
            Arc::new(quinn::TokioRuntime),
        ) {
            Ok(ep) => ep,
            Err(err) => {
                log::error!("Failed to start host QUIC endpoint: {err}");
                return;
            }
        };

        log::info!("QUIC mTLS host listening on 0.0.0.0:{quic_port}");

        let store = Arc::new(transfer::session::SessionStore::new());

        while let Some(incoming) = endpoint.accept().await {
            let remote_addr = incoming.remote_address();
            if !settings.get().discoverable {
                log::debug!(
                    "Refused incoming QUIC connection from {remote_addr} (discoverable=false)"
                );
                incoming.refuse();
                continue;
            }

            let store = Arc::clone(&store);
            let default_download_dir = default_download_dir.clone();
            let history = Arc::clone(&history);
            let settings = Arc::clone(&settings);
            let trust_store = Arc::clone(&trust_store);
            let pairing = Arc::clone(&pairing);
            let pending_transfers = Arc::clone(&pending_transfers);
            let control_registry = Arc::clone(&control_registry);
            let own_fingerprint = identity.fingerprint.clone();
            let app_handle = app_handle.clone();

            tokio::spawn(async move {
                let conn = match incoming.await {
                    Ok(c) => c,
                    Err(err) => {
                        log::warn!("Incoming QUIC mTLS handshake failed from {remote_addr}: {err}");
                        return;
                    }
                };

                let alpn = negotiated_alpn(&conn);
                let peer_fp_full = crate::tls::peer_fingerprint(&conn);
                let peer_fp = peer_fp_full
                    .as_deref()
                    .map(crate::logging::short_fp)
                    .unwrap_or_else(|| "none".to_string());
                log::debug!(
                    "Accepted QUIC mTLS connection from {} (fp={}, alpn={:?})",
                    conn.remote_address(),
                    peer_fp,
                    alpn.as_deref()
                        .map(|a| String::from_utf8_lossy(a).into_owned())
                );

                match alpn.as_deref() {
                    Some(ALPN_H3) => {
                        transfer::server::handle_h3_connection(
                            conn,
                            store,
                            default_download_dir,
                            history,
                            settings,
                            trust_store,
                            pairing,
                            pending_transfers,
                            control_registry,
                            own_fingerprint,
                            Some(app_handle),
                        )
                        .await;
                    }
                    Some(ALPN_CONTROL) => {
                        authorize_and_serve_control(
                            conn,
                            peer_fp_full,
                            settings,
                            trust_store,
                            control_registry,
                        )
                        .await;
                    }
                    other => {
                        log::warn!(
                            "Closing QUIC connection from {} with unsupported ALPN: {other:?}",
                            conn.remote_address()
                        );
                        conn.close(0u32.into(), b"unsupported alpn");
                    }
                }
            });
        }
    });
}

pub(crate) async fn authorize_and_serve_control(
    conn: quinn::Connection,
    peer_fp_full: Option<String>,
    settings: Arc<SettingsStore>,
    trust_store: Arc<TrustStore>,
    control_registry: Arc<ControlRegistry>,
) {
    let Some(fp) = peer_fp_full else {
        log::warn!(
            "Closing unauthenticated control connection from {} (no client cert)",
            conn.remote_address()
        );
        conn.close(quinn::VarInt::from_u32(4001), b"not-paired");
        return;
    };
    let peer_fp = crate::logging::short_fp(&fp);
    match trust_store.status(&fp) {
        PeerTrustStatus::Paired => {
            trust_store.touch_last_seen(&fp);
            let stable_id = conn.stable_id();
            control_registry.register(&fp, conn.clone());

            if let Ok(mut ready_stream) = conn.open_uni().await {
                let _ = ready_stream.write_all(&[0x01]).await;
                let _ = ready_stream.finish();
            }

            network::server::handle_control_connection(conn, settings).await;
            control_registry.unregister(&fp, stable_id);
        }
        PeerTrustStatus::Blocked => {
            log::warn!(
                "Rejected control connection from blocked peer {} (fp={peer_fp})",
                conn.remote_address()
            );
            conn.close(quinn::VarInt::from_u32(4003), b"blocked");
        }
        PeerTrustStatus::Unknown => {
            log::info!(
                "Rejected control connection from unpaired peer {} (fp={peer_fp})",
                conn.remote_address()
            );
            conn.close(quinn::VarInt::from_u32(4001), b"not-paired");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::generate_identity;
    use crate::settings::AppSettings;
    use crate::tls::{connect_quic, peer_fingerprint};
    use crate::trust::{BlockedDevice, TrustedDevice};
    use std::net::IpAddr;

    #[tokio::test]
    async fn control_rejects_unpaired_and_blocked_and_disconnects_on_unpair() {
        let server_id = generate_identity().unwrap();
        let client_id = generate_identity().unwrap();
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

        let trust = Arc::new(TrustStore::in_memory());
        let registry = Arc::new(ControlRegistry::new());
        let settings = Arc::new(SettingsStore::in_memory_with(AppSettings::default()));

        let accept_ep = server_ep.clone();
        let accept_trust = Arc::clone(&trust);
        let accept_reg = Arc::clone(&registry);
        let accept_settings = Arc::clone(&settings);
        tokio::spawn(async move {
            while let Some(incoming) = accept_ep.accept().await {
                let trust = Arc::clone(&accept_trust);
                let reg = Arc::clone(&accept_reg);
                let settings = Arc::clone(&accept_settings);
                tokio::spawn(async move {
                    if let Ok(conn) = incoming.await {
                        let fp = peer_fingerprint(&conn);
                        authorize_and_serve_control(conn, fp, settings, trust, reg).await;
                    }
                });
            }
        });

        // 1. Unpaired rejected with 4001
        let (_ep1, c1) = connect_quic(
            IpAddr::from([127, 0, 0, 1]),
            port,
            &client_id,
            Some(&server_id.fingerprint),
            ALPN_CONTROL,
        )
        .await
        .unwrap();
        match c1.closed().await {
            quinn::ConnectionError::ApplicationClosed(frame) => {
                assert_eq!(frame.error_code.into_inner(), 4001);
            }
            other => panic!("expected 4001 ApplicationClosed, got {other:?}"),
        }

        // 2. Blocked rejected with 4003
        trust
            .block(BlockedDevice {
                fingerprint: client_id.fingerprint.clone(),
                name: "Bad".to_string(),
                device_type: DeviceType::Android,
                os: DeviceOs::Android,
                blocked_at_ms: 0,
            })
            .unwrap();
        let (_ep2, c2) = connect_quic(
            IpAddr::from([127, 0, 0, 1]),
            port,
            &client_id,
            Some(&server_id.fingerprint),
            ALPN_CONTROL,
        )
        .await
        .unwrap();
        match c2.closed().await {
            quinn::ConnectionError::ApplicationClosed(frame) => {
                assert_eq!(frame.error_code.into_inner(), 4003);
            }
            other => panic!("expected 4003 ApplicationClosed, got {other:?}"),
        }

        // 3. Paired gets [0x01] ready byte and disconnects immediately when unpaired
        trust
            .pair(TrustedDevice {
                fingerprint: client_id.fingerprint.clone(),
                name: "Good".to_string(),
                device_type: DeviceType::Android,
                os: DeviceOs::Android,
                paired_at_ms: 0,
                last_seen_at_ms: 0,
            })
            .unwrap();
        let (ep3, c3) = connect_quic(
            IpAddr::from([127, 0, 0, 1]),
            port,
            &client_id,
            Some(&server_id.fingerprint),
            ALPN_CONTROL,
        )
        .await
        .unwrap();
        let mut ready = c3.accept_uni().await.unwrap();
        let ack = ready.read_to_end(16).await.unwrap();
        assert_eq!(ack, vec![0x01]);

        registry.disconnect_peer(&client_id.fingerprint, 4001, b"not-paired");
        match c3.closed().await {
            quinn::ConnectionError::ApplicationClosed(frame) => {
                assert_eq!(frame.error_code.into_inner(), 4001);
            }
            other => panic!("expected live disconnect 4001, got {other:?}"),
        }

        ep3.wait_idle().await;
        server_ep.close(0u32.into(), b"done");
    }
}
