import { useEffect } from "react";
import { TitleBar } from "../widgets/TitleBar/TitleBar";
import { Sidebar } from "../widgets/Sidebar/Sidebar";
import { FirstRunGate } from "../widgets/FirstRunGate/FirstRunGate";
import { ToastHost } from "../widgets/ToastHost/ToastHost";
import { ConfirmHost } from "../widgets/ConfirmHost/ConfirmHost";
import { HelperWatcher } from "../widgets/HelperWatcher";
import { BrowsersPage } from "../pages/browsers";
import { ProxiesPage } from "../pages/proxies";
import { SyncPage } from "../pages/sync";
import { FingerprintsPage } from "../pages/fingerprints";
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
            {section === "browsers" && <BrowsersPage />}
            {section === "proxies" && <ProxiesPage />}
            {section === "sync" && <SyncPage />}
            {section === "fingerprints" && <FingerprintsPage />}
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

