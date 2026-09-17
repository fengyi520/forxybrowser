import { useEffect, useRef, useState } from "react";
import type { PacketSummary } from "../../entities/packets";
import { fmtBytes, fmtMs, hostOf, methodColor, statusColor, typeBarColor, typeColor } from "./format";

const ROW_H = 32;

/// 列模板在 `src/app/styles/app.css` 的 `.pkt-cols` 里（表头与数据行共用一份，
/// 窄屏时由媒体查询砍掉「域」列，这里不能写死 grid-cols，否则两边对不上）。
const COLS = "pkt-cols";

function WaterfallBar({
  start,
  span,
  duration,
  color,
}: {
  start: number;
  span: number;
  duration: number | null;
  color: string;
}) {
  if (span <= 0) return <div />;
  const left = Math.min(100, Math.max(0, (start / span) * 100));
  const dur = duration ?? Math.max(span * 0.004, 4);
  const width = Math.min(100 - left, Math.max((dur / span) * 100, 0.8));
  return (
    <div className="relative h-1.5 w-full rounded-full bg-bg-weak-50">
      <div
        className="absolute inset-y-0 rounded-full"
        style={{ left: `${left}%`, width: `${width}%`, background: color, opacity: duration == null ? 0.35 : 1 }}
        title={duration == null ? "耗时未知" : `${Math.round(duration)} ms`}
      />
    </div>
  );
}

export type PacketListProps = {
  rows: PacketSummary[];
  selectedId: string | null;
  onSelect: (id: string) => void;
  /// Waterfall window: epoch ms of the first packet and the total span in ms.
  windowStart: number;
  windowSpan: number;
  showWaterfall: boolean;
  emptyHint: string;
};

/// The capture list: a fixed-row-height virtualised table with an inline
/// waterfall column. Virtualisation keeps a 10k-row buffer smooth without
/// pulling in a list library.
export function PacketList({
  rows,
  selectedId,
  onSelect,
  windowStart,
  windowSpan,
  showWaterfall,
  emptyHint,
}: PacketListProps) {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewH, setViewH] = useState(420);

  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    setViewH(el.clientHeight);
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => setViewH(el.clientHeight));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  if (rows.length === 0) {
    return (
      <div className="grid flex-1 place-items-center px-8 py-12 text-center text-paragraph-xs text-text-soft-400">
        {emptyHint}
      </div>
    );
  }

  const first = Math.max(0, Math.floor(scrollTop / ROW_H) - 8);
  const last = Math.min(rows.length, Math.ceil((scrollTop + viewH) / ROW_H) + 8);
  const slice = rows.slice(first, last);

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div
        className={`${COLS} shrink-0 border-b border-stroke-soft-200 bg-bg-weak-50 py-2 text-subheading-2xs uppercase tracking-wide text-text-soft-400`}
      >
        <span>方法</span>
        <span>状态</span>
        <span>类型</span>
        <span className="head-host">域</span>
        <span>URL</span>
        <span className={showWaterfall ? "" : "invisible"}>瀑布</span>
        <span className="text-right">大小</span>
        <span className="text-right">耗时</span>
      </div>
      <div
        ref={scrollRef}
        onScroll={(e) => setScrollTop(e.currentTarget.scrollTop)}
        className="min-h-0 flex-1 overflow-y-auto"
      >
        <div style={{ height: rows.length * ROW_H, position: "relative" }}>
          {slice.map((p, i) => {
            const start = Date.parse(p.ts) - windowStart;
            const selected = p.id === selectedId;
            return (
              <button
                key={p.id}
                onClick={() => onSelect(p.id)}
                style={{ position: "absolute", top: (first + i) * ROW_H, left: 0, right: 0, height: ROW_H }}
                className={`${COLS} border-0 border-b border-stroke-soft-200 text-left transition-colors last:border-b-0 ${
                  selected ? "bg-bg-weak-50" : "bg-transparent hover:bg-bg-weak-50/70"
                }`}
              >
                <span
                  className={`rounded-[4px] px-1 py-px text-center font-mono text-[10.5px] font-medium ring-1 ring-inset ${methodColor(p.method)}`}
                >
                  {p.method.slice(0, 4)}
                </span>
                <span
                  className={`rounded-[4px] px-1 py-px text-center font-mono text-[10.5px] font-medium ring-1 ring-inset ${statusColor(p.status)}`}
                >
                  {p.status ?? "—"}
                </span>
                <span
                  className={`truncate rounded-[4px] px-1 py-px text-center text-[10.5px] font-medium ring-1 ring-inset ${typeColor(p.type)}`}
                >
                  {p.type.slice(0, 3)}
                </span>
                <span className="cell-host truncate text-[11px] text-text-sub-600" title={hostOf(p.url)}>
                  {hostOf(p.url)}
                </span>
                <span className="truncate font-mono text-[11px] text-text-strong-950" title={p.url}>
                  {p.url}
                </span>
                <span className="px-1">
                  {showWaterfall ? (
                    <WaterfallBar
                      start={start}
                      span={windowSpan}
                      duration={p.duration_ms ?? null}
                      color={typeBarColor(p.type)}
                    />
                  ) : null}
                </span>
                <span className="text-right text-[11px] tabular-nums text-text-sub-600">
                  {p.has_body ? fmtBytes(p.body_bytes) : ""}
                </span>
                <span className="text-right text-[11px] tabular-nums text-text-sub-600">
                  {fmtMs(p.duration_ms)}
                </span>
              </button>
            );
          })}
        </div>
      </div>
    </div>
  );
}

/// Kept for the floating-window layout: the list plus its header in one card.
export function PacketListCard(props: PacketListProps & { className?: string }) {
  return (
    <section
      className={`flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl bg-bg-white-0 shadow-xs ring-1 ring-inset ring-stroke-soft-200 ${props.className ?? ""}`}
    >
      <PacketList {...props} />
    </section>
  );
}

export { ROW_H };
