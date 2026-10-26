import { useEffect, useState } from "react";
import { Button } from "@proxyshard/shardx-ui-kit";
import Badge from "../../shared/ui/Badge";
import { Topbar } from "../../shared/ui/Topbar";
import { PageHead } from "../../shared/ui/PageHead";
import { Panel } from "../../shared/ui/Panel";
import { CardHead } from "../../shared/ui/CardHead";
import { AddIcon, CopyIcon, DeleteIcon, EditIcon, DownloadIcon, FolderIcon, PlayIcon, EyeIcon } from "../../shared/icons";
import { useT } from "../../shared/i18n";
import { useStoreChanged } from "../../shared/hooks/useStoreChanged";
import { confirmModal } from "../../shared/lib/confirm";
import { toast } from "../../shared/lib/toast";
import {
  newProjectDraft,
  projectsCacheClear,
  useProjects,
  type ProjectHealthSnapshot,
  type ProjectStats,
} from "../../entities/projects";
import { ProjectEditor } from "./ProjectEditor";
import { CreateProfilesDialog } from "./CreateProfilesDialog";
import { CloneProjectDialog } from "./CloneProjectDialog";
import { ProjectHealthDialog } from "./ProjectHealthDialog";
import { ProjectCacheDialog } from "./ProjectCacheDialog";
import { GlobalCacheEntriesDialog } from "./GlobalCacheEntriesDialog";
import { ReplayInProjectDialog } from "./ReplayInProjectDialog";

function ProjectCard({ project }: { project: ProjectStats }) {
  const t = useT();
  const templates = useProjects((s) => s.templates);
  const setEditor = useProjects((s) => s.setEditor);
  const setBatch = useProjects((s) => s.setBatch);
  const setCloneDlg = useProjects((s) => s.setCloneDlg);
  const setHealthDlg = useProjects((s) => s.setHealthDlg);
  const setReplayDlg = useProjects((s) => s.setReplayDlg);
  const health = useProjects((s) => s.health);
  const remove = useProjects((s) => s.remove);
  const [cacheDlg, setCacheDlg] = useState(false);

  const template = templates.find((tpl) => tpl.id === project.fingerprint_template_id);
  const perShardMb =
    project.effective_shards > 0
      ? (project.cache_budget_mb / project.effective_shards).toFixed(0)
      : String(project.cache_budget_mb);
  const running = project.running > 0;
  const http = project.http_cache;
  const hitRate = http ? `${(http.hit_rate * 100).toFixed(1)}%` : "—";

  return (
    <Panel className="flex flex-col p-4">
      <div className="flex items-start justify-between gap-2">
        <h3 className="m-0 truncate text-label-sm font-semibold text-text-strong-950" title={project.name}>
          {project.name}
        </h3>

        <div className="flex shrink-0 gap-1">
          <HealthChip
            snap={health[project.id]}
            onClick={() => setHealthDlg(project)}
          />
          <Button
            variant="neutral" mode="stroke" size="xsmall" onlyIcon
            title={t("Project cache — hits, files and clear")}
            onClick={() => setCacheDlg(true)}
            leftIcon={<EyeIcon className="size-3.5" />}
          />
          <Button
            variant="neutral" mode="stroke" size="xsmall" onlyIcon
            title={t("Edit")}
            onClick={() =>
              setEditor({
                id: project.id,
                name: project.name,
                notes: project.notes,
                fingerprint_template_id: project.fingerprint_template_id,
                save_data: project.save_data,
                max_concurrency: project.max_concurrency,
                cache_budget_mb: project.cache_budget_mb,
                ttl_seconds: project.ttl_seconds,
                last_touched_at: project.last_touched_at,
                created_at: project.created_at,
                updated_at: project.updated_at,
              })
            }
            leftIcon={<EditIcon className="size-3.5" />}
          />
          <Button
            variant="neutral" mode="stroke" size="xsmall" onlyIcon
            title={t("Clone project")}
            onClick={() => setCloneDlg(project)}
            leftIcon={<CopyIcon className="size-3.5" />}
          />
          <Button
            variant="neutral" mode="stroke" size="xsmall" onlyIcon
            title={t("Replay a flow in project")}
            onClick={() => setReplayDlg(project)}
            leftIcon={<PlayIcon className="size-3.5" />}
          />
          <Button
            variant="neutral" mode="stroke" size="xsmall" onlyIcon
            title={t("Delete")}
            onClick={() => remove(project.id)}
            leftIcon={<DeleteIcon className="size-3.5" />}
          />
        </div>
      </div>

      <div className="mt-2 flex flex-wrap gap-1">
        {template ? (
          <>
            <Badge color="primary" variant="light" size="small">{t("Bound")}</Badge>
            <Badge color="information" variant="light" size="small">{template.label || template.id}</Badge>
          </>
        ) : (
          <Badge color="gray" variant="light" size="small">{t("Unbound")}</Badge>
        )}
        {project.save_data && project.save_data !== "off" && (
          <Badge color="warning" variant="light" size="small">{t("Saver")}</Badge>
        )}
        {project.ttl_seconds ? (
          <Badge color="information" variant="light" size="small">{t("Auto-delete")}: {Math.round(project.ttl_seconds / 60)}m</Badge>
        ) : (
          <Badge color="gray" variant="light" size="small">{t("Keep forever")}</Badge>
        )}
        <Badge color="gray" variant="light" size="small">{t("Profiles in project")}: {project.profiles}</Badge>
      </div>

      <div className="mt-3 grid grid-cols-2 gap-2">
        <div className="rounded-lg bg-bg-weak-50 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
          <div className="text-subheading-2xs text-text-soft-400">{t("Shards")}</div>
          <div className="mt-0.5 text-label-sm font-semibold tabular-nums text-text-strong-950">
            {project.effective_shards}
            <span className="ml-1 text-paragraph-xs font-normal text-text-soft-400">
              / {project.max_concurrency}
            </span>
          </div>
        </div>
        <div className="rounded-lg bg-bg-weak-50 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
          <div className="text-subheading-2xs text-text-soft-400">{t("Per shard")}</div>
          <div className="mt-0.5 text-label-sm font-semibold tabular-nums text-text-strong-950">{perShardMb} MB</div>
        </div>
        <div className="rounded-lg bg-bg-weak-50 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
          <div className="text-subheading-2xs text-text-soft-400">{t("Cache used")}</div>
          <div className="mt-0.5 text-label-sm font-semibold tabular-nums text-text-strong-950">
            {(project.cache_mb ?? 0).toFixed(1)} <span className="text-paragraph-xs font-normal text-text-soft-400">/ {project.cache_budget_mb} MB</span>
          </div>
        </div>
        <div className={`rounded-lg px-3 py-2 ring-1 ring-inset ${running ? "bg-success-alpha-10 ring-success-alpha-24" : "bg-bg-weak-50 ring-stroke-soft-200"}`}>
          <div className="text-subheading-2xs text-text-soft-400">{t("Running")}</div>
          <div className={`mt-0.5 text-label-sm font-semibold tabular-nums ${running ? "text-success-base" : "text-text-strong-950"}`}>
            {project.running}
          </div>
        </div>
        <div className="rounded-lg bg-bg-weak-50 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
          <div className="text-subheading-2xs text-text-soft-400">{t("Cache hit rate")}</div>
          <div className="mt-0.5 text-label-sm font-semibold tabular-nums text-success-base">
            {hitRate}
            {http && (http.public_hits > 0) && (
              <span className="ml-1 text-paragraph-xs font-normal text-text-soft-400" title={t("Public cache hits (whitelisted assets served by the global cache)")}>
                +{http.public_hits} {t("Public cache hits")}
              </span>
            )}
            {http && (http.mem_hits > 0) && (
              <span className="ml-1 text-paragraph-xs font-normal text-text-soft-400" title={t("Memory cache hits")}>
                +{http.mem_hits}
              </span>
            )}
          </div>
        </div>
        <div className="rounded-lg bg-bg-weak-50 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
          <div className="text-subheading-2xs text-text-soft-400">{t("Hits/Misses")}</div>
          <div className="mt-0.5 text-label-sm font-semibold tabular-nums text-text-strong-950">
            {(http?.hits ?? 0) + (http?.mem_hits ?? 0) + (http?.public_hits ?? 0)}
            <span className="text-paragraph-xs font-normal text-text-soft-400"> / {http?.misses ?? 0}</span>
          </div>
        </div>
        <div className="rounded-lg bg-bg-weak-50 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
          <div className="text-subheading-2xs text-text-soft-400">{t("Traffic used (this run)")}</div>
          <div className="mt-0.5 text-label-sm font-semibold tabular-nums text-text-strong-950">
            {http?.current ? `${(http.current.net_mb ?? 0).toFixed(2)} MB` : "—"}
          </div>
        </div>
        <div className="rounded-lg bg-bg-weak-50 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
          <div className="text-subheading-2xs text-text-soft-400">{t("Traffic saved (total)")}</div>
          <div className="mt-0.5 text-label-sm font-semibold tabular-nums text-success-base">
            {http ? `${(http.saved_mb ?? 0).toFixed(2)} MB` : "—"}
          </div>
        </div>
      </div>

      {project.notes && (
        <p className="m-0 mt-2.5 line-clamp-2 text-paragraph-xs text-text-sub-600">{project.notes}</p>
      )}

      <div className="mt-auto flex items-center justify-between gap-2 pt-3">
        <span className="text-paragraph-xs tabular-nums text-text-soft-400">
          {project.created_at ? new Date(project.created_at).toLocaleDateString() : "—"}
        </span>
        <Button
          variant="primary" mode="filled" size="xsmall"
          leftIcon={<DownloadIcon className="size-3.5" />}
          onClick={() => setBatch(project)}
        >
          {t("Create profiles")}
        </Button>
      </div>

      {cacheDlg && <ProjectCacheDialog project={project} onClose={() => setCacheDlg(false)} />}
    </Panel>
  );
}

/** 全局公共缓存：跨项目共享的白名单公开 CDN 静态资源缓存。任何 profile/
 *  项目首次下载过一次，之后所有 profile 直接命中（不触网），省流量大头。
 *
 *  计数取自 useProjects 的共享轮询（与项目列表同一个 timer），这里不再自己
 *  起定时器 —— 原先两个独立的 3s interval 会把磁盘遍历做两遍。 */
function GlobalCacheCard() {
  const t = useT();
  const stats = useProjects((s) => s.cacheStats);
  const projects = useProjects((s) => s.projects);
  const reloadCacheStats = useProjects((s) => s.reloadCacheStats);
  const [entriesDlg, setEntriesDlg] = useState(false);

  const clearCache = async () => {
    const confirmed = await confirmModal({
      title: t("Clear global cache"),
      message: t("Delete every cached public asset? This only frees disk — profiles and projects are untouched."),
      danger: true,
    });
    if (confirmed !== true) return;
    try {
      await projectsCacheClear();
      await reloadCacheStats();
      toast.ok(t("Global cache cleared"));
    } catch (e) {
      toast.err(String(e));
    }
  };

  const fmtSize = (mb: number) => `${mb < 0.01 ? "<0.01" : mb.toFixed(2)} MB`;
  const hitRate = stats && stats.hit_rate != null ? `${(stats.hit_rate * 100).toFixed(1)}%` : "—";

  return (
    <Panel className="mb-3.5">
      <CardHead
        title={t("Global public cache")}
        actions={
          <>
            <Button
              variant="neutral" mode="stroke" size="xsmall"
              leftIcon={<EyeIcon className="size-3.5" />}
              onClick={() => setEntriesDlg(true)}
            >
              {t("View entries")}
            </Button>
            <Button
              variant="neutral" mode="stroke" size="xsmall"
              leftIcon={<DeleteIcon className="size-3.5" />}
              onClick={() => void clearCache()}
            >
              {t("Clear")}
            </Button>
          </>
        }
      />
      <div className="flex flex-col gap-3 p-4">
        <p className="m-0 text-paragraph-xs text-text-soft-400">
          {t("Public CDN static assets (chatgpt.com/cdn/, auth-cdn.oaistatic.com/, cdn.openai.com/ — JS/CSS/fonts across the main site and the auth/registration pages) are cached once and shared by every profile & project — no refetch per temporary profile, huge traffic savings.")}
        </p>

      <div className="grid grid-cols-2 gap-2 sm:grid-cols-5">
        <div className="rounded-lg bg-bg-weak-50 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
          <div className="text-subheading-2xs text-text-soft-400">{t("Cache hits (this session)")}</div>
          <div className="mt-0.5 text-label-sm font-semibold tabular-nums text-text-strong-950">{stats?.hits ?? 0}</div>
        </div>
        <div className="rounded-lg bg-bg-weak-50 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
          <div className="text-subheading-2xs text-text-soft-400">{t("Hit rate")}</div>
          <div className="mt-0.5 text-label-sm font-semibold tabular-nums text-success-base">{hitRate}</div>
        </div>
        <div className="rounded-lg bg-success-alpha-10 px-3 py-2 ring-1 ring-inset ring-success-alpha-24">
          <div className="text-subheading-2xs text-text-soft-400">{t("Traffic saved (this session)")}</div>
          <div className="mt-0.5 text-label-sm font-semibold tabular-nums text-success-base">
            {stats ? fmtSize(stats.saved_mb) : "—"}
          </div>
        </div>
        <div className="rounded-lg bg-bg-weak-50 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
          <div className="text-subheading-2xs text-text-soft-400">{t("Assets stored")}</div>
          <div className="mt-0.5 text-label-sm font-semibold tabular-nums text-text-strong-950">{stats?.stored ?? 0}</div>
        </div>
        <div className="rounded-lg bg-bg-weak-50 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
          <div className="text-subheading-2xs text-text-soft-400">{t("Cache size")}</div>
          <div className="mt-0.5 text-label-sm font-semibold tabular-nums text-text-strong-950">
            {stats ? fmtSize(stats.cache_size_mb) : "—"}
          </div>
        </div>
      </div>

      <p className="m-0 text-paragraph-xs text-text-soft-400">
        {t("Hits, hit rate and traffic saved are counted for the current app session only and reset on restart. Cache size is read from disk and always accurate.")}
      </p>

      {stats && stats.whitelist_prefixes?.length > 0 && (
        <p className="m-0 text-paragraph-xs text-text-soft-400">
          {t("Cache scope")}: <code className="rounded bg-bg-weak-50 px-1 py-0.5 text-[11px]">{stats.whitelist_prefixes.join(" ")}</code>
        </p>
      )}

      {stats && Object.entries(stats.events ?? {}).filter(([, n]) => n > 0).length > 0 && (
        <p className="m-0 text-paragraph-xs text-text-soft-400">
          {t("Diagnostics")}:{" "}
          <code className="rounded bg-bg-weak-50 px-1 py-0.5 text-[11px]">
            {Object.entries(stats.events ?? {})
              .filter(([, n]) => n > 0)
              .sort((a, b) => b[1] - a[1])
              .map(([k, n]) => `${k}×${n}`)
              .join("  ")}
          </code>
        </p>
      )}

      {stats && (stats.recent_events?.length ?? 0) > 0 && (
        <div className="flex flex-col gap-1 rounded-lg bg-bg-weak-50 p-2 ring-1 ring-inset ring-stroke-soft-200">
          <div className="text-subheading-2xs font-medium text-text-soft-400">
            {t("Recent cache decisions (with URL)")}
          </div>
          {/* 计数只说「死在哪一类」，这里说「是哪一条」——排查「为什么这个
              资源没进缓存」不用再抓包取证。最新在前，后端最多留 40 条。 */}
          {(stats.recent_events ?? []).slice(0, 8).map((e, i) => (
            <div key={`${e.ts}-${i}`} className="flex items-baseline gap-2 text-[11px]">
              <span className="shrink-0 tabular-nums text-text-soft-400">
                {new Date(e.ts).toLocaleTimeString()}
              </span>
              <code
                className={
                  "shrink-0 rounded px-1 py-0.5 " +
                  (e.event.startsWith("reject")
                    ? "bg-error-alpha-10 text-error-base"
                    : "bg-success-alpha-10 text-success-base")
                }
              >
                {e.event}
              </code>
              <span className="truncate text-text-sub-600" title={e.url}>
                {e.url}
              </span>
            </div>
          ))}
          {(stats.recent_events?.length ?? 0) > 8 && (
            <div className="text-[11px] text-text-soft-400">
              {t("Showing the newest 8 of {n}.", { n: stats.recent_events?.length ?? 0 })}
            </div>
          )}
        </div>
      )}

      {(() => {
        const rows = Object.entries(stats?.by_project ?? {})
          .map(([id, s]) => ({ id, ...s }))
          .filter((r) => r.hits + r.misses > 0 || r.stored > 0)
          .sort(
            (a, b) =>
              b.hits + b.misses - (a.hits + a.misses) || b.stored - a.stored,
          );
        if (rows.length === 0) return null;
        return (
          <div className="flex flex-col gap-1.5">
            <div className="text-subheading-2xs font-medium text-text-soft-400">
              {t("Per-project breakdown")}
            </div>
            {rows.map((r) => {
              const total = r.hits + r.misses;
              const rate = total > 0 ? `${((r.hits / total) * 100).toFixed(1)}%` : "—";
              const name =
                projects.find((p) => p.id === r.id)?.name ??
                (r.id === "unassigned" ? t("Unassigned profiles") : r.id);
              const reasons = Object.entries(r.events ?? {})
                .filter(([, n]) => n > 0)
                .sort((a, b) => b[1] - a[1])
                .slice(0, 4)
                .map(([k, n]) => `${k}×${n}`)
                .join("  ");
              return (
                <div key={r.id} className="flex flex-col gap-0.5 rounded-lg bg-bg-weak-50 px-3 py-1.5">
                  <div className="flex flex-wrap items-baseline gap-x-3 text-paragraph-xs text-text-strong-950">
                    <span className="font-medium">{name}</span>
                    <span className="tabular-nums text-text-soft-400">
                      {t("Hits/Misses")}{" "}
                      <span className="tabular-nums">
                        {r.hits}/{r.misses}（{rate}）
                      </span>
                    </span>
                    <span className="tabular-nums text-success-base">
                      {t("Saved traffic")} {fmtSize(r.saved_mb)}
                    </span>
                    <span className="tabular-nums text-text-soft-400">
                      {t("Stored")} {r.stored}
                    </span>
                  </div>
                  {reasons && (
                    <div className="text-paragraph-xs text-text-soft-400">
                      {t("Miss reasons")}:{" "}
                      <code className="rounded bg-bg-white-0 px-1 py-0.5 text-[11px]">{reasons}</code>
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        );
      })()}
      {entriesDlg && <GlobalCacheEntriesDialog onClose={() => setEntriesDlg(false)} />}
      </div>
    </Panel>
  );
}

function HealthChip({
  snap,
  onClick,
}: {
  snap: ProjectHealthSnapshot | undefined;
  onClick: () => void;
}) {
  const t = useT();
  // A check that ran with zero running profiles has no meaningful score —
  // keep showing "—" (the dialog explains the empty state).
  const checked = snap?.checked === true && (snap.checked_count ?? 0) > 0;
  const score = checked ? (snap.score ?? null) : null;
  const color =
    score == null ? "gray" : score >= 90 ? "success" : score >= 70 ? "warning" : "error";
  return (
    <Badge
      color={color}
      variant={score == null ? "lighter" : "filled"}
      size="small"
      dot
      onClick={onClick}
      title={score == null ? t("Project health — run a check first") : t("Project health")}
      className="cursor-pointer"
    >
      {score == null ? "—" : Math.round(score)}
    </Badge>
  );
}

export function ProjectsPage() {
  const t = useT();
  const init = useProjects((s) => s.init);
  const reload = useProjects((s) => s.reload);
  const startStatsPolling = useProjects((s) => s.startStatsPolling);
  const startHealthPolling = useProjects((s) => s.startHealthPolling);
  const projects = useProjects((s) => s.projects);
  const setEditor = useProjects((s) => s.setEditor);
  const editor = useProjects((s) => s.editor);
  const batch = useProjects((s) => s.batch);
  const setBatch = useProjects((s) => s.setBatch);
  const cloneDlg = useProjects((s) => s.cloneDlg);
  const setCloneDlg = useProjects((s) => s.setCloneDlg);
  const healthDlg = useProjects((s) => s.healthDlg);
  const setHealthDlg = useProjects((s) => s.setHealthDlg);
  const replayDlg = useProjects((s) => s.replayDlg);
  const setReplayDlg = useProjects((s) => s.setReplayDlg);

  // Load once on mount; keep live stats (running / shards / cache) fresh via
  // polling while the page is visible. Health chips refresh on a 30s sweep.
  useEffect(() => { void init(); }, [init]);
  useEffect(() => startStatsPolling(), [startStatsPolling]);
  useEffect(() => startHealthPolling(), [startHealthPolling]);
  useStoreChanged(reload);

  return (
    <section className="flex flex-col">
      <Topbar crumbs={["Workspace", "Projects"]} />
      <PageHead
        title={t("Projects")}
        description={t("A project groups batch registration / account-warming profiles behind one shared HTTP cache: public CDN assets (chatgpt.com/cdn/assets JS/CSS) are downloaded once per shard and reused across profiles — no need to refetch with every temporary profile. The shard count and per-shard capacity adapt in real time to the current concurrency; deleting a project deletes its cache.")}
        actions={
          <Button variant="primary" mode="filled" size="small" leftIcon={<AddIcon className="size-4" />} onClick={() => setEditor(newProjectDraft())}>
            {t("New project")}
          </Button>
        }
      />
      <GlobalCacheCard />
      {projects.length === 0 ? (
        <Panel className="flex flex-col items-center gap-2.5 px-6 py-14 text-center">
          <div className="grid size-14 place-items-center rounded-[14px] bg-primary-alpha-10 text-primary-base ring-1 ring-inset ring-primary-alpha-24">
            <FolderIcon className="size-7" />
          </div>
          <h3 className="m-0 text-label-sm text-text-strong-950">{t("No projects yet")}</h3>
          <p className="m-0 max-w-[460px] text-paragraph-sm text-text-sub-600">
            {t("Create one project for each batch campaign. Optionally bind a fingerprint template so every new profile shares the same tuned fingerprint; unbound projects keep a fresh random fingerprint per profile.")}
          </p>
        </Panel>
      ) : (
        <div className="grid grid-cols-[repeat(auto-fill,minmax(250px,1fr))] gap-3">
          {projects.map((p) => <ProjectCard key={p.id} project={p} />)}
        </div>
      )}
      {editor && <ProjectEditor initial={editor} onClose={() => setEditor(null)} />}
      {batch && <CreateProfilesDialog project={batch} onClose={() => setBatch(null)} />}
      {cloneDlg && <CloneProjectDialog project={cloneDlg} onClose={() => setCloneDlg(null)} />}
      {healthDlg && <ProjectHealthDialog project={healthDlg} onClose={() => setHealthDlg(null)} />}
      {replayDlg && <ReplayInProjectDialog project={replayDlg} onClose={() => setReplayDlg(null)} />}
    </section>
  );
}
