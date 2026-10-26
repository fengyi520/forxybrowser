import { Alert, Button } from "@proxyshard/shardx-ui-kit";
import { CloseIcon, RefreshIcon } from "../../shared/icons";
import type { PacketAggregateBy, PacketAggregateResult } from "../../entities/packets";
import { fmtBytes, fmtMs } from "./format";

/// 全量统计抽屉。数据来自 Rust 的 `packet_aggregate`（P4 早就落地了，但前端
/// 一直没接），口径是**整个缓冲区**，不是列表里已加载的那一页 —— 这正是它
/// 存在的意义：会话条上的「全量 N 条」和列表底部的「本页 N 条」刻意不同源。
///
/// 点某一桶 = 加一条对应的筛选条件，把这份「分布」直接变成「入口」。

const DIMS: { id: PacketAggregateBy; label: string; hint: string }[] = [
  { id: "host", label: "域名", hint: "按 host 分组，最常用来找「哪个域在偷偷发请求」" },
  { id: "method", label: "方法", hint: "按 HTTP 方法分组" },
  { id: "type", label: "类型", hint: "CDP 的 ResourceType（Document / XHR / Fetch / …）" },
  { id: "status", label: "状态", hint: "按状态码分组；网络失败（net::ERR_*）落在 error 桶" },
];

function pct(part: number, whole: number): number {
  if (whole <= 0) return 0;
  return Math.max(part / whole, 0);
}

export function PacketStatsDrawer({
  agg,
  by,
  busy,
  error,
  onBy,
  onRefresh,
  onClose,
  onApply,
}: {
  agg: PacketAggregateResult | null;
  by: PacketAggregateBy;
  busy: boolean;
  error: string;
  onBy: (v: PacketAggregateBy) => void;
  onRefresh: () => void;
  onClose: () => void;
  /// 把某一桶变成筛选条件。`host`/`method`/`status` 走搜索语法，`type` 走类型下拉。
  onApply: (dim: PacketAggregateBy, key: string) => void;
}) {
  const totals = agg?.totals ?? null;
  const buckets = agg?.buckets ?? [];
  const max = buckets.reduce((m, b) => Math.max(m, b.count), 0);
  const dim = DIMS.find((d) => d.id === by) ?? DIMS[0];

  return (
    <section className="flex min-h-0 w-[340px] shrink-0 flex-col overflow-hidden rounded-xl bg-bg-white-0 shadow-xl ring-1 ring-inset ring-stroke-soft-200">
      <header className="flex shrink-0 items-center gap-2 border-b border-stroke-soft-200 px-3 py-2">
        <h3 className="m-0 text-label-sm text-text-strong-950">全量统计</h3>
        <span className="text-[10.5px] text-text-soft-400">不随列表分页变化</span>
        <span className="flex-1" />
        <button
          type="button"
          onClick={onRefresh}
          disabled={busy}
          title="重新聚合"
          className="grid size-6 cursor-pointer place-items-center rounded-lg border-0 bg-transparent text-text-sub-600 transition-colors hover:bg-bg-weak-50 disabled:opacity-40"
        >
          <RefreshIcon className="size-3.5" />
        </button>
        <button
          type="button"
          onClick={onClose}
          title="关闭"
          className="grid size-6 cursor-pointer place-items-center rounded-lg border-0 bg-transparent text-text-sub-600 transition-colors hover:bg-bg-weak-50"
        >
          <CloseIcon className="size-3.5" />
        </button>
      </header>

      {totals && (
        <div className="grid shrink-0 grid-cols-2 gap-x-3 gap-y-1.5 border-b border-stroke-soft-200 px-3 py-2.5 text-[11px] text-text-sub-600">
          <span>
            总请求 <b className="font-medium tabular-nums text-text-strong-950">{totals.count.toLocaleString()}</b>
          </span>
          <span className={totals.problems > 0 ? "text-error-base" : undefined}>
            问题 <b className="font-medium tabular-nums">{totals.problems}</b>
            <span className="text-text-soft-400"> / 网络失败 {totals.errors}</span>
          </span>
          <span>
            真实流量 <b className="font-medium tabular-nums text-text-strong-950">{fmtBytes(totals.net_bytes ?? totals.bytes)}</b>
          </span>
          <span>
            缓存命中 <b className="font-medium tabular-nums text-success-base">{fmtBytes(totals.cache_bytes ?? 0)}</b>
          </span>
          <span>
            平均 <b className="font-medium tabular-nums text-text-strong-950">{fmtMs(totals.avg_ms)}</b>
            <span className="text-text-soft-400"> / 计时 {totals.timed}</span>
          </span>
          <span className="col-span-2">
            最慢 <b className="font-medium tabular-nums text-text-strong-950">{fmtMs(totals.max_ms)}</b>
            <span className="text-text-soft-400">
              {"　"}累计 {fmtMs(totals.total_ms)}
            </span>
          </span>
        </div>
      )}

      <div className="flex shrink-0 items-center gap-1 border-b border-stroke-soft-200 px-3 py-1.5">
        {DIMS.map((d) => (
          <button
            key={d.id}
            type="button"
            onClick={() => onBy(d.id)}
            className={`shrink-0 cursor-pointer rounded-[6px] border-0 px-2 py-1 text-label-xs transition-colors ${
              by === d.id
                ? "bg-primary-alpha-10 font-medium text-primary-base"
                : "bg-transparent text-text-sub-600 hover:bg-bg-weak-50"
            }`}
          >
            {d.label}
          </button>
        ))}
        <span className="flex-1" />
        {busy && <span className="text-[10.5px] text-text-soft-400">聚合中…</span>}
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto px-3 py-2">
        {error && <Alert status="error" title={error} />}

        {!error && buckets.length === 0 && (
          <p className="m-0 py-6 text-center text-paragraph-xs text-text-soft-400">
            {busy ? "正在聚合…" : "这个环境还没有抓包记录。"}
          </p>
        )}

        <p className="m-0 mb-2 text-[10.5px] leading-relaxed text-text-soft-400">{dim.hint}</p>

        <div className="flex flex-col gap-1.5">
          {buckets.map((b) => (
            <button
              key={b.key}
              type="button"
              onClick={() => onApply(by, b.key)}
              title={`只看 ${b.key}`}
              className="group flex w-full cursor-pointer flex-col gap-1 rounded-lg border-0 bg-transparent px-1.5 py-1.5 text-left transition-colors hover:bg-bg-weak-50"
            >
              <div className="flex items-baseline gap-2">
                <span className="min-w-0 flex-1 truncate text-label-xs text-text-strong-950" title={b.key}>
                  {b.key}
                </span>
                {b.problems > 0 && (
                  <span className="shrink-0 text-[10.5px] text-error-base">
                    {b.problems} 错误
                  </span>
                )}
                <span className="shrink-0 text-[10.5px] tabular-nums text-text-soft-400">{fmtBytes(b.bytes)}</span>
                <span className="shrink-0 font-mono text-[11px] tabular-nums text-text-sub-600">
                  {b.count.toLocaleString()}
                </span>
              </div>
              <div className="flex items-center gap-2">
                <div className="h-1 min-w-0 flex-1 overflow-hidden rounded-full bg-bg-weak-50">
                  <div
                    className={`h-full rounded-full ${b.problems > 0 ? "bg-error-base" : "bg-primary-base"}`}
                    style={{ width: `${Math.max(pct(b.count, max) * 100, 1.5)}%` }}
                  />
                </div>
                <span className="shrink-0 text-[10px] tabular-nums text-text-soft-400">
                  {max > 0 ? `${Math.round(pct(b.count, max) * 100)}%` : ""}
                </span>
                <span className="w-14 shrink-0 text-right text-[10px] tabular-nums text-text-soft-400">
                  {fmtMs(b.avg_ms)}
                </span>
              </div>
            </button>
          ))}
        </div>
      </div>

      <footer className="flex shrink-0 items-center gap-2 border-t border-stroke-soft-200 px-3 py-2">
        <span className="text-[10.5px] leading-relaxed text-text-soft-400">点一行即可只看该类请求</span>
        <span className="flex-1" />
        <Button variant="neutral" mode="stroke" size="2xsmall" onClick={onClose}>
          关闭
        </Button>
      </footer>
    </section>
  );
}
