import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState,
  type ReactNode,
} from "react";
import {
  isPermissionGranted,
  requestPermission,
} from "@tauri-apps/plugin-notification";
import {
  blockDevice as apiBlockDevice,
  getTrustSnapshot,
  onIncomingTransferCompleted,
  onIncomingTransferRequest,
  onIncomingTransferRequestDismissed,
  onTrustStoreUpdated,
  respondTransferRequest,
  unblockDevice as apiUnblockDevice,
  unpairDevice as apiUnpairDevice,
} from "../api/tauri";
import type {
  BlockedDevice,
  DeviceOs,
  DeviceType,
  IncomingTransferCompletedEvent,
  IncomingTransferRequest,
  TransferDecision,
  TrustedDevice,
  TrustSnapshot,
} from "../api/types";
import { logger } from "../utils/logger";

export interface TransferToastItem extends IncomingTransferCompletedEvent {
  id: string;
}

interface TrustContextValue {
  pairedDevices: TrustedDevice[];
  blockedDevices: BlockedDevice[];
  loading: boolean;
  isPaired: (fingerprint?: string | null) => boolean;
  isBlocked: (fingerprint?: string | null) => boolean;
  activeTransferRequest: IncomingTransferRequest | null;
  respondToTransferRequest: (
    requestId: string,
    decision: TransferDecision
  ) => Promise<void>;
  toasts: TransferToastItem[];
  dismissToast: (id: string) => void;
  unpair: (
    fingerprint: string,
    address?: string | null,
    port?: number | null
  ) => Promise<void>;
  block: (device: {
    fingerprint: string;
    name: string;
    deviceType: DeviceType;
    os: DeviceOs;
  }) => Promise<void>;
  unblock: (fingerprint: string) => Promise<void>;
  refresh: () => Promise<void>;
}

const TrustContext = createContext<TrustContextValue | null>(null);

function normalizeFp(fp?: string | null): string {
  return fp ? fp.trim().toUpperCase() : "";
}

export function TrustProvider({ children }: { children: ReactNode }) {
  const [snapshot, setSnapshot] = useState<TrustSnapshot>({
    paired: [],
    blocked: [],
  });
  const [loading, setLoading] = useState(true);
  const [requestQueue, setRequestQueue] = useState<IncomingTransferRequest[]>(
    []
  );
  const [toasts, setToasts] = useState<TransferToastItem[]>([]);

  const refresh = useCallback(async () => {
    try {
      const next = await getTrustSnapshot();
      setSnapshot(next);
    } catch (err) {
      logger.warn("trust", "Failed to load trust snapshot", err);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    refresh();

    // Request notification permission quietly (non-blocking if denied).
    isPermissionGranted()
      .then((granted) => {
        if (!granted) {
          return requestPermission().then(() => undefined);
        }
        return undefined;
      })
      .catch(() => {
        // Ignore platforms or environments that do not expose notification permission API.
      });

    const unlisteners: Array<() => void> = [];
    let disposed = false;

    const track = (promise: Promise<() => void>) => {
      promise
        .then((fn) => {
          if (disposed) {
            fn();
          } else {
            unlisteners.push(fn);
          }
        })
        .catch(() => {});
    };

    track(
      onTrustStoreUpdated((next) => {
        setSnapshot(next);
      })
    );

    track(
      onIncomingTransferRequest((req) => {
        setRequestQueue((prev) => {
          if (prev.some((item) => item.requestId === req.requestId)) {
            return prev;
          }
          return [...prev, req];
        });
      })
    );

    track(
      onIncomingTransferRequestDismissed((requestId) => {
        setRequestQueue((prev) =>
          prev.filter((item) => item.requestId !== requestId)
        );
      })
    );

    track(
      onIncomingTransferCompleted((event) => {
        const id = `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
        setToasts((prev) => [...prev, { ...event, id }]);
        window.setTimeout(() => {
          setToasts((prev) => prev.filter((item) => item.id !== id));
        }, 5500);
      })
    );

    return () => {
      disposed = true;
      unlisteners.forEach((fn) => fn());
    };
  }, [refresh]);

  const pairedSet = useMemo(
    () => new Set(snapshot.paired.map((d) => normalizeFp(d.fingerprint))),
    [snapshot.paired]
  );

  const blockedSet = useMemo(
    () => new Set(snapshot.blocked.map((d) => normalizeFp(d.fingerprint))),
    [snapshot.blocked]
  );

  const isPaired = useCallback(
    (fingerprint?: string | null) => {
      const fp = normalizeFp(fingerprint);
      return fp.length > 0 && pairedSet.has(fp);
    },
    [pairedSet]
  );

  const isBlocked = useCallback(
    (fingerprint?: string | null) => {
      const fp = normalizeFp(fingerprint);
      return fp.length > 0 && blockedSet.has(fp);
    },
    [blockedSet]
  );

  const respondToTransferRequest = useCallback(
    async (requestId: string, decision: TransferDecision) => {
      setRequestQueue((prev) =>
        prev.filter((item) => item.requestId !== requestId)
      );
      try {
        await respondTransferRequest(requestId, decision);
      } catch (err) {
        logger.warn("trust", "Failed to respond to transfer request", err);
      }
    },
    []
  );

  const dismissToast = useCallback((id: string) => {
    setToasts((prev) => prev.filter((item) => item.id !== id));
  }, []);

  const unpair = useCallback(
    async (
      fingerprint: string,
      address?: string | null,
      port?: number | null
    ) => {
      const next = await apiUnpairDevice(fingerprint, address, port);
      setSnapshot(next);
    },
    []
  );

  const block = useCallback(
    async (device: {
      fingerprint: string;
      name: string;
      deviceType: DeviceType;
      os: DeviceOs;
    }) => {
      const next = await apiBlockDevice(device);
      setSnapshot(next);
    },
    []
  );

  const unblock = useCallback(async (fingerprint: string) => {
    const next = await apiUnblockDevice(fingerprint);
    setSnapshot(next);
  }, []);

  const value = useMemo<TrustContextValue>(
    () => ({
      pairedDevices: snapshot.paired,
      blockedDevices: snapshot.blocked,
      loading,
      isPaired,
      isBlocked,
      activeTransferRequest: requestQueue[0] ?? null,
      respondToTransferRequest,
      toasts,
      dismissToast,
      unpair,
      block,
      unblock,
      refresh,
    }),
    [
      snapshot.paired,
      snapshot.blocked,
      loading,
      isPaired,
      isBlocked,
      requestQueue,
      respondToTransferRequest,
      toasts,
      dismissToast,
      unpair,
      block,
      unblock,
      refresh,
    ]
  );

  return (
    <TrustContext.Provider value={value}>{children}</TrustContext.Provider>
  );
}

export function useTrust(): TrustContextValue {
  const ctx = useContext(TrustContext);
  if (!ctx) {
    throw new Error("useTrust must be used within TrustProvider");
  }
  return ctx;
}
