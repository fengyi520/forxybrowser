import { useEffect, useMemo, useRef, useState } from "react";
import { Button, DialogModal, Select, Textarea } from "@proxyshard/shardx-ui-kit";
import { Field } from "../../shared/ui/Field";
import {
  Badge,
  CardHead,
  EmptyState,
  Metric,
  PageHead,
  Panel,
  StatsRow,
  Topbar,
} from "../../shared/ui";
import {
  AddIcon,
  DeleteIcon,
  DownloadIcon,
  EditIcon,
  PlayIcon,
  RestoreIcon,
  StopIcon,
  UploadIcon,
} from "../../shared/icons";
import { useT } from "../../shared/i18n";
import { useStoreChanged } from "../../shared/hooks/useStoreChanged";
import { useProfile } from "../../entities/profile";
import { useWorkflows, RUN_STATUS_COLOR, type RunRecord, type Workflow } from "../../entities/workflow";
import { Designer } from "./Designer";
import { RunDetail } from "./RunDetail";

/// RPA workflows (可视化编排).
///
/// The list screen is a launcher and a scoreboard; the designer is where the
/// graph is built. Both are on this page so a run started from a row can be
/// watched without losing the row.
export function WorkflowsPage() {
  const t = useT();
  const init = useWorkflows((s) => s.init);
  const reload = useWorkflows((s) => s.reload);
  const installEvents = useWorkflows((s) => s.installEvents);
  const workflows = useWorkflows((s) => s.workflows);
  const runs = useWorkflows((s) => s.runs);
  const search = useWorkflows((s) => s.search);
  const setSearch = useWorkflows((s) => s.setSearch);
  const newWorkflow = useWorkflows((s) => s.newWorkflow);
  const draft = useWorkflows((s) => s.draft);
  const history = useWorkflows((s) => s.history);
  const inspectRunId = useWorkflows((s) => s.inspectRunId);
  const setInspectRun = useWorkflows((s) => s.setInspectRun);
  const importData = useWorkflows((s) => s.importData);

  const [importOpen, setImportOpen] = useState(false);

  useEffect(() => {
    void init();
    const un = installEvents();
    return un;
  }, [init, installEvents]);
  useStoreChanged(reload);

  const runningCount = Object.keys(runs).length;
  const okCount = useMemo(
    () => workflows.reduce((n, w) => n + (w.last_run_result === "success" ? 1 : 0), 0),
    [workflows],
  );

  if (draft) return <Designer />;

  return (
    <section className="flex flex-col">
      <Topbar crumbs={["Automation", "Workflows"]} search={search} onSearch={setSearch} />
      <PageHead
        title={t("Workflows")}
        description={t("Build a browser flow as a graph: pick elements and nodes, branch on conditions, loop over data, and wait on an email code. Runs report every node's input, output and duration.")}
        actions={
          <div className="flex items-center gap-2">
            <Button
              variant="neutral"
              mode="stroke"
              size="small"
              leftIcon={<UploadIcon className="size-4" />}
              onClick={() => setImportOpen(true)}
            >
              {t("Import")}
            </Button>
            <Button
              variant="primary"
              mode="filled"
              size="small"
              leftIcon={<AddIcon className="size-4" />}
              onClick={newWorkflow}
            >
              {t("New workflow")}
            </Button>
          </div>
        }
      />

      <StatsRow cols={4}>
        <Metric label={t("Workflows")} value={String(workflows.length)} />
        <Metric label={t("Running now")} value={String(runningCount)} accent={runningCount > 0} />
        <Metric label={t("Last run passed")} value={String(okCount)} />
        <Metric label={t("Runs kept")} value={String(history.length)} />
      </StatsRow>

      <WorkflowTable />

      {inspectRunId && <RunDetail runId={inspectRunId} onClose={() => setInspectRun(null)} />}
      {importOpen && (
        <ImportDialog
          onClose={() => setImportOpen(false)}
          onImport={async (json, rename) => {
            await importData(json, rename);
            setImportOpen(false);
          }}
        />
      )}
    </section>
  );
}

function WorkflowTable() {
  const t = useT();
  const workflows = useWorkflows((s) => s.workflows);
  const search = useWorkflows((s) => s.search);
  const runs = useWorkflows((s) => s.runs);
  const remove = useWorkflows((s) => s.remove);
  const duplicate = useWorkflows((s) => s.duplicate);
  const run = useWorkflows((s) => s.run);
  const stop = useWorkflows((s) => s.stop);
  const exportData = useWorkflows((s) => s.exportData);
  const setInspectRun = useWorkflows((s) => s.setInspectRun);
  const loadHistory = useWorkflows((s) => s.loadHistory);
  const history = useWorkflows((s) => s.history);

  const profiles = useProfile((s) => s.profiles);
  const [runFor, setRunFor] = useState<Workflow | null>(null);

  const rows = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return workflows;
    return workflows.filter(
      (w) =>
        w.name.toLowerCase().includes(q) ||
        w.description.toLowerCase().includes(q) ||
        w.tags.some((tag) => tag.toLowerCase().includes(q)),
    );
  }, [workflows, search]);

  const runForWorkflow = (id: string) =>
    Object.values(runs).filter((r) => r.workflow_id === id);

  const lastRun = (id: string): RunRecord | undefined => history.find((h) => h.workflow_id === id);

  const download = async (wf: Workflow) => {
    const json = await exportData(wf.id);
    const blob = new Blob([json], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `${wf.name.replace(/[^\w.-]+/g, "_")}.workflow.json`;
    a.click();
    URL.revokeObjectURL(url);
  };

  return (
    <Panel>
      <CardHead
        title={t("All workflows")}
        count={rows.length}
        actions={
          <Button
            variant="neutral"
            mode="stroke"
            size="xsmall"
            onClick={() => void loadHistory()}
          >
            {t("Refresh runs")}
          </Button>
        }
      />
      {rows.length === 0 ? (
        <EmptyState
          icon={<PlayIcon className="size-5" />}
          title={t("No workflows yet")}
          description={t("A workflow starts with a trigger node and ends wherever you stop connecting. The palette has generic, browser, page, control-flow, data and mailbox nodes.")}
        />
      ) : (
        <div className="overflow-x-auto">
          <table className="w-full border-collapse text-left">
            <thead>
              <tr className="border-b border-stroke-soft-200 text-paragraph-xs text-text-soft-400">
                <th className="px-3 py-2 font-medium">{t("Workflow")}</th>
                <th className="px-3 py-2 font-medium">{t("Graph")}</th>
                <th className="px-3 py-2 font-medium">{t("Version")}</th>
                <th className="px-3 py-2 font-medium">{t("Last run")}</th>
                <th className="px-3 py-2 text-right font-medium">{t("Actions")}</th>
              </tr>
            </thead>
            <tbody>
              {rows.map((wf) => {
                const live = runForWorkflow(wf.id);
                const past = lastRun(wf.id);
                return (
                  <tr key={wf.id} className="border-b border-stroke-soft-200 last:border-0 hover:bg-bg-weak-50">
                    <td className="max-w-[320px] px-3 py-2 align-top">
                      <button
                        type="button"
                        className="text-left"
                        onClick={() => void open(wf.id)}
                      >
                        <span className="block truncate text-label-xs font-medium text-text-strong-950 hover:underline">
                          {wf.name}
                        </span>
                      </button>
                      {wf.description && (
                        <span className="block truncate text-paragraph-xs text-text-soft-400">
                          {wf.description}
                        </span>
                      )}
                      {wf.tags.length > 0 && (
                        <span className="mt-1 flex flex-wrap gap-1">
                          {wf.tags.slice(0, 4).map((tag) => (
                            <Badge key={tag} color="gray" variant="lighter" size="small">
                              {tag}
                            </Badge>
                          ))}
                        </span>
                      )}
                    </td>
                    <td className="px-3 py-2 align-top text-paragraph-xs text-text-sub-600">
                      {t("{nodes} nodes · {edges} links", { nodes: wf.nodes.length, edges: wf.edges.length })}
                      {wf.status === "published" && (
                        <div className="mt-1">
                          <Badge color="primary" variant="lighter" size="small">
                            {t("published")}
                          </Badge>
                        </div>
                      )}
                    </td>
                    <td className="px-3 py-2 align-top text-paragraph-xs text-text-sub-600">
                      v{wf.version}
                      {wf.versions.length > 0 && (
                        <span className="text-text-soft-400"> · {t("{n} kept", { n: wf.versions.length })}</span>
                      )}
                    </td>
                    <td className="px-3 py-2 align-top">
                      {live.length > 0 ? (
                        <div className="flex flex-col gap-1">
                          {live.map((r) => (
                            <button
                              key={r.run_id}
                              type="button"
                              className="flex items-center gap-1.5 text-left text-paragraph-xs text-[var(--color-primary-base)]"
                              onClick={() => setInspectRun(r.run_id)}
                            >
                              <span className="size-1.5 animate-pulse rounded-full bg-current" />
                              {t("running node {n}/{total}", { n: r.step_index, total: r.step_total })}
                            </button>
                          ))}
                        </div>
                      ) : past ? (
                        <button
                          type="button"
                          className="flex flex-col items-start gap-0.5 text-left"
                          onClick={() => setInspectRun(past.id)}
                        >
                          <Badge color={RUN_STATUS_COLOR[past.status]} variant="lighter" size="small" dot>
                            {t(past.status)}
                          </Badge>
                          <span className="text-paragraph-xs text-text-soft-400">
                            {past.started_at ? shortStamp(past.started_at) : ""} · {past.steps.length} {t("nodes")}
                          </span>
                        </button>
                      ) : (
                        <span className="text-paragraph-xs text-text-soft-400">
                          {t("never run")} ({wf.run_count} {t("total")})
                        </span>
                      )}
                    </td>
                    <td className="px-3 py-2 align-top">
                      <div className="flex items-center justify-end gap-1">
                        {live.length > 0 ? (
                          <Button
                            variant="neutral"
                            mode="stroke"
                            size="xsmall"
                            leftIcon={<StopIcon className="size-4" />}
                            onClick={() => void stop(live[0].run_id)}
                          >
                            {t("Stop")}
                          </Button>
                        ) : (
                          <Button
                            variant="neutral"
                            mode="stroke"
                            size="xsmall"
                            leftIcon={<PlayIcon className="size-4" />}
                            onClick={() => setRunFor(wf)}
                          >
                            {t("Run")}
                          </Button>
                        )}
                        <Button
                          variant="neutral"
                          mode="ghost"
                          size="xsmall"
                          aria-label={t("Open designer")}
                          onClick={() => void open(wf.id)}
                        >
                          <EditIcon className="size-4" />
                        </Button>
                        <Button
                          variant="neutral"
                          mode="ghost"
                          size="xsmall"
                          aria-label={t("Duplicate")}
                          onClick={() => void duplicate(wf.id)}
                        >
                          <RestoreIcon className="size-4" />
                        </Button>
                        <Button
                          variant="neutral"
                          mode="ghost"
                          size="xsmall"
                          aria-label={t("Export")}
                          onClick={() => void download(wf)}
                        >
                          <DownloadIcon className="size-4" />
                        </Button>
                        <Button
                          variant="neutral"
                          mode="ghost"
                          size="xsmall"
                          aria-label={t("Delete")}
                          onClick={() => void remove(wf.id)}
                        >
                          <DeleteIcon className="size-4" />
                        </Button>
                      </div>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}

      {runFor && (
        <RunDialog
          wf={runFor}
          profiles={profiles.map((p) => ({ id: p.id, name: p.name }))}
          onClose={() => setRunFor(null)}
          onRun={async (profileId) => {
            await run(runFor.id, profileId);
            setRunFor(null);
          }}
        />
      )}
    </Panel>
  );
}

function RunDialog({
  wf,
  profiles,
  onClose,
  onRun,
}: {
  wf: Workflow;
  profiles: { id: string; name: string }[];
  onClose: () => void;
  onRun: (profileId?: string) => Promise<void>;
}) {
  const t = useT();
  const [profileId, setProfileId] = useState("");
  const [busy, setBusy] = useState(false);

  return (
    <DialogModal
      open
      onClose={onClose}
      title={t("Run {name}", { name: wf.name })}
      confirmLabel={busy ? t("Starting…") : t("Run")}
      onConfirm={() => {
        if (busy) return;
        setBusy(true);
        void onRun(profileId || undefined).finally(() => setBusy(false));
      }}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
      maxWidthClassName="max-w-md"
    >
      <div className="flex flex-col gap-3 py-4">
        <Select
          label={t("Environment")}
          size="small"
          value={profileId}
          onChange={setProfileId}
          options={[
            { value: "", label: t("None — only branches that need no browser") },
            ...profiles.map((p) => ({ value: p.id, label: p.name })),
          ]}
        />
        <p className="text-paragraph-xs text-text-sub-600">
          {t("A browser node needs an environment. Leave it empty for a flow that only calls an API, sends a mail or reads a code.")}
        </p>
      </div>
    </DialogModal>
  );
}

function ImportDialog({
  onClose,
  onImport,
}: {
  onClose: () => void;
  onImport: (json: string, rename?: string) => Promise<void>;
}) {
  const t = useT();
  const [text, setText] = useState("");
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const fileRef = useRef<HTMLInputElement | null>(null);

  const pickFile = () => {
    const input = document.createElement("input");
    input.type = "file";
    input.accept = ".json,application/json";
    input.onchange = () => {
      const file = input.files?.[0];
      if (!file) return;
      const reader = new FileReader();
      reader.onload = () => setText(String(reader.result ?? ""));
      reader.readAsText(file);
    };
    fileRef.current = input;
    input.click();
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title={t("Import a workflow")}
      confirmLabel={busy ? t("Importing…") : t("Import")}
      onConfirm={() => {
        if (busy || !text.trim()) return;
        setBusy(true);
        void onImport(text, name.trim() || undefined).finally(() => setBusy(false));
      }}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
      maxWidthClassName="max-w-xl"
    >
      <div className="flex flex-col gap-3 py-4">
        <div className="flex items-center gap-2">
          <Button variant="neutral" mode="stroke" size="small" onClick={pickFile}>
            {t("Choose a file…")}
          </Button>
          <span className="text-paragraph-xs text-text-soft-400">
            {t("Or paste the JSON below.")}
          </span>
        </div>
        <Textarea
          label={t("Workflow JSON")}
          rows={8}
          value={text}
          onChange={(e) => setText(e.target.value)}
          placeholder='{"format":"forxybrowser.workflow", …}'
        />
        <Field label={t("Rename to")} value={name} onChange={setName} placeholder={t("optional")} />
        <p className="text-paragraph-xs text-text-soft-400">
          {t("Node ids are re-minted on import, so the same file can be imported twice without collisions.")}
        </p>
      </div>
    </DialogModal>
  );
}

/** `2026-09-24T05:11:00Z` → `09-24 05:11`. */
export function shortStamp(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}
