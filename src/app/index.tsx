import React from "react";
import ReactDOM from "react-dom/client";
import { ThemeProvider } from "@proxyshard/shardx-ui-kit";
import "./styles/index.css";
import "./styles/app.css";
import "flag-icons/css/flag-icons.min.css";
import { App } from "./App";
import { SyncPanel } from "../widgets/SyncPanel";
import { HelperPanel } from "../widgets/HelperPanel";
import { PacketsWindow } from "../widgets/PacketsWindow";
import { AgentPage } from "../pages/agent";
import { initAnalytics } from "../shared/lib/analytics";
import { installI18nDom } from "../shared/i18n/dom";
import { initLang, useLang } from "../shared/i18n/store";

// The always-on-top panels are second Tauri windows on this same bundle,
// addressed by hash — a 60px strip needs no vite entry of its own.
const panelParams = new URLSearchParams(
  window.location.hash.replace(/^#\/?/, ""),
);
const panelGroup = panelParams.get("syncPanel");
const helperProfile = panelParams.get("helperPanel");
/// The floating tool windows: "agent" | "packets". Set from the Rust side.
const toolPanel = panelParams.get("panel");

// The launcher window only — a panel is a second window on the same bundle and
// would otherwise report a second user for one person.
if (!panelGroup && !helperProfile && !toolPanel) void initAnalytics();

// Every window seeds the language from settings, not just the launcher. The
// panels are separate windows on the same bundle and never render `App`, so
// without this they stay on the store default ("en") and come up English no
// matter what the user picked.
void initLang();

// Translate whatever the components render, including copy never routed
// through `t()`. Safe to call once, before the first render.
installI18nDom();

/// Keyed on the language so a switch remounts the tree. The dictionary rewrites
/// the DOM in place; only a fresh render restores the English source for the
/// components that never call `t()`.
function Root() {
  const lang = useLang((s) => s.lang);
  return (
    <ThemeProvider>
      <React.Fragment key={lang}>
        {panelGroup ? (
          <SyncPanel group={panelGroup} />
        ) : helperProfile ? (
          <HelperPanel profile={helperProfile} />
        ) : toolPanel === "agent" ? (
          <AgentPage variant="window" />
        ) : toolPanel === "packets" ? (
          <PacketsWindow embedded />
        ) : (
          <App />
        )}
      </React.Fragment>
    </ThemeProvider>
  );
}

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <Root />
  </React.StrictMode>,
);
