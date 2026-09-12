import { useMemo, useRef } from "react";
import { Checkbox, cn } from "@proxyshard/shardx-ui-kit";
import Badge from "../../shared/ui/Badge";
import { PinIconApp, RouteIcon } from "../../shared/icons";
import type { ContextItem } from "../../shared/types";
import { CountryFlag } from "../../shared/ui/CountryFlag";
import { fmtTs, fmtUptime } from "../../shared/lib/utils";
import { useProfile, type ProfileMeta } from "../../entities/profile";
import type { ProxyEntry } from "../../entities/proxy";
import { buildProfileChain, type NetworkEnvSnapshot } from "./networkChain";
import { ProfileInlineEditor, ProfileRowActions } from "../../features/manage-profiles";
import { useT } from "../../shared/i18n";
import { toast } from "../../shared/model/toast";

export function ProfileRow({ profile, proxy, netEnv, onMenu }: {
  profile: ProfileMeta;
  proxy: ProxyEntry | null;
  /** Global Settings -> Network environment snapshot (shared across rows). */
  netEnv?: NetworkEnvSnapshot | null;
  onMenu: (e: React.MouseEvent, items: ContextItem[]) => void;
}) {
  const t = useT();
  const p = profile;
  const isRunning = useProfile((s) => !!s.running[p.id]);
  const runningSince = useProfile((s) => s.running[p.id]);
  const isSel = useProfile((s) => s.selected.has(p.id));
  const isExpanded = useProfile((s) => s.expanded === p.id);

  const startStop = useProfile((s) => s.startStop);
  const togglePin = useProfile((s) => s.togglePin);
  const cloneProfile = useProfile((s) => s.cloneProfile);
  const remove = useProfile((s) => s.remove);
  const expand = useProfile((s) => s.expand);
  const toggleSelect = useProfile((s) => s.toggleSelect);
  const selectRangeTo = useProfile((s) => s.selectRangeTo);
  const setQuickEdit = useProfile((s) => s.setQuickEdit);
  const setCookieEditor = useProfile((s) => s.setCookieEditor);
  const setRobotDialog = useProfile((s) => s.setRobotDialog);
  const setFolderModal = useProfile((s) => s.setFolderModal);
  const setProfileFolder = useProfile((s) => s.setProfileFolder);
  const exportCookies = useProfile((s) => s.exportCookies);
  const importCookies = useProfile((s) => s.importCookies);

  // Shift-presses are handled in mousedown only: a click on the checkbox's
  // <label> reaches the row twice, and applying the range twice would undo it.
  const shiftPress = useRef(false);

  // Network path this profile's window takes, shown as a small chain glyph
  // with the hop-by-hop detail (addresses + caveats) on hover.
  const chain = useMemo(
    () => buildProfileChain(profile, proxy, netEnv ?? null),
    [profile, proxy, netEnv],
  );
  const chainTooltip = chain
    ? [
        `${t("Network chain")}：${chain.hops.map((h) => t(h.label)).join(" → ")}`,
        ...chain.hops.filter((h) => h.detail).map((h) => `${t(h.label)}: ${h.detail}`),
        ...(chain.note ? [t(chain.note)] : []),
      ].join("\n")
    : t("Network chain unavailable");
  const chainGlyph = chain ? (
    <span
      className={cn(
        "inline-flex shrink-0 items-center gap-0.5 rounded-4 px-1 py-px leading-none",
        chain.hops.length > 2
          ? "bg-primary-alpha-10 text-primary-base"
          : "bg-bg-weak-50 text-text-soft-400",
      )}
      title={chainTooltip}
    >
      <RouteIcon className="size-3" />
      {chain.hops.length > 2 && (
        <span className="text-[10px] font-bold leading-none">{chain.hops.length - 2}</span>
      )}
    </span>
  ) : null;

  // Per-profile action menu shared by right-click and the ⋮ button.
  const menu = (): ContextItem[] => [
    { label: isRunning ? "Stop" : "Launch", onClick: () => startStop(p) },
    { label: "Copy quick code", onClick: () => copyQuickCode() },
    { label: "Edit", onClick: () => expand(p.id) },
    { label: "Clone", onClick: () => cloneProfile(p.id) },
    { label: p.pinned ? "Unpin" : "Pin to top", onClick: () => togglePin(p) },
    { sep: true, label: "", onClick: () => {} },
    { label: "Move to folder…", onClick: () => setFolderModal({ profileId: p.id }) },
    ...(p.folder
      ? [{ label: "Remove from folder", onClick: () => setProfileFolder(p.id, "") }]
      : []),
    { sep: true, label: "", onClick: () => {} },
    { label: "Export cookies", onClick: () => exportCookies(p) },
    { label: "Import cookies", onClick: () => importCookies(p) },
    { label: "Edit cookies", onClick: () => setCookieEditor({ profile: p }) },
    { label: "Cookies robot", onClick: () => setRobotDialog({ profile: p }) },
    { sep: true, label: "", onClick: () => {} },
    { label: "Delete", onClick: () => remove(p.id), danger: true },
  ];

  /// Copy this profile's short quick-start code to the clipboard.
  const copyQuickCode = async () => {
    const code = p.quick_code;
    if (!code) {
      toast.err("This profile has no quick code yet");
      return;
    }
    try {
      await navigator.clipboard.writeText(code);
    } catch {
      const ta = document.createElement("textarea");
      ta.value = code;
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.select();
      document.execCommand("copy");
      ta.remove();
    }
    toast.ok(`Quick code ${code} copied`);
  };

  return (
    <div
      className={cn(
        "relative border-t border-stroke-soft-200 first:border-t-0",
        isRunning && "row-running",
        isExpanded && "row-expanded",
        p.pinned && "bg-[linear-gradient(90deg,var(--color-primary-alpha-10)_0%,transparent_30%)]",
      )}
      onContextMenu={(e) => onMenu(e, menu())}
      // Buttons keep their own meaning; the expanded editor is text.
      onMouseDown={(e) => {
        const t = e.target as HTMLElement;
        shiftPress.current =
          e.button === 0 &&
          e.shiftKey &&
          !t.closest(".inline-editor") &&
          !t.closest("button, a");
        if (!shiftPress.current) return;
        // Stops the text selection a shift-drag would otherwise begin, and the
        // label activation that would reach the checkbox.
        e.preventDefault();
        selectRangeTo(p.id);
      }}
      // The press already did the work; the clicks it produces must not redo it.
      onClick={(e) => { if (shiftPress.current) e.preventDefault(); }}
      draggable={!isExpanded}
      onDragStart={(e) => {
        e.dataTransfer.effectAllowed = "move";
        // Set BOTH a custom MIME (so non-folder drop zones can ignore it) and
        // text/plain (Firefox refuses to start a drag without text/plain, and
        // some Chromium variants hide custom MIME values from
        // `dataTransfer.types` during dragover for cross-origin reasons).
        e.dataTransfer.setData("application/x-forxybrowser-profile", p.id);
        e.dataTransfer.setData("text/plain", p.id);
        // Replace the default full-row ghost (it obscures the folder tabs and
        // stops the drop event firing on them) with a tiny chip near the cursor.
        const chip = document.createElement("div");
        chip.className = "drag-chip";
        chip.textContent = p.name || p.id.slice(0, 8);
        document.body.appendChild(chip);
        e.dataTransfer.setDragImage(chip, 12, 12);
        // The ghost is rasterised synchronously, so removing it next tick is safe.
        setTimeout(() => chip.remove(), 0);
      }}
    >
      <div className={cn("t-cols transition-colors hover:bg-bg-weak-50", isExpanded && "bg-bg-weak-50")}>
        <div className="flex items-center justify-center pl-1">
          <span
            className={cn(
              "inline-block h-[7px] w-[7px] rotate-45 transition-[background,box-shadow] duration-150",
              isRunning ? "shard-on" : "shard-off bg-bg-sub-300",
            )}
          />
        </div>
        <div>
          <Checkbox
            checked={isSel}
            onChange={() => { if (!shiftPress.current) toggleSelect(p.id); }}
          />
        </div>
        <div className="min-w-0 cursor-pointer overflow-hidden" onClick={() => { if (!shiftPress.current) expand(p.id); }}>
          <div className="overflow-hidden text-ellipsis whitespace-nowrap text-label-xs text-text-strong-950">
            {p.pinned && (
              <span className="mr-1.5 inline-flex items-center align-middle text-primary-base" title="Pinned">
                <PinIconApp className="size-3" />
              </span>
            )}
            <span data-i18n-skip>{p.name}</span>
          </div>
          <div className="mono mt-0.5 flex items-center gap-1.5 overflow-hidden text-ellipsis whitespace-nowrap text-[10.5px] text-text-disabled-300">
            {p.id.slice(0, 8)}
            {p.quick_code && (
              <span
                className="cursor-pointer rounded-4 bg-bg-weak-50 px-1 py-px text-[10px] font-bold tracking-[0.5px] text-primary-base"
                title="Quick start code — click to copy"
                onClick={(e) => { e.stopPropagation(); copyQuickCode(); }}
              >
                {p.quick_code}
              </span>
            )}
          </div>
        </div>
        <div>
          <Badge color={isRunning ? "success" : "gray"} variant='filled' size="small" dot>
            {isRunning ? "Running" : "Idle"}
          </Badge>
        </div>
        <div
          className="cursor-pointer transition-colors hover:text-primary-base"
          onClick={() => { if (!shiftPress.current) setQuickEdit({ kind: "proxy", profile: p }); }}
          title="Change proxy"
        >
          {proxy ? (
            <div className="flex min-w-0 items-center gap-2 overflow-hidden">
              {chainGlyph}
              <Badge
                size="small"
                variant="filled"
                color={proxy.kind === "socks5" ? "primary" : proxy.kind === "https" ? "success" : "information"}
              >
                {proxy.kind.toUpperCase()}
              </Badge>
              <span className="flex min-w-0 items-center gap-1.5 overflow-hidden">
                {proxy.country && (
                  <>
                    <CountryFlag cc={proxy.country} />
                    <span className="inline-block rounded-4 bg-bg-weak-50 px-1.5 py-0.5 text-[10.5px] font-bold tracking-[0.5px] text-text-sub-600">{proxy.country}</span>
                  </>
                )}
                <span className="mono small text-text-sub-600">{proxy.host}:{proxy.port}</span>
              </span>
            </div>
          ) : (
            <span className="flex min-w-0 items-center gap-2 overflow-hidden text-paragraph-xs text-text-soft-400">
              {chainGlyph}
              <span>— direct —</span>
            </span>
          )}
        </div>
        <div
          className="min-w-0 cursor-pointer overflow-hidden text-ellipsis whitespace-nowrap text-paragraph-xs text-text-sub-600 transition-colors hover:text-primary-base"
          title={p.notes || "Click to edit notes"}
          onClick={() => { if (!shiftPress.current) setQuickEdit({ kind: "notes", profile: p }); }}
        >
          {p.notes || <span className="text-text-soft-400">—</span>}
        </div>
        <div className="cell-time">
          <span className={cn("text-paragraph-xs", isRunning ? "text-text-strong-950" : "text-text-soft-400")}>
            {(() => {
              const live = isRunning && runningSince ? Date.now() - runningSince : 0;
              const total = p.total_runtime_ms + live;
              return total > 0 ? fmtUptime(total) : "—";
            })()}
          </span>
        </div>
        <div className="cell-lastrun"><span className="text-paragraph-xs text-text-soft-400">{p.last_launched_at ? fmtTs(p.last_launched_at) : "never"}</span></div>
        <ProfileRowActions
          profile={p}
          onMore={(e) => { e.stopPropagation(); onMenu(e, menu()); }}
        />
      </div>
      {isExpanded && <ProfileInlineEditor />}
    </div>
  );
}
