import { useEffect, useRef, useState } from "react";
import { Button, Select } from "@proxyshard/shardx-ui-kit";
import {
  AlertIcon,
  DownloadIcon,
  FolderIcon,
  InfoIcon,
  MoreIcon,
  NavSettingsIcon,
  PauseIcon,
  RefreshIcon,
  SearchIcon,
} from "../../shared/icons";
import type { PacketAggregateTotals } from "../../entities/packets";
import type { PacketStreamStatus } from "../../entities/packets/model/stream";
import { fmtBytes, fmtMs } from "./format";
import { PacketPopover } from "./PacketPopover";

/// 抓包控制台的两层工具条。旧版把 12 个控件平铺在一行 `flex-wrap` 里：环境、
/// 搜索、方法、类型、状态、瀑布、刷新、设置、断点、归档、视图、AI —— 既没有
/// 优先级，1366px 下还必然折行，而最常按的「开始抓包」反而藏在设置弹窗里。
///
/// 现在按职责拆开：
///   会话条 —— 采不采、采到多少（录制开关 / 环境 / 连接态 / 全量统计 / 健康 / 设置）
///   检索条 —— 看哪些、怎么看（搜索 / 状态 / 方法 / 类型 / 视图 / 断点 / 导出 / 更多）

export type PacketViewMode = "list" | "group" | "timeline";
export type StatusKind = "all" | "success" | "redirect" | "error";

export const STATUS_CHIPS: { id: StatusKind; label: string }[] = [
  { id: "all", label: "全部" },
  { id: "success", label: "成功" },
  { id: "redirect", label: "重定向" },
  { id: "error", label: "错误" },
];

const METHOD_OPTIONS = ["", "GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"].map((m) => ({
  label: m === "" ? "全部方法" : m,
  value: m,
}));

const TYPE_OPTIONS = ["", "Document", "XHR", "Fetch", "Script", "Stylesheet", "Image", "Media", "WebSocket"].map(
  (t) => ({ label: t === "" ? "全部类型" : t, value: t }),
);

function MenuItem({
  onClick,
  disabled,
  children,
}: {
  onClick?: () => void;
  disabled?: boolean;
  children: React.ReactNode;
}) {
  return (
    <button
      type="button"
      disabled={disabled}
      onClick={onClick}
      className="flex w-full cursor-pointer items-center gap-2 rounded-lg border-0 bg-transparent px-2.5 py-1.5 text-left text-label-xs text-text-sub-600 transition-colors hover:bg-bg-weak-50 disabled:cursor-not-allowed disabled:opacity-40"
    >
      {children}
    </button>
  );
}

// ---------------------------------------------------------------- 录制开关

export type CapturePillProps = {
  enabled: boolean;
  workerAlive: boolean;
  busy: boolean;
  disabled: boolean;
  onToggle: (next: boolean) => void;
};

/// 一级录制开关。红色实心 = 正在录，描边 = 已停 —— 状态栏不再重复这句话。
export function CapturePill({ enabled, workerAlive, busy, disabled, onToggle }: CapturePillProps) {
  const active = enabled && workerAlive;
  const waiting = enabled && !workerAlive;
  // 开关开着、采集器却没连上：头几秒是真的在启动，再往后就是环境没启动 / CDP
  // 没连上。以前一律显示「启动中」—— 用户会一直等一个不会结束的启动。
  const [stuck, setStuck] = useState(false);
  useEffect(() => {
    setStuck(false);
    if (!waiting) return;
    const t = window.setTimeout(() => setStuck(true), 5000);
    return () => window.clearTimeout(t);
  }, [waiting]);
  const label = active ? "录制中" : waiting ? (stuck ? "未连接" : "启动中") : "开始抓包";
  const title = disabled
    ? "先选一个环境"
    : active
      ? "点击停止抓包（已捕获的记录会保留）"
      : stuck
        ? "抓包开关开着，但采集器没连上环境：请确认环境已启动。连上后会自动开始采集，不用再点。"
        : "点击开始抓包（需环境已启动、CDP 已连接）";
  return (
    <button
      type="button"
      disabled={disabled || busy}
      onClick={() => onToggle(!enabled)}
      title={title}
      className={`inline-flex shrink-0 cursor-pointer items-center gap-1.5 rounded-full border-0 px-3 py-1.5 text-label-xs font-medium transition-colors disabled:cursor-not-allowed disabled:opacity-50 ${
        active
          ? "bg-error-base text-white"
          : waiting
            ? "bg-warning-alpha-10 text-warning-base ring-1 ring-inset ring-warning-alpha-24"
            : "bg-bg-weak-50 text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200 hover:bg-soft-200"
      }`}
    >
      <span className={`size-2 shrink-0 rounded-full ${active ? "animate-pulse bg-white" : "bg-current"}`} />
      {label}
    </button>
  );
}

// ---------------------------------------------------------------- 健康胶囊

export type CaptureHealth = { evicted: number; dropped: number; sinkErrors: number };

const HEALTH_ROWS: { key: keyof CaptureHealth; label: string; why: string }[] = [
  { key: "evicted", label: "已逐出", why: "超出内存预算被丢掉的旧记录。调大「缓冲上限」可保留更多。" },
  { key: "dropped", label: "事件丢弃", why: "实时推送端跟不上接收端（tokio broadcast lagged）。只在实时流上有意义。" },
  { key: "sinkErrors", label: "落盘失败", why: "JSONL 写入失败，通常是磁盘空间或权限问题。" },
];

/// 采集侧的观测计数器（P5）。正常时只占一个绿点，异常才变红并展开 ——
/// 旧版把这三个数和业务统计并排，全是红字，反而没人看。
export function HealthPill({ health }: { health: CaptureHealth }) {
  const [open, setOpen] = useState(false);
  const healthRef = useRef<HTMLButtonElement>(null);
  const total = health.evicted + health.dropped + health.sinkErrors;
  const bad = total > 0;

  return (
    <div className="relative shrink-0">
      <button
        type="button"
        ref={healthRef}
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
        title={bad ? "采集侧有告警，点击查看" : "采集侧没有发现问题"}
        className={`inline-flex cursor-pointer items-center gap-1.5 rounded-full border-0 px-2.5 py-1 text-[11px] ring-1 ring-inset transition-colors ${
          bad
            ? "bg-error-alpha-10 text-error-base ring-error-alpha-24"
            : "bg-success-alpha-10 text-success-base ring-success-alpha-24"
        }`}
      >
        <span className={`size-1.5 shrink-0 rounded-full ${bad ? "bg-error-base" : "bg-success-base"}`} />
        {bad ? `${total} 项告警` : "健康"}
      </button>
      <PacketPopover open={open} anchorRef={healthRef} onClose={() => setOpen(false)}>
        <div className="px-2.5 pb-1 pt-1.5 text-[10px] uppercase tracking-wide text-text-soft-400">采集侧观测</div>
        {HEALTH_ROWS.map((r) => {
          const n = health[r.key];
          return (
            <div key={r.key} className="flex gap-2 rounded-lg px-2.5 py-1.5">
              <span
                className={`mt-0.5 w-6 shrink-0 text-right font-mono text-[10.5px] tabular-nums ${
                  n > 0 ? "text-error-base" : "text-text-soft-300"
                }`}
              >
                {n}
              </span>
              <div className="min-w-0">
                <div className="text-label-xs text-text-strong-950">{r.label}</div>
                <div className="mt-0.5 text-[10.5px] leading-relaxed text-text-soft-400">{r.why}</div>
              </div>
            </div>
          );
        })}
      </PacketPopover>
    </div>
  );
}

// ---------------------------------------------------------------- 会话条

export type SessionBarProps = {
  profiles: { label: string; value: string }[];
  profileId: string;
  onProfile: (id: string) => void;

  captureOn: boolean;
  workerAlive: boolean;
  busy: boolean;
  onToggleCapture: (next: boolean) => void;
  trafficStatsEnabled: boolean;
  onTrafficStats: () => void;

  streamStatus: PacketStreamStatus;

  /// 全量统计（aggregate.totals）。未就绪时退回 store 条数，只显示条数。
  totals: PacketAggregateTotals | null;
  /// store 里的全量条数（status.count）—— 不依赖 aggregate 的兜底数字。
  storeCount: number;

  onStats: () => void;
  health: CaptureHealth;
  onSettings: () => void;
};

/// 会话条：回答「采不采、采到多少」。所有数字都是**全量**口径 —— 列表底部
/// 那组数字只算当前已加载的一页，两者刻意不同源，各自标明。
export function SessionBar({
  profiles,
  profileId,
  onProfile,
  captureOn,
  workerAlive,
  busy,
  onToggleCapture,
  trafficStatsEnabled,
  onTrafficStats,
  streamStatus,
  totals,
  storeCount,
  onStats,
  health,
  onSettings,
}: SessionBarProps) {
  const count = totals?.count ?? storeCount;

  return (
    <div className="flex shrink-0 flex-wrap items-center gap-2.5 rounded-xl bg-bg-white-0 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
      <CapturePill
        enabled={captureOn}
        workerAlive={workerAlive}
        busy={busy}
        disabled={!profileId}
        onToggle={onToggleCapture}
      />

      <button
        type="button"
        onClick={onTrafficStats}
        disabled={!profileId}
        title="独立的只读流量统计，默认跟随全部运行环境（含临时环境），不改变抓包台设置"
        className={`inline-flex shrink-0 cursor-pointer items-center gap-1.5 rounded-full border-0 px-3 py-1.5 text-label-xs font-medium ring-1 ring-inset transition-colors disabled:cursor-not-allowed disabled:opacity-50 ${
          trafficStatsEnabled
            ? "bg-success-alpha-10 text-success-base ring-success-alpha-24"
            : "bg-bg-weak-50 text-text-sub-600 ring-stroke-soft-200 hover:bg-soft-200"
        }`}
      >
        <span className={`size-1.5 rounded-full ${trafficStatsEnabled ? "bg-success-base" : "bg-text-soft-300"}`} />
        轻量流量
      </button>

      <div className="w-52 shrink-0">
        <Select
          label="环境"
          size="small"
          isSearchable
          searchPlaceholder="搜索环境名称…"
          value={profileId}
          onChange={onProfile}
          placeholder="选择一个环境"
          options={profiles}
        />
      </div>

      <span
        className="inline-flex shrink-0 items-center gap-1.5 text-[11px] text-text-sub-600"
        title="实时流断开时会自动退回每 3 秒轮询，不影响采集"
      >
        <span
          className={`size-1.5 rounded-full ${
            streamStatus === "live"
              ? "bg-primary-base"
              : streamStatus === "connecting"
                ? "animate-pulse bg-warning-base"
                : "bg-text-soft-300"
          }`}
        />
        {streamStatus === "live" ? "实时流" : streamStatus === "connecting" ? "连接中" : "轮询"}
      </span>

      <span className="hidden h-4 w-px bg-stroke-soft-200 sm:block" />

      <div className="flex shrink-0 items-center gap-3 text-[11px] text-text-sub-600">
        <span className="text-text-soft-400" title="以下均为全量口径，不受列表分页影响">
          全量
        </span>
        <span>
          <b className="font-medium tabular-nums text-text-strong-950">{count.toLocaleString()}</b> 条
        </span>
        {(totals?.problems ?? 0) > 0 && (
          <span className="text-error-base" title="网络失败（net::ERR_*）或 4xx/5xx">
            <b className="font-medium tabular-nums">{totals!.problems}</b> 个错误
          </span>
        )}
        <span className="hidden tabular-nums sm:inline">{fmtBytes(totals?.net_bytes ?? totals?.bytes ?? 0)}</span>
        {(totals?.cache_bytes ?? 0) > 0 && (
          <span className="hidden tabular-nums text-success-base sm:inline" title="缓存命中，未走真实网络">
            缓存命中 {fmtBytes(totals!.cache_bytes!)}
          </span>
        )}
        <span className="hidden md:inline">
          平均 <b className="font-medium tabular-nums text-text-strong-950">{fmtMs(totals?.avg_ms ?? null)}</b>
        </span>
        <span className="hidden lg:inline">
          最慢 <b className="font-medium tabular-nums text-text-strong-950">{fmtMs(totals?.max_ms ?? null)}</b>
        </span>
      </div>

      <button
        type="button"
        onClick={onStats}
        disabled={!profileId}
        title="按域名 / 方法 / 类型 / 状态看全量分布"
        className="shrink-0 cursor-pointer rounded-lg border-0 bg-bg-weak-50 px-2.5 py-1 text-[11px] text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200 transition-colors hover:bg-soft-200 disabled:cursor-not-allowed disabled:opacity-40"
      >
        统计
      </button>

      <span className="flex-1" />
      <HealthPill health={health} />
      <button
        type="button"
        onClick={onSettings}
        title="采集设置"
        className="grid size-7 shrink-0 cursor-pointer place-items-center rounded-lg border-0 bg-transparent text-text-sub-600 transition-colors hover:bg-bg-weak-50"
      >
        <NavSettingsIcon className="size-4" />
      </button>
    </div>
  );
}

// ---------------------------------------------------------------- 检索条

export type FilterBarProps = {
  disabled: boolean;

  query: string;
  onQuery: (v: string) => void;
  searching?: boolean;
  warnings?: string[];
  onClearFilters: () => void;
  hasFilters: boolean;
  statusKind: StatusKind;
  onStatusKind: (v: StatusKind) => void;
  methodFilter: string;
  onMethod: (v: string) => void;
  typeFilter: string;
  onType: (v: string) => void;

  viewMode: PacketViewMode;
  onViewMode: (v: PacketViewMode) => void;

  showWaterfall: boolean;
  onToggleWaterfall: () => void;
  onRefresh: () => void;
  onImportArchive: () => void;

  /// 待决断点数量。>0 时按钮变强调色并挂徽章。
  holdCount: number;
  onBreakpoints: () => void;
  onExport: () => void;
  /// 扫一遍当前缓冲，报「这轮哪里不对劲」。低频动作 → 收进「更多」。
  onScanFindings: () => void;
};

/// 检索条：回答「看哪些、怎么看」。搜索框输入的是服务端查询语法
/// （`status:>=400 domain:x body:签名`），筛选在 Rust 侧求值。
export function FilterBar({
  disabled,
  query,
  onQuery,
  searching = false,
  warnings = [],
  onClearFilters,
  hasFilters,
  statusKind,
  onStatusKind,
  methodFilter,
  onMethod,
  typeFilter,
  onType,
  viewMode,
  onViewMode,
  showWaterfall,
  onToggleWaterfall,
  onRefresh,
  onImportArchive,
  holdCount,
  onBreakpoints,
  onExport,
  onScanFindings,
}: FilterBarProps) {
  const [moreOpen, setMoreOpen] = useState(false);
  const moreRef = useRef<HTMLButtonElement>(null);
  const [searchHelp, setSearchHelp] = useState(false);
  const searchRef = useRef<HTMLInputElement>(null);
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "f") {
        const target = event.target as HTMLElement | null;
        if (target?.closest('[role="dialog"]') || target?.tagName === "TEXTAREA") return;
        event.preventDefault();
        searchRef.current?.focus();
        searchRef.current?.select();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  return (
    <div className="flex shrink-0 flex-wrap items-center gap-2 rounded-xl bg-bg-white-0 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
      <div className="flex min-w-56 flex-1 items-center gap-2 rounded-lg bg-bg-weak-50 px-2.5 ring-1 ring-inset ring-stroke-soft-200">
        <SearchIcon className="size-3.5 shrink-0 text-text-soft-400" />
        <input
          ref={searchRef}
          aria-label="搜索抓包记录"
          aria-describedby="packet-search-help"
          disabled={disabled}
          value={query}
          onChange={(e) => onQuery(e.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Escape") { event.stopPropagation(); onQuery(""); }
            if (event.key === "Enter" && !event.nativeEvent.isComposing) onRefresh();
          }}
          placeholder="搜索 URL、请求头、载荷或响应…（Ctrl+F）"
          className="h-7 w-full min-w-0 border-0 bg-transparent text-label-xs text-text-strong-950 outline-none placeholder:text-text-soft-400"
        />
        {searching && <span role="status" className="shrink-0 text-[10.5px] text-text-soft-400">搜索中…</span>}
        {query && <button type="button" aria-label="清空搜索文字" onClick={() => { onQuery(""); searchRef.current?.focus(); }} className="border-0 bg-transparent text-text-soft-400 hover:text-text-strong-950">×</button>}
      </div>
      <button type="button" aria-expanded={searchHelp} onClick={() => setSearchHelp((value) => !value)} className="border-0 bg-transparent text-[11px] text-primary-base">搜索帮助</button>
      {hasFilters && <button type="button" onClick={onClearFilters} className="border-0 bg-transparent text-[11px] text-text-sub-600">清空筛选</button>}

      <div className="flex shrink-0 items-center gap-1 rounded-lg bg-bg-weak-50 p-0.5">
        {STATUS_CHIPS.map((c) => (
          <button
            key={c.id}
            type="button"
            onClick={() => onStatusKind(c.id)}
            className={`shrink-0 cursor-pointer rounded-[6px] border-0 px-2 py-1 text-label-xs transition-colors ${
              statusKind === c.id
                ? "bg-bg-white-0 text-text-strong-950 shadow-xs"
                : "bg-transparent text-text-soft-400 hover:text-text-sub-600"
            }`}
          >
            {c.label}
          </button>
        ))}
      </div>

      <div className="w-28 shrink-0">
        <Select size="small" isSearchable={false} value={methodFilter} onChange={onMethod} options={METHOD_OPTIONS} />
      </div>
      <div className="w-28 shrink-0">
        <Select size="small" isSearchable={false} value={typeFilter} onChange={onType} options={TYPE_OPTIONS} />
      </div>

      <span className="hidden h-4 w-px bg-stroke-soft-200 sm:block" />

      <div className="flex shrink-0 items-center overflow-hidden rounded-lg ring-1 ring-inset ring-stroke-soft-200">
        {(
          [
            ["list", "列表"],
            ["group", "域名"],
            ["timeline", "时间轴"],
          ] as const
        ).map(([m, label]) => (
          <button
            key={m}
            type="button"
            onClick={() => onViewMode(m)}
            className={`cursor-pointer border-0 px-2.5 py-1.5 text-[11px] transition-colors ${
              viewMode === m ? "bg-primary-alpha-10 font-medium text-primary-base" : "bg-bg-white-0 text-text-sub-600"
            }`}
          >
            {label}
          </button>
        ))}
      </div>

      {/* 断点与导出常驻可见 —— 它们不是低频动作，不藏进「更多」。 */}
      <button
        type="button"
        disabled={disabled}
        onClick={onBreakpoints}
        title="命中的请求会停在发出前，等你放行、改参或失败"
        className={`inline-flex shrink-0 cursor-pointer items-center gap-1.5 rounded-lg border-0 px-2.5 py-1.5 text-[11px] transition-colors disabled:cursor-not-allowed disabled:opacity-40 ${
          holdCount > 0
            ? "bg-error-alpha-10 text-error-base ring-1 ring-inset ring-error-alpha-24"
            : "bg-bg-white-0 text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200 hover:bg-bg-weak-50"
        }`}
      >
        <PauseIcon className="size-3.5" />
        断点
        {holdCount > 0 && (
          <span className="grid h-4 min-w-4 place-items-center rounded-full bg-error-base px-1 text-[9.5px] font-medium leading-none text-white">
            {holdCount}
          </span>
        )}
      </button>

      <button
        type="button"
        disabled={disabled}
        onClick={onExport}
        className="inline-flex shrink-0 cursor-pointer items-center gap-1.5 rounded-lg border-0 bg-bg-white-0 px-2.5 py-1.5 text-[11px] text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200 transition-colors hover:bg-bg-weak-50 disabled:cursor-not-allowed disabled:opacity-40"
      >
        <DownloadIcon className="size-3.5" />
        导出
      </button>

      <div className="relative shrink-0">
        <button
          type="button"
          ref={moreRef}
          aria-expanded={moreOpen}
          onClick={() => setMoreOpen((v) => !v)}
          className="inline-flex cursor-pointer items-center gap-1 rounded-lg border-0 bg-bg-white-0 px-2.5 py-1.5 text-[11px] text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200 transition-colors hover:bg-bg-weak-50"
        >
          <MoreIcon className="size-3.5" />
          更多
        </button>
        <PacketPopover open={moreOpen} anchorRef={moreRef} onClose={() => setMoreOpen(false)}>
          <MenuItem
            disabled={disabled}
            onClick={() => {
              setMoreOpen(false);
              onRefresh();
            }}
          >
            <RefreshIcon className="size-3.5" />
            重新拉取当前页
          </MenuItem>
          <MenuItem
            disabled={disabled}
            onClick={() => {
              setMoreOpen(false);
              onToggleWaterfall();
            }}
          >
            {showWaterfall ? "隐藏瀑布列" : "显示瀑布列"}
          </MenuItem>
          <MenuItem
            disabled={disabled}
            onClick={() => {
              setMoreOpen(false);
              onImportArchive();
            }}
          >
            <FolderIcon className="size-3.5" />
            导入 / 归档
          </MenuItem>
          <MenuItem
            disabled={disabled}
            onClick={() => {
              setMoreOpen(false);
              onScanFindings();
            }}
          >
            <AlertIcon className="size-3.5" />
            扫描异常
          </MenuItem>
        </PacketPopover>
      </div>
      <div id="packet-search-help" className={searchHelp ? "w-full text-[11px] leading-relaxed text-text-soft-400" : "sr-only"}>
        搜索整个内存缓冲，多个关键字同时满足；body: 搜载荷与响应，request: 仅搜请求载荷，response: 仅搜响应，header: 搜请求/响应头。含空格的字段值用双引号；type:XHR 是资源类型，mime:json 是内容类型。
        {searchHelp && <div className="mt-1.5 flex flex-wrap gap-1.5">
          {["status:error", "type:XHR", "mime:json", "slower-than:1s", 'request:"hello world"', "url:*/api/*"].map((example) => (
            <button key={example} type="button" disabled={disabled} onClick={() => { onQuery(query.trim() ? `${query.trim()} ${example}` : example); searchRef.current?.focus(); }} className="rounded bg-bg-weak-50 px-2 py-0.5 font-mono text-[10.5px] text-primary-base">{example}</button>
          ))}
        </div>}
      </div>
      {warnings.length > 0 && <div role="status" className="w-full text-[11px] text-warning-base">{warnings.join("；")}。无效条件按普通关键字搜索。</div>}
    </div>
  );
}

// ---------------------------------------------------------------- 提示条

/// 被断点拦下的请求会让发起它的页面一直转圈，所以必须常驻可见 ——
/// 旧版要用户自己点开断点弹窗才能看到。
export function HoldBanner({
  count,
  busy,
  onOpen,
  onReleaseAll,
}: {
  count: number;
  busy: boolean;
  onOpen: () => void;
  onReleaseAll: () => void;
}) {
  if (count <= 0) return null;
  return (
    <div className="flex shrink-0 flex-wrap items-center gap-2.5 rounded-xl bg-error-alpha-10 px-3 py-2 text-label-xs text-error-base ring-1 ring-inset ring-error-alpha-24">
      <PauseIcon className="size-4 shrink-0" />
      <b className="font-medium">{count} 个请求被断点拦下</b>
      <span className="text-text-sub-600">页面正在等待放行</span>
      <span className="flex-1" />
      <Button variant="neutral" mode="stroke" size="2xsmall" isLoading={busy} onClick={onReleaseAll}>
        全部放行
      </Button>
      <Button variant="primary" mode="filled" size="2xsmall" onClick={onOpen}>
        去处理
      </Button>
    </div>
  );
}

/// 有筛选条件时新到的包不能直接追加（服务端全文无法复查），只能暂停实时追加。
/// 旧版只在过滤 chips 行末尾写一句灰色小字，很容易被当成「界面卡住了」。
///
/// `hitCount` = 本页（当前已加载）命中数，`totalCount` = 全量条数 —— 两个数字
/// 刻意不同源：筛选在 Rust 侧求值，前端拿不到「被排除了多少」，所以只报
/// 「本页命中 / 全量多少」，不编造一个减法出来的差值。
export function FilterPausedBar({
  chips,
  hitCount,
  totalCount,
  onResume,
  onRemove,
  onRefresh,
}: {
  chips: { key: string; label: string }[];
  hitCount: number;
  totalCount: number | null;
  onResume: () => void;
  onRemove: (key: string) => void;
  onRefresh: () => void;
}) {
  if (chips.length === 0) return null;
  return (
    <div className="flex shrink-0 flex-wrap items-center gap-2 rounded-xl bg-bg-white-0 px-3 py-1.5 ring-1 ring-inset ring-stroke-soft-200">
      {chips.map((c) => (
        <button
          type="button"
          key={c.key}
          title={`移除条件：${c.label}`}
          onClick={() => onRemove(c.key)}
          className="max-w-64 truncate rounded-[4px] border-0 bg-primary-alpha-10 px-1.5 py-px text-[10.5px] text-primary-base ring-1 ring-inset ring-primary-alpha-24"
        >
          {c.label} ×
        </button>
      ))}
      <span className="inline-flex items-center gap-1 rounded-[6px] bg-warning-alpha-10 px-1.5 py-px text-[10.5px] text-warning-base ring-1 ring-inset ring-warning-alpha-24">
        <PauseIcon className="size-3" />
        实时追加已暂停
      </span>
      <button
        type="button"
        onClick={onResume}
        className="cursor-pointer border-0 bg-transparent p-0 text-[10.5px] text-primary-base underline"
      >
        清空并恢复实时
      </button>
      <button type="button" onClick={onRefresh} className="border-0 bg-transparent text-[10.5px] text-primary-base underline">刷新筛选结果</button>
      <span className="flex-1" />
      <span className="text-[10.5px] text-text-soft-400">
        本页命中 <b className="tabular-nums text-text-sub-600">{hitCount.toLocaleString()}</b> 条
        {totalCount != null && (
          <>
            {" · "}全量 <b className="tabular-nums text-text-sub-600">{totalCount.toLocaleString()}</b> 条
          </>
        )}
      </span>
    </div>
  );
}

/// 采集停止 / 没抓到东西时的空态。旧版只有一句「还没有抓包记录」，不给动作，
/// 用户得自己去「设置」里把开关打开。
export function CaptureEmptyState({
  captureOn,
  workerAlive,
  disabled,
  onStart,
  hint,
}: {
  captureOn: boolean;
  workerAlive: boolean;
  disabled: boolean;
  onStart: () => void;
  hint: string;
}) {
  return (
    <div className="grid flex-1 place-items-center px-8 py-12 text-center">
      <div className="flex max-w-md flex-col items-center gap-3">
        <InfoIcon className="size-5 text-text-soft-300" />
        <p className="m-0 text-paragraph-xs leading-relaxed text-text-soft-400">{hint}</p>
        {!captureOn && (
          <>
            <Button variant="primary" mode="filled" size="small" disabled={disabled} onClick={onStart}>
              开始抓包
            </Button>
            <p className="m-0 text-[10.5px] leading-relaxed text-text-soft-400">
              抓包在环境启动（CDP 已连接）后生效，会自动覆盖该环境所有窗口与后续新开的 Tab。
              只读 Network 域，不暂停、不改写流量。
            </p>
          </>
        )}
        {captureOn && !workerAlive && (
          <p className="m-0 text-[10.5px] leading-relaxed text-warning-base">
            采集已开启但采集器未就绪 —— 通常是环境还没启动，或刚启动还在连接。
          </p>
        )}
      </div>
    </div>
  );
}
