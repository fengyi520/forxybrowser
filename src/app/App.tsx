import { useEffect } from "react";
import { TitleBar } from "../widgets/TitleBar/TitleBar";
import { Sidebar } from "../widgets/Sidebar/Sidebar";
import { FirstRunGate } from "../widgets/FirstRunGate/FirstRunGate";
import { ToastHost } from "../widgets/ToastHost/ToastHost";
import { ConfirmHost } from "../widgets/ConfirmHost/ConfirmHost";
import { HelperWatcher } from "../widgets/HelperWatcher";
import { AgentPage } from "../pages/agent";
import { BrowsersPage } from "../pages/browsers";
import { AccountsPage } from "../pages/accounts";
import { ScriptsPage } from "../pages/scripts";
import { ProxiesPage } from "../pages/proxies";
import { NetworkHooksPage } from "../pages/network-hooks";
import { ProxyPoolPage } from "../pages/proxy-pool";
import { SyncPage } from "../pages/sync";
import { FingerprintsPage } from "../pages/fingerprints";
import { FingerprintTemplatesPage } from "../pages/fingerprint-templates";
import { FingerprintCheckPage } from "../pages/fingerprint-check";
import { ExtensionsPage } from "../pages/extensions";
import { EnginesPage } from "../pages/engines";
import { BookmarksPage } from "../pages/bookmarks";
import { SchedulesPage } from "../pages/schedules";
import { TrashPage } from "../pages/trash";
import { ApiPage } from "../pages/api";
import { SettingsPage } from "../pages/settings";
import { useNav } from "../shared/model/navigation";
import { trackSection } from "../shared/lib/analytics";
import { initLang } from "../shared/i18n/store";

export function App() {
  const section = useNav((s) => s.section);

  useEffect(() => { void trackSection(section); }, [section]);
  useEffect(() => { void initLang(); }, []);

  return (
    <>
      <TitleBar />
      <HelperWatcher />
      <FirstRunGate>
        <div
          className="grid overflow-hidden bg-bg-weak-50 [grid-template-columns:240px_1fr] [@media(min-width:1700px)]:[grid-template-columns:280px_1fr]"
          style={{ height: "100vh", paddingTop: "var(--titlebar-h)" }}
        >
          <Sidebar />
          <main className="overflow-y-auto px-7 py-6">
            {section === "agent" && <AgentPage />}
            {section === "browsers" && <BrowsersPage />}
            {section === "accounts" && <AccountsPage />}
            {section === "scripts" && <ScriptsPage />}
            {section === "proxies" && <ProxiesPage />}
            {section === "proxy-pool" && <ProxyPoolPage />}
            {section === "network-hooks" && <NetworkHooksPage />}
            {section === "sync" && <SyncPage />}
            {section === "fingerprints" && <FingerprintsPage />}
            {section === "fingerprint-templates" && <FingerprintTemplatesPage />}
            {section === "fingerprint-check" && <FingerprintCheckPage />}
            {section === "engines" && <EnginesPage />}
            {section === "extensions" && <ExtensionsPage />}
            {section === "bookmarks" && <BookmarksPage />}
            {section === "schedules" && <SchedulesPage />}
            {section === "trash" && <TrashPage />}
            {section === "api" && <ApiPage />}
            {section === "settings" && <SettingsPage />}
          </main>
          <ToastHost />
          <ConfirmHost />
        </div>
      </FirstRunGate>
    </>
  );
}

