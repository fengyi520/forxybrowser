import { useEffect, useMemo, useRef, useState } from "react";
import { Button, DialogModal } from "@proxyshard/shardx-ui-kit";
import { Topbar } from "../../shared/ui/Topbar";
import Badge from "../../shared/ui/Badge";
import { Field } from "../../shared/ui/Field";
import { CSSelect } from "../../shared/ui/CSSelect";
import { DeleteIcon, EditIcon, FolderIcon, PlayIcon, RecordIcon, StopIcon } from "../../shared/icons";
import { useT } from "../../shared/i18n";
import { toast } from "../../shared/lib/toast";
import { useStoreChanged } from "../../shared/hooks/useStoreChanged";
import { profileList, type ProfileMeta } from "../../entities/profile";
import {
  projectsStats,
  type ProjectStats,
} from "../../entities/projects";
import { fmtAgo } from "../../entities/schedule";
import {
  describeStep,
  uiReplayBatchStatus,
  uiReplayBatchStop,
  uiReplayDelete,
  uiReplayProject,
  uiReplayRecordStart,
  uiReplayRecordStatus,
  uiReplayRecordStop,
  uiReplayRun,
  uiReplaySave,
  uiReplaysList,
  type BatchRun,
  type UiReplay,
} from "../../entities/ui-replays";

function rowClass() {
  return "grid grid-cols-[minmax(0,3fr)_64px_120px_minmax(0,2fr)_minmax(320px,1fr)] items-center gap-3 px-2 py-2.5";
}

function RunRow({
  replay,
  profiles,
  onDeleted,
}: {
  replay: UiReplay;
  profiles: ProfileMeta[];
  onDeleted: () => void;
}) {
  const t = useT();
  const [busy, setBusy] = useState(false);
  const [profileId, setProfileId] = useState("");
  const [openProject, setOpenProject] = useState(false);
  const [editing, setEditing] = useState(false);

  const preview = useMemo(
    () => replay.steps.slice(0, 2).map((s) => describeStep(s)).join(" · "),
    [replay.steps],
  );

  const runSingle = async () => {
    if (!profileId) {
      toast.err(t("Pick a profile to replay in"));
      return;
    }
    try {
      const started = await uiReplayRun(profileId, replay.id);
      toast.ok(started ? t("Replay started") : t("Already running on this profile"));
    } catch (e) {
      toast.err(String(e));
    }
  };

  const remove = async () => {
    setBusy(true);
    try {
      await uiReplayDelete(replay.id);
      toast.ok(t("Deleted"));
      onDeleted();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  const profileOptions = [
    { value: "", label: t("Pick a profile to replay in") },
    ...profiles.map((p) => ({ value: p.id, label: p.name || p.id })),
  ];

  return (
    <div className="relative border-t border-stroke-soft-200 first:border-t-0">
      <div className={rowClass()}>
        <div className="min-w-0">
          <div className="flex min-w-0 items-center gap-2">
            <span className="truncate text-label-sm text-text-strong-950">{replay.name || t("Untitled")}</span>
          </div>
          {replay.description && <div className="mt-0.5 truncate text-paragraph-xs text-text-soft-400">{replay.description}</div>}
          {replay.steps.length > 0 && (
            <div
              className="mt-0.5 truncate font-mono text-[11px] text-text-sub-600"
              title={replay.steps.map((s) => describeStep(s)).join("\n")}
            >
              {preview}
            </div>
          )}
          <div className="mt-0.5 truncate text-[11px] text-text-soft-400">
            {replay.source_project_id ? `${t("Project")} ${replay.source_project_id}` : replay.source_profile_id ? `${t("Profile")} ${replay.source_profile_id}` : ""}
          </div>
        </div>
        <div>
          <Badge color="primary" variant="light" size="small">{replay.steps.length}</Badge>
        </div>
        <div className="text-paragraph-sm tabular-nums text-text-sub-600">{replay.run_count}</div>
        <div className="min-w-0">
          {replay.last_run_at ? (
            <>
              <div className="text-paragraph-xs text-text-sub-600">{fmtAgo(replay.last_run_at, t)}</div>
              {replay.last_run_result && (
                <div
                  className={`mt-0.5 truncate text-paragraph-xs ${replay.last_run_result.includes("failed") || replay.last_run_result.includes("error") ? "text-error-base" : "text-text-soft-400"}`}
                  title={replay.last_run_result}
                >
                  {replay.last_run_result}
                </div>
              )}
            </>
          ) : (
            <span className="text-paragraph-xs text-text-soft-400">{t("never")}</span>
          )}
        </div>
        <div className="flex flex-wrap items-center justify-end gap-2">
          <div className="w-36">
            <CSSelect
              title={t("Profile")}
              value={profileId}
              options={profileOptions}
              onChange={setProfileId}
              isSearchable
              searchPlaceholder={t("Search profiles…")}
            />
          </div>
          <Button variant="primary" mode="filled" size="xsmall" leftIcon={<PlayIcon className="size-3.5" />} onClick={() => void runSingle()}>
            {t("Run")}
          </Button>
          <Button
            variant="neutral" mode="stroke" size="xsmall" onlyIcon
            title={t("Project batch")}
            onClick={() => setOpenProject(true)}
          >
            <FolderIcon className="size-3.5" />
          </Button>
          <Button
            variant="neutral" mode="stroke" size="xsmall" onlyIcon
            title={t("Edit")}
            onClick={() => setEditing(true)}
          >
            <EditIcon className="size-3.5" />
          </Button>
          <Button
            variant="error" mode="ghost" size="xsmall" onlyIcon
            disabled={busy}
            title={t("Delete")}
            onClick={() => void remove()}
          >
            <DeleteIcon />
          </Button>
        </div>
      </div>
      {openProject && (
        <ProjectBatchDialog replay={replay} onClose={() => setOpenProject(false)} />
      )}
      {editing && (
        <EditUiReplayDialog replay={replay} onClose={() => setEditing(false)} onSaved={onDeleted} />
      )}
    </div>
  );
}

/** 编辑已保存的流程模板: 改名 / 改描述 (步骤保持不变)。 */
function EditUiReplayDialog({
  replay,
  onClose,
  onSaved,
}: {
  replay: UiReplay;
  onClose: () => void;
  onSaved: () => void;
}) {
  const t = useT();
  const [name, setName] = useState(replay.name);
  const [description, setDescription] = useState(replay.description);
  const [busy, setBusy] = useState(false);

  const save = async () => {
    if (busy) return;
    setBusy(true);
    try {
      await uiReplaySave({
        id: replay.id,
        name: name.trim() || replay.name,
        description,
        steps: replay.steps,
        source_profile_id: replay.source_profile_id,
        source_project_id: replay.source_project_id,
      });
      toast.ok(t("Saved"));
      onSaved();
      onClose();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title={t("Edit flow")}
      subtitle={replay.name}
      confirmLabel={t("Save changes")}
      onConfirm={() => void save()}
      isLoading={busy}
      isDisabled={busy}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
      maxWidthClassName="w-[480px] max-w-[calc(100vw-2rem)]"
    >
      <div className="flex flex-col gap-3 py-4">
        <Field label={t("Flow name")} value={name} onChange={setName} placeholder={replay.name} />
        <Field label={t("Description")} value={description} onChange={setDescription} placeholder={t("Remarks (optional)")} />
        <p className="m-0 text-paragraph-xs text-text-soft-400">
          {t("Steps")}: {replay.steps.length} · {t("Runs")}: {replay.run_count}
        </p>
      </div>
    </DialogModal>
  );
}

/** 项目内批量回放: replay a recorded flow in every profile window of a project
 *  — batch registration / 养号, shared cache hits on every run. */
function ProjectBatchDialog({ replay, onClose }: { replay: UiReplay; onClose: () => void }) {
  const t = useT();
  const [projects, setProjects] = useState<ProjectStats[]>([]);
  const [projectId, setProjectId] = useState("");
  const [concurrency, setConcurrency] = useState("2");
  const [batch, setBatch] = useState<BatchRun | null>(null);
  const [phase, setPhase] = useState<"pick" | "running" | "done">("pick");
  const pollRef = useRef<number | null>(null);

  useEffect(() => {
    void projectsStats().then(setProjects).catch(() => setProjects([]));
    return () => {
      if (pollRef.current) window.clearInterval(pollRef.current);
    };
  }, []);

  const stopPoll = () => {
    if (pollRef.current) {
      window.clearInterval(pollRef.current);
      pollRef.current = null;
    }
  };

  const start = async () => {
    if (!projectId) {
      toast.err(t("Pick a project first"));
      return;
    }
    const conc = Math.max(1, Math.min(16, Math.floor(Number(concurrency)) || 2));
    try {
      const b = await uiReplayProject(projectId, replay.id, conc);
      setBatch(b);
      setPhase("running");
      pollRef.current = window.setInterval(() => {
        void uiReplayBatchStatus(replay.id).then((st) => {
          if (!st) return;
          setBatch(st);
          setPhase(st.running ? "running" : "done");
          if (!st.running) stopPoll();
        }).catch(() => undefined);
      }, 1500);
      toast.ok(t("Batch replay started"));
    } catch (e) {
      toast.err(String(e));
    }
  };

  const stopBatch = async () => {
    stopPoll();
    try {
      await uiReplayBatchStop(replay.id);
      const st = await uiReplayBatchStatus(replay.id);
      if (st) {
        setBatch(st);
        setPhase("done");
      }
      toast.ok(t("Batch replay stopped"));
    } catch (e) {
      toast.err(String(e));
    }
  };

  const abort = async () => {
    stopPoll();
    try {
      await uiReplayBatchStop(replay.id);
    } catch (e) {
      toast.err(String(e));
    }
    onClose();
  };

  const projectOptions = [
    { value: "", label: t("Pick a project first") },
    ...projects.map((p) => ({ value: p.id, label: `${p.name} (${p.profiles})` })),
  ];

  const progress = batch ? (batch.total > 0 ? Math.round((batch.done / batch.total) * 100) : 0) : 0;

  return (
    <DialogModal
      open
      onClose={abort}
      title={`${t("Replay in project")}: ${replay.name}`}
      confirmLabel={phase === "pick" ? t("Start batch replay") : t("Close")}
      onConfirm={phase === "pick" ? () => void start() : onClose}
      cancelLabel={t("Cancel")}
      onCancel={abort}
      maxWidthClassName="w-[560px] max-w-[calc(100vw-2rem)]"
    >
      {phase === "pick" && (
        <div className="flex flex-col gap-3 py-4">
          <p className="m-0 text-paragraph-sm text-text-sub-600">
            {t("Replays the recorded flow in every profile window of the project — each window keeps its own fingerprint and profile cookies, and the shared cache serves every run.")}
          </p>
          <div className="rounded-lg bg-bg-weak-50 p-2.5 text-paragraph-xs text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200">
            <div className="font-medium text-text-strong-950">{replay.name}</div>
            <div>
              {t("Steps")}: {replay.steps.length} · {t("Run count")}: {replay.run_count}
            </div>
          </div>
          <div className="flex items-end gap-3">
            <div className="flex-1">
              <CSSelect
                title={t("Project")}
                value={projectId}
                options={projectOptions}
                onChange={setProjectId}
                isSearchable
                searchPlaceholder={t("Search projects…")}
              />
            </div>
            <div className="w-32">
              <Field
                label={t("Concur. windows")}
                type="number"
                value={concurrency}
                onChange={setConcurrency}
                placeholder="2"
              />
            </div>
          </div>
        </div>
      )}
      {phase !== "pick" && batch && (
        <div className="flex flex-col gap-3 py-4">
          <div className="flex items-center gap-2">
            <div className="h-1.5 min-w-0 flex-1 overflow-hidden rounded-full bg-bg-weak-50">
              <div
                className="h-full rounded-full bg-primary-base transition-all"
                style={{ width: `${progress}%` }}
              />
            </div>
            <span className="text-paragraph-xs tabular-nums text-text-sub-600">
              {batch.done}/{batch.total}
            </span>
          </div>
          <div className="text-paragraph-xs text-text-sub-600">
            {batch.error ? (
              <span className="text-error-base">{batch.error}</span>
            ) : (
              t("ok {n} of {total}", { n: batch.ok_count, total: batch.total })
            )}
          </div>
          <div className="max-h-56 overflow-y-auto rounded-lg bg-bg-weak-50 p-2 ring-1 ring-inset ring-stroke-soft-200">
            {batch.results.length === 0 && (
              <div className="px-1 py-2 text-paragraph-xs text-text-soft-400">{t("Pending…")}</div>
            )}
            {batch.results.map((r) => (
              <div key={r.profile_id} className="flex items-center gap-2 px-1 py-1 text-paragraph-xs">
                <Badge color={r.ok ? "success" : "error"} variant="filled" size="small">{r.ok ? "OK" : "✕"}</Badge>
                <span className="min-w-0 flex-1 truncate font-mono text-[11px] text-text-sub-600">{r.profile_id}</span>
                {r.error && <span className="truncate text-error-base" title={r.error}>{r.error}</span>}
              </div>
            ))}
          </div>
          {phase === "running" && (
            <div className="flex flex-wrap items-center gap-3">
              <Button variant="error" mode="stroke" size="xsmall" leftIcon={<StopIcon className="size-3.5" />} onClick={() => void stopBatch()}>
                {t("Stop batch")}
              </Button>
              <span className="flex items-center gap-2 text-paragraph-xs text-text-sub-600">
                <span className="size-1.5 animate-pulse rounded-full bg-success-base" />
                {t("Replaying…")}
              </span>
            </div>
          )}
        </div>
      )}
    </DialogModal>
  );
}

export function UiReplaysPage() {
  const t = useT();
  const [replays, setReplays] = useState<UiReplay[]>([]);
  const [profiles, setProfiles] = useState<ProfileMeta[]>([]);
  const [search, setSearch] = useState("");
  const [recProfile, setRecProfile] = useState("");
  const [recName, setRecName] = useState("");
  const [recDesc, setRecDesc] = useState("");
  const [recording, setRecording] = useState(false);
  const [recStepCount, setRecStepCount] = useState(0);
  const [recSteps, setRecSteps] = useState<string[]>([]);
  const [saving, setSaving] = useState(false);
  const recRef = useRef(false);
  recRef.current = recording;

  const reload = () => {
    void uiReplaysList().then(setReplays).catch((e) => toast.err(String(e)));
  };
  useEffect(() => {
    reload();
    void profileList().then(setProfiles).catch(() => setProfiles([]));
  }, []);
  useStoreChanged(reload);

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return replays;
    return replays.filter((r) =>
      r.name.toLowerCase().includes(q) ||
      r.description.toLowerCase().includes(q) ||
      r.steps.some((s) => describeStep(s).toLowerCase().includes(q)),
    );
  }, [replays, search]);

  // Poll recorder progress while a session is live.
  useEffect(() => {
    if (!recording || !recProfile) return;
    const timer = window.setInterval(async () => {
      try {
        const info = await uiReplayRecordStatus(recProfile);
        if (info) {
          setRecStepCount(info.step_count);
          setRecSteps(info.steps || []);
        }
      } catch { /* transient */ }
    }, 1000);
    return () => window.clearInterval(timer);
  }, [recording, recProfile]);

  const startRecord = async () => {
    if (!recProfile) {
      toast.err(t("Pick a profile to record in"));
      return;
    }
    try {
      await uiReplayRecordStart(recProfile);
      setRecStepCount(0);
      setRecSteps([]);
      setRecording(true);
      toast.ok(t("Recording — operate the browser window now"));
    } catch (e) {
      toast.err(String(e));
    }
  };

  const stopRecord = async () => {
    if (!recRef.current || !recProfile) return;
    setSaving(true);
    try {
      const saved = await uiReplayRecordStop(recProfile, recName || recProfile, recDesc, null);
      setRecording(false);
      setRecStepCount(0);
      setRecSteps([]);
      setRecName("");
      setRecDesc("");
      toast.ok(`${t("Saved")}: ${saved.name} (${saved.steps.length} ${t("Steps")})`);
      reload();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setSaving(false);
    }
  };

  const profileOptions = [
    { value: "", label: t("Pick a profile to record in") },
    ...profiles.map((p) => ({ value: p.id, label: p.name || p.id })),
  ];

  return (
    <section className="flex flex-col gap-4">
      <Topbar crumbs={["Workspace", "UI replays"]} search={search} onSearch={setSearch} />
      <div className="rounded-12 bg-bg-white-0 p-4 shadow-[var(--shadow-xs)] ring-1 ring-inset ring-stroke-soft-200">
        <div className="mb-3 flex items-center gap-2">
          <Badge color="primary" variant="light" size="small"><RecordIcon /></Badge>
          <h3 className="m-0 text-label-sm font-semibold text-text-strong-950">{t("Record a login / signup flow")}</h3>
        </div>
        <p className="m-0 mb-3 text-paragraph-xs text-text-soft-400">
          {t("Annotate the flow once on one live window, then replay it in every window of a project. Click / fill / scroll / navigation are captured as reusable steps.")}
        </p>
        {!recording ? (
          <div className="flex flex-wrap items-end gap-3">
            <div className="w-64">
              <CSSelect
                title={t("Profile")}
                value={recProfile}
                options={profileOptions}
                onChange={setRecProfile}
                isSearchable
                searchPlaceholder={t("Search profiles…")}
              />
            </div>
            <div className="w-56">
              <Field label={t("Flow name")} value={recName} onChange={setRecName} placeholder={t("e.g. FB signup")} />
            </div>
            <Button variant="primary" mode="filled" leftIcon={<RecordIcon />} onClick={() => void startRecord()}>
              {t("Start recording")}
            </Button>
          </div>
        ) : (
          <div className="flex flex-col gap-3">
            <div className="flex flex-wrap items-end gap-3">
              <div className="w-56">
                <Field label={t("Flow name")} value={recName} onChange={setRecName} placeholder={recProfile} />
              </div>
              <div className="w-64">
                <Field label={t("Description")} value={recDesc} onChange={setRecDesc} placeholder={t("Remarks (optional)")} />
              </div>
              <Button variant="primary" mode="filled" leftIcon={<StopIcon />} disabled={saving} onClick={() => void stopRecord()}>
                {t("Stop & save")}
              </Button>
            </div>
            <div className="flex min-w-0 items-center gap-2 rounded-lg bg-bg-weak-50 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
              <span className="size-2 animate-pulse rounded-full bg-error-base" />
              <span className="text-paragraph-xs font-medium text-text-sub-600">{t("Recording…")}</span>
              <span className="ml-auto shrink-0 text-paragraph-xs tabular-nums text-text-sub-600">{recStepCount} {t("Steps")}</span>
            </div>
            {recSteps.length > 0 && (
              <div className="flex flex-col gap-1 rounded-lg bg-bg-weak-50 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
                <div className="text-subheading-2xs uppercase tracking-wide text-text-soft-400">{t("Live preview")}</div>
                <div className="flex flex-col gap-0.5">
                  {recSteps.slice(-3).map((s, i) => (
                    <div key={i} className="truncate font-mono text-[11px] text-text-sub-600">{s}</div>
                  ))}
                </div>
              </div>
            )}
          </div>
        )}
      </div>

      <div className="rounded-12 bg-bg-white-0 p-4 shadow-[var(--shadow-xs)] ring-1 ring-inset ring-stroke-soft-200">
        <div className={rowClass()}>
          <div className="text-label-xs font-medium uppercase tracking-wide text-text-soft-400">{t("Flow")}</div>
          <div className="text-label-xs font-medium uppercase tracking-wide text-text-soft-400">{t("Steps")}</div>
          <div className="text-label-xs font-medium uppercase tracking-wide text-text-soft-400">{t("Runs")}</div>
          <div className="text-label-xs font-medium uppercase tracking-wide text-text-soft-400">{t("Last run")}</div>
          <div className="text-right text-label-xs font-medium uppercase tracking-wide text-text-soft-400">{t("Actions")}</div>
        </div>
        {replays.length === 0 ? (
          <div className="px-2 py-8 text-center text-paragraph-sm text-text-soft-400">
            {t("No UI replays yet — record one above, then replay it in every window of a project.")}
          </div>
        ) : filtered.length === 0 ? (
          <div className="px-2 py-8 text-center text-paragraph-sm text-text-soft-400">
            {t("No matching replays")}
          </div>
        ) : (
          filtered.map((r) => <RunRow key={r.id} replay={r} profiles={profiles} onDeleted={reload} />)
        )}
      </div>
    </section>
  );
}
