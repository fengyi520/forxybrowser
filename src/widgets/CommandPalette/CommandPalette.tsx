import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { cn } from "../../shared/ui";
import {
  NavBrowsersIcon,
  NavEnginesIcon,
  NavProxiesIcon,
  NavSettingsIcon,
  PlayIcon,
  SearchIcon,
  StopIcon,
} from "../../shared/icons";
import { useT } from "../../shared/i18n";
import { useNav } from "../../shared/model/navigation";
import { toast } from "../../shared/lib/toast";
import { openToolWindow, type ToolWindow } from "../../shared/lib/toolWindow";
import type { Section } from "../../shared/types";
import { processKill, processList, useProfile, type ProfileMeta } from "../../entities/profile";
import { useAgentDock } from "../../entities/agent";
import { NavAgentIcon, NavPacketsIcon } from "../../shared/icons";

type NavCommand = {
  id: string;
  kind: "nav";
  label: string;
  section: Section;
  icon: React.ReactNode;
};

type RunCommand = {
  id: string;
  kind: "run";
  label: string;
  hint: string;
  profile: ProfileMeta;
  running: boolean;
};

/// A command that raises a floating tool window (packet console) rather than
/// navigating the launcher window.
type ToolCommand = {
  id: string;
  kind: "tool";
  label: string;
  window: ToolWindow;
  icon: React.ReactNode;
};

/// A command that shows/hides the in-window AI sidebar — neither a navigation
/// nor a separate window.
type DockCommand = {
  id: string;
  kind: "dock";
  label: string;
  icon: React.ReactNode;
};

type Command = NavCommand | RunCommand | ToolCommand | DockCommand;

/// Ctrl/Cmd+K quick launcher. Searches every profile by name / quick code /
/// folder / note, toggles its running state, and jumps to the main pages.
export function CommandPalette() {
  const t = useT();
  const setSection = useNav((s) => s.setSection);
  const profiles = useProfile((s) => s.profiles);
  const running = useProfile((s) => s.running);
  const startStop = useProfile((s) => s.startStop);
  const reload = useProfile((s) => s.reload);
  const toggleAgentDock = useAgentDock((s) => s.toggle);

  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const [busy, setBusy] = useState<Set<string>>(new Set());
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  // A live process list corrects the store's 2s-poll view the moment we open.
  const refreshLive = useCallback(async () => {
    await reload().catch(() => {});
    const list = await processList().catch(() => null);
    if (!list) return;
    useProfile.setState({
      running: Object.fromEntries(
        list.map((r) => [r.profile_id, Date.now() - r.uptime_ms]),
      ),
    });
  }, [reload]);

  const close = useCallback(() => {
    setOpen(false);
    setQuery("");
    setActive(0);
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        if (open) {
          close();
        } else {
          setOpen(true);
          void refreshLive();
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [close, open, refreshLive]);

  useEffect(() => {
    if (!open) return;
    const raf = requestAnimationFrame(() => inputRef.current?.focus());
    return () => cancelAnimationFrame(raf);
  }, [open]);

  const commands = useMemo<Command[]>(() => {
    const nav: NavCommand[] = [
      { id: "nav-runtime", kind: "nav", label: t("Open running"), section: "runtime", icon: <PlayIcon className="size-4" /> },
      { id: "nav-browsers", kind: "nav", label: t("Browsers"), section: "browsers", icon: <NavBrowsersIcon className="size-4" /> },
      { id: "nav-proxies", kind: "nav", label: t("Proxies"), section: "proxies", icon: <NavProxiesIcon className="size-4" /> },
      { id: "nav-engines", kind: "nav", label: t("Engines"), section: "engines", icon: <NavEnginesIcon className="size-4" /> },
      { id: "nav-settings", kind: "nav", label: t("Open settings"), section: "settings", icon: <NavSettingsIcon className="size-4" /> },
    ];
    const tools: ToolCommand[] = [
      {
        id: "tool-agent-window",
        kind: "tool",
        label: t("Open AI assistant in a separate window"),
        window: "agent",
        icon: <NavAgentIcon className="size-4" />,
      },
      { id: "tool-packets", kind: "tool", label: t("Open packet console"), window: "packets", icon: <NavPacketsIcon className="size-4" /> },
    ];
    const docks: DockCommand[] = [
      { id: "dock-agent", kind: "dock", label: t("Toggle AI sidebar"), icon: <NavAgentIcon className="size-4" /> },
    ];
    const runs: RunCommand[] = profiles.map((p) => ({
      id: `run-${p.id}`,
      kind: "run",
      label: p.name || p.id.slice(0, 8),
      hint: [p.quick_code, p.folder, p.notes].filter(Boolean).join(" · "),
      profile: p,
      running: !!running[p.id],
    }));
    return [...nav, ...docks, ...tools, ...runs];
  }, [profiles, running, t]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return commands.slice(0, 40);
    return commands
      .filter((c) => {
        if (c.kind === "nav" || c.kind === "tool" || c.kind === "dock") return c.label.toLowerCase().includes(q);
        const p = c.profile;
        return (
          (p.name ?? "").toLowerCase().includes(q) ||
          (p.quick_code ?? "").toLowerCase().includes(q) ||
          (p.folder ?? "").toLowerCase().includes(q) ||
          (p.notes ?? "").toLowerCase().includes(q)
        );
      })
      .slice(0, 40);
  }, [commands, query]);

  useEffect(() => { setActive(0); }, [query]);

  const execute = useCallback(
    async (cmd: Command) => {
      if (cmd.kind === "nav") {
        setSection(cmd.section);
        close();
        return;
      }
      if (cmd.kind === "dock") {
        close();
        toggleAgentDock();
        return;
      }
      if (cmd.kind === "tool") {
        close();
        try {
          await openToolWindow(cmd.window);
        } catch (e) {
          toast.err(String(e));
        }
        return;
      }
      const id = cmd.profile.id;
      setBusy((prev) => new Set(prev).add(id));
      try {
        if (cmd.running) {
          await processKill(id);
          toast.ok(t("Window stopped"));
          close();
        } else {
          close();
          await startStop(cmd.profile);
        }
        await refreshLive();
      } catch (e) {
        toast.err(String(e));
      } finally {
        setBusy((prev) => { const n = new Set(prev); n.delete(id); return n; });
      }
    },
    [close, refreshLive, setSection, startStop, t, toggleAgentDock],
  );

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === "Escape") { e.preventDefault(); close(); return; }
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setActive((i) => (filtered.length ? (i + 1) % filtered.length : 0));
      return;
    }
    if (e.key === "ArrowUp") {
      e.preventDefault();
      setActive((i) => (filtered.length ? (i - 1 + filtered.length) % filtered.length : 0));
      return;
    }
    if (e.key === "Enter") {
      e.preventDefault();
      const cmd = filtered[active];
      if (cmd && !(cmd.kind === "run" && busy.has(cmd.profile.id))) void execute(cmd);
    }
  };

  useEffect(() => {
    const el = listRef.current?.querySelector<HTMLElement>(`[data-idx="${active}"]`);
    el?.scrollIntoView({ block: "nearest" });
  }, [active]);

  if (!open) return null;

  return createPortal(
    <div className="fixed inset-0 z-[2000] flex items-start justify-center" role="dialog" aria-modal="true" aria-label={t("Command palette")}>
      <div className="absolute inset-0 bg-black/30" onClick={close} />
      <div className="relative mt-[12vh] w-[min(620px,92vw)] overflow-hidden rounded-xl bg-bg-white-0 shadow-[var(--shadow-lg)] ring-1 ring-stroke-soft-200">
        <div className="flex items-center gap-2 border-b border-stroke-soft-200 px-3.5">
          <SearchIcon className="size-4 shrink-0 text-text-soft-400" />
          <input
            ref={inputRef}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={onKeyDown}
            placeholder={t("Type a profile name, code, folder, note or action...")}
            className="h-11 w-full border-0 bg-transparent text-paragraph-sm text-text-strong-950 outline-none placeholder:text-text-soft-400"
          />
          <kbd className="rounded-8 bg-bg-weak-50 px-1.5 py-0.5 text-paragraph-xs text-text-soft-400 ring-1 ring-inset ring-stroke-soft-200">Esc</kbd>
        </div>
        <div ref={listRef} className="max-h-[46vh] overflow-y-auto py-1.5">
          {filtered.length === 0 && (
            <div className="px-4 py-8 text-center text-paragraph-sm text-text-soft-400">
              {t("No matching commands")}
            </div>
          )}
          {filtered.map((cmd, i) => {
            const isBusy = cmd.kind === "run" && busy.has(cmd.profile.id);
            return (
              <button
                key={cmd.id}
                type="button"
                data-idx={i}
                onMouseEnter={() => setActive(i)}
                onClick={() => { if (!isBusy) void execute(cmd); }}
                className={cn(
                  "flex w-full items-center gap-2.5 border-0 px-3.5 py-2 text-left transition-colors",
                  i === active ? "bg-primary-alpha-10" : "bg-transparent",
                )}
              >
                <span className={cn("grid size-6 shrink-0 place-items-center rounded-8", i === active ? "text-primary-base" : "text-text-soft-400")}>
                  {cmd.kind === "nav" || cmd.kind === "tool" || cmd.kind === "dock" ? cmd.icon : cmd.running ? <StopIcon className="size-4" /> : <PlayIcon className="size-4" />}
                </span>
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-label-xs text-text-strong-950">{cmd.label}</span>
                  {cmd.kind === "run" && cmd.hint && (
                    <span className="block truncate text-paragraph-xs text-text-soft-400">{cmd.hint}</span>
                  )}
                </span>
                {cmd.kind === "run" && (
                  <span className="shrink-0 text-paragraph-xs text-text-soft-400">
                    {isBusy ? "…" : cmd.running ? t("stop") : t("start")}
                  </span>
                )}
                {cmd.kind === "nav" && (
                  <span className="shrink-0 text-paragraph-xs text-text-soft-400">{t("Navigation")}</span>
                )}
                {cmd.kind === "dock" && (
                  <span className="shrink-0 text-paragraph-xs text-text-soft-400">{t("Toggles sidebar")}</span>
                )}
                {cmd.kind === "tool" && (
                  <span className="shrink-0 text-paragraph-xs text-text-soft-400">{t("Opens window")}</span>
                )}
              </button>
            );
          })}
        </div>
        <div className="flex items-center gap-3 border-t border-stroke-soft-200 px-3.5 py-2 text-paragraph-xs text-text-soft-400">
          <span>↑↓ {t("Navigation")}</span>
          <span>↵ {t("Select")}</span>
          <span className="ml-auto">Ctrl/Cmd K</span>
        </div>
      </div>
    </div>,
    document.body,
  );
}
