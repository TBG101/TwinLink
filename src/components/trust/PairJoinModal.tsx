import { useEffect, useState } from "react";
import { KeyRound, ScanLine, X } from "lucide-react";
import {
  cancel as cancelScan,
  Format,
  scan,
} from "@tauri-apps/plugin-barcode-scanner";
import { pairWithHost } from "../../api/tauri";
import type { TrustedDevice, TwinLinkHost } from "../../api/types";
import { logger } from "../../utils/logger";

export interface ParsedPairQr {
  fingerprint: string;
  pin: string;
  port: number;
  ip?: string | null;
  name?: string | null;
}

export function parsePairQrPayload(raw: string): ParsedPairQr | null {
  try {
    const url = new URL(raw.trim());
    if (url.protocol !== "twinlink:" || url.host !== "pair") {
      return null;
    }
    const fingerprint = url.searchParams.get("fp")?.trim().toUpperCase() ?? "";
    const pin = url.searchParams.get("pin")?.trim() ?? "";
    const portStr = url.searchParams.get("port")?.trim() ?? "";
    const port = Number(portStr);
    if (!fingerprint || !/^\d{6}$/.test(pin) || !Number.isInteger(port) || port <= 0) {
      return null;
    }
    return {
      fingerprint,
      pin,
      port,
      ip: url.searchParams.get("ip"),
      name: url.searchParams.get("name"),
    };
  } catch {
    return null;
  }
}

export async function scanAndPairQr(
  fallbackHost?: TwinLinkHost | null
): Promise<TrustedDevice | null> {
  try {
    const result = await scan({
      windowed: false,
      formats: [Format.QRCode],
    });
    const parsed = parsePairQrPayload(result.content);
    if (!parsed) {
      throw new Error("Invalid TwinLink pairing QR code.");
    }
    const address = parsed.ip || fallbackHost?.address;
    if (!address) {
      throw new Error(
        "QR code does not include an IP address. Open the device from the list and enter the PIN instead."
      );
    }
    return await pairWithHost({
      address,
      port: parsed.port,
      fingerprint: parsed.fingerprint,
      pin: parsed.pin,
      hostName: parsed.name ?? fallbackHost?.name ?? null,
      deviceType: fallbackHost?.deviceType ?? null,
      os: fallbackHost?.os ?? null,
    });
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    if (msg.toLowerCase().includes("cancel")) {
      return null;
    }
    logger.warn("trust", "QR scan pairing failed", err);
    throw err;
  } finally {
    cancelScan().catch(() => {});
  }
}

interface PairJoinModalProps {
  open: boolean;
  host: TwinLinkHost;
  canScanQr?: boolean;
  onPaired: (device: TrustedDevice) => void;
  onClose: () => void;
}

export function PairJoinModal({
  open,
  host,
  canScanQr = false,
  onPaired,
  onClose,
}: PairJoinModalProps) {
  const [pin, setPin] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (open) {
      setPin("");
      setError(null);
      setSubmitting(false);
    }
  }, [open]);

  if (!open) return null;

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const clean = pin.replace(/\D/g, "");
    if (clean.length !== 6) {
      setError("Enter all 6 digits from the other device.");
      return;
    }
    setSubmitting(true);
    setError(null);
    try {
      const trusted = await pairWithHost({
        address: host.address,
        port: host.transferPort ?? host.port,
        fingerprint: host.fingerprint,
        pin: clean,
        hostName: host.name,
        deviceType: host.deviceType,
        os: host.os,
      });
      onPaired(trusted);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSubmitting(false);
    }
  };

  const handleScan = async () => {
    setError(null);
    setSubmitting(true);
    try {
      const trusted = await scanAndPairQr(host);
      if (trusted) {
        onPaired(trusted);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-5 backdrop-blur-xs"
      role="dialog"
      aria-modal="true"
      aria-labelledby="pair-join-title"
    >
      <div className="w-full max-w-[350px] rounded-3xl border border-border bg-surface p-6 text-left shadow-2xl">
        <div className="mb-3 flex items-center justify-between">
          <div className="flex items-center gap-2.5">
            <div className="flex h-10 w-10 items-center justify-center rounded-xl bg-primary/14 text-primary">
              <KeyRound size={20} />
            </div>
            <div>
              <h3
                id="pair-join-title"
                className="m-0 text-base font-semibold text-text-primary"
              >
                Pair with {host.name}
              </h3>
              <p className="m-0 text-xs text-text-muted">
                Enter the 6-digit PIN shown on that device
              </p>
            </div>
          </div>
          <button
            type="button"
            aria-label="Close"
            className="inline-flex h-8 w-8 cursor-pointer items-center justify-center rounded-xl bg-surface-high text-text-secondary hover:bg-[#2b2b31] hover:text-text-primary"
            onClick={onClose}
          >
            <X size={16} />
          </button>
        </div>

        <form onSubmit={handleSubmit} className="mt-4 flex flex-col gap-3">
          <input
            type="text"
            inputMode="numeric"
            autoComplete="one-time-code"
            autoFocus
            maxLength={7}
            placeholder="000 000"
            value={pin}
            onChange={(e) => {
              const digits = e.target.value.replace(/\D/g, "").slice(0, 6);
              setPin(
                digits.length > 3
                  ? `${digits.slice(0, 3)} ${digits.slice(3)}`
                  : digits
              );
            }}
            className="w-full rounded-2xl border border-border bg-bg px-4 py-3 text-center font-mono text-2xl font-bold tracking-[0.2em] text-text-primary placeholder:text-text-faint focus:border-primary focus:outline-none"
          />

          {error && (
            <div className="rounded-xl border border-danger/30 bg-danger/12 px-3 py-2 text-xs text-danger">
              {error}
            </div>
          )}

          <button
            type="submit"
            disabled={submitting || pin.replace(/\D/g, "").length !== 6}
            className="inline-flex w-full cursor-pointer items-center justify-center rounded-2xl bg-primary px-4 py-3 text-sm font-semibold text-[#1c1b1f] transition active:scale-[0.98] disabled:cursor-not-allowed disabled:opacity-50"
          >
            {submitting ? "Pairing..." : "Pair device"}
          </button>
        </form>

        {canScanQr && (
          <button
            type="button"
            disabled={submitting}
            className="mt-2.5 inline-flex w-full cursor-pointer items-center justify-center gap-2 rounded-2xl bg-surface-high px-4 py-3 text-sm font-semibold text-text-primary transition hover:bg-[#2b2b31] active:scale-[0.98] disabled:opacity-50"
            onClick={() => void handleScan()}
          >
            <ScanLine size={16} />
            <span>Scan QR code</span>
          </button>
        )}
      </div>
    </div>
  );
}
