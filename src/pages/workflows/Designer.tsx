import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Button, Tooltip, cn } from "@proxyshard/shardx-ui-kit";
import { Badge, Panel } from "../../shared/ui";
import {
  CheckCircleIcon,
  DeleteIcon,
  DownloadIcon,
  PlayIcon,
  StopIcon,
  PauseIcon,
  TimerIcon,
} from "../../shared/icons";
import { toast } from "../../shared/lib/toast";
import { useT } from "../../shared/i18n";
import { validationText } from "../../shared/i18n/backend";
import {
  useWorkflows,
  BRANCH_PORTS,
  type Edge,
  type Node,
  type Port,
  type Workflow,
} from "../../entities/workflow";
import { NodePalette } from "./NodePalette";
import { NodeInspector } from "./NodeInspector";
import { RunPanel } from "./RunPanel";
import { VersionsPanel } from "./VersionsPanel";

/// Node card geometry in world units. Ports sit on the right edge, one per
/// output, evenly spaced — the same numbers drive the edge endpoints, so a
/// drawn wire always lands on its dot.
export const NODE_W = 216;
export const NODE_H = 64;
export const PORT_GAP = 18;

const PORT_COLOR: Record<Port, string> = {
  out: "var(--color-primary-base)",
  success: "var(--color-success)",
  failure: "var(--color-error)",
  true: "var(--color-success)",
  false: "var(--color-error)",
  body: "var(--color-information-base)",
  done: "var(--color-text-soft-400)",
};

const MIN_ZOOM = 0.35;
const MAX_ZOOM = 1.8;

/// The visual designer (工作流设计器).
///
/// A hand-rolled canvas: pan by dragging the background, zoom with the wheel,
/// drag nodes to move them, and drag from a node's right-hand dots to wire it
/// up. No graph dependency — the graph here is small and the port model is its
/// own thing, so a general-purpose library would be more to fight than to use.
export function Designer() {
  const t = useT();
  const wf = useWorkflows((s) => s.draft)!;
  const dirty = useWorkflows((s) => s.dirty);
  const saveDraft = useWorkflows((s) => s.saveDraft);
  const closeDesigner = useWorkflows((s) => s.closeDesigner);
  const patchDraft = useWorkflows((s) => s.patchDraft);
  const moveNode = useWorkflows((s) => s.moveNode);
  const selectNodes = useWorkflows((s) => s.selectNodes);
  const selected = useWorkflows((s) => s.selectedNodeIds);
  const inspectId = useWorkflows((s) => s.inspectId);
  const setInspect = useWorkflows((s) => s.setInspect);
  const connect = useWorkflows((s) => s.connect);
  const removeEdge = useWorkflows((s) => s.removeEdge);
  const removeNodes = useWorkflows((s) => s.removeNodes);
  const validation = useWorkflows((s) => s.validation);
  const validateDraft = useWorkflows((s) => s.validateDraft);
  const runs = useWorkflows((s) => s.runs);
  const run = useWorkflows((s) => s.run);
  const stop = useWorkflows((s) => s.stop);
  const pause = useWorkflows((s) => s.pause);
  const exportData = useWorkflows((s) => s.exportData);

  const [view, setView] = useState({ x: 60, y: 20, zoom: 1 });
  const [panel, setPanel] = useState<"run" | "versions" | "problems" | null>("run");
  const [wire, setWire] = useState<{ from: string; port: Port; x: number; y: number } | null>(null);
  const [selectedEdges, setSelectedEdges] = useState<string[]>([]);

  const canvasRef = useRef<HTMLDivElement | null>(null);
  const dragRef = useRef<{ id: string; dx: number; dy: number } | null>(null);
  const panRef = useRef<{ x: number; y: number; vx: number; vy: number } | null>(null);

  const liveRuns = useMemo(
    () => Object.values(runs).filter((r) => r.workflow_id === wf.id),
    [runs, wf.id],
  );
  const liveRun = liveRuns[0];

  /// Live per-node state for the run that is in flight, so the canvas can show
  /// where the run currently is.
  const nodeRunState = useMemo(() => {
    if (!liveRun) return new Map<string, "running" | "done" | "failed">();
    const map = new Map<string, "running" | "done" | "failed">();
    // Nodes up to the current index have run; the current one is in flight.
    wf.nodes.forEach((n, i) => {
      if (i < liveRun.step_index - 1) map.set(n.id, "done");
      if (i === liveRun.step_index - 1) map.set(n.id, "running");
    });
    if (liveRun.node_id) map.set(liveRun.node_id, "running");
    return map;
  }, [liveRun, wf.nodes]);

  // ---- coordinate helpers ----
  const toWorld = useCallback(
    (clientX: number, clientY: number) => {
      const rect = canvasRef.current?.getBoundingClientRect();
      if (!rect) return { x: 0, y: 0 };
      return {
        x: (clientX - rect.left - view.x) / view.zoom,
        y: (clientY - rect.top - view.y) / view.zoom,
      };
    },
    [view],
  );

  // ---- panning ----
  const onCanvasPointerDown = (e: React.PointerEvent) => {
    if (e.target !== e.currentTarget && !(e.target as HTMLElement).dataset.canvas) return;
    selectNodes([]);
    setSelectedEdges([]);
    panRef.current = { x: e.clientX, y: e.clientY, vx: view.x, vy: view.y };
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  };

  const onCanvasPointerMove = (e: React.PointerEvent) => {
    // Read the drag origin out of the ref *before* scheduling the update. The
    // updater runs when React flushes, and a pointerup in between nulls the
    // ref — dereferencing it inside the updater is a null read waiting for a
    // fast click ("Cannot read properties of null").
    const pan = panRef.current;
    if (pan) {
      const dx = e.clientX - pan.x;
      const dy = e.clientY - pan.y;
      setView((v) => ({ ...v, x: pan.vx + dx, y: pan.vy + dy }));
      return;
    }
    if (dragRef.current) {
      const w = toWorld(e.clientX, e.clientY);
      moveNode(dragRef.current.id, Math.round(w.x - dragRef.current.dx), Math.round(w.y - dragRef.current.dy));
      return;
    }
    if (wire) {
      const w = toWorld(e.clientX, e.clientY);
      setWire({ ...wire, x: w.x, y: w.y });
    }
  };

  const onCanvasPointerUp = (e: React.PointerEvent) => {
    panRef.current = null;
    dragRef.current = null;
    if (wire) {
      // Hit-test by the DOM: whichever node card is under the pointer is the
      // drop target, which avoids duplicating the layout maths here.
      const el = document.elementFromPoint(e.clientX, e.clientY) as HTMLElement | null;
      const nodeId = el?.closest<HTMLElement>("[data-node-id]")?.dataset.nodeId;
      if (nodeId && nodeId !== wire.from) connect(wire.from, wire.port, nodeId);
      else if (nodeId === wire.from) toast.err(t("A node cannot connect to itself"));
      setWire(null);
    }
  };

  // ---- node dragging ----
  const onNodePointerDown = (e: React.PointerEvent, node: Node) => {
    e.stopPropagation();
    const additive = e.shiftKey || e.metaKey || e.ctrlKey;
    if (additive) {
      selectNodes(selected.includes(node.id) ? selected.filter((x) => x !== node.id) : [...selected, node.id]);
    } else if (!selected.includes(node.id)) {
      selectNodes([node.id]);
    }
    setInspect(node.id);
    const w = toWorld(e.clientX, e.clientY);
    dragRef.current = { id: node.id, dx: w.x - node.x, dy: w.y - node.y };
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  };

  // ---- keyboard ----
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      // Never steal a keystroke from a field the user is typing in.
      if (target && (target.tagName === "INPUT" || target.tagName === "TEXTAREA" || target.isContentEditable)) {
        return;
      }
      if ((e.key === "Delete" || e.key === "Backspace") && (selected.length > 0 || selectedEdges.length > 0)) {
        e.preventDefault();
        if (selected.length > 0) removeNodes(selected);
        selectedEdges.forEach(removeEdge);
        setSelectedEdges([]);
      }
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
        e.preventDefault();
        void saveDraft();
      }
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "a") {
        e.preventDefault();
        selectNodes(wf.nodes.map((n) => n.id));
      }
      if (e.key === "Escape") {
        setSelectedEdges([]);
        selectNodes([]);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [selected, selectedEdges, wf.nodes, removeNodes, removeEdge, saveDraft, selectNodes]);

  const onWheel = (e: React.WheelEvent) => {
    if (!e.ctrlKey && !e.metaKey) {
      // Plain wheel scrolls the canvas rather than zooming, which is what a
      // trackpad user expects; Ctrl+wheel is the zoom gesture.
      setView((v) => ({ ...v, y: v.y - e.deltaY, x: v.x - e.deltaX }));
      return;
    }
    const rect = canvasRef.current?.getBoundingClientRect();
    if (!rect) return;
    const px = e.clientX - rect.left;
    const py = e.clientY - rect.top;
    const next = Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, view.zoom * (e.deltaY < 0 ? 1.1 : 0.9)));
    // Keep the point under the cursor fixed while zooming.
    setView({
      zoom: next,
      x: px - ((px - view.x) * next) / view.zoom,
      y: py - ((py - view.y) * next) / view.zoom,
    });
  };

  const problems = validation?.issues ?? [];

  const download = async () => {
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
    <section className="flex flex-col">
      {/* ---- toolbar ---- */}
      <div className="mb-3 flex flex-wrap items-center gap-2">
        <Button variant="neutral" mode="ghost" size="small" onClick={closeDesigner}>
          {t("← All workflows")}
        </Button>
        <input
          value={wf.name}
          onChange={(e) => patchDraft({ name: e.target.value })}
          placeholder={t("Workflow name")}
          className="h-8 min-w-[180px] rounded-lg border border-stroke-soft-200 bg-bg-white-0 px-2 text-label-xs outline-none focus:border-[var(--color-primary-base)]"
        />
        <Badge color="gray" variant="lighter" size="small">
          v{wf.version}
        </Badge>
        {dirty && (
          <Badge color="warning" variant="lighter" size="small">
            {t("unsaved")}
          </Badge>
        )}
        <div className="ml-auto flex flex-wrap items-center gap-2">
          <Button variant="neutral" mode="stroke" size="small" leftIcon={<CheckCircleIcon className="size-4" />} onClick={() => void validateDraft()}>
            {t("Check")}
          </Button>
          <Button variant="neutral" mode="stroke" size="small" leftIcon={<DownloadIcon className="size-4" />} onClick={() => void download()}>
            {t("Export")}
          </Button>
          {liveRun ? (
            <>
              <Button
                variant="neutral"
                mode="stroke"
                size="small"
                leftIcon={<PauseIcon className="size-4" />}
                onClick={() => void pause(liveRun.run_id, !liveRun.paused)}
              >
                {liveRun.paused ? t("Resume") : t("Pause")}
              </Button>
              <Button
                variant="neutral"
                mode="stroke"
                size="small"
                leftIcon={<StopIcon className="size-4" />}
                onClick={() => void stop(liveRun.run_id)}
              >
                {t("Stop")}
              </Button>
            </>
          ) : (
            <Button
              variant="neutral"
              mode="stroke"
              size="small"
              leftIcon={<PlayIcon className="size-4" />}
              disabled={!wf.id || dirty}
              onClick={() => void run(wf.id)}
            >
              {t("Run")}
            </Button>
          )}
          <Button variant="primary" mode="filled" size="small" disabled={!dirty} onClick={() => void saveDraft()}>
            {t("Save")}
          </Button>
        </div>
      </div>

      {dirty && (
        <p className="mb-2 text-paragraph-xs text-text-soft-400">
          {t("Save to validate and run — the run reads the stored graph, so an unsaved edit is not what would execute.")}
        </p>
      )}

      {/* ---- body ---- */}
      <div className="grid min-h-0 items-start gap-3 [grid-template-columns:220px_minmax(420px,1fr)_300px]">
        <NodePalette />

        <div className="flex min-w-0 flex-col gap-3">
          <Panel className="relative h-[560px] overflow-hidden">
            <div
              ref={canvasRef}
              data-canvas="1"
              className="relative size-full cursor-grab bg-bg-weak-50 active:cursor-grabbing"
              style={{
                backgroundImage:
                  "radial-gradient(circle, var(--color-stroke-soft-200) 1px, transparent 1px)",
                backgroundSize: `${24 * view.zoom}px ${24 * view.zoom}px`,
                backgroundPosition: `${view.x}px ${view.y}px`,
              }}
              onPointerDown={onCanvasPointerDown}
              onPointerMove={onCanvasPointerMove}
              onPointerUp={onCanvasPointerUp}
              onWheel={onWheel}
            >
              <div
                className="absolute left-0 top-0 origin-top-left"
                style={{ transform: `translate(${view.x}px, ${view.y}px) scale(${view.zoom})` }}
              >
                <svg className="pointer-events-none absolute left-0 top-0 overflow-visible" width="1" height="1">
                  {wf.edges.map((edge) => (
                    <EdgePath
                      key={edge.id}
                      edge={edge}
                      wf={wf}
                      selected={selectedEdges.includes(edge.id)}
                      onSelect={() => setSelectedEdges([edge.id])}
                    />
                  ))}
                  {wire && <WirePreview wf={wf} wire={wire} />}
                </svg>

                {wf.nodes.map((node) => (
                  <NodeCard
                    key={node.id}
                    node={node}
                    wf={wf}
                    selected={selected.includes(node.id)}
                    inspecting={inspectId === node.id}
                    liveState={nodeRunState.get(node.id)}
                    onPointerDown={(e) => onNodePointerDown(e, node)}
                    onStartWire={(port, e) => {
                      const w = toWorld(e.clientX, e.clientY);
                      setWire({ from: node.id, port, x: w.x, y: w.y });
                    }}
                  />
                ))}
              </div>
            </div>

            <div className="pointer-events-none absolute inset-x-0 bottom-0 flex items-center gap-2 px-3 py-2">
              <div className="pointer-events-auto flex items-center gap-1 rounded-lg bg-bg-white-0 px-1 py-0.5 shadow-[var(--shadow-xs)] ring-1 ring-inset ring-stroke-soft-200">
                <Button variant="neutral" mode="ghost" size="xsmall" onClick={() => setView((v) => ({ ...v, zoom: Math.max(MIN_ZOOM, v.zoom * 0.9) }))}>
                  −
                </Button>
                <span className="min-w-[38px] text-center text-paragraph-xs text-text-sub-600">
                  {Math.round(view.zoom * 100)}%
                </span>
                <Button variant="neutral" mode="ghost" size="xsmall" onClick={() => setView((v) => ({ ...v, zoom: Math.min(MAX_ZOOM, v.zoom * 1.1) }))}>
                  +
                </Button>
                <Button variant="neutral" mode="ghost" size="xsmall" onClick={() => setView({ x: 60, y: 20, zoom: 1 })}>
                  {t("Fit")}
                </Button>
              </div>
              <span className="pointer-events-none text-paragraph-xs text-text-soft-400">
                {t("{nodes} nodes · {edges} links · drag a dot on the right of a node to wire it up", {
                  nodes: wf.nodes.length,
                  edges: wf.edges.length,
                })}
              </span>
              {selectedEdges.length > 0 && (
                <Button
                  variant="neutral"
                  mode="stroke"
                  size="xsmall"
                  className="pointer-events-auto ml-auto"
                  leftIcon={<DeleteIcon className="size-4" />}
                  onClick={() => {
                    selectedEdges.forEach(removeEdge);
                    setSelectedEdges([]);
                  }}
                >
                  {t("Delete link")}
                </Button>
              )}
            </div>
          </Panel>

          {/* ---- bottom panel ---- */}
          <div className="flex items-center gap-1">
            {(
              [
                ["run", t("Run & log")],
                ["problems", `${t("Problems")}${problems.length ? ` · ${problems.length}` : ""}`],
                ["versions", t("Versions")],
              ] as const
            ).map(([id, label]) => (
              <Button
                key={id}
                variant={panel === id ? "primary" : "neutral"}
                mode={panel === id ? "filled" : "stroke"}
                size="xsmall"
                onClick={() => setPanel(panel === id ? null : id)}
              >
                {label}
              </Button>
            ))}
            {validation && (
              <span className="ml-2 text-paragraph-xs text-text-soft-400">
                {validation.ok
                  ? t("No blocking problems.")
                  : t("{n} error(s) must be fixed before a run.", { n: validation.errors })}
              </span>
            )}
          </div>

          {panel === "run" && <RunPanel workflowId={wf.id} />}
          {panel === "problems" && <ProblemsPanel />}
          {panel === "versions" && <VersionsPanel />}
        </div>

        <NodeInspector />
      </div>
    </section>
  );
}

/** One node on the canvas: label, kind, ports, live run state. */
function NodeCard({
  node,
  wf,
  selected,
  inspecting,
  liveState,
  onPointerDown,
  onStartWire,
}: {
  node: Node;
  wf: Workflow;
  selected: boolean;
  inspecting: boolean;
  liveState?: "running" | "done" | "failed";
  onPointerDown: (e: React.PointerEvent) => void;
  onStartWire: (port: Port, e: React.PointerEvent) => void;
}) {
  const t = useT();
  const specFor = useWorkflows((s) => s.specFor);
  const spec = specFor(node.kind);
  const outputs = spec?.outputs ?? ["out"];
  const h = Math.max(NODE_H, outputs.length * PORT_GAP + 24);

  return (
    <div
      data-node-id={node.id}
      className={cn(
        "absolute select-none rounded-xl bg-bg-white-0 shadow-[var(--shadow-xs)] ring-1 transition-shadow",
        selected || inspecting ? "ring-2 ring-[var(--color-primary-base)]" : "ring-stroke-soft-200",
        node.disabled && "opacity-50",
        liveState === "running" && "ring-2 ring-[var(--color-primary-base)] shadow-[var(--shadow-md)]",
        liveState === "failed" && "ring-2 ring-[var(--color-error)]",
      )}
      style={{ left: node.x, top: node.y, width: NODE_W, height: h }}
      onPointerDown={onPointerDown}
    >
      <div className="flex items-start gap-1.5 px-2.5 py-2">
        <div className="min-w-0 flex-1">
          <p className="truncate text-label-xs font-medium text-text-strong-950">
            {node.title || spec?.label || node.kind}
          </p>
          <p className="truncate text-[11px] text-text-soft-400">{spec?.summary ?? node.kind}</p>
        </div>
        {liveState === "running" && <TimerIcon className="mt-0.5 size-3.5 shrink-0 animate-spin text-[var(--color-primary-base)]" />}
        {liveState === "done" && <CheckCircleIcon className="mt-0.5 size-3.5 shrink-0 text-[var(--color-success)]" />}
        {node.disabled && (
          <Badge color="gray" variant="lighter" size="small">
            {t("off")}
          </Badge>
        )}
      </div>

      {outputs.map((port, i) => {
        // A port with a wire is filled; an unwired branch arm is hollow, which
        // is exactly the warning `validate` raises.
        const wired = wf.edges.some((e) => e.from === node.id && e.from_port === port);
        const y = 26 + i * PORT_GAP;
        return (
          <Tooltip key={port} content={t("Drag to connect `{port}`", { port })}>
            <button
              type="button"
              aria-label={port}
              className="absolute grid size-3.5 cursor-crosshair place-items-center rounded-full border-2 bg-bg-white-0"
              style={{
                right: -7,
                top: y - 7,
                borderColor: PORT_COLOR[port],
                backgroundColor: wired ? PORT_COLOR[port] : undefined,
              }}
              onPointerDown={(e) => {
                e.stopPropagation();
                onStartWire(port, e);
              }}
            />
          </Tooltip>
        );
      })}
    </div>
  );
}

/** The bezier for one edge, drawn in world coordinates. */
function EdgePath({
  edge,
  wf,
  selected,
  onSelect,
}: {
  edge: Edge;
  wf: Workflow;
  selected: boolean;
  onSelect: () => void;
}) {
  const { d, mx, my, color, label } = edgeGeometry(edge, wf);
  return (
    <g>
      {/* A wide transparent stroke makes the wire easy to hit. */}
      <path d={d} fill="none" stroke="transparent" strokeWidth={12} className="pointer-events-auto cursor-pointer" onPointerDown={(e) => { e.stopPropagation(); onSelect(); }} />
      <path
        d={d}
        fill="none"
        stroke={selected ? "var(--color-primary-base)" : color}
        strokeWidth={selected ? 2.5 : 1.5}
        markerEnd="url(#fx-arrow)"
        className="pointer-events-none"
      />
      <defs>
        <marker id="fx-arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
          <path d="M 0 0 L 10 5 L 0 10 z" fill={selected ? "var(--color-primary-base)" : color} />
        </marker>
      </defs>
      {BRANCH_PORTS.includes(edge.from_port) && (
        <text x={mx} y={my - 4} className="pointer-events-none select-none" fontSize="10" fill={color} textAnchor="middle">
          {label}
        </text>
      )}
    </g>
  );
}

function WirePreview({ wf, wire }: { wf: Workflow; wire: { from: string; port: Port; x: number; y: number } }) {
  const source = wf.nodes.find((n) => n.id === wire.from);
  if (!source) return null;
  const spec = useWorkflows.getState().specFor(source.kind);
  const idx = Math.max(0, (spec?.outputs ?? ["out"]).indexOf(wire.port));
  const sy = source.y + 26 + idx * PORT_GAP;
  const sx = source.x + NODE_W;
  return (
    <>
      <path
        d={bezier(sx, sy, wire.x, wire.y)}
        fill="none"
        stroke="var(--color-primary-base)"
        strokeWidth={1.5}
        strokeDasharray="4 3"
      />
      <circle cx={wire.x} cy={wire.y} r={3} fill="var(--color-primary-base)" />
    </>
  );
}

function edgeGeometry(edge: Edge, wf: Workflow) {
  const { specFor } = useWorkflows.getState();
  const source = wf.nodes.find((n) => n.id === edge.from);
  const target = wf.nodes.find((n) => n.id === edge.to);
  if (!source || !target) return { d: "", mx: 0, my: 0, color: "var(--color-stroke-soft-200)", label: "" };
  const outputs = specFor(source.kind)?.outputs ?? ["out"];
  const idx = Math.max(0, outputs.indexOf(edge.from_port));
  const sx = source.x + NODE_W;
  const sy = source.y + 26 + idx * PORT_GAP;
  const tx = target.x;
  const ty = target.y + NODE_H / 2;
  return {
    d: bezier(sx, sy, tx, ty),
    mx: (sx + tx) / 2,
    my: (sy + ty) / 2,
    color: PORT_COLOR[edge.from_port],
    label: edge.from_port === "out" ? "" : edge.from_port,
  };
}

function bezier(sx: number, sy: number, tx: number, ty: number): string {
  // Horizontal control points: wires leave right and arrive left, which reads
  // as flow and keeps a back-edge from crossing its own node.
  const dx = Math.max(40, Math.abs(tx - sx) * 0.5);
  return `M ${sx} ${sy} C ${sx + dx} ${sy}, ${tx - dx} ${ty}, ${tx} ${ty}`;
}

function ProblemsPanel() {
  const t = useT();
  const validation = useWorkflows((s) => s.validation);
  const setInspect = useWorkflows((s) => s.setInspect);
  const problems = validation?.issues ?? [];

  return (
    <Panel className="max-h-72 overflow-y-auto">
      {problems.length === 0 ? (
        <p className="px-4 py-3 text-paragraph-xs text-text-soft-400">
          {validation
            ? t("Nothing to report. The saved graph is ready to run.")
            : t("Save the workflow, then press Check to validate it.")}
        </p>
      ) : (
        <ul className="divide-y divide-stroke-soft-200">
          {problems.map((issue, i) => (
            <li key={i} className="flex items-start gap-2 px-4 py-2">
              <Badge
                color={issue.severity === "error" ? "error" : issue.severity === "warning" ? "warning" : "gray"}
                variant="lighter"
                size="small"
              >
                {t(issue.severity)}
              </Badge>
              <div className="min-w-0 flex-1">
                {issue.node_title && (
                  <button
                    type="button"
                    className="text-label-xs text-text-strong-950 hover:underline"
                    onClick={() => issue.node_id && setInspect(issue.node_id)}
                  >
                    {issue.node_title}
                  </button>
                )}
                <p className="text-paragraph-xs text-text-sub-600">{validationText(issue)}</p>
              </div>
            </li>
          ))}
        </ul>
      )}
    </Panel>
  );
}
