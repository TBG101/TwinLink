import { useState } from "react";
import type { TwinLinkHost } from "./api/types";
import { IncomingTransferModal } from "./components/trust/IncomingTransferModal";
import { TransferToast } from "./components/trust/TransferToast";
import { SettingsProvider } from "./context/SettingsContext";
import { TrustProvider, useTrust } from "./context/TrustContext";
import { UpdateProvider } from "./context/UpdateContext";
import { DeviceScreen } from "./screens/DeviceScreen";
import { DownloadHistoryScreen } from "./screens/DownloadHistoryScreen";
import { HomeScreen } from "./screens/HomeScreen";
import { LogsScreen } from "./screens/LogsScreen";
import { SettingsScreen } from "./screens/SettingsScreen";
import { TrustedDevicesScreen } from "./screens/TrustedDevicesScreen";

type OverlayScreen = "history" | "settings" | "logs" | "trustedDevices" | null;

function AppShell() {
  const { activeTransferRequest, respondToTransferRequest, toasts, dismissToast } =
    useTrust();
  const [selectedHost, setSelectedHost] = useState<TwinLinkHost | null>(null);
  const [activeOverlay, setActiveOverlay] = useState<OverlayScreen>(null);

  return (
    <div className="relative h-full w-full bg-bg">
      <HomeScreen
        isVisible={!selectedHost && activeOverlay === null}
        onSelectHost={(host) => {
          setActiveOverlay(null);
          setSelectedHost(host);
        }}
        onOpenHistory={() => setActiveOverlay("history")}
        onOpenSettings={() => setActiveOverlay("settings")}
      />
      {activeOverlay === "history" && !selectedHost && (
        <DownloadHistoryScreen onBack={() => setActiveOverlay(null)} />
      )}
      {activeOverlay === "settings" && !selectedHost && (
        <SettingsScreen
          onBack={() => setActiveOverlay(null)}
          onOpenLogs={() => setActiveOverlay("logs")}
          onOpenTrustedDevices={() => setActiveOverlay("trustedDevices")}
        />
      )}
      {activeOverlay === "logs" && !selectedHost && (
        <LogsScreen onBack={() => setActiveOverlay("settings")} />
      )}
      {activeOverlay === "trustedDevices" && !selectedHost && (
        <TrustedDevicesScreen onBack={() => setActiveOverlay("settings")} />
      )}
      {selectedHost && (
        <DeviceScreen
          key={`${selectedHost.name}-${selectedHost.address}`}
          host={selectedHost}
          onBack={() => setSelectedHost(null)}
        />
      )}

      <IncomingTransferModal
        request={activeTransferRequest}
        onDecision={(requestId, decision) => {
          void respondToTransferRequest(requestId, decision);
        }}
      />

      <TransferToast
        toasts={toasts}
        onDismiss={dismissToast}
        onOpenHistory={() => {
          setSelectedHost(null);
          setActiveOverlay("history");
        }}
      />
    </div>
  );
}

export function App() {
  return (
    <SettingsProvider>
      <TrustProvider>
        <UpdateProvider>
          <AppShell />
        </UpdateProvider>
      </TrustProvider>
    </SettingsProvider>
  );
}
