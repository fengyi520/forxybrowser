import { useEffect, useRef, useState } from "react";
import type { PacketSummary } from "../../entities/packets";
import { fmtBytes, fmtMs, hostOf, methodColor, statusColor, typeBarColor, typeColor, errorKindLabel, errorKindShort, errorKindHint } from "./format";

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

  // 空列表时不渲染滚动容器，`scrollRef` 是空的。以前这个 effect 只在挂载时跑
  // 一次：先空着、后来才有行的列表（刚打开窗口、换筛选、清空之后）永远量不到
  // 可视高度，底部按默认的 420px 算 —— 高窗口里下面的行不滚动就不出现。
  const empty = rows.length === 0;
  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    setViewH(el.clientHeight);
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => setViewH(el.clientHeight));
    ro.observe(el);
    return () => ro.disconnect();
  }, [empty]);

  if (empty) {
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
            // 加载失败的记录没有 status，只显示 "—" 的话「被自己规则拦的」和
            // 「DNS 真挂了」在列表里长得一模一样。有分类就给个短标记。
            const failKind = p.status == null ? p.error_kind : null;
            // 请求已发出、还没结束。结束后同一条记录原地更新。状态码可能已经有了
            // （响应头到了、正文还在传，或页面没读响应体）—— 那就把它亮出来，别只写
            // 「进行中」；还没有状态码时也不能显示成「—」（那是失败 / 未知的样子）。
            const pending = !!p.pending;
            const inFlightStatus = pending ? p.status : null;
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
                  className={`rounded-[4px] px-1 py-px text-center font-mono text-[10.5px] font-medium ring-1 ring-inset ${
                    inFlightStatus != null
                      ? `${statusColor(inFlightStatus)} animate-pulse`
                      : pending
                        ? "animate-pulse bg-warning-alpha-10 text-warning-base ring-warning-alpha-24"
                      : failKind
                        ? "bg-error-alpha-10 text-error-base ring-error-alpha-24"
                        : statusColor(p.status)
                  }`}
                  title={
                    inFlightStatus != null
                      ? "响应头已到，还没结束：正文还在传输，或页面没有读取响应体（这类请求要等页面读完、或被浏览器回收才结束）"
                      : pending
                        ? "请求已发出，等待响应（长连接 / 推流会一直是这个状态，直到流结束）"
                      : failKind
                        ? `${p.error ?? "加载失败"}（${errorKindLabel(failKind)}）· ${errorKindHint(failKind)}`
                        : (p.error ?? undefined)
                  }
                >
                  {pending ? (p.status ?? "进行中") : (p.status ?? (failKind ? errorKindShort(failKind) : "—"))}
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
                  {pending ? "…" : fmtMs(p.duration_ms)}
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
