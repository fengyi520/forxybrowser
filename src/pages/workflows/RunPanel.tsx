import { useMemo } from "react";

import { Badge, EmptyState, Panel } from "../../shared/ui";
import { PlayIcon, TimerIcon } from "../../shared/icons";
import { useT } from "../../shared/i18n";
import { useWorkflows, RUN_STATUS_COLOR, type RunRecord, type RunState } from "../../entities/workflow";
import { shortStamp } from "./index";

/// Live progress plus the run history for the open workflow.
///
/// A run is not a black box: this is where a node's input, output, duration and
/// error become readable without opening a log file. The live block is driven
/// by `workflow-run` events, the list under it by the stored records.
export function RunPanel({ workflowId }: { workflowId: string }) {
  const t = useT();
  const runs = useWorkflows((s) => s.runs);
  const history = useWorkflows((s) => s.history);
  const historyLoading = useWorkflows((s) => s.historyLoading);
  const stop = useWorkflows((s) => s.stop);
  const pause = useWorkflows((s) => s.pause);
  const setInspectRun = useWorkflows((s) => s.setInspectRun);
  const clearHistory = useWorkflows((s) => s.clearHistory);

  const live = useMemo(
    () => Object.values(runs).filter((r) => r.workflow_id === workflowId),
    [runs, workflowId],
  );
  const mine = useMemo(
    () => history.filter((h) => h.workflow_id === workflowId),
    [history, workflowId],
  );

  return (
    <div className="flex flex-col gap-2">
      {live.map((r) => (
        <LiveRun key={r.run_id} run={r} onStop={() => void stop(r.run_id)} onPause={() => void pause(r.run_id, !r.paused)} />
      ))}

      <Panel className="max-h-64 overflow-y-auto">
        {historyLoading ? (
          <p className="px-4 py-3 text-paragraph-xs text-text-soft-400">{t("Loading runs…")}</p>
        ) : mine.length === 0 ? (
          <EmptyState
            icon={<PlayIcon className="size-5" />}
            title={t("No runs yet")}
            description={t("Press Run to execute the saved graph. Every node's input, output, duration and error is recorded here.")}
          />
        ) : (
          <>
            <div className="flex items-center gap-2 border-b border-stroke-soft-200 px-3 py-2">
              <span className="text-label-xs font-medium text-text-strong-950">{t("Run history")}</span>
              <Badge color="gray" variant="lighter" size="small">
                {mine.length}
              </Badge>
              <button
                type="button"
                className="ml-auto text-paragraph-xs text-text-soft-400 hover:text-text-strong-950"
                onClick={() => void clearHistory(workflowId)}
              >
                {t("Clear")}
              </button>
            </div>
            <ul className="divide-y divide-stroke-soft-200">
              {mine.map((r) => (
                <RunRow key={r.id} run={r} onOpen={() => setInspectRun(r.id)} />
              ))}
            </ul>
          </>
        )}
      </Panel>
    </div>
  );
}

function LiveRun({ run, onStop, onPause }: { run: RunState; onStop: () => void; onPause: () => void }) {
  const t = useT();
  return (
    <Panel className="p-3">
      <div className="flex flex-wrap items-center gap-2">
        <TimerIcon className="size-4 animate-spin text-[var(--color-primary-base)]" />
        <span className="text-label-xs font-medium text-text-strong-950">
          {t("Running")} · {run.node_title || t("starting…")}
        </span>
        <Badge color="gray" variant="lighter" size="small">
          {run.step_index}/{run.step_total}
        </Badge>
        {run.paused && (
          <Badge color="warning" variant="lighter" size="small">
            {t("paused")}
          </Badge>
        )}
        <div className="ml-auto flex items-center gap-1">
          <button type="button" className="text-paragraph-xs text-text-sub-600 hover:text-text-strong-950" onClick={onPause}>
            {run.paused ? t("Resume") : t("Pause")}
          </button>
          <button type="button" className="text-paragraph-xs text-[var(--color-error)]" onClick={onStop}>
            {t("Stop")}
          </button>
        </div>
      </div>
      {run.log.length > 0 && (
        <pre className="mt-2 max-h-32 overflow-y-auto whitespace-pre-wrap rounded-lg bg-bg-weak-50 p-2 text-[11px] leading-5 text-text-sub-600">
          {run.log.slice(-30).join("\n")}
        </pre>
      )}
    </Panel>
  );
}

function RunRow({ run, onOpen }: { run: RunRecord; onOpen: () => void }) {
  const t = useT();
  return (
    <li>
      <button type="button" className="flex w-full items-center gap-2 px-3 py-2 text-left hover:bg-bg-weak-50" onClick={onOpen}>
        <Badge color={RUN_STATUS_COLOR[run.status]} variant="lighter" size="small" dot>
          {t(run.status)}
        </Badge>
        <span className="text-paragraph-xs text-text-sub-600">
          {run.started_at ? shortStamp(run.started_at) : ""}
        </span>
        <span className="text-paragraph-xs text-text-soft-400">
          {run.steps.length} {t("nodes")} · {Math.round(run.duration_ms)} ms
          {run.rows > 0 ? ` · ${run.rows} ${t("rows")}` : ""}
        </span>
        {run.error && (
          <span className="ml-auto max-w-[280px] truncate text-[11px] text-[var(--color-error)]" title={run.error}>
            {run.error}
          </span>
        )}
      </button>
    </li>
  );
}
