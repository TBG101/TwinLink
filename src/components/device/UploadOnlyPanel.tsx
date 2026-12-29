import { KeyRound, ShieldCheck, Upload } from "lucide-react";

interface UploadOnlyPanelProps {
  hostName: string;
  canSendFiles: boolean;
  isPaired?: boolean;
  onSendFiles: () => void;
  onPair?: () => void;
}

export function UploadOnlyPanel({
  hostName,
  canSendFiles,
  isPaired = false,
  onSendFiles,
  onPair,
}: UploadOnlyPanelProps) {
  return (
    <div className="flex min-h-0 flex-1 items-center justify-center px-2">
      <div className="w-full max-w-[360px] rounded-3xl border border-border bg-surface p-6 text-center">
        <div className="mx-auto mb-4 flex h-14 w-14 items-center justify-center rounded-2xl bg-primary-container text-on-primary-container">
          <Upload size={26} />
        </div>

        <h2 className="m-0 text-lg font-semibold text-text-primary">
          Send files to {hostName}
        </h2>

        <p className="mt-2 mb-0 text-sm text-text-secondary">
          {canSendFiles
            ? isPaired
              ? "Paired — files are auto-accepted on this device."
              : "Choose files to send. The receiver will be prompted to accept."
            : "File transfer is unavailable on this device."}
        </p>

        {isPaired && (
          <div className="mt-3 inline-flex items-center gap-1.5 rounded-full bg-success/14 px-3 py-1 text-xs font-semibold text-success">
            <ShieldCheck size={13} />
            <span>Paired</span>
          </div>
        )}

        <button
          type="button"
          disabled={!canSendFiles}
          onClick={onSendFiles}
          className="mt-5 inline-flex w-full cursor-pointer items-center justify-center gap-2 rounded-2xl bg-primary px-5 py-3.5 text-sm font-semibold text-[#1c1b1f] transition duration-150 active:scale-[0.98] disabled:cursor-not-allowed disabled:opacity-45"
        >
          <Upload size={18} />
          <span>Send files</span>
        </button>

        {!isPaired && onPair && (
          <button
            type="button"
            onClick={onPair}
            className="mt-2.5 inline-flex w-full cursor-pointer items-center justify-center gap-2 rounded-2xl bg-surface-high px-5 py-3 text-sm font-semibold text-text-primary transition duration-150 hover:bg-[#2b2b31] active:scale-[0.98]"
          >
            <KeyRound size={16} />
            <span>Pair for auto-accept</span>
          </button>
        )}
      </div>
    </div>
  );
}
