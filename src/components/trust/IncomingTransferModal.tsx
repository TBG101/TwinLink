import { Ban, Check, FileUp, X } from "lucide-react";
import {
  formatShortFingerprint,
  type IncomingTransferRequest,
  type TransferDecision,
} from "../../api/types";
import { formatBytes } from "../../utils/format";

interface IncomingTransferModalProps {
  request: IncomingTransferRequest | null;
  onDecision: (requestId: string, decision: TransferDecision) => void;
}

export function IncomingTransferModal({
  request,
  onDecision,
}: IncomingTransferModalProps) {
  if (!request) return null;

  const previewFiles = request.files.slice(0, 5);
  const remainingCount = Math.max(0, request.files.length - previewFiles.length);

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-5 backdrop-blur-xs"
      role="dialog"
      aria-modal="true"
      aria-labelledby="incoming-transfer-title"
    >
      <div className="w-full max-w-[380px] rounded-3xl border border-border bg-surface p-6 text-left shadow-2xl">
        <div className="flex items-center gap-3.5">
          <div className="flex h-12 w-12 shrink-0 items-center justify-center rounded-2xl bg-primary/14 text-primary">
            <FileUp size={24} />
          </div>
          <div className="min-w-0 flex-1">
            <h3
              id="incoming-transfer-title"
              className="m-0 text-lg leading-tight font-semibold text-text-primary"
            >
              Incoming file{request.fileCount === 1 ? "" : "s"}
            </h3>
            <p className="mt-0.5 mb-0 truncate text-xs text-text-muted">
              From{" "}
              <span className="font-medium text-text-secondary">
                {request.senderName}
              </span>
              {" · "}
              <span className="font-mono">
                {formatShortFingerprint(request.senderFingerprint)}
              </span>
            </p>
          </div>
        </div>

        <div className="mt-4 rounded-2xl border border-border bg-bg/60 p-3">
          <div className="mb-2 flex items-center justify-between text-xs text-text-muted">
            <span>
              {request.fileCount} file{request.fileCount === 1 ? "" : "s"}
            </span>
            <span className="font-medium text-text-secondary">
              {formatBytes(request.totalBytes)}
            </span>
          </div>
          <ul className="m-0 flex list-none flex-col gap-1.5 p-0">
            {previewFiles.map((file, idx) => (
              <li
                key={`${file.fileName}-${idx}`}
                className="flex items-center justify-between gap-2 text-xs"
              >
                <span className="truncate font-medium text-text-primary">
                  {file.fileName}
                </span>
                <span className="shrink-0 text-text-faint">
                  {formatBytes(file.size)}
                </span>
              </li>
            ))}
            {remainingCount > 0 && (
              <li className="text-xs text-text-muted">
                + {remainingCount} more file{remainingCount === 1 ? "" : "s"}
              </li>
            )}
          </ul>
        </div>

        <p className="mt-3 mb-0 text-xs text-text-muted">
          This device is not paired. Accept only if you expect these files.
        </p>

        <div className="mt-5 flex flex-col gap-2">
          <button
            type="button"
            className="inline-flex w-full cursor-pointer items-center justify-center gap-2 rounded-2xl bg-primary px-4 py-3 text-sm font-semibold text-[#1c1b1f] transition active:scale-[0.98]"
            onClick={() => onDecision(request.requestId, "accept")}
          >
            <Check size={16} />
            <span>Accept</span>
          </button>

          <div className="grid grid-cols-2 gap-2">
            <button
              type="button"
              className="inline-flex cursor-pointer items-center justify-center gap-1.5 rounded-2xl bg-surface-high px-3 py-2.5 text-sm font-semibold text-text-primary transition hover:bg-[#2b2b31] active:scale-[0.98]"
              onClick={() => onDecision(request.requestId, "decline")}
            >
              <X size={16} />
              <span>Decline</span>
            </button>
            <button
              type="button"
              className="inline-flex cursor-pointer items-center justify-center gap-1.5 rounded-2xl bg-danger/14 px-3 py-2.5 text-sm font-semibold text-danger transition hover:bg-danger/22 active:scale-[0.98]"
              onClick={() => onDecision(request.requestId, "block")}
            >
              <Ban size={15} />
              <span>Block</span>
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
