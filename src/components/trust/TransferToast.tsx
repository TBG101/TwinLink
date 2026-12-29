import { CheckCircle2, History, X } from "lucide-react";
import type { TransferToastItem } from "../../context/TrustContext";
import { formatBytes } from "../../utils/format";

interface TransferToastProps {
  toasts: TransferToastItem[];
  onDismiss: (id: string) => void;
  onOpenHistory: () => void;
}

export function TransferToast({
  toasts,
  onDismiss,
  onOpenHistory,
}: TransferToastProps) {
  if (toasts.length === 0) return null;

  return (
    <div className="pointer-events-none fixed right-4 bottom-4 left-4 z-50 flex flex-col items-center gap-2 sm:left-auto sm:w-[340px]">
      {toasts.map((toast) => {
        const subtitle =
          toast.fileCount === 1
            ? `Received "${toast.firstFileName}" (${formatBytes(toast.totalBytes)}) from ${toast.senderName}`
            : `Received ${toast.fileCount} files (${formatBytes(toast.totalBytes)}) from ${toast.senderName}`;

        return (
          <div
            key={toast.id}
            role="status"
            className="animate-item-in pointer-events-auto flex w-full items-start gap-3 rounded-2xl border border-success/30 bg-surface p-3.5 shadow-xl"
          >
            <div className="mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-xl bg-success/14 text-success">
              <CheckCircle2 size={18} />
            </div>
            <div className="min-w-0 flex-1">
              <div className="text-sm font-semibold text-text-primary">
                {toast.fileCount === 1 ? "File received" : "Files received"}
              </div>
              <div className="mt-0.5 text-xs leading-snug text-text-secondary">
                {subtitle}
              </div>
              <button
                type="button"
                className="mt-2 inline-flex cursor-pointer items-center gap-1 rounded-lg bg-surface-high px-2.5 py-1 text-xs font-semibold text-text-primary transition hover:bg-[#2b2b31]"
                onClick={() => {
                  onDismiss(toast.id);
                  onOpenHistory();
                }}
              >
                <History size={12} />
                <span>View history</span>
              </button>
            </div>
            <button
              type="button"
              aria-label="Dismiss notification"
              className="inline-flex h-7 w-7 shrink-0 cursor-pointer items-center justify-center rounded-lg text-text-muted transition hover:bg-surface-high hover:text-text-primary"
              onClick={() => onDismiss(toast.id)}
            >
              <X size={15} />
            </button>
          </div>
        );
      })}
    </div>
  );
}
