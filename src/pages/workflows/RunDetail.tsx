import { useEffect, useState } from "react";
import { Button } from "@proxyshard/shardx-ui-kit";
import { Badge, EmptyState, Panel } from "../../shared/ui";
import { CloseIcon, CopyIcon } from "../../shared/icons";
import { clip } from "../../shared/lib/clipboard";
import { toast } from "../../shared/lib/toast";
import { useT } from "../../shared/i18n";
import { useWorkflows, RUN_STATUS_COLOR, type NodeRun, type RunRecord } from "../../entities/workflow";
import { workflowRunGet } from "../../entities/workflow";
import { shortStamp } from "./index";

/// Detail view for one stored run: the node-by-node trace.
///
/// Every step keeps what it was given, what it produced and how long it took,
/// which is what turns "the batch failed" into "node 12's selector matched
/// nothing, here is the URL it was on".
export function RunDetail({ runId, onClose }: { runId: string; onClose: () => void }) {
  const t = useT();
  const history = useWorkflows((s) => s.history);
  const [record, setRecord] = useState<RunRecord | null>(history.find((h) => h.id === runId) ?? null);
  const [openNode, setOpenNode] = useState<string | null>(null);

  useEffect(() => {
    if (record && record.id === runId) return;
    void workflowRunGet(runId).then((rec) => setRecord(rec));
  }, [runId, record]);

  return (
    <div className="fixed inset-0 z-50 flex justify-end bg-black/20" onClick={onClose}>
      <aside
        className="flex h-full w-[560px] flex-col border-l border-stroke-soft-200 bg-bg-white-0 shadow-[var(--shadow-lg)]"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2 border-b border-stroke-soft-200 px-4 py-3">
          <div className="min-w-0 flex-1">
            <p className="truncate text-label-sm font-semibold text-text-strong-950">
              {record ? record.workflow_name : t("Loading run…")}
            </p>
            {record && (
              <p className="text-paragraph-xs text-text-soft-400">
                {record.started_at ? shortStamp(record.started_at) : ""} · {record.trigger} · v{record.version}
                {record.profile_id ? ` · ${record.profile_id.slice(0, 8)}` : ""}
              </p>
            )}
          </div>
          {record && (
            <Badge color={RUN_STATUS_COLOR[record.status]} variant="lighter" size="small" dot>
              {t(record.status)}
            </Badge>
          )}
          <Button variant="neutral" mode="ghost" size="xsmall" aria-label={t("Close")} onClick={onClose}>
            <CloseIcon className="size-4" />
          </Button>
        </div>

        {!record ? (
          <EmptyState icon={<CloseIcon className="size-5" />} title={t("Run not found")} description={t("It may have been trimmed from the history.")} />
        ) : (
          <div className="min-h-0 flex-1 overflow-y-auto">
            {record.error && (
              <div className="m-4 rounded-lg bg-[var(--color-error-background)] px-3 py-2 text-paragraph-xs text-[var(--color-error)]">
                {record.error}
              </div>
            )}

            <div className="grid grid-cols-3 gap-3 px-4 py-3">
              <Fact label={t("Nodes run")} value={String(record.steps.length)} />
              <Fact label={t("Duration")} value={`${Math.round(record.duration_ms)} ms`} />
              <Fact label={t("Rows")} value={String(record.rows)} />
            </div>

            <Section title={t("Steps")}>
              <ul className="divide-y divide-stroke-soft-200">
                {record.steps.map((step, i) => (
                  <StepRow
                    key={`${step.node_id}-${i}`}
                    step={step}
                    index={i}
                    open={openNode === `${step.node_id}-${i}`}
                    onToggle={() =>
                      setOpenNode(openNode === `${step.node_id}-${i}` ? null : `${step.node_id}-${i}`)
                    }
                  />
                ))}
              </ul>
            </Section>

            {record.log.length > 0 && (
              <Section title={t("Log")}>
                <pre className="max-h-64 overflow-y-auto whitespace-pre-wrap px-4 py-2 text-[11px] leading-5 text-text-sub-600">
                  {record.log.join("\n")}
                </pre>
              </Section>
            )}

            {Object.keys(record.variables).length > 0 && (
              <Section
                title={t("Final variables")}
                action={
                  <Button
                    variant="neutral"
                    mode="ghost"
                    size="xsmall"
                    leftIcon={<CopyIcon className="size-3.5" />}
                    onClick={async () => {
                      const ok = await clip.write(JSON.stringify(record.variables, null, 2));
                      if (ok) toast.ok(t("Copied"));
                    }}
                  >
                    {t("Copy")}
                  </Button>
                }
              >
                <pre className="max-h-64 overflow-y-auto whitespace-pre-wrap px-4 py-2 text-[11px] leading-5 text-text-sub-600">
                  {JSON.stringify(record.variables, null, 2)}
                </pre>
              </Section>
            )}
          </div>
        )}
      </aside>
    </div>
  );
}

function StepRow({
  step,
  index,
  open,
  onToggle,
}: {
  step: NodeRun;
  index: number;
  open: boolean;
  onToggle: () => void;
}) {
  const t = useT();
  return (
    <li>
      <button type="button" className="flex w-full items-center gap-2 px-4 py-2 text-left hover:bg-bg-weak-50" onClick={onToggle}>
        <span className="w-6 shrink-0 text-paragraph-xs text-text-soft-400">{index + 1}</span>
        <Badge
          color={step.status === "ok" ? "success" : step.status === "skipped" ? "gray" : "error"}
          variant="lighter"
          size="small"
        >
          {t(step.status)}
        </Badge>
        <span className="min-w-0 flex-1 truncate text-label-xs text-text-strong-950">
          {step.title || step.kind}
        </span>
        {step.port !== "out" && step.status === "ok" && (
          <span className="text-[11px] text-text-soft-400">→ {step.port}</span>
        )}
        <span className="shrink-0 text-paragraph-xs text-text-soft-400">{step.duration_ms} ms</span>
      </button>

      {open && (
        <div className="bg-bg-weak-50 px-4 py-2">
          {step.error && (
            <p className="mb-2 text-[11px] text-[var(--color-error)]">{step.error}</p>
          )}
          {step.url && (
            <p className="mb-2 truncate text-[11px] text-text-soft-400" title={step.url}>
              {t("on")} {step.url}
            </p>
          )}
          <JsonBlock label={t("Input")} value={step.input} />
          <JsonBlock label={t("Output")} value={step.output} />
        </div>
      )}
    </li>
  );
}

function JsonBlock({ label, value }: { label: string; value: unknown }) {
  const empty = value === null || value === undefined || (typeof value === "object" && Object.keys(value ?? {}).length === 0);
  if (empty) return null;
  return (
    <div className="mb-1.5">
      <p className="text-[10px] uppercase tracking-wide text-text-soft-400">{label}</p>
      <pre className="max-h-40 overflow-auto whitespace-pre-wrap break-all rounded bg-bg-white-0 p-2 text-[11px] leading-4 text-text-sub-600">
        {JSON.stringify(value, null, 2)}
      </pre>
    </div>
  );
}

function Fact({ label, value }: { label: string; value: string }) {
  return (
    <div className="rounded-lg bg-bg-weak-50 px-3 py-2">
      <p className="text-[10px] uppercase tracking-wide text-text-soft-400">{label}</p>
      <p className="text-label-xs font-medium text-text-strong-950">{value}</p>
    </div>
  );
}

function Section({
  title,
  action,
  children,
}: {
  title: string;
  action?: React.ReactNode;
  children: React.ReactNode;
}) {
  return (
    <Panel className="mx-4 mb-3">
      <div className="flex items-center gap-2 border-b border-stroke-soft-200 px-4 py-2">
        <span className="text-label-xs font-medium text-text-strong-950">{title}</span>
        {action && <span className="ml-auto">{action}</span>}
      </div>
      {children}
    </Panel>
  );
}
