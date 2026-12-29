import { useEffect, useState } from "react";
import { CheckCircle2, RefreshCw, ScanLine, X } from "lucide-react";
import QRCode from "qrcode";
import {
  cancelPairSession,
  onPairSessionCompleted,
  startPairSession,
} from "../../api/tauri";
import type { PairSessionInfo, TrustedDevice } from "../../api/types";
import { logger } from "../../utils/logger";

interface PairHostModalProps {
  open: boolean;
  canScanQr?: boolean;
  onScanQr?: () => void;
  onClose: () => void;
}

export function PairHostModal({
  open,
  canScanQr = false,
  onScanQr,
  onClose,
}: PairHostModalProps) {
  const [session, setSession] = useState<PairSessionInfo | null>(null);
  const [qrDataUrl, setQrDataUrl] = useState<string | null>(null);
  const [secondsLeft, setSecondsLeft] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [pairedDevice, setPairedDevice] = useState<TrustedDevice | null>(null);
  const [loading, setLoading] = useState(false);

  const initSession = async () => {
    setLoading(true);
    setError(null);
    setPairedDevice(null);
    setQrDataUrl(null);
    try {
      const next = await startPairSession();
      setSession(next);
      setSecondsLeft(
        Math.max(0, Math.ceil((next.expiresAtMs - Date.now()) / 1000))
      );
      const url = await QRCode.toDataURL(next.qrPayload, {
        width: 220,
        margin: 2,
        color: {
          dark: "#0f0f12",
          light: "#ffffff",
        },
      });
      setQrDataUrl(url);
    } catch (err) {
      logger.error("trust", "Failed to start pairing session", err);
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    if (!open) return;

    void initSession();

    let unlisten: (() => void) | undefined;
    onPairSessionCompleted((device) => {
      setPairedDevice(device);
      window.setTimeout(() => {
        onClose();
      }, 1500);
    })
      .then((fn) => {
        unlisten = fn;
      })
      .catch(() => {});

    return () => {
      unlisten?.();
      cancelPairSession().catch(() => {});
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  useEffect(() => {
    if (!open || !session || pairedDevice) return;
    const timer = window.setInterval(() => {
      const remaining = Math.max(
        0,
        Math.ceil((session.expiresAtMs - Date.now()) / 1000)
      );
      setSecondsLeft(remaining);
    }, 500);
    return () => window.clearInterval(timer);
  }, [open, session, pairedDevice]);

  if (!open) return null;

  const formattedPin = session
    ? `${session.pin.slice(0, 3)} ${session.pin.slice(3)}`
    : "--- ---";
  const expired = Boolean(session) && secondsLeft === 0 && !pairedDevice;
  const mins = Math.floor(secondsLeft / 60);
  const secs = String(secondsLeft % 60).padStart(2, "0");

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-5 backdrop-blur-xs"
      role="dialog"
      aria-modal="true"
      aria-labelledby="pair-host-title"
    >
      <div className="w-full max-w-[360px] rounded-3xl border border-border bg-surface p-6 text-center shadow-2xl">
        <div className="mb-4 flex items-center justify-between">
          <h3
            id="pair-host-title"
            className="m-0 text-lg font-semibold text-text-primary"
          >
            Pair a device
          </h3>
          <button
            type="button"
            aria-label="Close"
            className="inline-flex h-9 w-9 cursor-pointer items-center justify-center rounded-xl bg-surface-high text-text-secondary transition hover:bg-[#2b2b31] hover:text-text-primary"
            onClick={onClose}
          >
            <X size={18} />
          </button>
        </div>

        {pairedDevice ? (
          <div className="py-6">
            <div className="mx-auto mb-3 flex h-14 w-14 items-center justify-center rounded-2xl bg-success/14 text-success">
              <CheckCircle2 size={30} />
            </div>
            <div className="text-base font-semibold text-text-primary">
              Paired with {pairedDevice.name}
            </div>
            <p className="mt-1 mb-0 text-xs text-text-muted">
              This device is now trusted for remote control and auto-accepted
              transfers.
            </p>
          </div>
        ) : error ? (
          <div className="py-4">
            <div className="rounded-xl border border-danger/30 bg-danger/12 px-3 py-2.5 text-xs text-danger">
              {error}
            </div>
            <button
              type="button"
              className="mt-4 inline-flex cursor-pointer items-center justify-center gap-2 rounded-2xl bg-primary px-4 py-2.5 text-sm font-semibold text-[#1c1b1f]"
              onClick={() => void initSession()}
            >
              <RefreshCw size={15} />
              <span>Retry</span>
            </button>
          </div>
        ) : (
          <>
            <p className="m-0 text-xs text-text-secondary">
              Scan this QR code on your phone or enter the 6-digit PIN on the
              other device.
            </p>

            <div className="mx-auto mt-4 flex h-[220px] w-[220px] items-center justify-center overflow-hidden rounded-2xl bg-white p-2">
              {loading || !qrDataUrl ? (
                <div className="h-7 w-7 animate-spin rounded-full border-2 border-[#1c1b1f] border-r-transparent" />
              ) : (
                <img
                  src={qrDataUrl}
                  alt="Pairing QR code"
                  className={`h-full w-full ${expired ? "opacity-25" : ""}`}
                />
              )}
            </div>

            <div className="mt-4 rounded-2xl border border-border bg-bg/70 px-4 py-3">
              <div className="text-[11px] font-medium tracking-wider text-text-muted uppercase">
                Pairing PIN
              </div>
              <div
                className={`mt-1 font-mono text-3xl font-bold tracking-[0.18em] ${
                  expired ? "text-text-faint line-through" : "text-text-primary"
                }`}
              >
                {formattedPin}
              </div>
            </div>

            <div className="mt-3 flex items-center justify-center gap-2 text-xs text-text-muted">
              {expired ? (
                <button
                  type="button"
                  className="inline-flex cursor-pointer items-center gap-1.5 rounded-xl bg-primary px-3.5 py-2 text-xs font-semibold text-[#1c1b1f]"
                  onClick={() => void initSession()}
                >
                  <RefreshCw size={13} />
                  <span>Generate new code</span>
                </button>
              ) : (
                <span>
                  Expires in{" "}
                  <span className="font-mono font-medium text-text-secondary">
                    {mins}:{secs}
                  </span>
                </span>
              )}
            </div>

            {canScanQr && onScanQr && (
              <button
                type="button"
                className="mt-4 inline-flex w-full cursor-pointer items-center justify-center gap-2 rounded-2xl bg-surface-high px-4 py-3 text-sm font-semibold text-text-primary transition hover:bg-[#2b2b31] active:scale-[0.98]"
                onClick={onScanQr}
              >
                <ScanLine size={16} />
                <span>Scan QR code instead</span>
              </button>
            )}
          </>
        )}
      </div>
    </div>
  );
}
