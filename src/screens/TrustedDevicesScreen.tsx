import { useState } from "react";
import {
  Ban,
  ChevronLeft,
  Monitor,
  ShieldCheck,
  Smartphone,
  Unlink,
} from "lucide-react";
import {
  formatShortFingerprint,
  type BlockedDevice,
  type DeviceOs,
  type DeviceType,
  type TrustedDevice,
} from "../api/types";
import { ConfirmDialog } from "../components/device/ConfirmDialog";
import { useTrust } from "../context/TrustContext";

interface TrustedDevicesScreenProps {
  onBack: () => void;
}

const ICON_BTN_BASE =
  "inline-flex h-[46px] w-[46px] shrink-0 cursor-pointer items-center justify-center rounded-[14px] transition duration-150 active:scale-[0.97]";

function formatOsLabel(deviceType: DeviceType, os: DeviceOs): string {
  if (deviceType === "android" || os === "android") return "Android";
  if (deviceType === "ios" || os === "ios") return "iOS";
  switch (os) {
    case "windows":
      return "Windows";
    case "linux":
      return "Linux";
    case "macos":
      return "macOS";
    default:
      return "Desktop";
  }
}

export function TrustedDevicesScreen({ onBack }: TrustedDevicesScreenProps) {
  const { pairedDevices, blockedDevices, loading, unpair, block, unblock } =
    useTrust();
  const [error, setError] = useState<string | null>(null);
  const [confirmUnpair, setConfirmUnpair] = useState<TrustedDevice | null>(
    null
  );
  const [confirmBlock, setConfirmBlock] = useState<TrustedDevice | null>(null);

  const handleUnpair = async (device: TrustedDevice) => {
    setConfirmUnpair(null);
    setError(null);
    try {
      await unpair(device.fingerprint);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleBlock = async (device: TrustedDevice) => {
    setConfirmBlock(null);
    setError(null);
    try {
      await block({
        fingerprint: device.fingerprint,
        name: device.name,
        deviceType: device.deviceType,
        os: device.os,
      });
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleUnblock = async (device: BlockedDevice) => {
    setError(null);
    try {
      await unblock(device.fingerprint);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  return (
    <div className="animate-screen-in absolute inset-0 z-10 flex flex-col overflow-x-hidden overflow-y-auto bg-bg pt-[env(safe-area-inset-top,0px)] pb-[env(safe-area-inset-bottom,0px)]">
      <div className="mx-auto flex w-full max-w-2xl flex-1 flex-col">
        <header className="flex items-center gap-3 px-4 pt-4 pb-3">
          <button
            type="button"
            className={`${ICON_BTN_BASE} bg-surface-high text-text-primary hover:bg-[#2b2b31]`}
            title="Back"
            aria-label="Back"
            onClick={onBack}
          >
            <ChevronLeft size={22} />
          </button>

          <div className="min-w-0 flex-1">
            <h1 className="m-0 text-[22px] leading-tight font-bold tracking-[-0.01em] text-text-primary">
              Paired & blocked devices
            </h1>
            <p className="mt-0.5 mb-0 text-xs text-text-muted">
              Manage devices allowed to control this device or send files
            </p>
          </div>
        </header>

        {error && (
          <div className="mx-4 mb-2 rounded-xl border border-danger/30 bg-danger/12 px-3.5 py-2.5 text-xs text-danger">
            {error}
          </div>
        )}

        <main className="flex flex-1 flex-col gap-6 px-4 pt-1 pb-8">
          {loading ? (
            <div className="flex flex-1 items-center justify-center text-sm text-text-muted">
              Loading devices...
            </div>
          ) : (
            <>
              <section>
                <div className="mb-2 flex items-center gap-2 px-1">
                  <ShieldCheck size={15} className="text-success" />
                  <h2 className="m-0 text-xs font-semibold tracking-wider text-text-muted uppercase">
                    Paired devices ({pairedDevices.length})
                  </h2>
                </div>

                {pairedDevices.length === 0 ? (
                  <div className="rounded-2xl border border-border bg-surface px-4 py-6 text-center text-xs text-text-muted">
                    No paired devices yet. Use the Pair button on the Devices
                    screen to connect with a PIN or QR code.
                  </div>
                ) : (
                  <div className="divide-y divide-border overflow-hidden rounded-2xl border border-border bg-surface">
                    {pairedDevices.map((device) => {
                      const isMobile =
                        device.deviceType === "android" ||
                        device.deviceType === "ios";
                      return (
                        <div
                          key={device.fingerprint}
                          className="flex items-center gap-3 px-4 py-3.5"
                        >
                          <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-surface-high text-text-primary">
                            {isMobile ? (
                              <Smartphone size={18} />
                            ) : (
                              <Monitor size={18} />
                            )}
                          </div>
                          <div className="min-w-0 flex-1">
                            <div className="truncate text-sm font-semibold text-text-primary">
                              {device.name}
                            </div>
                            <div className="mt-0.5 truncate text-xs text-text-muted">
                              {formatOsLabel(device.deviceType, device.os)} ·{" "}
                              <span className="font-mono text-text-faint">
                                {formatShortFingerprint(device.fingerprint)}
                              </span>
                            </div>
                          </div>
                          <div className="flex shrink-0 items-center gap-1.5">
                            <button
                              type="button"
                              className="inline-flex h-9 cursor-pointer items-center gap-1.5 rounded-xl bg-surface-high px-3 text-xs font-semibold text-text-primary transition hover:bg-[#2b2b31] active:scale-[0.95]"
                              onClick={() => setConfirmUnpair(device)}
                            >
                              <Unlink size={14} />
                              <span>Unpair</span>
                            </button>
                            <button
                              type="button"
                              title="Block device"
                              aria-label={`Block ${device.name}`}
                              className="inline-flex h-9 w-9 cursor-pointer items-center justify-center rounded-xl bg-danger/14 text-danger transition hover:bg-danger/22 active:scale-[0.95]"
                              onClick={() => setConfirmBlock(device)}
                            >
                              <Ban size={14} />
                            </button>
                          </div>
                        </div>
                      );
                    })}
                  </div>
                )}
              </section>

              <section>
                <div className="mb-2 flex items-center gap-2 px-1">
                  <Ban size={15} className="text-danger" />
                  <h2 className="m-0 text-xs font-semibold tracking-wider text-text-muted uppercase">
                    Blocked devices ({blockedDevices.length})
                  </h2>
                </div>

                {blockedDevices.length === 0 ? (
                  <div className="rounded-2xl border border-border bg-surface px-4 py-6 text-center text-xs text-text-muted">
                    No blocked devices.
                  </div>
                ) : (
                  <div className="divide-y divide-border overflow-hidden rounded-2xl border border-border bg-surface">
                    {blockedDevices.map((device) => {
                      const isMobile =
                        device.deviceType === "android" ||
                        device.deviceType === "ios";
                      return (
                        <div
                          key={device.fingerprint}
                          className="flex items-center gap-3 px-4 py-3.5"
                        >
                          <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-danger/12 text-danger">
                            {isMobile ? (
                              <Smartphone size={18} />
                            ) : (
                              <Monitor size={18} />
                            )}
                          </div>
                          <div className="min-w-0 flex-1">
                            <div className="truncate text-sm font-semibold text-text-primary">
                              {device.name}
                            </div>
                            <div className="mt-0.5 truncate text-xs text-text-muted">
                              {formatOsLabel(device.deviceType, device.os)} ·{" "}
                              <span className="font-mono text-text-faint">
                                {formatShortFingerprint(device.fingerprint)}
                              </span>
                            </div>
                          </div>
                          <button
                            type="button"
                            className="inline-flex h-9 shrink-0 cursor-pointer items-center gap-1.5 rounded-xl bg-surface-high px-3 text-xs font-semibold text-text-primary transition hover:bg-[#2b2b31] active:scale-[0.95]"
                            onClick={() => void handleUnblock(device)}
                          >
                            <span>Unblock</span>
                          </button>
                        </div>
                      );
                    })}
                  </div>
                )}
              </section>
            </>
          )}
        </main>

        <ConfirmDialog
          open={confirmUnpair !== null}
          icon={<Unlink size={24} />}
          title={`Unpair ${confirmUnpair?.name ?? "device"}?`}
          description="It will no longer be able to control this device or send files without approval."
          confirmLabel="Unpair"
          tone="warning"
          onCancel={() => setConfirmUnpair(null)}
          onConfirm={() => {
            if (confirmUnpair) void handleUnpair(confirmUnpair);
          }}
        />

        <ConfirmDialog
          open={confirmBlock !== null}
          icon={<Ban size={24} />}
          title={`Block ${confirmBlock?.name ?? "device"}?`}
          description="All remote control connections and file transfers from this device will be rejected immediately."
          confirmLabel="Block"
          tone="danger"
          onCancel={() => setConfirmBlock(null)}
          onConfirm={() => {
            if (confirmBlock) void handleBlock(confirmBlock);
          }}
        />
      </div>
    </div>
  );
}
