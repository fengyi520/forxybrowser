import { useEffect, useRef, useState } from "react";
import { Button, DialogModal } from "@proxyshard/shardx-ui-kit";
import Badge from "../../shared/ui/Badge";
import { CSSelect } from "../../shared/ui/CSSelect";
import { Field } from "../../shared/ui/Field";
import { StopIcon } from "../../shared/icons";
import { useT } from "../../shared/i18n";
import { toast } from "../../shared/lib/toast";
import type { ProjectStats } from "../../entities/projects";
import {
  uiReplayBatchStatus,
  uiReplayBatchStop,
  uiReplayProject,
  uiReplaysList,
  type BatchRun,
  type UiReplay,
} from "../../entities/ui-replays";

/// 项目内回放: replay a recorded UI flow in every profile window of a project
///  (批量注册 / 养号 — shared cache hits on every run).
export function ReplayInProjectDialog({
  project,
  onClose,
}: {
  project: ProjectStats;
  onClose: () => void;
}) {
  const t = useT();
  const [replays, setReplays] = useState<UiReplay[]>([]);
  const [replayId, setReplayId] = useState("");
  const [concurrency, setConcurrency] = useState("2");
  const [batch, setBatch] = useState<BatchRun | null>(null);
  const [phase, setPhase] = useState<"pick" | "running" | "done">("pick");
  const pollRef = useRef<number | null>(null);

  useEffect(() => {
    void uiReplaysList()
      .then((rs) => {
        setReplays(rs);
        if (rs.length === 1) setReplayId(rs[0].id);
      })
      .catch(() => setReplays([]));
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
    if (!replayId) {
      toast.err(t("Pick a replay first"));
      return;
    }
    const conc = Math.max(1, Math.min(16, Math.floor(Number(concurrency)) || 2));
    try {
      const b = await uiReplayProject(project.id, replayId, conc);
      setBatch(b);
      setPhase("running");
      pollRef.current = window.setInterval(() => {
        void uiReplayBatchStatus(replayId)
          .then((st) => {
            if (!st) return;
            setBatch(st);
            setPhase(st.running ? "running" : "done");
            if (!st.running) stopPoll();
          })
          .catch(() => undefined);
      }, 1500);
      toast.ok(t("Batch replay started"));
    } catch (e) {
      toast.err(String(e));
    }
  };

  const stop = async () => {
    try {
      await uiReplayBatchStop(replayId);
      toast.ok(t("Batch replay stopped"));
      const st = await uiReplayBatchStatus(replayId);
      if (st) {
        setBatch(st);
        setPhase("done");
      }
      stopPoll();
    } catch (e) {
      toast.err(String(e));
    }
  };

  const close = async () => {
    stopPoll();
    if (phase === "running") {
      try {
        await uiReplayBatchStop(replayId);
      } catch {
        // ignore — dialog is closing anyway
      }
    }
    onClose();
  };

  const progress = batch ? (batch.total > 0 ? Math.round((batch.done / batch.total) * 100) : 0) : 0;
  const replayOptions = [
    { value: "", label: t("Pick a replay first") },
    ...replays.map((r) => ({
      value: r.id,
      label: `${r.name} (${r.steps.length} ${t("Steps")})`,
    })),
  ];

  return (
    <DialogModal
      open
      onClose={onClose}
      title={`${t("Replay in project")}: ${project.name}`}
      confirmLabel={phase === "pick" ? t("Start batch replay") : t("Close")}
      onConfirm={phase === "pick" ? () => void start() : () => void close()}
      cancelLabel={t("Cancel")}
      onCancel={() => void close()}
      hideCancel={phase !== "pick"}
    >
      <div className="flex flex-col gap-3 py-4">
        {phase === "pick" && (
          <div className="flex flex-col gap-3">
            <p className="m-0 text-paragraph-sm text-text-sub-600">
              {t("Replays the recorded flow in every profile window of the project — each window keeps its own fingerprint and profile cookies, and the shared cache serves every run.")}
            </p>
            <div className="rounded-lg bg-bg-weak-50 p-2.5 text-paragraph-xs text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200">
              <div className="font-medium text-text-strong-950">{project.name}</div>
              <div>
                {t("Profiles in project")}: {project.profiles} · {t("Running")}: {project.running}
              </div>
            </div>
            {replays.length === 0 ? (
              <p className="m-0 text-paragraph-xs text-text-soft-400">
                {t("No UI replays yet — record one on the UI replays page first.")}
              </p>
            ) : (
              <div className="flex items-end gap-3">
                <div className="flex-1">
                  <CSSelect
                    title={t("Flow")}
                    value={replayId}
                    options={replayOptions}
                    onChange={setReplayId}
                    isSearchable
                    searchPlaceholder={t("Search flows…")}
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
            )}
          </div>
        )}
        {phase !== "pick" && batch && (
          <div className="flex flex-col gap-3">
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
              <div className="flex items-center gap-3">
                <Button variant="error" mode="stroke" size="xsmall" leftIcon={<StopIcon className="size-3.5" />} onClick={() => void stop()}>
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
      </div>
    </DialogModal>
  );
}
