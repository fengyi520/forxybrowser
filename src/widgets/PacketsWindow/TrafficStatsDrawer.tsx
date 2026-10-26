import { Button } from "@proxyshard/shardx-ui-kit";
import { fmtBytes } from "./format";
import type { TrafficStatsSnapshot } from "../../entities/traffic-stats";

export function TrafficStatsDrawer({
  stats,
  busy,
  error,
  onStart,
  onStop,
  onStartAll,
  onStopAll,
  onClear,
  onRefresh,
  onClose,
}: {
  stats: TrafficStatsSnapshot | null;
  busy: boolean;
  error: string;
  onStart: () => void;
  onStop: () => void;
  onStartAll: () => void;
  onStopAll: () => void;
  onClear: () => void;
  onRefresh: () => void;
  onClose: () => void;
}) {
  const totals = stats?.totals;
  const rows = stats?.urls ?? [];

  return (
    <section className="flex min-h-0 w-[min(620px,calc(100vw-32px))] shrink-0 flex-col overflow-hidden rounded-xl bg-bg-white-0 shadow-xl ring-1 ring-inset ring-stroke-soft-200">
      <header className="flex shrink-0 items-center gap-2 border-b border-stroke-soft-200 px-3 py-2">
        <h3 className="m-0 text-label-sm text-text-strong-950">轻量流量统计</h3>
        <span
          className={`rounded-full px-2 py-0.5 text-[10px] ${
            stats?.worker_alive || stats?.auto_capture_all
              ? "bg-success-alpha-10 text-success-base"
              : "bg-bg-weak-50 text-text-soft-400"
          }`}
        >
          {stats?.worker_alive ? "当前环境采集中" : stats?.auto_capture_all ? "全环境自动跟随已开" : "已停止采集"}
        </span>
        <span className="flex-1" />
        <button
          type="button"
          onClick={onRefresh}
          disabled={busy}
          title="刷新统计"
          className="grid size-6 cursor-pointer place-items-center rounded-lg border-0 bg-transparent text-text-sub-600 hover:bg-bg-weak-50 disabled:opacity-40"
        >
          ↻
        </button>
        <button
          type="button"
          onClick={onClose}
          title="关闭"
          className="grid size-6 cursor-pointer place-items-center rounded-lg border-0 bg-transparent text-text-sub-600 hover:bg-bg-weak-50"
        >
          ×
        </button>
      </header>

      <div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-stroke-soft-200 px-3 py-2">
        <Button
          variant={stats?.worker_alive ? "error" : "primary"}
          mode="filled"
          size="small"
          disabled={busy || (!stats?.worker_alive && !stats?.profile_running)}
          onClick={stats?.worker_alive ? onStop : onStart}
        >
          {stats?.worker_alive ? "停止当前环境" : stats?.profile_running ? "开始当前环境" : "环境未运行"}
        </Button>
        <Button
          variant="neutral"
          mode="stroke"
          size="small"
          disabled={busy}
          onClick={stats?.auto_capture_all ? onStopAll : onStartAll}
        >
          {stats?.auto_capture_all ? "停止全部环境" : "恢复全环境跟随"}
        </Button>
        <Button variant="neutral" mode="ghost" size="small" disabled={busy} onClick={onClear}>
          清空当前统计
        </Button>
      </div>

      {error && (
        <div className="mx-3 mt-2 rounded-lg bg-error-alpha-10 px-3 py-2 text-[11px] text-error-base">{error}</div>
      )}

      <div className="grid shrink-0 grid-cols-2 gap-x-4 gap-y-1 border-b border-stroke-soft-200 px-3 py-2.5 text-[11px] text-text-sub-600 sm:grid-cols-4">
        <span>
          请求 <b className="font-medium tabular-nums text-text-strong-950">{totals?.requests ?? 0}</b>
        </span>
        <span>
          确认缓存命中 <b className="font-medium tabular-nums text-success-base">{totals?.cache_hits ?? 0}</b>
        </span>
        <span>
          走网络响应 <b className="font-medium tabular-nums text-text-strong-950">{totals?.network_responses ?? 0}</b>
        </span>
        <span>
          响应字节 <b className="font-medium tabular-nums text-text-strong-950">{fmtBytes(totals?.response_bytes ?? 0)}</b>
        </span>
        <span>
          请求体估算 <b className="font-medium tabular-nums text-text-strong-950">{fmtBytes(totals?.request_body_bytes_estimate ?? 0)}</b>
        </span>
        <span>
          请求体待确认 <b className="font-medium tabular-nums text-warning-base">{totals?.request_body_size_unknown_requests ?? 0}</b>
        </span>
        <span>
          缓存体积估算 <b className="font-medium tabular-nums text-text-strong-950">{fmtBytes(totals?.estimated_cached_bytes ?? 0)}</b>
        </span>
        <span>
          缓存状态待确认 <b className="font-medium tabular-nums text-warning-base">{totals?.unknown_cache_state ?? 0}</b>
        </span>
        <span>
          失败 <b className="font-medium tabular-nums text-text-strong-950">{totals?.failed_requests ?? 0}</b>
        </span>
        {totals?.omitted_url_requests ? (
          <span>
            超出 URL 上限 <b className="font-medium tabular-nums">{totals.omitted_url_requests}</b>
          </span>
        ) : null}
      </div>

      <p className="m-0 shrink-0 border-b border-stroke-soft-200 px-3 py-2 text-[10.5px] leading-relaxed text-text-soft-400">
        只记录页面 HTTP(S) 元数据，不记录正文或落盘。请求体大小只按 Content-Length 估算；有请求体但长度未提供时记为待确认，不读取正文。
        响应字节不含请求头、TLS/SOCKS 开销或浏览器后台流量，WebSocket 也不计入。缓存体积是估算值，查询参数值已隐藏。
        默认跟随每个运行中的环境（每个环境一条只读 CDP 监听，不改变代理请求）—— 接口/自动化创建的临时环境也在内，窗口关掉后统计仍留在列表里。
        「停止全部环境」只作用于本次运行。统计从挂上的那一刻开始记，已关闭的环境不会补记。
      </p>

      <div className="min-h-0 flex-1 overflow-y-auto px-3 py-2">
        {rows.length === 0 ? (
          <p className="m-0 py-8 text-center text-paragraph-xs text-text-soft-400">
            {stats?.worker_alive || stats?.auto_capture_all
              ? "等待页面请求……"
              : "采集已停止。点「恢复全环境跟随」或「开始当前环境」，再执行一次注册流程。"}
          </p>
        ) : (
          <div className="flex flex-col gap-1.5">
            {rows.map((row) => (
              <div key={`${row.method}:${row.url}`} className="rounded-lg bg-bg-weak-50 px-2.5 py-2">
                <code className="block break-all text-[10.5px] text-text-strong-950">{row.url}</code>
                <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-0.5 text-[10px] text-text-sub-600">
                  <span className="font-medium text-text-strong-950">{row.method}</span>
                  <span>请求 {row.requests}</span>
                  <span className="text-success-base">缓存命中 {row.cache_hits}</span>
                  <span>走网络 {row.network_responses}</span>
                  <span className="text-warning-base">待确认 {row.unknown_cache_state}</span>
                  <span>失败 {row.failed_requests}</span>
                  <span>请求体估算 {fmtBytes(row.request_body_bytes_estimate)}</span>
                  {row.request_body_size_unknown_requests > 0 && (
                    <span className="text-warning-base">体积待确认 {row.request_body_size_unknown_requests}</span>
                  )}
                  <span className="font-medium text-text-strong-950">响应 {fmtBytes(row.response_bytes)}</span>
                  {row.estimated_cached_bytes > 0 && <span>缓存估算 {fmtBytes(row.estimated_cached_bytes)}</span>}
                  <span className="text-text-soft-400">{Object.keys(row.resource_types).join(" / ")}</span>
                </div>
              </div>
            ))}
          </div>
        )}
      </div>
    </section>
  );
}
