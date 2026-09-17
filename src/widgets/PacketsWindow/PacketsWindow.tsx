import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Alert, Button, DialogModal, Input, Select, Switch } from "@proxyshard/shardx-ui-kit";
import { DeleteIcon, DownloadIcon, RefreshIcon } from "../../shared/icons";
import { toast } from "../../shared/lib/toast";
import { save as saveDialog } from "@tauri-apps/plugin-dialog";
import { openPath } from "@tauri-apps/plugin-opener";
import { profileList } from "../../entities/profile/model/api";
import {
  packetClear,
  packetConfigure,
  packetExportHarToFile,
  packetGet,
  packetList,
  packetStatus,
  packetTargets,
} from "../../entities/packets";
import { replayImportFromPacket } from "../../entities/replays";
import { connectPacketStream, STREAM_KEEP, type PacketStreamStatus } from "../../entities/packets/model/stream";
import type { PacketCaptureStatus, PacketQuery, PacketRecord, PacketSummary } from "../../entities/packets";
import { mergeOlder } from "../../entities/packets/model/merge";
import { PacketList } from "./PacketList";
import { PacketDetailPanel, type DetailTab } from "./PacketDetailPanel";
import { PacketAiPanel } from "./PacketAiPanel";
import { PacketComposer } from "./PacketComposer";
import { ArchiveDialog, BreakpointsDialog } from "./PacketConsoleDialogs";
import { PacketGroupedList, PacketTimeline } from "./PacketViews";
import { fmtBytes, fmtMs } from "./format";
import { parseSearch } from "./search";
import { FolderIcon, PauseIcon } from "../../shared/icons";

type StatusKind = "all" | "success" | "redirect" | "error";

const STATUS_CHIPS: { id: StatusKind; label: string }[] = [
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

const BUFFER_OPTIONS = [
  { label: "不限制", value: "0" },
  { label: "500 条", value: "500" },
  { label: "2000 条", value: "2000" },
  { label: "10000 条", value: "10000" },
];

/// 列表一页取多少条。以前是一次拉 2000 条（还会被后端 `limit` 截断），
/// 现在首屏取一页，更早的用 seq 游标翻（P1-γ）—— 翻页是"只取这一页"，
/// 不是"把 limit 越调越大再重传前面所有页"。
const PAGE_SIZE = 300;

/// Chip → server-side status syntax (see Rust status_matches).
const KIND_STATUS: Record<StatusKind, string | undefined> = {
  all: undefined,
  success: "<300",
  redirect: "3xx",
  error: "error",
};

// ---- the console itself ----
//
// Lives in `widgets` rather than `pages` because it has two hosts: the Packets
// page in the launcher window and the floating packet console window. Both
// render this one component, so there is a single implementation to keep
// working — the page is a shell around it.
//
// Layout: toolbar / list + docked detail / status bar. The old version put
// every capture toggle in one strip and opened details in a modal; the toggles
// moved into the settings dialog and details became a docked pane so several
// packets can be read in a row.

/// `embedded` renders the console as the whole content of a floating window:
/// no page heading (the OS window title already says what it is) and the detail
/// pane docks below the list instead of beside it.
export function PacketsWindow({ embedded = false }: { embedded?: boolean } = {}) {
  const [profiles, setProfiles] = useState<{ label: string; value: string }[]>([]);
  const [profileId, setProfileId] = useState("");
  const [status, setStatus] = useState<PacketCaptureStatus | null>(null);
  const [packets, setPackets] = useState<PacketSummary[]>([]);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  const [query, setQuery] = useState("");
  const [methodFilter, setMethodFilter] = useState("");
  const [typeFilter, setTypeFilter] = useState("");
  const [statusKind, setStatusKind] = useState<StatusKind>("all");
  const [showWaterfall, setShowWaterfall] = useState(true);

  const [selected, setSelected] = useState<PacketRecord | null>(null);
  const [detailTab, setDetailTab] = useState<DetailTab>("overview");
  const [savingTemplate, setSavingTemplate] = useState(false);
  const [autoRefresh, setAutoRefresh] = useState(true);
  const [showSettings, setShowSettings] = useState(false);
  const [composing, setComposing] = useState(false);
  const [showBreakpoints, setShowBreakpoints] = useState(false);
  const [showArchive, setShowArchive] = useState(false);
  /// List is the default; group/timeline are read-only views over the same rows.
  const [viewMode, setViewMode] = useState<"list" | "group" | "timeline">("list");
  const [streamStatus, setStreamStatus] = useState<PacketStreamStatus>("off");
  /// 分页（P1-γ）：首屏一页，更早的用游标翻。`olderCursor` 就是"当前加载窗口
  /// 最旧那条的 seq"，`olderStale` = 那条已经被后端内存预算逐出。
  const [hasOlder, setHasOlder] = useState(false);
  const [olderCursor, setOlderCursor] = useState<number | null>(null);
  const [olderStale, setOlderStale] = useState(false);
  const [loadingOlder, setLoadingOlder] = useState(false);
  const timerRef = useRef<number | null>(null);

  const cfg = status?.config ?? null;

  // Search box → structured server-side query. Any active condition pauses
  // live WS appends: a pushed packet cannot be re-checked against server-side
  // full-text, so appending it would make the filtered list wrong.
  const parsed = useMemo(() => parseSearch(query), [query]);
  const parsedRef = useRef(parsed);
  parsedRef.current = parsed;
  const activeQueryRef = useRef<PacketQuery>({});
  // Composed query: search box + status chip + method/type selects, all
  // evaluated server-side by list_query.
  const activeQuery: PacketQuery = useMemo(() => {
    const q: PacketQuery = { ...parsed.query };
    const s = KIND_STATUS[statusKind];
    if (s) q.status = s;
    if (methodFilter) q.method = methodFilter;
    if (typeFilter) q.type = typeFilter;
    return q;
  }, [parsed, statusKind, methodFilter, typeFilter]);
  activeQueryRef.current = activeQuery;

  const refreshStatus = useCallback(async (pid: string) => {
    try {
      const s = await packetStatus(pid);
      setStatus(s);
      setError("");
      return s;
    } catch (e) {
      setError(String(e));
      return null;
    }
  }, []);

  const refreshList = useCallback(async (pid: string, extra?: PacketQuery) => {
    try {
      // 第一页：不带游标。任何筛选/环境变化都从第一页重新开始 —— 游标是
      // "上一页最旧那条的 seq"，换了筛选条件之后它不再属于同一个结果集。
      const r = await packetList(pid, { ...extra, limit: PAGE_SIZE });
      setPackets(r.packets);
      setHasOlder(!!r.has_more);
      setOlderCursor(r.has_more ? (r.next_cursor ?? null) : null);
      setOlderStale(false);
      setError("");
      return r;
    } catch (e) {
      setError(String(e));
      return null;
    }
  }, []);

  /// 「加载更早」：拿当前窗口最旧那条的 seq 当游标，只取下一页。
  const loadOlder = useCallback(async () => {
    if (!profileId || olderCursor == null || loadingOlder) return;
    setLoadingOlder(true);
    try {
      const r = await packetList(profileId, {
        ...activeQueryRef.current,
        limit: PAGE_SIZE,
        before_seq: olderCursor,
      });
      // 追加到列表尾部（列表是新→旧）。仍然按 id 去重：实时流可能刚好把一条
      // 边界记录推进来。
      setPackets((prev) => mergeOlder(prev, r.packets, true));
      setHasOlder(!!r.has_more);
      setOlderCursor(r.has_more ? (r.next_cursor ?? null) : null);
      setOlderStale(!!r.stale);
      setError("");
    } catch (e) {
      setError(String(e));
    } finally {
      setLoadingOlder(false);
    }
  }, [profileId, olderCursor, loadingOlder]);

  const refreshAll = useCallback(
    async (pid: string) => {
      const s = await refreshStatus(pid);
      if (s?.config.enabled) await refreshList(pid, activeQueryRef.current);
    },
    [refreshStatus, refreshList],
  );

  // initial profile list + capture targets. Capture targets add API-created
  // temporary profiles (hidden by the regular profiles list) and profiles
  // already deleted on close whose captures survive, newest first.
  useEffect(() => {
    void (async () => {
      const list = await profileList();
      const opts: { label: string; value: string }[] = list.map((p) => ({ label: p.name, value: p.id }));
      const known = new Set(list.map((p) => p.id));
      try {
        const targets = await packetTargets();
        for (const id of targets) {
          if (known.has(id)) continue;
          opts.push({ label: `API/临时 ${id.slice(0, 8)}`, value: id });
        }
      } catch {
        // capture targets unavailable — the plain profiles list still works
      }
      setProfiles(opts);
      if (opts.length > 0) {
        setProfileId(opts[0].value);
        void refreshStatus(opts[0].value);
      }
    })();
  }, [refreshStatus]);

  // auto-refresh interval
  useEffect(() => {
    if (timerRef.current != null) {
      window.clearInterval(timerRef.current);
      timerRef.current = null;
    }
    // While the websocket feed is live it already pushes every packet, so the
    // polling interval backs off; it comes back automatically if the stream
    // drops (launcher restart, API disabled, ...).
    if (!autoRefresh || !profileId || streamStatus === "live") return;
    timerRef.current = window.setInterval(() => {
      void refreshAll(profileId);
    }, 3000);
    return () => {
      if (timerRef.current != null) window.clearInterval(timerRef.current);
      timerRef.current = null;
    };
  }, [autoRefresh, profileId, refreshAll, streamStatus]);

  // Live capture stream: one websocket per selected profile, appending new
  // packets as they finish instead of re-listing every 3 seconds.
  useEffect(() => {
    if (!profileId) return;
    let cancelled = false;
    let handle: { close: () => void } | null = null;
    void (async () => {
      try {
        const h = await connectPacketStream({
          profileId,
          onPacket: (p) => {
            if (cancelled) return;
            // A filtered view must not mix in packets that never went through
            // the server-side query — pause appends while filters are active.
            if (parsedRef.current.active) return;
            setPackets((prev) =>
              // STREAM_KEEP 是"实时列表在内存里留多少条"的上限，翻出来的更早的
              // 记录共用这个额度：到顶之后最旧的（也就是翻出来的那批）会被挤掉。
              // 这是既有的内存边界，P1-γ 没有改它 —— 后端缓冲上限才是真正的
              // 保留策略（「缓冲上限」选项）。
              prev.some((x) => x.id === p.id) ? prev : [p, ...prev].slice(0, STREAM_KEEP),
            );
          },
          onStatus: (s) => {
            if (!cancelled) setStreamStatus(s);
          },
        });
        if (cancelled) h.close();
        else handle = h;
      } catch {
        // Stream unavailable (API off / old build) — polling still works, so
        // keep quiet and let the interval carry the console.
        if (!cancelled) setStreamStatus("off");
      }
    })();
    return () => {
      cancelled = true;
      handle?.close();
      setStreamStatus("off");
    };
  }, [profileId]);

  // Re-run the server-side query (debounced) whenever search or filters change.
  useEffect(() => {
    if (!profileId) return;
    const t = window.setTimeout(() => {
      void refreshList(profileId, activeQuery);
    }, 250);
    return () => window.clearTimeout(t);
  }, [profileId, activeQuery, refreshList]);

  // ---- derived: waterfall window and stats over the server-filtered list ----

  const filtered = packets;

  const waterfallWindow = useMemo(() => {
    if (filtered.length === 0) return { start: 0, span: 0 };
    let min = Number.POSITIVE_INFINITY;
    let max = Number.NEGATIVE_INFINITY;
    for (const p of filtered) {
      const t = Date.parse(p.ts);
      if (Number.isNaN(t)) continue;
      min = Math.min(min, t);
      max = Math.max(max, t + Math.max(p.duration_ms ?? 0, 0));
    }
    if (!Number.isFinite(min) || !Number.isFinite(max)) return { start: 0, span: 0 };
    return { start: min, span: Math.max(max - min, 1) };
  }, [filtered]);

  const stats = useMemo(() => {
    let errors = 0;
    let bytes = 0;
    let durations = 0;
    let durCount = 0;
    let slowest = 0;
    for (const p of filtered) {
      if (p.error != null || (p.status ?? 0) >= 400) errors += 1;
      bytes += p.body_bytes;
      if (p.duration_ms != null) {
        durations += p.duration_ms;
        durCount += 1;
        slowest = Math.max(slowest, p.duration_ms);
      }
    }
    return {
      total: filtered.length,
      errors,
      bytes,
      avg: durCount > 0 ? durations / durCount : null,
      slowest: durCount > 0 ? slowest : null,
    };
  }, [filtered]);

  // ---- actions ----

  const patch = async (p: Record<string, unknown>) => {
    if (!profileId) return;
    setBusy(true);
    try {
      const s = await packetConfigure(profileId, p as never);
      setStatus(s);
      if (s.config.enabled) await refreshList(profileId, activeQueryRef.current);
      setError("");
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const clear = async () => {
    if (!profileId) return;
    setBusy(true);
    try {
      await packetClear(profileId);
      setPackets([]);
      setSelected(null);
      setError("");
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const exportHar = async () => {
    if (!profileId) return;
    setBusy(true);
    try {
      const stamp = new Date()
        .toISOString()
        .replace(/[-:T]/g, "")
        .replace(/\.\d{3}/, "")
        .replace("Z", "");
      // Native save dialog + Rust-side write: blob anchor downloads are
      // silently dropped by the Tauri WebView, so the old browser-style
      // export never produced a file.
      const path = await saveDialog({
        defaultPath: `packets-${profileId}-${stamp}.har`,
        filters: [{ name: "HAR 1.2", extensions: ["har"] }],
      });
      if (typeof path !== "string") return; // cancelled
      const bytes = await packetExportHarToFile(profileId, path);
      toast.ok(`已导出 ${stats.total} 条请求（HAR 1.2，${bytes} 字节）`);
      setError("");
      const dir = path.replace(/[/\\][^/\\]*$/, "");
      try {
        await openPath(dir);
      } catch {}
    } catch (e) {
      toast.err(`导出失败: ${String(e)}`);
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const openDetail = async (id: string) => {
    if (!profileId) return;
    setDetailTab("overview");
    try {
      const rec = await packetGet(profileId, id);
      setSelected(rec);
      setError("");
    } catch (e) {
      setError(String(e));
    }
  };

  const saveAsTemplate = async () => {
    if (!profileId || !selected) return;
    setSavingTemplate(true);
    try {
      const t = await replayImportFromPacket(profileId, selected.id, "");
      toast.ok(`已存为协议模板：${t.name}`);
    } catch (e) {
      toast.err(`存为模板失败: ${String(e)}`);
    } finally {
      setSavingTemplate(false);
    }
  };

  const openAi = () => {
    if (!selected) {
      toast.err("先选中一条请求，再做 AI 分析");
      return;
    }
    setDetailTab("ai");
  };

  const showDetail = !embedded || selected != null;
  const filteredOut = packets.length - filtered.length;

  return (
    <div className={embedded ? "flex min-h-0 flex-col gap-3 p-3" : undefined}>
      {!embedded && (
        <div className="mb-3.5 flex items-end justify-between gap-4">
          <div>
            <h2 className="m-0 text-title-h6 text-text-strong-950">抓包面板（只读 Network 域）</h2>
            <p className="m-0 mt-1 text-paragraph-xs text-text-soft-400">
              只读采集环境的 HTTP 请求/响应，不暂停、不改写流量，与网络拦截规则完全共存。
              抓包结果也可通过本地 API / MCP 消费。
            </p>
          </div>
        </div>
      )}

      {/* ---- toolbar ---- */}
      <div className="flex shrink-0 flex-wrap items-center gap-2">
        <div className="w-52">
          <Select
            label="选择环境"
            size="small"
            isSearchable
            searchPlaceholder="搜索环境名称…"
            value={profileId}
            onChange={(v) => {
              setProfileId(v);
              setSelected(null);
              void refreshAll(v);
            }}
            placeholder="选择一个环境"
            options={profiles}
          />
        </div>
        <Input
          inputSize="small"
          wrapperClassName="min-w-48 flex-1"
          placeholder="搜索：status:>=400 domain:x body:签名 或直接输入关键字"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
        <div className="w-28">
          <Select
            size="small"
            isSearchable={false}
            value={methodFilter}
            onChange={setMethodFilter}
            options={METHOD_OPTIONS}
          />
        </div>
        <div className="w-28">
          <Select size="small" isSearchable={false} value={typeFilter} onChange={setTypeFilter} options={TYPE_OPTIONS} />
        </div>
        <div className="flex items-center gap-1 rounded-lg bg-bg-weak-50 p-0.5">
          {STATUS_CHIPS.map((c) => (
            <button
              key={c.id}
              onClick={() => setStatusKind(c.id)}
              className={`shrink-0 rounded-[6px] border-0 px-2 py-1 text-label-xs transition-colors ${
                statusKind === c.id
                  ? "bg-bg-white-0 text-text-strong-950 shadow-xs"
                  : "bg-transparent text-text-soft-400 hover:text-text-sub-600"
              }`}
            >
              {c.label}
            </button>
          ))}
        </div>
        <Button variant="neutral" mode="stroke" size="small" onClick={() => setShowWaterfall((v) => !v)}>
          {showWaterfall ? "隐藏瀑布" : "显示瀑布"}
        </Button>
        <Button
          variant="neutral"
          mode="ghost"
          size="small"
          leftIcon={<RefreshIcon className="size-4" />}
          onClick={() => profileId && void refreshAll(profileId)}
          disabled={!profileId}
        >
          刷新
        </Button>
        <span className="hidden h-5 w-px bg-stroke-soft-200 sm:block" />
        <Button variant="neutral" mode="stroke" size="small" onClick={() => setShowSettings(true)}>
          设置
        </Button>
        <Button
          variant={showBreakpoints ? "primary" : "neutral"}
          mode={showBreakpoints ? "filled" : "stroke"}
          size="small"
          leftIcon={<PauseIcon className="size-4" />}
          disabled={!profileId}
          onClick={() => setShowBreakpoints(true)}
        >
          断点
        </Button>
        <Button
          variant="neutral"
          mode="stroke"
          size="small"
          leftIcon={<FolderIcon className="size-4" />}
          disabled={!profileId}
          onClick={() => setShowArchive(true)}
        >
          导入 / 归档
        </Button>
        <div className="flex shrink-0 items-center overflow-hidden rounded-lg ring-1 ring-inset ring-stroke-soft-200">
          {([["list", "列表"], ["group", "域名"], ["timeline", "时间轴"]] as const).map(([m, label]) => (
            <button
              key={m}
              className={`cursor-pointer border-0 px-2.5 py-1.5 text-[11px] transition-colors ${
                viewMode === m
                  ? "bg-primary-alpha-10 font-medium text-primary-base"
                  : "bg-bg-white-0 text-text-sub-600"
              }`}
              onClick={() => setViewMode(m)}
            >
              {label}
            </button>
          ))}
        </div>
        <Button variant="primary" mode="filled" size="small" onClick={openAi} disabled={!selected}>
          AI 分析
        </Button>
      </div>

      {parsed.chips.length > 0 && (
        <div className="flex shrink-0 flex-wrap items-center gap-1.5">
          {parsed.chips.map((c) => (
            <span
              key={c.key}
              className="rounded-[4px] bg-primary-alpha-10 px-1.5 py-px text-[10.5px] text-primary-base ring-1 ring-inset ring-primary-alpha-24"
            >
              {c.label}
            </span>
          ))}
          <span className="text-[10.5px] text-text-soft-400">过滤生效中，实时追加暂停；清空搜索框恢复</span>
        </div>
      )}

      {error && (
        <div className="shrink-0">
          <Alert status="error" title={error} />
        </div>
      )}

      {!profileId ? (
        <div className="grid flex-1 place-items-center rounded-xl bg-bg-white-0 p-8 text-center text-paragraph-sm text-text-soft-400 ring-1 ring-inset ring-stroke-soft-200">
          请先在上方选择一个环境（Profile）。
        </div>
      ) : (
        <>
          {/* ---- list + detail ---- */}
          <div className={embedded ? "flex min-h-0 flex-1 flex-col gap-3" : "flex min-h-0 gap-3"}>
            <section className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl bg-bg-white-0 shadow-xs ring-1 ring-inset ring-stroke-soft-200">
              {viewMode === "list" ? (
                <PacketList
                  rows={filtered}
                  selectedId={selected?.id ?? null}
                  onSelect={(id) => void openDetail(id)}
                  windowStart={waterfallWindow.start}
                  windowSpan={waterfallWindow.span}
                  showWaterfall={showWaterfall}
                  emptyHint={
                    cfg?.enabled
                      ? "还没有抓包记录。确保环境已启动并访问过网页；新请求会自动出现（可关闭自动刷新）。"
                      : "抓包开关已关闭，打开后才会开始采集。"
                  }
                />
              ) : (                <div className="min-h-0 flex-1 overflow-y-auto p-2">
                  {viewMode === "group" ? (
                    <PacketGroupedList
                      rows={filtered}
                      selectedId={selected?.id ?? null}
                      onOpen={(p) => void openDetail(p.id)}
                    />
                  ) : (
                    <PacketTimeline
                      rows={filtered}
                      selectedId={selected?.id ?? null}
                      onOpen={(p) => void openDetail(p.id)}
                    />
                  )}
                </div>
              )}

              {/* 分页（P1-γ）：列表是新→旧，更早的接在下面，所以翻页按钮放底部。
                  游标基于 seq 而不是 offset —— 翻页期间新到的包只出现在更前面，
                  已加载的这几页一条都不会错位。 */}
              {(hasOlder || olderStale) && viewMode === "list" && (
                <div className="flex shrink-0 items-center justify-center border-t border-stroke-soft-200 px-3 py-2">
                  {hasOlder ? (
                    <Button
                      variant="neutral"
                      mode="stroke"
                      size="2xsmall"
                      isLoading={loadingOlder}
                      onClick={() => void loadOlder()}
                    >
                      加载更早的 {PAGE_SIZE} 条
                    </Button>
                  ) : (
                    <span className="text-[10.5px] text-warning-base">
                      更早的记录已被内存预算逐出（调大「缓冲上限」可保留更多）
                    </span>
                  )}
                </div>
              )}
            </section>

            {showDetail && (
              <section
                className={`flex min-h-0 flex-col overflow-hidden rounded-xl bg-bg-white-0 shadow-xs ring-1 ring-inset ring-stroke-soft-200 ${
                  embedded ? "h-72 shrink-0" : "w-[340px] shrink-0"
                }`}
              >
                <PacketDetailPanel
                  profileId={profileId}
                  record={selected}
                  tab={detailTab}
                  onTab={setDetailTab}
                  onClose={() => setSelected(null)}
                  onSaveTemplate={() => void saveAsTemplate()}
                  savingTemplate={savingTemplate}
                  onCompose={() => setComposing(true)}
                  aiSlot={<PacketAiPanel profileId={profileId} record={selected} />}
                />
              </section>
            )}
          </div>

          {/* ---- status bar ---- */}
          <div className="flex shrink-0 flex-wrap items-center gap-x-4 gap-y-1 rounded-xl bg-bg-weak-50 px-4 py-2 text-[11px] text-text-sub-600">
            <span className="flex items-center gap-1.5">
              <span
                className={`size-1.5 rounded-full ${
                  cfg?.enabled && status?.worker_alive ? "animate-pulse bg-success-base" : "bg-text-soft-300"
                }`}
              />
              {cfg?.enabled && status?.worker_alive ? "采集中" : "未运行"}
            </span>
            <span className="flex items-center gap-1.5">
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
            <span>{stats.total} 条</span>
            {stats.errors > 0 && <span className="text-error-base">{stats.errors} 个错误</span>}
            <span>{fmtBytes(stats.bytes)}</span>
            <span>平均 {fmtMs(stats.avg)}</span>
            <span>最慢 {fmtMs(stats.slowest)}</span>
            {(status?.stats?.store?.evicted ?? 0) > 0 && (
              <span className="text-error-base">已逐出 {status!.stats!.store.evicted} 条</span>
            )}
            {(status?.stats?.bus_dropped ?? 0) > 0 && (
              <span className="text-error-base">事件丢弃 {status!.stats!.bus_dropped} 条</span>
            )}
            {(status?.stats?.sink_errors ?? 0) > 0 && (
              <span className="text-error-base">落盘失败 {status!.stats!.sink_errors} 次</span>
            )}
            {filteredOut > 0 && <span className="ml-auto text-text-soft-400">已过滤 {filteredOut} 条</span>}
          </div>
        </>
      )}

      {/* ---- composer ---- */}
      {composing && selected && profileId && (
        <PacketComposer profileId={profileId} record={selected} onClose={() => setComposing(false)} />
      )}

      {/* ---- breakpoints / import-archive ---- */}
      {showBreakpoints && profileId && <BreakpointsDialog profileId={profileId} onClose={() => setShowBreakpoints(false)} />}
      {showArchive && profileId && (
        <ArchiveDialog
          profileId={profileId}
          onClose={() => setShowArchive(false)}
          onLoaded={() => {
            void refreshList(profileId, activeQueryRef.current);
          }}
        />
      )}

      {/* ---- settings dialog ---- */}
      {showSettings && (
        <DialogModal
          open
          onClose={() => setShowSettings(false)}
          title="采集设置"
          maxWidthClassName="max-w-md"
          showClose
          footer={
            <div className="flex w-full items-center gap-2">
              <span className="mr-auto text-label-xs text-text-soft-400">设置仅保存在内存中，重启后恢复默认</span>
              <Button variant="neutral" mode="stroke" size="small" onClick={() => setShowSettings(false)}>
                关闭
              </Button>
            </div>
          }
        >
          <div className="flex flex-col gap-4">
            <Switch
              label="抓包开关"
              checked={cfg?.enabled ?? false}
              disabled={busy}
              onChange={(v) => void patch({ enabled: v })}
            />
            <div className="w-32">
              <Select
                label="缓冲上限"
                size="small"
                isSearchable={false}
                value={String(cfg?.buffer_size ?? 0)}
                onChange={(v) => void patch({ buffer_size: Number(v) || 0 })}
                options={BUFFER_OPTIONS}
              />
            </div>
            <Switch
              label="响应体"
              checked={cfg?.body_capture ?? false}
              disabled={busy}
              onChange={(v) => void patch({ body_capture: v })}
            />
            <Switch
              label="落盘 JSONL"
              checked={cfg?.persist ?? false}
              disabled={busy}
              onChange={(v) => void patch({ persist: v })}
            />
            <Switch
              label="敏感头脱敏"
              checked={cfg?.redact_sensitive ?? true}
              disabled={busy}
              onChange={(v) => void patch({ redact_sensitive: v })}
            />
            <Switch label="自动刷新" checked={autoRefresh} onChange={setAutoRefresh} />
            <div className="flex items-center gap-1.5 border-t border-stroke-soft-200 pt-3">
              <Button
                variant="neutral"
                mode="stroke"
                size="small"
                leftIcon={<DownloadIcon className="size-3.5" />}
                onClick={() => void exportHar()}
                disabled={stats.total === 0}
              >
                导出 HAR
              </Button>
              <Button
                variant="error"
                mode="ghost"
                size="small"
                leftIcon={<DeleteIcon className="size-3.5" />}
                onClick={() => void clear()}
                disabled={packets.length === 0}
              >
                清空
              </Button>
            </div>
            <p className="m-0 text-[10.5px] leading-relaxed text-text-soft-400">
              抓包在环境启动（CDP 已连接）后生效，自动覆盖该环境所有窗口与后续新开的 Tab。
              开启「落盘 JSONL」后每条完成的请求会追加到 {`<数据目录>/packets/<profile_id>.jsonl`}。
            </p>
          </div>
        </DialogModal>
      )}
    </div>
  );
}
