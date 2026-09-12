import { useEffect, useMemo, useState } from "react";
import { Button, Checkbox } from "@proxyshard/shardx-ui-kit";
import { invoke } from "@tauri-apps/api/core";
import { Topbar } from "../../shared/ui/Topbar";
import { useT } from "../../shared/i18n";
import { PlayIcon, PauseIcon, StopIcon, SyncIcon, NavBrowsersIcon } from "../../shared/icons";
import { useProfile } from "../../entities/profile";
import {
  syncGroups, syncLaunch, syncSetPaused, syncArrange, syncStop,
  syncSetExcluded, syncTabsEnabled, syncSetTabs,
  type SyncStatus, type SyncLayout,
} from "../../entities/profile";

/// Live-group strip: pause / layouts / tabs sync / stop, the floating panel's
/// controls embedded for the sync page.
function GroupCard({ group, onChanged }: { group: SyncStatus; onChanged: () => void }) {
  const t = useT();
  const [busy, setBusy] = useState(false);
  const [tabsOn, setTabsOn] = useState(false);
  useEffect(() => {
    syncTabsEnabled(group.group).then(setTabsOn).catch(() => {});
  }, [group.group]);
  const run = async (fn: () => Promise<void>) => {
    setBusy(true);
    try { await fn(); } catch { /* status poll shows the truth */ }
    setBusy(false);
    onChanged();
  };
  return (
    <div className="mb-3.5 rounded-lg bg-bg-white-0 p-[18px] shadow-[var(--shadow-xs)] ring-1 ring-inset ring-stroke-soft-200">
      <div className="mb-2.5 flex items-center gap-2.5">
        <SyncIcon className="size-4 shrink-0 text-primary-base" />
        <div className="flex-1 truncate text-label-sm text-text-strong-950">
          {group.group}
          <span className="ml-2 text-paragraph-xs text-text-soft-400">
            {t("{n} in sync", { n: group.members.length })}
          </span>
        </div>
        <Button variant="neutral" mode="stroke" size="xsmall" disabled={busy}
                leftIcon={group.paused ? <PlayIcon className="size-3.5" /> : <PauseIcon className="size-3.5" />}
                onClick={() => run(() => syncSetPaused(group.group, !group.paused))}>
          {group.paused ? t("Resume") : t("Hold")}
        </Button>
        <Button variant="error" mode="stroke" size="xsmall" disabled={busy}
                leftIcon={<StopIcon className="size-3.5" />}
                onClick={() => run(() => syncStop(group.group))}>
          {t("Stop all")}
        </Button>
      </div>
      <div className="mb-2.5 flex gap-1.5">
        {(["row", "grid", "cascade"] as SyncLayout[]).map((l) => (
          <button key={l} type="button" disabled={busy || group.members.length === 0}
                  onClick={() => run(() => syncArrange(group.group, l))}
                  className="flex-1 rounded-6 py-1 text-paragraph-xs capitalize text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200 hover:bg-bg-weak-50 disabled:opacity-40">
            {l}
          </button>
        ))}
        <button type="button" disabled={busy}
                onClick={() => {
                  const next = !tabsOn;
                  setTabsOn(next);
                  void syncSetTabs(group.group, next).catch(() => setTabsOn(!next));
                }}
                title={t("Open pages in every window of the group at once")}
                className={`flex-1 rounded-6 py-1 text-paragraph-xs ring-1 ring-inset transition-colors ${
                  tabsOn
                    ? "bg-primary-alpha-10 text-primary-base ring-primary-alpha-24"
                    : "text-text-sub-600 ring-stroke-soft-200 hover:bg-bg-weak-50"
                }`}>
          {t("Sync tabs")}: {tabsOn ? t("on") : t("off")}
        </button>
      </div>
      <div className="flex flex-wrap gap-1">
        {group.members.map((m) => (
          <button key={m.profile} type="button" disabled={busy}
                  onClick={() => run(() => syncSetExcluded(group.group, m.profile, !m.excluded))}
                  title={m.excluded ? t("Click to bring back into the group") : t("Click to hold out")}
                  className={`flex max-w-[10rem] items-center gap-1 rounded-6 px-1.5 py-0.5 text-paragraph-xs ring-1 ring-inset disabled:opacity-50 ${
                    m.excluded
                      ? "text-text-soft-400 line-through ring-stroke-soft-200"
                      : "text-text-sub-600 ring-stroke-soft-200 hover:bg-bg-weak-50"
                  }`}>
            <span className={`size-1.5 shrink-0 rounded-full ${
              m.driving && !m.excluded ? "bg-success-base" : "bg-stroke-soft-200"}`} />
            <span className="truncate">{m.profile}</span>
          </button>
        ))}
      </div>
    </div>
  );
}

export function SyncPage() {
  const t = useT();
  const profiles = useProfile((s) => s.profiles);
  const running = useProfile((s) => s.running);
  const init = useProfile((s) => s.init);
  const reload = useProfile((s) => s.reload);

  const [picked, setPicked] = useState<Set<string>>(new Set());
  const [groups, setGroups] = useState<SyncStatus[]>([]);
  const [busy, setBusy] = useState(false);

  useEffect(() => { init(); }, [init]);
  useEffect(() => {
    const tick = () => syncGroups().then(setGroups).catch(() => {});
    tick();
    const id = setInterval(tick, 1500);
    return () => clearInterval(id);
  }, []);

  const ordered = useMemo(
    () => [...profiles].sort((a, b) => (b.last_launched_at ?? "").localeCompare(a.last_launched_at ?? "")),
    [profiles],
  );
  const inSomeGroup = useMemo(() => {
    const set = new Set<string>();
    for (const g of groups) for (const m of g.members) set.add(m.profile);
    return set;
  }, [groups]);

  const pick = (id: string, on: boolean) => {
    setPicked((prev) => {
      const next = new Set(prev);
      if (on) next.add(id); else next.delete(id);
      return next;
    });
  };
  const startSync = async () => {
    if (picked.size < 2) return;
    setBusy(true);
    try {
      await syncLaunch([...picked], `fleet-${Date.now().toString(36)}`);
      setPicked(new Set());
      reload();
    } catch (e) { /* toast via launch errors */ console.error(e); }
    setBusy(false);
  };

  const fmtTime = (iso: string | null) => {
    if (!iso) return "--";
    const d = new Date(iso);
    return Number.isNaN(d.getTime()) ? "--" : d.toLocaleString();
  };

  return (
    <section className="flex flex-col">
      <Topbar crumbs={["Workspace", "Window sync"]} search="" onSearch={() => {}} />
      <div className="mb-3.5 flex items-end justify-between gap-4">
        <div className="flex min-w-0 flex-1 flex-col gap-3.5">
          <h1 className="m-0 text-title-h5 text-text-strong-950">{t("Window sync")}</h1>
        </div>
        <Button variant="primary" mode="filled" size="small"
                leftIcon={<SyncIcon className="size-4" />}
                disabled={busy || picked.size < 2}
                onClick={startSync}>
          {picked.size >= 2
            ? t("Launch synced ({n})", { n: picked.size })
            : t("Launch synced")}
        </Button>
      </div>

      {groups.map((g) => (
        <GroupCard key={g.group} group={g} onChanged={() => syncGroups().then(setGroups).catch(() => {})} />
      ))}

      <p className="m-0 mb-2.5 text-paragraph-xs text-text-soft-400">
        {t("Pick at least two windows, then launch synced — they mirror mouse and keyboard, and can be laid out row / grid / cascade.")}
      </p>

      <div className="overflow-hidden rounded-lg bg-bg-white-0 shadow-[var(--shadow-xs)] ring-1 ring-inset ring-stroke-soft-200">
        <div className="sync-cols border-b border-stroke-soft-200 bg-bg-weak-50 text-subheading-2xs text-text-soft-400">
          <div>
            <Checkbox
              title={t("Select all on this page")}
              checked={ordered.length > 0 && ordered.every((p) => picked.has(p.id))}
              indeterminate={picked.size > 0 && picked.size < ordered.length}
              onChange={(e) => setPicked(e.target.checked ? new Set(ordered.map((p) => p.id)) : new Set())}
            />
          </div>
          <div>{t("Name")}</div>
          <div>{t("Status")}</div>
          <div className="head-notes">{t("Notes")}</div>
          <div>{t("Last run")}</div>
          <div>{t("Actions")}</div>
        </div>
        {ordered.map((p) => {
          const isRunning = !!running[p.id];
          const busy = inSomeGroup.has(p.id);
          return (
            <div key={p.id} className="sync-cols border-b border-stroke-soft-200 last:border-b-0 hover:bg-bg-weak-50">
              <div>
                <Checkbox checked={picked.has(p.id)} onChange={(e) => pick(p.id, e.target.checked)} />
              </div>
              <div className="flex min-w-0 items-center gap-2">
                <span className="truncate text-label-xs text-text-strong-950">{p.name}</span>
                {busy && (
                  <span className="shrink-0 rounded-4 bg-primary-alpha-10 px-1.5 py-0.5 text-paragraph-xs text-primary-base">
                    {t("syncing")}
                  </span>
                )}
              </div>
              <div className={`text-paragraph-xs ${isRunning ? "text-success-base" : "text-text-soft-400"}`}>
                {isRunning ? t("Running") : t("Stopped")}
              </div>
              <div className="cell-notes truncate text-paragraph-xs text-text-sub-600">
                {p.notes || "--"}
              </div>
              <div className="text-paragraph-xs text-text-sub-600">{fmtTime(p.last_launched_at)}</div>
              <div className="flex items-center gap-2">
                {isRunning ? (
                  <Button variant="neutral" mode="stroke" size="xsmall"
                          leftIcon={<StopIcon className="size-3.5" />}
                          onClick={() => invoke("process_kill", { profileId: p.id }).then(reload).catch(() => {})}>
                    {t("Stop")}
                  </Button>
                ) : (
                  <Button variant="neutral" mode="stroke" size="xsmall"
                          leftIcon={<NavBrowsersIcon className="size-3.5" />}
                          onClick={() => invoke("launch", { profileId: p.id }).then(reload).catch(() => {})}>
                    {t("Open window")}
                  </Button>
                )}
              </div>
            </div>
          );
        })}
        {ordered.length === 0 && (
          <div className="px-6 py-14 text-center text-paragraph-sm text-text-sub-600">
            {t("No profiles yet — create one on the Browsers page first.")}
          </div>
        )}
      </div>
    </section>
  );
}
