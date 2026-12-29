use std::collections::HashMap;
use std::fs;
use std::net::{IpAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::{Buf, Bytes};
use http::{Method, Request};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State};
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::client::models::{DeviceOs, DeviceType};
use crate::host;
use crate::identity::IdentityState;
use crate::tls::{connect_quic, ALPN_H3};
use crate::SettingsState;

const TRUST_FILE_NAME: &str = "trusted_devices.json";
const TRUST_TEMP_FILE_NAME: &str = "trusted_devices.json.tmp";

pub const PAIR_SESSION_TTL: Duration = Duration::from_secs(120);
pub const MAX_PAIR_ATTEMPTS: u8 = 5;

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn normalize_fingerprint(raw: &str) -> String {
    raw.trim().to_ascii_uppercase()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TrustedDevice {
    pub fingerprint: String,
    pub name: String,
    pub device_type: DeviceType,
    pub os: DeviceOs,
    pub paired_at_ms: u64,
    pub last_seen_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BlockedDevice {
    pub fingerprint: String,
    pub name: String,
    pub device_type: DeviceType,
    pub os: DeviceOs,
    pub blocked_at_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PeerTrustStatus {
    Paired,
    Blocked,
    Unknown,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct TrustSnapshot {
    pub paired: Vec<TrustedDevice>,
    pub blocked: Vec<BlockedDevice>,
}

/// Thread-safe, disk-backed store of paired and blocked peer devices.
pub struct TrustStore {
    storage_dir: Option<PathBuf>,
    data: RwLock<TrustSnapshot>,
}

impl TrustStore {
    pub fn load_or_create(app_data_dir: &Path) -> Self {
        let path = app_data_dir.join(TRUST_FILE_NAME);
        let mut snapshot = match fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str::<TrustSnapshot>(&raw) {
                Ok(parsed) => parsed,
                Err(err) => {
                    log::warn!(
                        "Failed to parse trust store at {}: {err}; starting empty",
                        path.display()
                    );
                    TrustSnapshot::default()
                }
            },
            Err(_) => TrustSnapshot::default(),
        };

        for d in &mut snapshot.paired {
            d.fingerprint = normalize_fingerprint(&d.fingerprint);
        }
        for d in &mut snapshot.blocked {
            d.fingerprint = normalize_fingerprint(&d.fingerprint);
        }
        snapshot.paired.retain(|d| !d.fingerprint.is_empty());
        snapshot.blocked.retain(|d| !d.fingerprint.is_empty());

        Self {
            storage_dir: Some(app_data_dir.to_path_buf()),
            data: RwLock::new(snapshot),
        }
    }

    #[cfg(test)]
    pub fn in_memory() -> Self {
        Self {
            storage_dir: None,
            data: RwLock::new(TrustSnapshot::default()),
        }
    }

    pub fn status(&self, fingerprint: &str) -> PeerTrustStatus {
        let fp = normalize_fingerprint(fingerprint);
        if fp.is_empty() {
            return PeerTrustStatus::Unknown;
        }
        let guard = self.data.read().unwrap_or_else(|e| e.into_inner());
        if guard.blocked.iter().any(|d| d.fingerprint == fp) {
            PeerTrustStatus::Blocked
        } else if guard.paired.iter().any(|d| d.fingerprint == fp) {
            PeerTrustStatus::Paired
        } else {
            PeerTrustStatus::Unknown
        }
    }

    pub fn snapshot(&self) -> TrustSnapshot {
        self.data.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn get_paired(&self, fingerprint: &str) -> Option<TrustedDevice> {
        let fp = normalize_fingerprint(fingerprint);
        let guard = self.data.read().unwrap_or_else(|e| e.into_inner());
        guard.paired.iter().find(|d| d.fingerprint == fp).cloned()
    }

    pub fn pair(&self, mut device: TrustedDevice) -> Result<TrustSnapshot, String> {
        device.fingerprint = normalize_fingerprint(&device.fingerprint);
        if device.fingerprint.is_empty() {
            return Err("Invalid device fingerprint".to_string());
        }
        let now = now_ms();
        if device.paired_at_ms == 0 {
            device.paired_at_ms = now;
        }
        if device.last_seen_at_ms == 0 {
            device.last_seen_at_ms = now;
        }
        if device.name.trim().is_empty() {
            device.name = "TwinLink Device".to_string();
        }

        let next = {
            let mut guard = self.data.write().unwrap_or_else(|e| e.into_inner());
            guard
                .blocked
                .retain(|d| d.fingerprint != device.fingerprint);
            if let Some(existing) = guard
                .paired
                .iter_mut()
                .find(|d| d.fingerprint == device.fingerprint)
            {
                existing.name = device.name;
                existing.device_type = device.device_type;
                existing.os = device.os;
                existing.last_seen_at_ms = now;
            } else {
                guard.paired.push(device);
            }
            guard.clone()
        };
        self.persist(&next)?;
        Ok(next)
    }

    pub fn unpair(&self, fingerprint: &str) -> Result<TrustSnapshot, String> {
        let fp = normalize_fingerprint(fingerprint);
        let next = {
            let mut guard = self.data.write().unwrap_or_else(|e| e.into_inner());
            guard.paired.retain(|d| d.fingerprint != fp);
            guard.clone()
        };
        self.persist(&next)?;
        Ok(next)
    }

    pub fn block(&self, mut device: BlockedDevice) -> Result<TrustSnapshot, String> {
        device.fingerprint = normalize_fingerprint(&device.fingerprint);
        if device.fingerprint.is_empty() {
            return Err("Invalid device fingerprint".to_string());
        }
        if device.blocked_at_ms == 0 {
            device.blocked_at_ms = now_ms();
        }
        if device.name.trim().is_empty() {
            device.name = "TwinLink Device".to_string();
        }

        let next = {
            let mut guard = self.data.write().unwrap_or_else(|e| e.into_inner());
            guard.paired.retain(|d| d.fingerprint != device.fingerprint);
            if let Some(existing) = guard
                .blocked
                .iter_mut()
                .find(|d| d.fingerprint == device.fingerprint)
            {
                existing.name = device.name;
                existing.device_type = device.device_type;
                existing.os = device.os;
                existing.blocked_at_ms = device.blocked_at_ms;
            } else {
                guard.blocked.push(device);
            }
            guard.clone()
        };
        self.persist(&next)?;
        Ok(next)
    }

    pub fn unblock(&self, fingerprint: &str) -> Result<TrustSnapshot, String> {
        let fp = normalize_fingerprint(fingerprint);
        let next = {
            let mut guard = self.data.write().unwrap_or_else(|e| e.into_inner());
            guard.blocked.retain(|d| d.fingerprint != fp);
            guard.clone()
        };
        self.persist(&next)?;
        Ok(next)
    }

    pub fn touch_last_seen(&self, fingerprint: &str) {
        let fp = normalize_fingerprint(fingerprint);
        let updated = {
            let mut guard = self.data.write().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = guard.paired.iter_mut().find(|d| d.fingerprint == fp) {
                existing.last_seen_at_ms = now_ms();
                Some(guard.clone())
            } else {
                None
            }
        };
        if let Some(snapshot) = updated {
            if let Err(err) = self.persist(&snapshot) {
                log::warn!("Failed to persist last_seen update: {err}");
            }
        }
    }

    fn persist(&self, snapshot: &TrustSnapshot) -> Result<(), String> {
        let Some(dir) = &self.storage_dir else {
            return Ok(());
        };

        fs::create_dir_all(dir)
            .map_err(|e| format!("Failed to create app data dir for trust store: {e}"))?;

        let temp_path = dir.join(TRUST_TEMP_FILE_NAME);
        let final_path = dir.join(TRUST_FILE_NAME);

        let json = serde_json::to_string_pretty(snapshot)
            .map_err(|e| format!("Failed to serialize trust store: {e}"))?;

        fs::write(&temp_path, json.as_bytes())
            .map_err(|e| format!("Failed to write temp trust store: {e}"))?;

        fs::rename(&temp_path, &final_path)
            .map_err(|e| format!("Failed to persist trust store: {e}"))?;

        Ok(())
    }
}

/// Tracks active remote-control QUIC connections so unpair/block disconnects immediately.
pub struct ControlRegistry {
    connections: Mutex<HashMap<String, Vec<quinn::Connection>>>,
}

impl ControlRegistry {
    pub fn new() -> Self {
        Self {
            connections: Mutex::new(HashMap::new()),
        }
    }

    pub fn register(&self, fingerprint: &str, conn: quinn::Connection) {
        let fp = normalize_fingerprint(fingerprint);
        let mut guard = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        guard.entry(fp).or_default().push(conn);
    }

    pub fn unregister(&self, fingerprint: &str, stable_id: usize) {
        let fp = normalize_fingerprint(fingerprint);
        let mut guard = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(list) = guard.get_mut(&fp) {
            list.retain(|c| c.stable_id() != stable_id);
            if list.is_empty() {
                guard.remove(&fp);
            }
        }
    }

    pub fn disconnect_peer(&self, fingerprint: &str, code: u32, reason: &[u8]) {
        let fp = normalize_fingerprint(fingerprint);
        let conns = {
            let mut guard = self.connections.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(&fp).unwrap_or_default()
        };
        for conn in conns {
            log::info!(
                "Disconnecting active control connection from {} (fp={}, reason={})",
                conn.remote_address(),
                crate::logging::short_fp(&fp),
                String::from_utf8_lossy(reason)
            );
            conn.close(quinn::VarInt::from_u32(code), reason);
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairSessionInfo {
    pub pin: String,
    pub qr_payload: String,
    pub expires_at_ms: u64,
    pub fingerprint: String,
    pub port: u16,
    pub ip: Option<String>,
}

struct ActivePairSession {
    pin: String,
    expires_at: Instant,
    attempts: u8,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PairVerifyError {
    NoActiveSession,
    Expired,
    InvalidPin { remaining: u8 },
    LockedOut,
}

/// Manages a single short-lived host pairing session (6-digit PIN + QR code).
pub struct PairingManager {
    session: Mutex<Option<ActivePairSession>>,
    ttl: Duration,
    max_attempts: u8,
}

impl PairingManager {
    pub fn new() -> Self {
        Self::with_limits(PAIR_SESSION_TTL, MAX_PAIR_ATTEMPTS)
    }

    pub fn with_limits(ttl: Duration, max_attempts: u8) -> Self {
        Self {
            session: Mutex::new(None),
            ttl,
            max_attempts,
        }
    }

    pub fn start_session(
        &self,
        fingerprint: &str,
        port: u16,
        device_name: &str,
    ) -> PairSessionInfo {
        let pin_num = Uuid::new_v4().as_u128() % 1_000_000;
        let pin = format!("{pin_num:06}");
        let expires_at = Instant::now() + self.ttl;
        let expires_at_ms = now_ms().saturating_add(self.ttl.as_millis() as u64);
        let ip = detect_local_ipv4();
        let fp = normalize_fingerprint(fingerprint);

        let mut qr_payload = format!(
            "twinlink://pair?fp={fp}&pin={pin}&port={port}&name={}",
            percent_encode(device_name)
        );
        if let Some(ref ip_str) = ip {
            qr_payload.push_str("&ip=");
            qr_payload.push_str(ip_str);
        }

        let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(ActivePairSession {
            pin: pin.clone(),
            expires_at,
            attempts: 0,
        });

        PairSessionInfo {
            pin,
            qr_payload,
            expires_at_ms,
            fingerprint: fp,
            port,
            ip,
        }
    }

    pub fn cancel_session(&self) {
        let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
        *guard = None;
    }

    pub fn verify_and_consume(&self, pin: &str) -> Result<(), PairVerifyError> {
        let normalized = pin.trim().replace([' ', '-'], "");
        let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
        let Some(active) = guard.as_mut() else {
            return Err(PairVerifyError::NoActiveSession);
        };

        if Instant::now() >= active.expires_at {
            *guard = None;
            return Err(PairVerifyError::Expired);
        }

        if constant_time_eq(active.pin.as_bytes(), normalized.as_bytes()) {
            *guard = None;
            return Ok(());
        }

        active.attempts = active.attempts.saturating_add(1);
        if active.attempts >= self.max_attempts {
            *guard = None;
            Err(PairVerifyError::LockedOut)
        } else {
            let remaining = self.max_attempts - active.attempts;
            Err(PairVerifyError::InvalidPin { remaining })
        }
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn detect_local_ipv4() -> Option<String> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("1.1.1.1:80").ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip.to_string()),
        _ => None,
    }
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TransferDecision {
    Accept,
    Decline,
    Block,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IncomingTransferFile {
    pub file_name: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IncomingTransferRequest {
    pub request_id: String,
    pub sender_name: String,
    pub sender_fingerprint: String,
    pub sender_address: String,
    pub sender_device_type: DeviceType,
    pub sender_os: DeviceOs,
    pub file_count: usize,
    pub total_bytes: u64,
    pub files: Vec<IncomingTransferFile>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IncomingTransferCompletedEvent {
    pub sender_name: String,
    pub sender_fingerprint: Option<String>,
    pub file_count: usize,
    pub first_file_name: String,
    pub total_bytes: u64,
}

/// Tracks pending file transfer approval prompts awaiting user decision.
pub struct PendingTransferManager {
    pending: Mutex<HashMap<String, oneshot::Sender<TransferDecision>>>,
}

impl PendingTransferManager {
    pub fn new() -> Self {
        Self {
            pending: Mutex::new(HashMap::new()),
        }
    }

    pub fn register(&self, request_id: String) -> oneshot::Receiver<TransferDecision> {
        let (tx, rx) = oneshot::channel();
        let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(request_id, tx);
        rx
    }

    pub fn respond(&self, request_id: &str, decision: TransferDecision) -> bool {
        let tx = {
            let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(request_id)
        };
        if let Some(sender) = tx {
            sender.send(decision).is_ok()
        } else {
            false
        }
    }

    pub fn remove(&self, request_id: &str) {
        let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(request_id);
    }

    #[cfg(test)]
    pub fn pending_ids(&self) -> Vec<String> {
        let guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        guard.keys().cloned().collect()
    }
}

/// Managed Tauri state bundling trust persistence, pairing sessions, approvals, and live control peers.
pub struct TrustState {
    pub store: Arc<TrustStore>,
    pub pairing: Arc<PairingManager>,
    pub pending_transfers: Arc<PendingTransferManager>,
    pub control_registry: Arc<ControlRegistry>,
}

impl TrustState {
    pub fn new(store: Arc<TrustStore>) -> Self {
        Self {
            store,
            pairing: Arc::new(PairingManager::new()),
            pending_transfers: Arc::new(PendingTransferManager::new()),
            control_registry: Arc::new(ControlRegistry::new()),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairCompleteRequest {
    pub pin: String,
    pub device_name: String,
    pub device_type: DeviceType,
    pub os: DeviceOs,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairCompleteResponse {
    pub device_name: String,
    pub device_type: DeviceType,
    pub os: DeviceOs,
    pub fingerprint: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiErrorBody {
    code: Option<String>,
    message: Option<String>,
    remaining_attempts: Option<u8>,
}

async fn read_h3_body(
    stream: &mut h3::client::RequestStream<h3_quinn::BidiStream<Bytes>, Bytes>,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    while let Some(mut chunk) = stream
        .recv_data()
        .await
        .map_err(|e| format!("Failed reading HTTP/3 response body: {e}"))?
    {
        while chunk.has_remaining() {
            let bytes = chunk.chunk();
            out.extend_from_slice(bytes);
            let len = bytes.len();
            chunk.advance(len);
        }
    }
    Ok(out)
}

#[tauri::command]
pub fn get_trust_snapshot(state: State<'_, TrustState>) -> TrustSnapshot {
    state.store.snapshot()
}

#[tauri::command]
pub fn start_pair_session(
    state: State<'_, TrustState>,
    identity: State<'_, IdentityState>,
    settings: State<'_, SettingsState>,
) -> Result<PairSessionInfo, String> {
    let port = host::host_quic_port()
        .ok_or_else(|| "Host network server is not ready yet. Please try again.".to_string())?;
    let name = host::effective_device_name(&settings.store.get());
    let info = state
        .pairing
        .start_session(identity.fingerprint(), port, &name);
    log::info!(
        "Started pairing session (port={port}, ip={:?}, expires_at_ms={})",
        info.ip,
        info.expires_at_ms
    );
    Ok(info)
}

#[tauri::command]
pub fn cancel_pair_session(state: State<'_, TrustState>) {
    state.pairing.cancel_session();
    log::debug!("Canceled active pairing session");
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn pair_with_host(
    address: String,
    port: u16,
    fingerprint: Option<String>,
    pin: String,
    host_name: Option<String>,
    device_type: Option<DeviceType>,
    os: Option<DeviceOs>,
    app: AppHandle,
    state: State<'_, TrustState>,
    identity: State<'_, IdentityState>,
    settings: State<'_, SettingsState>,
) -> Result<TrustedDevice, String> {
    let ip: IpAddr = address
        .parse()
        .map_err(|e| format!("Invalid host address '{address}': {e}"))?;
    let normalized_pin: String = pin.chars().filter(|c| c.is_ascii_digit()).collect();
    if normalized_pin.len() != 6 {
        return Err("Enter a 6-digit pairing PIN".to_string());
    }

    let (client_ep, conn) = connect_quic(
        ip,
        port,
        identity.identity(),
        fingerprint.as_deref(),
        ALPN_H3,
    )
    .await?;

    let peer_fp = crate::tls::peer_fingerprint(&conn)
        .ok_or_else(|| "Host did not present a TLS certificate".to_string())?;

    let (mut driver, mut send_request) = h3::client::new(h3_quinn::Connection::new(conn.clone()))
        .await
        .map_err(|e| {
            conn.close(0u32.into(), b"h3-init-failed");
            format!("HTTP/3 setup failed: {e}")
        })?;
    let driver_task = tokio::spawn(async move {
        let _ = std::future::poll_fn(|cx| driver.poll_close(cx)).await;
    });

    let own_name = host::effective_device_name(&settings.store.get());
    let req_body = serde_json::to_vec(&PairCompleteRequest {
        pin: normalized_pin,
        device_name: own_name,
        device_type: host::current_device_type(),
        os: host::current_os(),
    })
    .map_err(|e| format!("Failed to serialize pair request: {e}"))?;

    let req = Request::builder()
        .method(Method::POST)
        .uri("https://twinlink/api/pair/complete")
        .header("content-type", "application/json")
        .body(())
        .map_err(|e| format!("Invalid pair request URI: {e}"))?;

    let result = async {
        let mut stream = send_request
            .send_request(req)
            .await
            .map_err(|e| format!("Pair request failed: {e}"))?;
        stream
            .send_data(Bytes::from(req_body))
            .await
            .map_err(|e| format!("Failed to send pair request: {e}"))?;
        stream
            .finish()
            .await
            .map_err(|e| format!("Failed to finish pair request: {e}"))?;

        let resp = stream
            .recv_response()
            .await
            .map_err(|e| format!("Failed to receive pair response: {e}"))?;
        let body = read_h3_body(&mut stream).await?;

        if !resp.status().is_success() {
            let err_body = serde_json::from_slice::<ApiErrorBody>(&body).ok();
            let message = match err_body.as_ref().and_then(|b| b.code.as_deref()) {
                Some("invalid_pin") => {
                    if let Some(rem) = err_body.as_ref().and_then(|b| b.remaining_attempts) {
                        format!(
                            "Invalid PIN ({rem} attempt{} left)",
                            if rem == 1 { "" } else { "s" }
                        )
                    } else {
                        "Invalid PIN".to_string()
                    }
                }
                Some("locked_out") => {
                    "Too many invalid attempts. Start a new pairing session on the other device."
                        .to_string()
                }
                Some("no_session") => {
                    "No active pairing session on that device (or it expired).".to_string()
                }
                Some("blocked") => "This device is blocked by the host.".to_string(),
                _ => err_body
                    .and_then(|b| b.message)
                    .unwrap_or_else(|| format!("Pairing failed ({})", resp.status())),
            };
            return Err(message);
        }

        let parsed: PairCompleteResponse =
            serde_json::from_slice(&body).map_err(|e| format!("Invalid pair response: {e}"))?;

        let now = now_ms();
        let trusted = TrustedDevice {
            fingerprint: normalize_fingerprint(&peer_fp),
            name: if !parsed.device_name.trim().is_empty() {
                parsed.device_name
            } else {
                host_name.unwrap_or_else(|| address.clone())
            },
            device_type: device_type.unwrap_or(parsed.device_type),
            os: os.unwrap_or(parsed.os),
            paired_at_ms: now,
            last_seen_at_ms: now,
        };
        Ok::<TrustedDevice, String>(trusted)
    }
    .await;

    conn.close(0u32.into(), b"done");
    driver_task.abort();
    drop(client_ep);

    let trusted = result?;
    let snapshot = state.store.pair(trusted.clone())?;
    let _ = app.emit("trust-store-updated", &snapshot);
    log::info!(
        "Paired with '{}' (fp={})",
        trusted.name,
        crate::logging::short_fp(&trusted.fingerprint)
    );
    Ok(trusted)
}

#[tauri::command]
pub async fn unpair_device(
    fingerprint: String,
    address: Option<String>,
    port: Option<u16>,
    app: AppHandle,
    state: State<'_, TrustState>,
    identity: State<'_, IdentityState>,
) -> Result<TrustSnapshot, String> {
    let fp = normalize_fingerprint(&fingerprint);
    let snapshot = state.store.unpair(&fp)?;
    state
        .control_registry
        .disconnect_peer(&fp, 4001, b"not-paired");
    let _ = app.emit("trust-store-updated", &snapshot);
    log::info!("Unpaired device fp={}", crate::logging::short_fp(&fp));

    // Best-effort notification to the remote peer if address/port are provided.
    if let (Some(addr_str), Some(port)) = (address, port) {
        if let Ok(ip) = addr_str.parse::<IpAddr>() {
            let own_identity = identity.identity().clone();
            let expected_fp = fp.clone();
            tokio::spawn(async move {
                if let Ok((client_ep, conn)) =
                    connect_quic(ip, port, &own_identity, Some(&expected_fp), ALPN_H3).await
                {
                    if let Ok((mut driver, mut send_request)) =
                        h3::client::new(h3_quinn::Connection::new(conn.clone())).await
                    {
                        let driver_task = tokio::spawn(async move {
                            let _ = std::future::poll_fn(|cx| driver.poll_close(cx)).await;
                        });
                        if let Ok(req) = Request::builder()
                            .method(Method::POST)
                            .uri("https://twinlink/api/pair/unpair")
                            .body(())
                        {
                            if let Ok(mut stream) = send_request.send_request(req).await {
                                let _ = stream.finish().await;
                                let _ = stream.recv_response().await;
                            }
                        }
                        conn.close(0u32.into(), b"done");
                        driver_task.abort();
                    }
                    drop(client_ep);
                }
            });
        }
    }

    Ok(snapshot)
}

#[tauri::command]
pub fn block_device(
    fingerprint: String,
    name: String,
    device_type: DeviceType,
    os: DeviceOs,
    app: AppHandle,
    state: State<'_, TrustState>,
) -> Result<TrustSnapshot, String> {
    let fp = normalize_fingerprint(&fingerprint);
    let snapshot = state.store.block(BlockedDevice {
        fingerprint: fp.clone(),
        name,
        device_type,
        os,
        blocked_at_ms: now_ms(),
    })?;
    state
        .control_registry
        .disconnect_peer(&fp, 4003, b"blocked");
    let _ = app.emit("trust-store-updated", &snapshot);
    log::info!("Blocked device fp={}", crate::logging::short_fp(&fp));
    Ok(snapshot)
}

#[tauri::command]
pub fn unblock_device(
    fingerprint: String,
    app: AppHandle,
    state: State<'_, TrustState>,
) -> Result<TrustSnapshot, String> {
    let fp = normalize_fingerprint(&fingerprint);
    let snapshot = state.store.unblock(&fp)?;
    let _ = app.emit("trust-store-updated", &snapshot);
    log::info!("Unblocked device fp={}", crate::logging::short_fp(&fp));
    Ok(snapshot)
}

#[tauri::command]
pub fn respond_transfer_request(
    request_id: String,
    decision: TransferDecision,
    state: State<'_, TrustState>,
) -> Result<(), String> {
    if state.pending_transfers.respond(&request_id, decision) {
        log::info!("Transfer request {request_id} resolved with {decision:?}");
        Ok(())
    } else {
        Err("Transfer request is no longer pending".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp_dir() -> PathBuf {
        std::env::temp_dir().join(format!("twinlink_trust_test_{}", Uuid::new_v4()))
    }

    #[test]
    fn trust_store_persists_pair_block_unblock_unpair() {
        let dir = unique_temp_dir();
        let store = TrustStore::load_or_create(&dir);
        let fp = "abcdef1234567890";

        assert_eq!(store.status(fp), PeerTrustStatus::Unknown);

        let snap = store
            .pair(TrustedDevice {
                fingerprint: fp.to_string(),
                name: "Pixel 8".to_string(),
                device_type: DeviceType::Android,
                os: DeviceOs::Android,
                paired_at_ms: 0,
                last_seen_at_ms: 0,
            })
            .unwrap();
        assert_eq!(snap.paired.len(), 1);
        assert_eq!(
            store.status("  abcdef1234567890  "),
            PeerTrustStatus::Paired
        );

        let reloaded = TrustStore::load_or_create(&dir);
        assert_eq!(reloaded.status(fp), PeerTrustStatus::Paired);

        let snap = reloaded
            .block(BlockedDevice {
                fingerprint: fp.to_string(),
                name: "Pixel 8".to_string(),
                device_type: DeviceType::Android,
                os: DeviceOs::Android,
                blocked_at_ms: 0,
            })
            .unwrap();
        assert!(snap.paired.is_empty());
        assert_eq!(snap.blocked.len(), 1);
        assert_eq!(reloaded.status(fp), PeerTrustStatus::Blocked);

        let snap = reloaded.unblock(fp).unwrap();
        assert!(snap.blocked.is_empty());
        assert_eq!(reloaded.status(fp), PeerTrustStatus::Unknown);

        reloaded
            .pair(TrustedDevice {
                fingerprint: fp.to_string(),
                name: "Pixel 8".to_string(),
                device_type: DeviceType::Android,
                os: DeviceOs::Android,
                paired_at_ms: 0,
                last_seen_at_ms: 0,
            })
            .unwrap();
        let snap = reloaded.unpair(fp).unwrap();
        assert!(snap.paired.is_empty());
        assert_eq!(reloaded.status(fp), PeerTrustStatus::Unknown);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn trust_store_recovers_from_corrupted_json() {
        let dir = unique_temp_dir();
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(TRUST_FILE_NAME), "{not valid json").unwrap();

        let store = TrustStore::load_or_create(&dir);
        assert_eq!(store.snapshot(), TrustSnapshot::default());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pairing_manager_validates_consumes_and_locks_out() {
        let pm = PairingManager::with_limits(Duration::from_secs(60), 3);
        assert_eq!(
            pm.verify_and_consume("123456"),
            Err(PairVerifyError::NoActiveSession)
        );

        let session = pm.start_session("aabbcc", 8888, "My PC");
        assert_eq!(session.pin.len(), 6);
        assert!(session.pin.chars().all(|c| c.is_ascii_digit()));
        assert!(session.qr_payload.starts_with("twinlink://pair?"));
        assert!(session.qr_payload.contains("fp=AABBCC"));
        assert!(session.qr_payload.contains(&format!("pin={}", session.pin)));

        let wrong = if session.pin == "000000" {
            "111111"
        } else {
            "000000"
        };
        assert_eq!(
            pm.verify_and_consume(wrong),
            Err(PairVerifyError::InvalidPin { remaining: 2 })
        );
        assert_eq!(
            pm.verify_and_consume(wrong),
            Err(PairVerifyError::InvalidPin { remaining: 1 })
        );
        assert_eq!(
            pm.verify_and_consume(wrong),
            Err(PairVerifyError::LockedOut)
        );
        assert_eq!(
            pm.verify_and_consume(&session.pin),
            Err(PairVerifyError::NoActiveSession)
        );

        // Single-use success
        let session2 = pm.start_session("aabbcc", 8888, "My PC");
        assert_eq!(
            pm.verify_and_consume(&format!("{} {}", &session2.pin[..3], &session2.pin[3..])),
            Ok(())
        );
        assert_eq!(
            pm.verify_and_consume(&session2.pin),
            Err(PairVerifyError::NoActiveSession)
        );
    }

    #[test]
    fn pairing_manager_expires_session() {
        let pm = PairingManager::with_limits(Duration::from_millis(10), 5);
        let session = pm.start_session("aabbcc", 8888, "My PC");
        std::thread::sleep(Duration::from_millis(25));
        assert_eq!(
            pm.verify_and_consume(&session.pin),
            Err(PairVerifyError::Expired)
        );
    }
}
