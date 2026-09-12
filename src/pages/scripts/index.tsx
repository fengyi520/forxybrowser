import { useEffect, useMemo } from "react";
import { Button } from "@proxyshard/shardx-ui-kit";
import { Topbar } from "../../shared/ui/Topbar";
import { Metric } from "../../shared/ui/Metric";
import Badge from "../../shared/ui/Badge";
import { AddIcon, DeleteIcon, EditIcon, PlayIcon, StopIcon, RecordIcon } from "../../shared/icons";
import { useT } from "../../shared/i18n";
import { useStoreChanged } from "../../shared/hooks/useStoreChanged";
import { describeStep, emptyScript, useScripts, type Script, type Step } from "../../entities/script";
import { fmtAgo } from "../../entities/schedule";
import { ScriptEditor } from "./ScriptEditor";
import { RecordDialog } from "./RecordDialog";
import { RunDialog } from "./RunDialog";

function ScriptRow({ script }: { script: Script }) {
  const t = useT();
  const setEditing = useScripts((s) => s.setEditing);
  const setRunOpen = useScripts((s) => s.setRunOpen);
  const remove = useScripts((s) => s.remove);
  const stopRun = useScripts((s) => s.stopRun);
  const runningById = useScripts((s) => s.runningById);
  const profileName = useScripts((s) => s.profileName);

  const runningOn = Object.values(runningById).find((st) => st.script_id === script.id && st.running);
  const stepPreview = useMemo(
    () => script.steps.slice(0, 2).map((s) => describeStep(s)).join(" · "),
    [script.steps],
  );

  return (
    <div className="relative border-t border-stroke-soft-200 first:border-t-0">
      <div className="sc-cols transition-colors hover:bg-bg-weak-50">
        <div className="min-w-0">
          <div className="flex min-w-0 items-center gap-2">
            <span className="truncate text-label-sm text-text-strong-950">{script.name || t("Untitled")}</span>
            {runningOn && (
              <Badge color="success" variant="filled" size="small" dot title={profileName(runningOn.profile_id)}>
                {t("running")}
              </Badge>
            )}
          </div>
          {script.description && <div className="mt-0.5 truncate text-paragraph-xs text-text-soft-400">{script.description}</div>}
          {script.steps.length > 0 && (
            <div className="mt-0.5 truncate font-mono text-[11px] text-text-sub-600" title={script.steps.map((s) => describeStep(s)).join("\n")}>
              {stepPreview}
            </div>
          )}
        </div>
        <div>
          <Badge color="primary" variant="light" size="small">{script.steps.length}</Badge>
        </div>
        <div className="text-paragraph-sm tabular-nums text-text-sub-600">{script.run_count}</div>
        <div className="min-w-0">
          {script.last_run_at ? (
            <>
              <div className="text-paragraph-xs text-text-sub-600">{fmtAgo(script.last_run_at, t)}</div>
              {script.last_run_result && (
                <div
                  className={`mt-0.5 truncate text-paragraph-xs ${script.last_run_result.includes("failed") ? "text-error-base" : "text-text-soft-400"}`}
                  title={script.last_run_result}
                >
                  {script.last_run_result}
                </div>
              )}
            </>
          ) : (
            <span className="text-paragraph-xs text-text-soft-400">{t("never")}</span>
          )}
        </div>
        <div className="flex justify-end gap-1">
          {runningOn ? (
            <Button variant="error" mode="filled" size="xsmall" onClick={() => stopRun(runningOn.profile_id)} title={t("Stop")} leftIcon={<StopIcon />}>
              {t("Stop")}
            </Button>
          ) : (
            <Button variant="primary" mode="filled" size="xsmall" onClick={() => setRunOpen(script)} title={t("Run script")} leftIcon={<PlayIcon />}>
              {t("Run")}
            </Button>
          )}
          <Button variant="neutral" mode="stroke" size="xsmall" onlyIcon onClick={() => setEditing(script)} title={t("Edit")} leftIcon={<EditIcon />} />
          <Button variant="neutral" mode="stroke" size="xsmall" onlyIcon onClick={() => remove(script)} title={t("Delete")} leftIcon={<DeleteIcon />} />
        </div>
      </div>
    </div>
  );
}

function ScriptsToolbar() {
  const t = useT();
  const setEditing = useScripts((s) => s.setEditing);
  const setRecordingOpen = useScripts((s) => s.setRecordingOpen);
  return (
    <div className="flex flex-wrap items-center gap-2">
      <Button variant="neutral" mode="stroke" size="small" leftIcon={<RecordIcon className="size-4" />} onClick={() => setRecordingOpen(true)}>
        {t("Record")}
      </Button>
      <Button variant="primary" mode="filled" size="small" leftIcon={<AddIcon className="size-4" />} onClick={() => setEditing(emptyScript())}>
        {t("New script")}
      </Button>
    </div>
  );
}

export function ScriptsPage() {
  const t = useT();
  const init = useScripts((s) => s.init);
  const reload = useScripts((s) => s.reload);
  const refreshRunning = useScripts((s) => s.refreshRunning);
  const scripts = useScripts((s) => s.scripts);
  const search = useScripts((s) => s.search);
  const setSearch = useScripts((s) => s.setSearch);
  const editing = useScripts((s) => s.editing);
  const setEditing = useScripts((s) => s.setEditing);
  const recordingOpen = useScripts((s) => s.recordingOpen);
  const setRecordingOpen = useScripts((s) => s.setRecordingOpen);
  const runOpen = useScripts((s) => s.runOpen);
  const setRunOpen = useScripts((s) => s.setRunOpen);
  const runningById = useScripts((s) => s.runningById);

  useEffect(() => { void init(); }, [init]);
  useStoreChanged(reload);
  useEffect(() => {
    void refreshRunning();
    const timer = setInterval(() => void refreshRunning(), 2000);
    return () => clearInterval(timer);
  }, [refreshRunning]);

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return scripts;
    return scripts.filter((s) =>
      s.name.toLowerCase().includes(q) ||
      s.description.toLowerCase().includes(q) ||
      s.steps.some((st) => describeStep(st).toLowerCase().includes(q)),
    );
  }, [scripts, search]);

  const totalSteps = scripts.reduce((n, s) => n + s.steps.length, 0);
  const runningCount = Object.values(runningById).filter((st) => st.running).length;

  const onRecorded = (steps: Step[]) => {
    setRecordingOpen(false);
    setEditing({ ...emptyScript(), name: "", description: "", steps });
  };

  return (
    <section className="flex flex-col">
      <Topbar crumbs={["Workspace", "Scripts"]} search={search} onSearch={setSearch} />
      <div className="mb-3.5 flex items-end justify-between gap-4">
        <h1 className="m-0 text-title-h5 text-text-strong-950">{t("Scripts")}</h1>
        <ScriptsToolbar />
      </div>
      <div className="mb-4 grid grid-cols-3 gap-[10px]">
        <Metric label={t("Scripts")} value={String(scripts.length)} />
        <Metric label={t("Total steps")} value={String(totalSteps)} />
        <Metric label={t("Running now")} value={String(runningCount)} accent pulse={runningCount > 0} />
      </div>

      <div className="overflow-hidden rounded-12 bg-bg-white-0 shadow-[var(--shadow-xs)] ring-1 ring-inset ring-stroke-soft-200">
        <div className="sc-cols w-full border-b border-stroke-soft-200 bg-bg-weak-50 text-subheading-2xs text-text-soft-400">
          <div>{t("Script")}</div>
          <div>{t("Steps")}</div>
          <div>{t("Runs")}</div>
          <div>{t("Last run")}</div>
          <div className="text-right">{t("Actions")}</div>
        </div>
        {filtered.map((s) => <ScriptRow key={s.id} script={s} />)}
        {scripts.length === 0 && (
          <div className="flex flex-col items-center gap-2.5 px-6 py-14 text-center">
            <div className="grid size-14 place-items-center rounded-[14px] bg-primary-alpha-10 text-primary-base ring-1 ring-inset ring-primary-alpha-24">
              <span className="text-title-h3">🤖</span>
            </div>
            <h3 className="m-0 text-label-sm text-text-strong-950">{t("No scripts yet")}</h3>
            <p className="m-0 max-w-[420px] text-paragraph-sm text-text-sub-600">
              {t("Record a flow once in a real browser window, then replay it on any environment — scheduled or from the REST API.")}
            </p>
          </div>
        )}
        {scripts.length > 0 && filtered.length === 0 && (
          <div className="px-6 py-10 text-center text-paragraph-sm text-text-soft-400">
            {t("No scripts match the current filters.")}
          </div>
        )}
      </div>

      {editing && <ScriptEditor initial={editing} onClose={() => setEditing(null)} />}
      {recordingOpen && <RecordDialog onDone={onRecorded} onClose={() => setRecordingOpen(false)} />}
      {runOpen && <RunDialog script={runOpen} onClose={() => setRunOpen(null)} />}
    </section>
  );
}