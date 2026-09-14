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
  ShardLogo,
  SyncIcon,
  ClockIcon,
  NavReportsIcon,
  NavPacketsIcon,
  FilterIcon,
  NavSmsIcon,
  FolderIcon,
} from "../../shared/icons";
import type { Section } from "../../shared/types";
import { useNav } from "../../shared/model/navigation";
import { useT } from "../../shared/i18n";
import { ThemeSwitch } from "../../features/ThemeSwitch";

export function Sidebar() {
  const section = useNav((s) => s.section);
  const setSection = useNav((s) => s.setSection);
  const t = useT();

  const sections: { label: string; items: { id: Section; label: string; svg: ReactNode }[] }[] = [
    {
      label: t("Workspace"),
      items: [
        { id: "browsers", label: t("Browsers"), svg: <NavBrowsersIcon className="size-[18px]" /> },
        { id: "accounts", label: t("Accounts"), svg: <NavAccountsIcon className="size-[18px]" /> },
        { id: "agent", label: t("Agent"), svg: <NavAgentIcon className="size-[18px]" /> },
        { id: "scripts", label: t("Scripts"), svg: <NavScriptsIcon className="size-[18px]" /> },
        { id: "proxies", label: t("Proxies"), svg: <RouteIcon className="size-[18px]" /> },
        { id: "proxy-pool", label: t("Proxy pools"), svg: <NavProxiesIcon className="size-[18px]" /> },
        { id: "network-hooks", label: t("Network hooks"), svg: <FilterIcon className="size-[18px]" /> },
        { id: "packets", label: t("Packets"), svg: <NavPacketsIcon className="size-[18px]" /> },
        { id: "replays", label: t("Replays"), svg: <NavScriptsIcon className="size-[18px]" /> },
        { id: "ui-replays", label: t("UI replays"), svg: <NavScriptsIcon className="size-[18px]" /> },
        { id: "sms", label: t("SMS codes"), svg: <NavSmsIcon className="size-[18px]" /> },
        { id: "sync", label: t("Window sync"), svg: <SyncIcon className="size-[18px]" /> },
        { id: "projects", label: t("Projects"), svg: <FolderIcon className="size-[18px]" /> },
      ],
    },
    {
      label: t("Library"),
      items: [
        { id: "fingerprints", label: t("Fingerprints"), svg: <NavFingerprintsIcon className="size-[18px]" /> },
        { id: "fingerprint-templates", label: t("Fingerprint templates"), svg: <NavTemplatesIcon className="size-[18px]" /> },
        { id: "fingerprint-check", label: t("Fingerprint check"), svg: <EyeIcon className="size-[18px]" /> },
        { id: "engines", label: t("Engines"), svg: <NavEnginesIcon className="size-[18px]" /> },
        { id: "extensions", label: t("Extensions"), svg: <NavExtensionsIcon className="size-[18px]" /> },
        { id: "bookmarks", label: t("Bookmarks"), svg: <NavBookmarksIcon className="size-[18px]" /> },
      ],
    },
    {
      label: t("System"),
      items: [
        { id: "schedules", label: t("Schedules"), svg: <ClockIcon className="size-[18px]" /> },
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
        <span className="text-primary-base"><ShardLogo /></span>
        <span>forxybrowser</span>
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
          </div>
        ))}
      </nav>
      <div className="mt-auto shrink-0 border-t border-stroke-soft-200 pt-2">
        <ThemeSwitch />
      </div>
    </aside>
  );
}

