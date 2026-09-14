import { useEffect } from "react";
import { TitleBar } from "../widgets/TitleBar/TitleBar";
import { Sidebar } from "../widgets/Sidebar/Sidebar";
import { FirstRunGate } from "../widgets/FirstRunGate/FirstRunGate";
import { ToastHost } from "../widgets/ToastHost/ToastHost";
import { ConfirmHost } from "../widgets/ConfirmHost/ConfirmHost";
import { HelperWatcher } from "../widgets/HelperWatcher";
import { AgentPage } from "../pages/agent";
import { useAgent } from "../entities/agent";
import { useConfirmStore } from "../shared/model/confirm";
import { useT } from "../shared/i18n";
import { BrowsersPage } from "../pages/browsers";
import { AccountsPage } from "../pages/accounts";
import { ScriptsPage } from "../pages/scripts";
import { ProxiesPage } from "../pages/proxies";
import { NetworkHooksPage } from "../pages/network-hooks";
import { PacketsPage } from "../pages/packets";
import { ReplaysPage } from "../pages/replays";
import { UiReplaysPage } from "../pages/ui-replays";
import { SmsPage } from "../pages/sms";
import { ProxyPoolPage } from "../pages/proxy-pool";
import { SyncPage } from "../pages/sync";
import { FingerprintsPage } from "../pages/fingerprints";
import { FingerprintTemplatesPage } from "../pages/fingerprint-templates";
import { ProjectsPage } from "../pages/projects";
import { FingerprintCheckPage } from "../pages/fingerprint-check";
import { ExtensionsPage } from "../pages/extensions";
import { EnginesPage } from "../pages/engines";
import { BookmarksPage } from "../pages/bookmarks";
import { SchedulesPage } from "../pages/schedules";
import { ReportsPage } from "../pages/reports";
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
            {section === "packets" && <PacketsPage />}
            {section === "replays" && <ReplaysPage />}
            {section === "ui-replays" && <UiReplaysPage />}
{section === "sms" && <SmsPage />}
            {section === "sync" && <SyncPage />}
            {section === "fingerprints" && <FingerprintsPage />}
            {section === "fingerprint-templates" && <FingerprintTemplatesPage />}
            {section === "projects" && <ProjectsPage />}
            {section === "fingerprint-check" && <FingerprintCheckPage />}
            {section === "engines" && <EnginesPage />}
            {section === "extensions" && <ExtensionsPage />}
            {section === "bookmarks" && <BookmarksPage />}
            {section === "schedules" && <SchedulesPage />}
            {section === "reports" && <ReportsPage />}
            {section === "trash" && <TrashPage />}
            {section === "api" && <ApiPage />}
            {section === "settings" && <SettingsPage />}
          </main>
          <ToastHost />
          <ConfirmHost />
          {section !== "agent" && <AgentConfirmBridge />}
        </div>
      </FirstRunGate>
    </>
  );
}

/** Agent destructive-action confirmation is a page-local modal on the Agent
 *  page, but a turn can keep streaming after the user navigates elsewhere
 *  (the backend tool loop keeps running). If the model then parks a
 *  batch_stop / stop_all / confirm-before-action tool, the `agent-confirm`
 *  event would set `pendingConfirm` with no visible dialog. This bridge routes
 *  it to the global ConfirmHost so the user can approve/cancel from any page
 *  before the server-side 10-minute TTL expires. */
function AgentConfirmBridge() {
  const t = useT();
  const pendingConfirm = useAgent((s) => s.pendingConfirm);
  useEffect(() => {
    if (!pendingConfirm) return;
    let cancelled = false;
    const askWhenFree = () => {
      if (cancelled) return;
      const store = useConfirmStore.getState();
      // Never clobber an unrelated confirm that is already being shown
      // (e.g. a profile delete): queue until the current modal clears.
      if (store.req) {
        setTimeout(askWhenFree, 150);
        return;
      }
      store.ask({
        title: t("Confirm action"),
        message: pendingConfirm.message,
        buttons: [
          { label: t("Cancel"), value: false },
          {
            label: t("Confirm"),
            value: true,
            primary: !pendingConfirm.danger,
            danger: pendingConfirm.danger,
          },
        ],
        resolve: (v) => {
          useConfirmStore.getState().clear();
          pendingConfirm.resolve(v === true);
        },
      });
    };
    askWhenFree();
    return () => {
      cancelled = true;
    };
  }, [pendingConfirm, t]);
  return null;
}

