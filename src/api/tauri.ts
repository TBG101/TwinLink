import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import type {
  AppSettings,
  ClickAction,
  DownloadHistoryEntry,
  KeyModifier,
  LogSnapshot,
  MediaAction,
  MouseButton,
  TwinLinkHost,
  RemoteKey,
  RuntimeInfo,
  TransferProgress,
  UpdateCheckResult,
  UpdateProgressEvent,
  InstallUpdateOutcome,
  VolumeAction,
  BlockedDevice,
  DeviceOs,
  DeviceType,
  IncomingTransferCompletedEvent,
  IncomingTransferRequest,
  PairSessionInfo,
  TransferDecision,
  TrustSnapshot,
  TrustedDevice,
} from "./types";

export function getDeviceFingerprint(): Promise<string> {
  return invoke("get_device_fingerprint");
}

export function startDiscovery(): Promise<void> {
  return invoke("start_discovery");
}

export function stopDiscovery(): Promise<void> {
  return invoke("stop_discovery");
}

export function getHosts(): Promise<TwinLinkHost[]> {
  return invoke("get_hosts");
}

export function onHostsUpdated(
  handler: (hosts: TwinLinkHost[]) => void
): Promise<UnlistenFn> {
  return listen<TwinLinkHost[]>("hosts-updated", (event) => {
    handler(event.payload);
  });
}

export function connectHost(
  address: string,
  port: number,
  fingerprint?: string | null
): Promise<void> {
  return invoke("connect_host", {
    address,
    port,
    fingerprint: fingerprint ?? null,
  });
}

export function disconnectHost(): Promise<void> {
  return invoke("disconnect_host");
}

export function sendMouseMove(dx: number, dy: number): Promise<void> {
  return invoke("send_mouse_move", { dx, dy });
}

export function sendMouseClick(
  button: MouseButton,
  action: ClickAction
): Promise<void> {
  return invoke("send_mouse_click", { button, action });
}

export function sendMouseScroll(amount: number, axis: number): Promise<void> {
  return invoke("send_mouse_scroll", { amount, axis });
}

export function sendMouseZoom(delta: number): Promise<void> {
  return invoke("send_mouse_zoom", { delta });
}

export function sendVolume(action: VolumeAction): Promise<void> {
  return invoke("send_volume", { action });
}

export function sendMedia(action: MediaAction): Promise<void> {
  return invoke("send_media", { action });
}

export function sendKeyText(text: string): Promise<void> {
  return invoke("send_key_text", { text });
}

export function sendKeyEvent(
  key: RemoteKey,
  options?: {
    action?: ClickAction;
    modifiers?: KeyModifier[];
    char?: string;
  }
): Promise<void> {
  return invoke("send_key_event", {
    key,
    action: options?.action ?? 0x00,
    modifiers: options?.modifiers ?? [],
    char: options?.char ?? null,
  });
}

export function sendShutdown(): Promise<void> {
  return invoke("send_shutdown");
}

export function sendReboot(): Promise<void> {
  return invoke("send_reboot");
}

export async function pickFiles(): Promise<string[]> {
  const selected = await open({ multiple: true, directory: false });
  if (!selected) return [];
  return Array.isArray(selected) ? selected : [selected];
}

export function sendFiles(host: TwinLinkHost, paths: string[]): Promise<void> {
  return invoke("send_files", { host, paths });
}

export function cancelTransfer(): Promise<void> {
  return invoke("cancel_transfer");
}

export function onTransferProgress(
  handler: (progress: TransferProgress) => void
): Promise<UnlistenFn> {
  return listen<TransferProgress>("transfer-progress", (event) => {
    handler(event.payload);
  });
}

export function getDownloadHistory(): Promise<DownloadHistoryEntry[]> {
  return invoke("get_download_history");
}

export function deleteDownloadHistoryEntry(
  id: string
): Promise<DownloadHistoryEntry[]> {
  return invoke("delete_download_history_entry", { id });
}

export function clearDownloadHistory(): Promise<DownloadHistoryEntry[]> {
  return invoke("clear_download_history");
}

export function openDownloadLocation(path: string): Promise<void> {
  return invoke("open_download_location", { path });
}

export function onDownloadHistoryUpdated(
  handler: (entries: DownloadHistoryEntry[]) => void
): Promise<UnlistenFn> {
  return listen<DownloadHistoryEntry[]>("download-history-updated", (event) => {
    handler(event.payload);
  });
}

export function getSettings(): Promise<AppSettings> {
  return invoke("get_settings");
}

export function updateSettings(settings: AppSettings): Promise<AppSettings> {
  return invoke("update_settings", { settings });
}

export function resetSettings(): Promise<AppSettings> {
  return invoke("reset_settings");
}

export function getRuntimeInfo(): Promise<RuntimeInfo> {
  return invoke("get_runtime_info");
}

export function onSettingsUpdated(
  handler: (settings: AppSettings) => void
): Promise<UnlistenFn> {
  return listen<AppSettings>("settings-updated", (event) => {
    handler(event.payload);
  });
}

export async function pickDirectory(): Promise<string | null> {
  const selected = await open({ multiple: false, directory: true });
  if (!selected) return null;
  return Array.isArray(selected) ? selected[0] ?? null : selected;
}

export function getRecentLogs(maxLines?: number): Promise<LogSnapshot> {
  return invoke("get_recent_logs", { maxLines: maxLines ?? null });
}

export function clearLogs(): Promise<void> {
  return invoke("clear_logs");
}

export function openLogFolder(): Promise<void> {
  return invoke("open_log_folder");
}

export function checkForUpdate(): Promise<UpdateCheckResult> {
  return invoke("check_for_update");
}

export function installUpdate(): Promise<InstallUpdateOutcome> {
  return invoke("install_update");
}

export function onUpdateProgress(
  handler: (event: UpdateProgressEvent) => void
): Promise<UnlistenFn> {
  return listen<UpdateProgressEvent>("update-progress", (event) => {
    handler(event.payload);
  });
}

export function getTrustSnapshot(): Promise<TrustSnapshot> {
  return invoke("get_trust_snapshot");
}

export function startPairSession(): Promise<PairSessionInfo> {
  return invoke("start_pair_session");
}

export function cancelPairSession(): Promise<void> {
  return invoke("cancel_pair_session");
}

export function pairWithHost(params: {
  address: string;
  port: number;
  fingerprint?: string | null;
  pin: string;
  hostName?: string | null;
  deviceType?: DeviceType | null;
  os?: DeviceOs | null;
}): Promise<TrustedDevice> {
  return invoke("pair_with_host", {
    address: params.address,
    port: params.port,
    fingerprint: params.fingerprint ?? null,
    pin: params.pin,
    hostName: params.hostName ?? null,
    deviceType: params.deviceType ?? null,
    os: params.os ?? null,
  });
}

export function unpairDevice(
  fingerprint: string,
  address?: string | null,
  port?: number | null
): Promise<TrustSnapshot> {
  return invoke("unpair_device", {
    fingerprint,
    address: address ?? null,
    port: port ?? null,
  });
}

export function blockDevice(device: {
  fingerprint: string;
  name: string;
  deviceType: DeviceType;
  os: DeviceOs;
}): Promise<TrustSnapshot> {
  return invoke("block_device", device);
}

export function unblockDevice(fingerprint: string): Promise<TrustSnapshot> {
  return invoke("unblock_device", { fingerprint });
}

export function respondTransferRequest(
  requestId: string,
  decision: TransferDecision
): Promise<void> {
  return invoke("respond_transfer_request", { requestId, decision });
}

export function onTrustStoreUpdated(
  handler: (snapshot: TrustSnapshot) => void
): Promise<UnlistenFn> {
  return listen<TrustSnapshot>("trust-store-updated", (event) => {
    handler(event.payload);
  });
}

export function onPairSessionCompleted(
  handler: (device: TrustedDevice) => void
): Promise<UnlistenFn> {
  return listen<TrustedDevice>("pair-session-completed", (event) => {
    handler(event.payload);
  });
}

export function onIncomingTransferRequest(
  handler: (req: IncomingTransferRequest) => void
): Promise<UnlistenFn> {
  return listen<IncomingTransferRequest>("incoming-transfer-request", (event) => {
    handler(event.payload);
  });
}

export function onIncomingTransferRequestDismissed(
  handler: (requestId: string) => void
): Promise<UnlistenFn> {
  return listen<string>("incoming-transfer-request-dismissed", (event) => {
    handler(event.payload);
  });
}

export function onIncomingTransferCompleted(
  handler: (event: IncomingTransferCompletedEvent) => void
): Promise<UnlistenFn> {
  return listen<IncomingTransferCompletedEvent>(
    "incoming-transfer-completed",
    (event) => {
      handler(event.payload);
    }
  );
}

export type { BlockedDevice };
