import React from "react";
import ReactDOM from "react-dom/client";
import { ThemeProvider } from "@proxyshard/shardx-ui-kit";
import "./styles/index.css";
import "./styles/app.css";
import "flag-icons/css/flag-icons.min.css";
import { App } from "./App";
import { SyncPanel } from "../widgets/SyncPanel";
import { HelperPanel } from "../widgets/HelperPanel";
import { initAnalytics } from "../shared/lib/analytics";
import { installI18nDom } from "../shared/i18n/dom";
import { useLang } from "../shared/i18n/store";

// The always-on-top panels are second Tauri windows on this same bundle,
// addressed by hash — a 60px strip needs no vite entry of its own.
const panelParams = new URLSearchParams(
  window.location.hash.replace(/^#\/?/, ""),
);
const panelGroup = panelParams.get("syncPanel");
const helperProfile = panelParams.get("helperPanel");

// The launcher window only — a panel is a second window on the same bundle and
// would otherwise report a second user for one person.
if (!panelGroup && !helperProfile) void initAnalytics();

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
