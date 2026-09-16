import { useMemo, useState } from "react";
import type { PacketSummary } from "../../entities/packets";
import { fmtBytes, fmtMs, methodColor, shortUrl, statusColor, typeBarColor } from "./format";

function hostOf(url: string): string {
  try {
    return new URL(url).host || "(其他)";
  } catch {
    return "(其他)";
  }
}

/// Grouped by host: one collapsible row per domain with request count, error
/// count and total time — answers "what did this page talk to, and which host
/// is misbehaving" faster than a flat list.
export function PacketGroupedList({
  rows,
  selectedId,
  onOpen,
}: {
  rows: PacketSummary[];
  selectedId?: string | null;
  onOpen: (p: PacketSummary) => void;
}) {
  const [open, setOpen] = useState<Record<string, boolean>>({});
  const groups = useMemo(() => {
    const m = new Map<string, PacketSummary[]>();
    for (const p of rows) {
      const host = hostOf(p.url);
      if (!m.has(host)) m.set(host, []);
      m.get(host)!.push(p);
    }
    return [...m.entries()].sort((a, b) => b[1].length - a[1].length);
  }, [rows]);

  if (groups.length === 0) {
    return <p className="m-0 rounded-lg bg-bg-weak-50 p-6 text-center text-paragraph-xs text-text-soft-400">没有匹配的请求。</p>;
  }

  return (
    <div className="flex flex-col">
      {groups.map(([host, items]) => {
        const errors = items.filter((p) => p.error != null || (p.status ?? 0) >= 400).length;
        const total = items.reduce((acc, p) => acc + (p.duration_ms ?? 0), 0);
        const expanded = open[host] ?? false;
        return (
          <div key={host}>
            <button
              className="flex w-full cursor-pointer items-center gap-2 border-0 bg-transparent px-1 py-2 text-left transition-colors hover:bg-bg-weak-50"
              onClick={() => setOpen((s) => ({ ...s, [host]: !expanded }))}
            >
              <span className={`shrink-0 text-[10px] text-text-soft-400 transition-transform ${expanded ? "rotate-90" : ""}`}>▶</span>
              <span className="min-w-0 flex-1 truncate text-label-xs font-medium text-text-strong-950">{host}</span>
              <span className="shrink-0 rounded-[4px] bg-bg-weak-50 px-1.5 py-px text-[10.5px] tabular-nums text-text-sub-600">
                {items.length} 条
              </span>
              {errors > 0 && (
                <span className="shrink-0 rounded-[4px] bg-error-alpha-10 px-1.5 py-px text-[10.5px] tabular-nums text-error-base ring-1 ring-inset ring-error-alpha-24">
                  {errors} 错
                </span>
              )}
              <span className="w-16 shrink-0 text-right text-[10.5px] tabular-nums text-text-soft-400">{fmtMs(total)}</span>
            </button>
            {expanded && (
              <div className="mb-1 flex flex-col divide-y divide-stroke-soft-200 border-l-2 border-stroke-soft-200 pl-2">
                {items.map((p) => (
                  <button
                    key={p.id}
                    className={`flex cursor-pointer items-center gap-2 border-0 bg-transparent px-1 py-1.5 text-left transition-colors hover:bg-bg-weak-50 ${
                      selectedId === p.id ? "bg-bg-weak-50" : ""
                    }`}
                    onClick={() => onOpen(p)}
                  >
                    <span className={`w-11 shrink-0 font-mono text-[10.5px] font-medium ${methodColor(p.method)}`}>{p.method}</span>
                    <span className="min-w-0 flex-1 truncate font-mono text-[11px] text-text-strong-950">{shortUrl(p.url)}</span>
                    <span className={`w-9 shrink-0 text-right font-mono text-[10.5px] ${statusColor(p.status)}`}>{p.status ?? "—"}</span>
                    <span className="w-14 shrink-0 text-right text-[10px] tabular-nums text-text-soft-400">{fmtMs(p.duration_ms)}</span>
                  </button>
                ))}
              </div>
            )}
          </div>
        );
      })}
    </div>
  );
}

/// Swimlane timeline: x = wall clock across the captured window, one lane per
/// request with a bar from start to end, colored by resource type, striped red
/// on errors. Capped at the newest 400 rows — beyond that the chart is noise.
const TIMELINE_CAP = 400;

function laneTone(p: PacketSummary): string {
  if (p.error != null || (p.status ?? 0) >= 400) return "#fb3748";
  return typeBarColor(p.type);
}

export function PacketTimeline({
  rows,
  selectedId,
  onOpen,
}: {
  rows: PacketSummary[];
  selectedId?: string | null;
  onOpen: (p: PacketSummary) => void;
}) {
  const lanes = useMemo(() => rows.slice(0, TIMELINE_CAP), [rows]);

  const { t0, span } = useMemo(() => {
    let start = Number.POSITIVE_INFINITY;
    let end = Number.NEGATIVE_INFINITY;
    for (const p of lanes) {
      const t = Date.parse(p.ts);
      if (Number.isNaN(t)) continue;
      const dur = Math.max(p.duration_ms ?? 0, 1);
      start = Math.min(start, t);
      end = Math.max(end, t + dur);
    }
    if (!Number.isFinite(start) || !Number.isFinite(end) || end <= start) {
      return { t0: 0, span: 1 };
    }
    return { t0: start, span: end - start };
  }, [lanes]);

  if (lanes.length === 0) {
    return <p className="m-0 rounded-lg bg-bg-weak-50 p-6 text-center text-paragraph-xs text-text-soft-400">没有匹配的请求。</p>;
  }

  const pos = (ts: string) => {
    const t = Date.parse(ts);
    if (Number.isNaN(t)) return null;
    return ((t - t0) / span) * 100;
  };

  return (
    <div className="flex flex-col">
      <div className="mb-1.5 flex items-center gap-3 text-[10.5px] text-text-soft-400">
        <span>时间轴（最近 {lanes.length} 条，总跨度 {fmtMs(span)}）</span>
        <span className="ml-auto">条形长度 = 耗时；红 = 错误/4xx+</span>
      </div>
      <div className="flex flex-col divide-y divide-stroke-soft-200">
        {lanes.map((p) => {
          const left = pos(p.ts);
          const dur = Math.max(p.duration_ms ?? 0, 1);
          const width = Math.max((dur / span) * 100, 0.6);
          const selected = selectedId === p.id;
          return (
            <button
              key={p.id}
              title={`${p.method} ${p.url}\n${p.status ?? "—"} · ${fmtMs(p.duration_ms)} · ${fmtBytes(p.body_bytes ?? 0)}`}
              className={`flex h-6 w-full cursor-pointer items-center gap-2 border-0 px-1 text-left transition-colors hover:bg-bg-weak-50 ${
                selected ? "bg-bg-weak-50" : "bg-transparent"
              }`}
              onClick={() => onOpen(p)}
            >
              <span className={`w-10 shrink-0 font-mono text-[10px] font-medium ${methodColor(p.method)}`}>{p.method}</span>
              <span className="w-44 shrink-0 truncate font-mono text-[10.5px] text-text-sub-600">{shortUrl(p.url)}</span>
              <span className="relative min-w-0 flex-1">
                <span className="absolute inset-y-0 left-0 right-0 top-1/2 h-px bg-stroke-soft-200" />
                {left != null && (
                  <span
                    className="absolute top-1/2 h-2 -translate-y-1/2 rounded-[2px]"
                    style={{ left: `${Math.min(left, 99.4)}%`, width: `${width}%`, background: laneTone(p) }}
                  />
                )}
              </span>
              <span className={`w-9 shrink-0 text-right font-mono text-[10px] ${statusColor(p.status)}`}>{p.status ?? "—"}</span>
              <span className="w-14 shrink-0 text-right text-[10px] tabular-nums text-text-soft-400">{fmtMs(p.duration_ms)}</span>
            </button>
          );
        })}
      </div>
    </div>
  );
}
