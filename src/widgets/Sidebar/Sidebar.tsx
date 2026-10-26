import type { ReactNode } from "react";
import { cn } from "@proxyshard/shardx-ui-kit";
import {
  NavBrowsersIcon,
  NavAccountsIcon,
  RouteIcon,
  NavFingerprintsIcon,
  NavTemplatesIcon,
  NavSettingsIcon,
  NavExtensionsIcon,
  EyeIcon,
  NavBookmarksIcon,
  NavTrashIcon,
  NavApiIcon,
  NavEnginesIcon,
  NavAgentIcon,
  NavProxiesIcon,
  NavScriptsIcon,
  SyncIcon,
  ClockIcon,
  NavReportsIcon,
  NavPacketsIcon,
  FilterIcon,
  NavSmsIcon,
  FolderIcon,
  RecordIcon,
  CheckCircleIcon,
  SendIcon,
  SparkleIcon,
  PlayIcon,
} from "../../shared/icons";
import type { Section } from "../../shared/types";
import { useNav } from "../../shared/model/navigation";
import { useT } from "../../shared/i18n";
import { openToolWindow } from "../../shared/lib/toolWindow";
import { useAgentDock } from "../../entities/agent";
import { ThemeSwitch } from "../../features/ThemeSwitch";

export function Sidebar() {
  const section = useNav((s) => s.section);
  const setSection = useNav((s) => s.setSection);
  /// The AI assistant is a dock inside this window, not a section and not a
  /// separate window — so the entry toggles it and lights up while it is open.
  const agentDockVisible = useAgentDock((s) => s.mode !== "hidden");
  const toggleAgentDock = useAgentDock((s) => s.toggle);
  const t = useT();

  const sections: {
    label: string;
    items: { id: Section; label: string; svg: ReactNode }[];
    /// An extra row for something that is not a section — it opens a window
    /// instead of changing the routed section.
    action?: { label: string; svg: ReactNode; onClick: () => void };
  }[] = [
    {
      label: t("group:Environment"),
      items: [
        { id: "browsers", label: t("Browsers"), svg: <NavBrowsersIcon className="size-[18px]" /> },
        { id: "runtime", label: t("Running"), svg: <ClockIcon className="size-[18px]" /> },
        { id: "projects", label: t("Projects"), svg: <FolderIcon className="size-[18px]" /> },
        { id: "sync", label: t("Window sync"), svg: <SyncIcon className="size-[18px]" /> },
      ],
    },
    {
      label: t("group:Accounts & ops"),
      items: [
        { id: "accounts", label: t("Accounts"), svg: <NavAccountsIcon className="size-[18px]" /> },
        { id: "sms", label: t("SMS codes"), svg: <NavSmsIcon className="size-[18px]" /> },
        { id: "email", label: t("Mailboxes"), svg: <SendIcon className="size-[18px]" /> },
      ],
    },
    {
      label: t("group:Network"),
      items: [
        { id: "proxies", label: t("Proxies"), svg: <RouteIcon className="size-[18px]" /> },
        { id: "proxy-pool", label: t("Proxy pools"), svg: <NavProxiesIcon className="size-[18px]" /> },
        { id: "proxy-sources", label: t("Proxy sources"), svg: <SparkleIcon className="size-[18px]" /> },
        { id: "network-hooks", label: t("Network hooks"), svg: <FilterIcon className="size-[18px]" /> },
        { id: "test-cases", label: t("Test cases"), svg: <CheckCircleIcon className="size-[18px]" /> },
        { id: "replays", label: t("Replays"), svg: <NavPacketsIcon className="size-[18px]" /> },
      ],
      /// The packet console has two hosts: this entry opens the floating
      /// window, while the Packets page remains reachable as a section for
      /// anyone who prefers it docked in the main window.
      action: {
        label: t("Packet console"),
        svg: <NavPacketsIcon className="size-[18px]" />,
        onClick: () => void openToolWindow("packets"),
      },
    },
    {
      label: t("group:Automation"),
      items: [
        { id: "workflows", label: t("Workflows"), svg: <PlayIcon className="size-[18px]" /> },
        { id: "scripts", label: t("Scripts"), svg: <NavScriptsIcon className="size-[18px]" /> },
        { id: "ui-replays", label: t("UI replays"), svg: <RecordIcon className="size-[18px]" /> },
        { id: "schedules", label: t("Schedules"), svg: <ClockIcon className="size-[18px]" /> },
      ],
    },
    {
      label: t("group:Fingerprint assets"),
      items: [
        { id: "fingerprints", label: t("Fingerprints"), svg: <NavFingerprintsIcon className="size-[18px]" /> },
        { id: "fingerprint-templates", label: t("Fingerprint templates"), svg: <NavTemplatesIcon className="size-[18px]" /> },
        { id: "fingerprint-check", label: t("Fingerprint check"), svg: <EyeIcon className="size-[18px]" /> },
        { id: "extensions", label: t("Extensions"), svg: <NavExtensionsIcon className="size-[18px]" /> },
        { id: "bookmarks", label: t("Bookmarks"), svg: <NavBookmarksIcon className="size-[18px]" /> },
      ],
    },
    {
      label: t("System"),
      items: [
        { id: "engines", label: t("Engines"), svg: <NavEnginesIcon className="size-[18px]" /> },
        { id: "reports", label: t("Reports"), svg: <NavReportsIcon className="size-[18px]" /> },
        { id: "trash", label: t("Trash"), svg: <NavTrashIcon className="size-[18px]" /> },
        { id: "api", label: t("API"), svg: <NavApiIcon className="size-[18px]" /> },
        { id: "settings", label: t("Settings"), svg: <NavSettingsIcon className="size-[18px]" /> },
      ],
    },
  ];

  return (
    <aside className="flex min-h-0 flex-col border-r border-stroke-soft-200 bg-bg-white-0 py-2.5 pl-5 pr-2.5">
      <div className="flex items-center gap-2.5 pb-3.5 pt-1.5 text-label-sm font-bold tracking-tight text-text-strong-950">
        <img
          src="/logo-mark.png"
          alt=""
          aria-hidden="true"
          className="size-[22px] shrink-0 object-contain"
        />
        <span>Forxy</span>
      </div>
      <nav className="min-h-0 flex-1 overflow-y-auto scrollbar pr-1">
        {sections.map((sec) => (
          <div key={sec.label} className="mt-3.5 flex flex-col gap-1.5 first:mt-1">
            <div className="px-2 pb-1.5 text-subheading-2xs text-text-soft-400">{sec.label}</div>
            {sec.items.map((it) => (
              <button
                key={it.id}
                className={cn(
                  "relative flex cursor-pointer items-center gap-2.5 rounded-lg border-0 px-2.5 py-[7px] text-left text-label-xs transition-colors",
                  section === it.id
                    ? "bg-primary-alpha-10 text-primary-base"
                    : "bg-transparent text-text-sub-600 hover:bg-bg-weak-50 hover:text-text-strong-950",
                )}
                onClick={() => setSection(it.id)}
              >
                <span
                  className={cn(
                    "grid w-5 place-items-center",
                    section === it.id ? "text-primary-base" : "text-icon-soft-400",
                  )}
                >
                  {it.svg}
                </span>
                <span>{it.label}</span>
              </button>
            ))}
            {sec.action && (
              <button
                className="relative flex cursor-pointer items-center gap-2.5 rounded-lg border-0 bg-transparent px-2.5 py-[7px] text-left text-label-xs text-text-sub-600 transition-colors hover:bg-bg-weak-50 hover:text-text-strong-950"
                onClick={sec.action.onClick}
                title={sec.action.label}
              >
                <span className="grid w-5 place-items-center text-icon-soft-400">
                  {sec.action.svg}
                </span>
                <span>{sec.action.label}</span>
              </button>
            )}
          </div>
        ))}
      </nav>
      <div className="mt-auto shrink-0 flex flex-col gap-1.5 border-t border-stroke-soft-200 pt-2">
        {/* The packet console is a full tool, not a section of the launcher —
            it opens as its own window. The Agent is *not* listed with it any
            more: it is a dock inside this window, so it gets a toggle. */}
        <button
          className={cn(
            "relative flex cursor-pointer items-center gap-2.5 rounded-lg border-0 px-2.5 py-[7px] text-left text-label-xs transition-colors",
            agentDockVisible
              ? "bg-primary-alpha-10 text-primary-base"
              : "bg-transparent text-text-sub-600 hover:bg-bg-weak-50 hover:text-text-strong-950",
          )}
          onClick={toggleAgentDock}
          title={t("Toggle AI sidebar")}
        >
          <span
            className={cn(
              "grid w-5 place-items-center",
              agentDockVisible ? "text-primary-base" : "text-icon-soft-400",
            )}
          >
            <NavAgentIcon className="size-[18px]" />
          </span>
          <span>{t("AI Assistant")}</span>
        </button>
        <ThemeSwitch />
      </div>
    </aside>
  );
}

