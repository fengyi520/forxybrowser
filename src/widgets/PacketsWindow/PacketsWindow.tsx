import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Alert, Button, DialogModal, Select, Switch } from "@proxyshard/shardx-ui-kit";
import { DeleteIcon, DownloadIcon } from "../../shared/icons";
import { toast } from "../../shared/lib/toast";
import { profileList } from "../../entities/profile/model/api";
import {
  breakpointContinueAll,
  breakpointGet,
  packetAggregate,
  packetClear,
  packetConfigure,
  packetGet,
  packetList,
  packetStatus,
  packetTargets,
  type PacketAggregateBy,
  type PacketAggregateResult,
} from "../../entities/packets";
import { replayImportFromPacket } from "../../entities/replays";
import { connectPacketStream, STREAM_KEEP, type PacketStreamStatus } from "../../entities/packets/model/stream";
import type { PacketCaptureStatus, PacketQuery, PacketRecord, PacketSummary } from "../../entities/packets";
import { mergeFresh, mergeOlder } from "../../entities/packets/model/merge";
import {
  trafficStatsClear,
  trafficStatsStart,
  trafficStatsStartAll,
  trafficStatsStatus,
  trafficStatsStop,
  trafficStatsStopAll,
  trafficStatsTargets,
  type TrafficStatsSnapshot,
} from "../../entities/traffic-stats";
import { PacketList } from "./PacketList";
import { PacketDetailPanel, type DetailTab } from "./PacketDetailPanel";
import { PacketAiPanel } from "./PacketAiPanel";
import { PacketComposer } from "./PacketComposer";
import { PacketDiffDialog } from "./PacketDiffDialog";
import { PacketFindingsDialog } from "./PacketFindingsDialog";
import { ArchiveDialog } from "./PacketConsoleDialogs";
import { PacketBreakpointsScreen } from "./PacketBreakpointsScreen";
import { PacketExportScreen } from "./PacketExportScreen";
import { PacketGroupedList, PacketTimeline } from "./PacketViews";
import { PacketStatsDrawer } from "./PacketStatsDrawer";
import { TrafficStatsDrawer } from "./TrafficStatsDrawer";
import {
  CaptureEmptyState,
  FilterBar,
  FilterPausedBar,
  HoldBanner,
  SessionBar,
  type PacketViewMode,
  type StatusKind,
} from "./PacketsToolbar";
import { fmtBytes, fmtMs } from "./format";
import { parseSearch, queryToSearch, removeSearchChip, removeSearchField, searchFields } from "./search";
import { SavedViewsBar } from "./SavedViewsBar";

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

/// 一次轮询最多逐条追问多少条「进行中」记录的状态（见 `pollList`）。
const POLL_RESOLVE_MAX = 20;

/// Chip → server-side status syntax (see Rust status_matches).
const KIND_STATUS: Record<StatusKind, string | undefined> = {
  all: undefined,
  success: "<300",
  redirect: "3xx",
  error: "error",
};

const STATUS_KIND_LABEL: Record<StatusKind, string> = { all: "全部", success: "成功", redirect: "重定向", error: "错误" };

/// 全量聚合的刷新节奏。列表有实时流推送，聚合没有 —— 缓冲区可能很大，逐秒
/// 全扫不值当；5 秒足够让「全量统计」跟上，也不会把 UI 拖住。
const AGG_INTERVAL_MS = 5000;

// ---- the console itself ----
//
// Lives in `widgets` rather than `pages` because it has two hosts: the Packets
// page in the launcher window and the floating packet console window. Both
// render this one component, so there is a single implementation to keep
// working — the page is a shell around it.
//
// Layout: 会话条 / 检索条 / 待决断点提示 / 列表 + 详情(或统计抽屉) / 本页状态条。
// 旧版把 12 个控件平铺在一行，最常按的「开始抓包」反而藏在设置弹窗里；现在
// 按「采不采、看哪些」两层拆开，两个数字口径（全量 / 本页）也各自标明。

/// `embedded` renders the console as the whole content of a floating window:
/// no page heading (the OS window title already says what it is). The detail
/// pane docks to the right of the list, same as the main window.
export function PacketsWindow({ embedded = false }: { embedded?: boolean } = {}) {
  const [profiles, setProfiles] = useState<{ label: string; value: string }[]>([]);
  const [profileId, setProfileId] = useState("");
  const [status, setStatus] = useState<PacketCaptureStatus | null>(null);
  const [packets, setPackets] = useState<PacketSummary[]>([]);
  /// 当前已加载的行，给不依赖它的回调（定时轮询）读 —— 不必把 `packets` 放进依赖。
  const listRef = useRef(packets);
  listRef.current = packets;
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  const [query, setQuery] = useState("");
  const [searching, setSearching] = useState(false);
  const listRequestRef = useRef(0);
  const detailRequestRef = useRef(0);
  const selectionRef = useRef({ profileId, queryKey: "" });
  const [methodFilter, setMethodFilter] = useState("");
  const [typeFilter, setTypeFilter] = useState("");
  const [statusKind, setStatusKind] = useState<StatusKind>("all");
  const [showWaterfall, setShowWaterfall] = useState(true);

  const [selected, setSelected] = useState<PacketRecord | null>(null);
  /** A/B 对比的另一条（基准）。为空 = 还没选。 */
  const [diffPeer, setDiffPeer] = useState<PacketRecord | null>(null);
  const [showDiff, setShowDiff] = useState(false);
  const [detailTab, setDetailTab] = useState<DetailTab>("overview");
  const [savingTemplate, setSavingTemplate] = useState(false);
  const [autoRefresh, setAutoRefresh] = useState(true);
  const autoRefreshRef = useRef(autoRefresh);
  autoRefreshRef.current = autoRefresh;
  const [showSettings, setShowSettings] = useState(false);
  const [composing, setComposing] = useState(false);
  const [showArchive, setShowArchive] = useState(false);
  /// 扫异常弹窗。它是「雷达」不是「断言」：随手扫一遍现有的缓冲，不建用例、
  /// 不改任何采集状态 —— 所以不需要进来就预扫全量，弹窗自己打开即扫一次。
  const [showFindings, setShowFindings] = useState(false);
  /// 断点与导出各占一整屏（`console` = 原来的列表 + 详情）。它们要做的事
  /// 塞不进弹窗：断点要同时管规则表 + 待决队列 + 试匹配，导出要摆三种范围
  /// 和四个开关 —— 硬塞的结果就是以前那个「一个开关 + 一个 URL 框」的版本。
  const [screen, setScreen] = useState<"console" | "breakpoints" | "export">("console");
  /// List is the default; group/timeline are read-only views over the same rows.
  const [viewMode, setViewMode] = useState<PacketViewMode>("list");
  const [streamStatus, setStreamStatus] = useState<PacketStreamStatus>("off");
  /// 分页（P1-γ）：首屏一页，更早的用游标翻。`olderCursor` 就是"当前加载窗口
  /// 最旧那条的 seq"，`olderStale` = 那条已经被后端内存预算逐出。
  const [hasOlder, setHasOlder] = useState(false);
  const [olderCursor, setOlderCursor] = useState<number | null>(null);
  const [olderStale, setOlderStale] = useState(false);
  const [loadingOlder, setLoadingOlder] = useState(false);

  /// 全量聚合（P4 后端早就有，前端此前没接）。会话条的「全量」数字和统计抽屉
  /// 共用这一份结果；`totals` 与分桶维度无关，所以切维度不会让会话条跳数。
  const [agg, setAgg] = useState<PacketAggregateResult | null>(null);
  const [aggBy, setAggBy] = useState<PacketAggregateBy>("host");
  const [aggBusy, setAggBusy] = useState(false);
  const [aggError, setAggError] = useState("");
  const [statsOpen, setStatsOpen] = useState(false);
  const [trafficStats, setTrafficStats] = useState<TrafficStatsSnapshot | null>(null);
  const [trafficStatsOpen, setTrafficStatsOpen] = useState(false);
  const [trafficStatsBusy, setTrafficStatsBusy] = useState(false);
  const [trafficStatsError, setTrafficStatsError] = useState("");

  /// 被断点拦下的请求数。常驻轮询：断点拦住的是**页面本身**的请求，页面会一直
  /// 转圈，用户必须马上知道 —— 旧版要先点开弹窗才看得见。
  const [holdCount, setHoldCount] = useState(0);
  const [releasingAll, setReleasingAll] = useState(false);

  const timerRef = useRef<number | null>(null);

  /// 详情面板宽度。左边界 280 是「URL 不被折成三行」的下限，右边界 720 是
  /// 「列表还看得见」的上限；双击分隔条复位。主窗口和浮动窗口共用这套宽度。
  const [detailWidth, setDetailWidth] = useState(360);
  const dragRef = useRef<{ startX: number; startW: number } | null>(null);

  const cfg = status?.config ?? null;
  const captureOn = cfg?.enabled ?? false;
  const workerAlive = status?.worker_alive ?? false;

  // Search box → structured server-side query. Any active condition pauses
  // live WS appends: a pushed packet cannot be re-checked against server-side
  // full-text, so appending it would make the filtered list wrong.
  const parsed = useMemo(() => parseSearch(query), [query]);
  const filteringRef = useRef(false);

  /// 「实时追加已暂停」是两层的：搜索框里的结构化条件，和下面三个下拉/胶囊。
  const filtering = parsed.active || statusKind !== "all" || !!methodFilter || !!typeFilter;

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
  filteringRef.current = filtering;
  const queryKey = JSON.stringify(activeQuery);
  selectionRef.current = { profileId, queryKey };
  const filterChips = [
    ...parsed.chips,
    ...(statusKind !== "all" ? [{ key: "select:status", label: `状态 ${STATUS_KIND_LABEL[statusKind]}` }] : []),
    ...(methodFilter ? [{ key: "select:method", label: `方法 ${methodFilter}` }] : []),
    ...(typeFilter ? [{ key: "select:type", label: `类型 ${typeFilter}` }] : []),
  ];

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

  /// 后台问一次采集器状态：不碰错误横幅。定时轮询用这个 —— 用户操作报出来的
  /// 错误不该在 3 秒后被一次成功的状态查询悄悄擦掉。
  const quietStatus = useCallback(async (pid: string) => {
    try {
      const s = await packetStatus(pid);
      setStatus(s);
      return s;
    } catch {
      return null;
    }
  }, []);

  const refreshTrafficStats = useCallback(async (pid: string) => {
    try {
      const s = await trafficStatsStatus(pid);
      setTrafficStats(s);
      setTrafficStatsError("");
      return s;
    } catch (e) {
      setTrafficStatsError(String(e));
      return null;
    }
  }, []);

  const refreshTrafficTargets = useCallback(async () => {
    try {
      const targets = await trafficStatsTargets();
      setProfiles((current) => {
        const known = new Set(current.map((profile) => profile.value));
        const next = [...current];
        for (const id of targets) {
          if (known.has(id)) continue;
          known.add(id);
          next.push({ label: `运行/统计 ${id.slice(0, 8)}`, value: id });
        }
        return next;
      });
    } catch {
      // The traffic observer is optional; regular profile selection remains available.
    }
  }, []);

  const refreshList = useCallback(async (pid: string, extra: PacketQuery = {}) => {
    const requestId = ++listRequestRef.current;
    const requestKey = JSON.stringify(extra);
    const current = () => requestId === listRequestRef.current && selectionRef.current.profileId === pid && selectionRef.current.queryKey === requestKey;
    setSearching(true);
    try {
      // 第一页：不带游标。任何筛选/环境变化都从第一页重新开始 —— 游标是
      // "上一页最旧那条的 seq"，换了筛选条件之后它不再属于同一个结果集。
      const r = await packetList(pid, { ...extra, limit: PAGE_SIZE });
      if (!current()) return null;
      setPackets(r.packets);
      setHasOlder(!!r.has_more);
      setOlderCursor(r.has_more ? (r.next_cursor ?? null) : null);
      setOlderStale(false);
      setError("");
      return r;
    } catch (e) {
      if (current()) setError(String(e));
      return null;
    } finally {
      if (requestId === listRequestRef.current) setSearching(false);
    }
  }, []);

  /// 定时刷新（没有实时流时的 3 秒轮询）。和 `refreshList` 的区别：不整表重取，
  /// 只把第一页写回已加载的行 —— 「加载更早」翻出来的几页、滚动位置都不动，
  /// 也不闪「搜索中」。以前的定时刷新是整表换成第一页，每 3 秒翻页结果就丢一次。
  const pollList = useCallback(
    async (pid: string) => {
      const requestId = listRequestRef.current;
      const requestKey = JSON.stringify(activeQueryRef.current);
      const current = () =>
        requestId === listRequestRef.current &&
        selectionRef.current.profileId === pid &&
        selectionRef.current.queryKey === requestKey;
      try {
        const r = await packetList(pid, { ...activeQueryRef.current, limit: PAGE_SIZE });
        if (!current()) return;
        const out = mergeFresh(listRef.current, r.packets, !!r.has_more);
        // 中间缺了一大段（3 秒内来了超过一页）：拼不出来，老实整表重取。
        if (out.discontinuous) {
          await refreshList(pid, activeQueryRef.current);
          return;
        }
        setPackets(out.rows);
        if (out.unresolved.length > 0) {
          // 后面来了太多新记录，把它挤出了第一页：逐条问一次才知道结束了没有。
          const patched = await Promise.all(
            out.unresolved.slice(0, POLL_RESOLVE_MAX).map((p) => packetGet(pid, p.id).catch(() => null)),
          );
          if (!current()) return;
          const byId = new Map(patched.filter((rec): rec is PacketRecord => rec != null).map((rec) => [rec.id, rec]));
          setPackets((prev) => prev.map((row) => byId.get(row.id) ?? row));
        }
      } catch {
        // 轮询失败不打扰：错误横幅留给用户主动触发的操作，下一轮再说。
      }
    },
    [refreshList],
  );

  /// 全量聚合。`by` 只影响分桶，`totals` 与维度无关 —— 会话条和抽屉吃同一份。
  const loadAgg = useCallback(async (pid: string, by: PacketAggregateBy) => {
    setAggBusy(true);
    try {
      const r = await packetAggregate(pid, by);
      // 取的过程中切了环境：这份是上一个环境的，别盖到当前环境头上。
      if (selectionRef.current.profileId !== pid) return null;
      setAgg(r);
      setAggError("");
      return r;
    } catch (e) {
      if (selectionRef.current.profileId === pid) setAggError(String(e));
      return null;
    } finally {
      setAggBusy(false);
    }
  }, []);

  const refreshHolds = useCallback(async (pid: string) => {
    try {
      const r = await breakpointGet(pid);
      setHoldCount(r.count ?? 0);
    } catch {
      // 断点命令不可用（旧后端）—— 当作没有待决请求，不影响抓包本身。
      setHoldCount(0);
    }
  }, []);

  /// 「加载更早」：拿当前窗口最旧那条的 seq 当游标，只取下一页。
  const loadOlder = useCallback(async () => {
    if (!profileId || olderCursor == null || loadingOlder) return;
    setLoadingOlder(true);
    const queryKey = JSON.stringify(activeQueryRef.current);
    const requestId = listRequestRef.current;
    const current = () => selectionRef.current.profileId === profileId && selectionRef.current.queryKey === queryKey && requestId === listRequestRef.current;
    try {
      const r = await packetList(profileId, {
        ...activeQueryRef.current,
        limit: PAGE_SIZE,
        before_seq: olderCursor,
      });
      if (!current()) return;
      // 追加到列表尾部（列表是新→旧）。仍然按 id 去重：实时流可能刚好把一条
      // 边界记录推进来。
      setPackets((prev) => mergeOlder(prev, r.packets, true));
      setHasOlder(!!r.has_more);
      setOlderCursor(r.has_more ? (r.next_cursor ?? null) : null);
      setOlderStale(!!r.stale);
      setError("");
    } catch (e) {
      if (current()) setError(String(e));
    } finally {
      setLoadingOlder(false);
    }
  }, [profileId, olderCursor, loadingOlder]);

  const refreshAll = useCallback(
    async (pid: string) => {
      const s = await quietStatus(pid);
      if (s?.config.enabled) await pollList(pid);
      await loadAgg(pid, aggBy);
      void refreshHolds(pid);
    },
    [quietStatus, pollList, loadAgg, aggBy, refreshHolds],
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
          known.add(id);
          opts.push({ label: `API/临时 ${id.slice(0, 8)}`, value: id });
        }
      } catch {
        // capture targets unavailable — the plain profiles list still works
      }
      try {
        const trafficTargets = await trafficStatsTargets();
        for (const id of trafficTargets) {
          if (known.has(id)) continue;
          known.add(id);
          opts.push({ label: `运行/统计 ${id.slice(0, 8)}`, value: id });
        }
      } catch {
        // The traffic observer is optional; regular profile selection remains available.
      }
      setProfiles(opts);
      if (opts.length > 0) {
        setProfileId(opts[0].value);
        void refreshStatus(opts[0].value);
        void refreshTrafficStats(opts[0].value);
      }
    })();
  }, [refreshStatus, refreshTrafficStats]);

  useEffect(() => {
    if (!profileId) {
      setTrafficStats(null);
      return;
    }
    void refreshTrafficStats(profileId);
  }, [profileId, refreshTrafficStats]);

  useEffect(() => {
    if (!trafficStatsOpen || !profileId) return;
    void refreshTrafficStats(profileId);
    const timer = window.setInterval(() => void refreshTrafficStats(profileId), 1200);
    void refreshTrafficTargets();
    const targetsTimer = window.setInterval(() => void refreshTrafficTargets(), 3000);
    return () => {
      window.clearInterval(timer);
      window.clearInterval(targetsTimer);
    };
  }, [trafficStatsOpen, profileId, refreshTrafficStats, refreshTrafficTargets]);

  // 环境变化：全量聚合重新取一次。
  const aggProfileRef = useRef("");
  useEffect(() => {
    if (!profileId) {
      setAgg(null);
      setHoldCount(0);
      return;
    }
    // 换环境先把上一个环境的数字清掉：新的一份没到（或者取失败）时，界面上
    // 不该继续显示别人的统计。
    if (aggProfileRef.current !== profileId) {
      aggProfileRef.current = profileId;
      setAgg(null);
      setAggError("");
    }
    void loadAgg(profileId, aggBy);
  }, [profileId, aggBy, loadAgg]);

  // 采集器自己的状态（worker 活没活、缓冲里多少条、逐出了几条）只能主动问：
  // 实时流只推记录。以前实时模式下这份状态永远停在流连上的那一刻 —— worker
  // 中途挂了，界面还显示「采集中」。
  useEffect(() => {
    if (!autoRefresh || !profileId || streamStatus !== "live") return;
    const t = window.setInterval(() => void quietStatus(profileId), 3000);
    return () => window.clearInterval(t);
  }, [autoRefresh, profileId, streamStatus, quietStatus]);

  // auto-refresh interval
  useEffect(() => {
    if (timerRef.current != null) {
      window.clearInterval(timerRef.current);
      timerRef.current = null;
    }
    // While the websocket feed is live it already pushes every packet, so the
    // polling interval backs off; it comes back automatically if the stream
    // drops (launcher restart, API disabled, ...).
    if (!autoRefresh || !profileId || streamStatus === "live" || filtering) return;
    timerRef.current = window.setInterval(() => {
      void refreshAll(profileId);
    }, 3000);
    return () => {
      if (timerRef.current != null) window.clearInterval(timerRef.current);
      timerRef.current = null;
    };
  }, [autoRefresh, profileId, refreshAll, streamStatus, filtering]);

  // 全量聚合自己的节奏（列表有实时流，聚合没有）。只在采集中跑：停采之后
  // 缓冲区不会变，再扫就是纯浪费。
  useEffect(() => {
    if (!profileId || !captureOn) return;
    const t = window.setInterval(() => {
      void loadAgg(profileId, aggBy);
    }, AGG_INTERVAL_MS);
    return () => window.clearInterval(t);
  }, [profileId, captureOn, aggBy, loadAgg]);

  // 待决断点轮询（2s）。断点拦停的是页面请求，必须尽快暴露出来。
  useEffect(() => {
    if (!profileId) return;
    void refreshHolds(profileId);
    const t = window.setInterval(() => void refreshHolds(profileId), 2000);
    return () => window.clearInterval(t);
  }, [profileId, refreshHolds]);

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
            if (filteringRef.current || !autoRefreshRef.current) return;
            setPackets((prev) => {
              const i = prev.findIndex((x) => x.id === p.id);
              // 同一条记录的更新：请求发出时先落一条「进行中」，结束后同 id 原地
              // 更新。位置不变 —— 列表按发出时间排，收尾不该让这一行跳到最上面。
              if (i >= 0) return prev.map((x, idx) => (idx === i ? p : x));
              return (
                // STREAM_KEEP 是"实时列表在内存里留多少条"的上限，翻出来的更早的
                // 记录共用这个额度：到顶之后最旧的（也就是翻出来的那批）会被挤掉。
                // 这是既有的内存边界，P1-γ 没有改它 —— 后端缓冲上限才是真正的
                // 保留策略（「缓冲上限」选项）。
                [p, ...prev].slice(0, STREAM_KEEP)
              );
            });
          },
          onLag: () => {
            if (cancelled) return;
            // 服务端推送丢了消息（消费者跟不上）：列表可能缺条，整表重取对齐。
            // 以前这个回调没人接，缺了就缺了。
            void refreshList(profileId, activeQueryRef.current);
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
  }, [profileId, refreshList]);

  // Re-run the server-side query (debounced) whenever search or filters change.
  // 存在筛选条件时实时流不再追加（见上面的 onPacket），列表完全由这里驱动。
  useEffect(() => {
    ++listRequestRef.current;
    setPackets([]);
    setHasOlder(false);
    setOlderCursor(null);
    setOlderStale(false);
    if (!profileId) { setSearching(false); return; }
    setSearching(true);
    const t = window.setTimeout(() => {
      void refreshList(profileId, activeQuery);
    }, 250);
    return () => window.clearTimeout(t);
  }, [profileId, activeQuery, refreshList]);

  // ---- derived: waterfall window and stats over the loaded page ----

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

  /// **本页口径** —— 只算当前已加载的这一页/这几页。会话条上那组数字是全量
  /// 口径（aggregate.totals），两处刻意不同源，各自在界面上标着。
  const pageStats = useMemo(() => {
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
      // 清空之前发出的列表 / 详情请求作废：它们回来时缓冲区已经空了。
      ++listRequestRef.current;
      ++detailRequestRef.current;
      setSearching(false);
      setPackets([]);
      setSelected(null);
      // 分页状态一起归零：缓冲区空了，旧的游标指向的 seq 已经不存在。
      setHasOlder(false);
      setOlderCursor(null);
      setOlderStale(false);
      setError("");
      void loadAgg(profileId, aggBy);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const runTrafficAction = async (action: () => Promise<TrafficStatsSnapshot>) => {
    if (!profileId) return;
    setTrafficStatsBusy(true);
    try {
      setTrafficStats(await action());
      setTrafficStatsError("");
    } catch (e) {
      setTrafficStatsError(String(e));
    } finally {
      setTrafficStatsBusy(false);
    }
  };

  const startTrafficStatsForCurrent = () =>
    void runTrafficAction(() => trafficStatsStart(profileId));
  const stopTrafficStatsForCurrent = () =>
    void runTrafficAction(() => trafficStatsStop(profileId));

  const startTrafficStatsForAll = async () => {
    setTrafficStatsBusy(true);
    try {
      const result = await trafficStatsStartAll();
      const current = profileId ? await trafficStatsStatus(profileId) : null;
      if (current) setTrafficStats(current);
      await refreshTrafficTargets();
      if (result.errors.length > 0) {
        setTrafficStatsError(`部分环境未能启动：${result.errors.join("；")}`);
      } else {
        setTrafficStatsError("");
        toast.ok(
          result.started.length > 0
            ? `已开始统计 ${result.started.length} 个运行环境；之后新启动的环境也会自动加入。`
            : "已开启全局模式；新启动的环境会自动加入。",
        );
      }
    } catch (e) {
      setTrafficStatsError(String(e));
    } finally {
      setTrafficStatsBusy(false);
    }
  };

  const stopTrafficStatsForAll = async () => {
    setTrafficStatsBusy(true);
    try {
      await trafficStatsStopAll();
      if (profileId) await refreshTrafficStats(profileId);
      setTrafficStatsError("");
      toast.ok("已停止全部环境统计；本次运行不再自动跟随新窗口，已记下的数据保留。");
    } catch (e) {
      setTrafficStatsError(String(e));
    } finally {
      setTrafficStatsBusy(false);
    }
  };

  const clearTrafficStatsForCurrent = () =>
    void runTrafficAction(() => trafficStatsClear(profileId));

  const openDetail = useCallback(
    async (id: string, keepTab = false) => {
      if (!profileId) return;
      const requestId = ++detailRequestRef.current;
      if (!keepTab) setDetailTab("request");
      // 不先把选中的记录清空：点下一条时面板里是旧内容直接换成新内容，而不是先
      // 闪一下空白。取失败时旧内容留着，错误显示在横幅上。
      try {
        const rec = await packetGet(profileId, id);
        if (requestId !== detailRequestRef.current || selectionRef.current.profileId !== profileId) return;
        setSelected(rec);
        setError("");
      } catch (e) {
        if (requestId === detailRequestRef.current && selectionRef.current.profileId === profileId) setError(String(e));
      }
    },
    [profileId],
  );

  // 选中的那条还是「进行中」：它一结束（同 id 的更新推上来）就把详情重取一遍，
  // 否则面板永远停在「还没有响应」。停在用户当前看着的标签页上。
  const selectedId = selected?.id ?? null;
  const detailIsPending = !!selected?.pending;
  const rowIsPending = selectedId != null && !!packets.find((p) => p.id === selectedId)?.pending;
  useEffect(() => {
    if (!detailIsPending || rowIsPending || !selectedId) return;
    void openDetail(selectedId, true);
  }, [detailIsPending, rowIsPending, selectedId, openDetail]);

  /// 详情面板里的上/下一条。只在当前**已加载**的这几页里走：跨页取会发一次
  /// 网络查询，按着方向键连点时看起来像卡死。列表是新→旧，所以 index-1 是
  /// 「视觉上更靠上」的那条 = 更新的。
  const selectedIndex = useMemo(
    () => (selected ? packets.findIndex((p) => p.id === selected.id) : -1),
    [packets, selected],
  );

  const goRelative = useCallback(
    (delta: number) => {
      if (selectedIndex < 0) return;
      const next = packets[selectedIndex + delta];
      if (!next) return;
      void openDetail(next.id);
    },
    [packets, selectedIndex, openDetail],
  );

  // 键盘导航：↑/↓（或 K/J）翻记录，Esc 收起详情。在输入框里打字时不抢键 ——
  // 搜索框就在上面一行，抢了会直接毁掉输入。
  useEffect(() => {
    if (!selected) return;
    const onKey = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement | null;
      const tag = t?.tagName?.toLowerCase();
      if (tag === "input" || tag === "textarea" || tag === "select" || t?.isContentEditable) return;
      if (e.metaKey || e.ctrlKey || e.altKey) return;
      if (e.key === "ArrowUp" || e.key === "k" || e.key === "K") {
        e.preventDefault();
        goRelative(-1);
      } else if (e.key === "ArrowDown" || e.key === "j" || e.key === "J") {
        e.preventDefault();
        goRelative(1);
      } else if (e.key === "Escape") {
        setSelected(null);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [selected, goRelative]);

  // 详情面板拖宽
  const splitterDown = (e: React.PointerEvent<HTMLDivElement>) => {
    e.currentTarget.setPointerCapture(e.pointerId);
    dragRef.current = { startX: e.clientX, startW: detailWidth };
  };
  const splitterMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const d = dragRef.current;
    if (!d) return;
    setDetailWidth(Math.min(720, Math.max(280, d.startW - (e.clientX - d.startX))));
  };
  const splitterUp = (e: React.PointerEvent<HTMLDivElement>) => {
    dragRef.current = null;
    try {
      e.currentTarget.releasePointerCapture(e.pointerId);
    } catch {
      // 指针已经不在了（拖到窗口外松手）—— 忽略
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

  /// 下拉和搜索框写同一个条件时，后操作的赢：下拉选了值 → 搜索框里同字段的
  /// 条件摘掉；搜索框里写了某字段 → 对应的下拉复位。以前是下拉悄悄覆盖搜索框，
  /// 两个胶囊并排显示、实际只有一个生效。
  const onSearch = (text: string) => {
    setQuery(text);
    const fields = searchFields(text);
    if (fields.has("status")) setStatusKind("all");
    if (fields.has("method")) setMethodFilter("");
    if (fields.has("type")) setTypeFilter("");
  };
  const onStatusKind = (kind: StatusKind) => {
    setStatusKind(kind);
    if (kind !== "all") setQuery((q) => removeSearchField(q, "status"));
  };
  const onMethod = (method: string) => {
    setMethodFilter(method);
    if (method) setQuery((q) => removeSearchField(q, "method"));
  };
  const onType = (type: string) => {
    setTypeFilter(type);
    if (type) setQuery((q) => removeSearchField(q, "type"));
  };

  /// 统计抽屉里点某个桶 → 变成筛选条件。host/method/status 走搜索语法（服务端
  /// 求值），type 走类型下拉（搜索语法里的 `type:` 其实映射到 mime，别混）。
  const applyBucket = (dim: PacketAggregateBy, key: string) => {
    if (dim === "status" && !/^(\d{3}|\dxx|error)$/i.test(key)) {
      // "other" 桶 = 既没有状态码也没有失败原因，筛选语法表达不了它。
      toast.err(`「${key}」这类记录没有状态码，筛选语法无法表达`);
      return;
    }
    const token = dim === "host" ? `domain:${key}` : dim === "method" ? `method:${key}` : `status:${key}`;
    if (dim === "type") {
      onType(key);
    } else if (!query.split(/\s+/).includes(token)) {
      onSearch(query.trim() ? `${query.trim()} ${token}` : token);
    }
    setStatsOpen(false);
    if (dim === "type") {
      toast.ok(`已筛选类型 ${key}`);
    }
  };

  const resumeLive = () => {
    setQuery("");
    setStatusKind("all");
    setMethodFilter("");
    setTypeFilter("");
    setAutoRefresh(true);
    toast.ok("已清空筛选，恢复实时追加");
  };

  const releaseAllHolds = async () => {
    if (!profileId) return;
    setReleasingAll(true);
    try {
      const r = await breakpointContinueAll(profileId);
      toast.ok(`已放行 ${r.released} 个请求`);
      await refreshHolds(profileId);
    } catch (e) {
      toast.err(`放行失败: ${String(e)}`);
    } finally {
      setReleasingAll(false);
    }
  };

  const showDetail = !embedded || selected != null;
  const health = {
    evicted: status?.stats?.store?.evicted ?? 0,
    dropped: status?.stats?.bus_dropped ?? 0,
    sinkErrors: status?.stats?.sink_errors ?? 0,
  };

  // ---- 断点 / 导出各占一整屏（P-C2） ----
  //
  // 两者都是"把控制台内容区换掉"而不是弹出层：断点要并排摆规则表 + 待决队列 +
  // 试匹配，导出要摆三种范围 × 四个开关 × 格式，弹窗装不下。控制台本身的 hooks
  // 照常运行（采集流不断），只是这一屏不渲染。
  if (screen === "breakpoints" && profileId) {
    return (
      <div className={embedded ? "flex h-full min-h-0 flex-col gap-2.5 overflow-hidden p-3" : undefined}>
        <PacketBreakpointsScreen
          profileId={profileId}
          onClose={() => {
            setScreen("console");
            // 屏里可能刚改了规则/放行了请求，回来重新对齐徽标与统计。
            void refreshHolds(profileId);
            void loadAgg(profileId, aggBy);
          }}
        />
      </div>
    );
  }

  if (screen === "export" && profileId) {
    return (
      <div className={embedded ? "flex h-full min-h-0 flex-col gap-2.5 overflow-hidden p-3" : undefined}>
        <PacketExportScreen
          profileId={profileId}
          totals={agg?.totals ?? null}
          pageCount={filtered.length}
          query={activeQueryRef.current}
          filtering={filtering}
          selectedIds={selected ? [selected.id] : []}
          onClose={() => setScreen("console")}
        />
      </div>
    );
  }

  return (
    // embedded = 浮动窗口的整个内容：必须自己撑满窗口高度（h-full + min-h-0），
    // 否则 flex-1 的列表拿不到确定高度，整窗跟着内容长高、由外层滚动 —— 用户看到
    // 的是「表头/工具栏也一起滚」，而不是只有表格区滚。
    <div
      className={
        embedded
          ? "flex h-full min-h-0 flex-col gap-2.5 overflow-hidden p-3"
          : "flex min-h-0 flex-1 flex-col gap-3"
      }
    >
      {!embedded && (
        <div className="mb-3.5 flex items-end justify-between gap-4">
          <div>
            <h2 className="m-0 text-title-h6 text-text-strong-950">抓包控制台</h2>
            <p className="m-0 mt-1 text-paragraph-xs text-text-soft-400">
              只读采集环境的 HTTP 请求/响应，不暂停、不改写流量，与网络拦截规则完全共存。
              需要拦停改包走「断点」，需要自动化改写走「网络拦截规则」，抓包结果也可通过本地 API / MCP 消费。
            </p>
          </div>
        </div>
      )}

      {/* ---- 会话条：采不采、采到多少（全量口径） ---- */}
      <SessionBar
        profiles={profiles}
        profileId={profileId}
        onProfile={(v) => {
          ++detailRequestRef.current;
          setProfileId(v);
          setSelected(null);
          setComposing(false);
          setDiffPeer(null);
          void refreshAll(v);
        }}
        captureOn={captureOn}
        workerAlive={workerAlive}
        busy={busy}
        onToggleCapture={(next) => void patch({ enabled: next })}
        trafficStatsEnabled={!!trafficStats?.worker_alive || !!trafficStats?.auto_capture_all}
        onTrafficStats={() => {
          setStatsOpen(false);
          setTrafficStatsOpen((open) => !open);
          if (profileId) void refreshTrafficStats(profileId);
        }}
        streamStatus={streamStatus}
        totals={agg?.totals ?? null}
        storeCount={status?.count ?? agg?.totals.count ?? 0}
        onStats={() => {
          setTrafficStatsOpen(false);
          setStatsOpen((v) => !v);
        }}
        health={health}
        onSettings={() => setShowSettings(true)}
      />

      {/* ---- 检索条：看哪些、怎么看 ---- */}
      <FilterBar
        disabled={!profileId}
        query={query}
        onQuery={onSearch}
        searching={searching}
        warnings={parsed.warnings}
        hasFilters={filtering}
        onClearFilters={resumeLive}
        statusKind={statusKind}
        onStatusKind={onStatusKind}
        methodFilter={methodFilter}
        onMethod={onMethod}
        typeFilter={typeFilter}
        onType={onType}
        viewMode={viewMode}
        onViewMode={setViewMode}
        showWaterfall={showWaterfall}
        onToggleWaterfall={() => setShowWaterfall((v) => !v)}
        onRefresh={() => profileId && void refreshList(profileId, activeQueryRef.current)}
        onImportArchive={() => setShowArchive(true)}
        holdCount={holdCount}
        onBreakpoints={() => setScreen("breakpoints")}
        onExport={() => setScreen("export")}
        onScanFindings={() => setShowFindings(true)}
      />

      {/* 保存的筛选视图：一组可复用的搜索条件 */}
      <div className="flex shrink-0 items-center gap-2 px-3 py-1.5">
        <span className="shrink-0 text-[11px] text-text-soft-400">视图</span>
        <SavedViewsBar
          query={activeQuery}
          onApply={(q) => {
            // 所有保存条件统一还原到搜索框，避免下拉里重复的条件无法清除。
            setQuery(queryToSearch(q));
            setStatusKind("all");
            setMethodFilter("");
            setTypeFilter("");
          }}
        />
      </div>

      {error && (
        <div className="shrink-0">
          <Alert status="error" title={error} />
        </div>
      )}

      <HoldBanner
        count={holdCount}
        busy={releasingAll}
        onOpen={() => setScreen("breakpoints")}
        onReleaseAll={() => void releaseAllHolds()}
      />

      {filtering && (
        <FilterPausedBar
          chips={filterChips}
          hitCount={filtered.length}
          totalCount={agg?.totals.count ?? null}
          onResume={resumeLive}
          onRefresh={() => profileId && void refreshList(profileId, activeQueryRef.current)}
          onRemove={(key) => {
            if (key === "select:status") setStatusKind("all");
            else if (key === "select:method") setMethodFilter("");
            else if (key === "select:type") setTypeFilter("");
            else { const chip = parsed.chips.find((item) => item.key === key); if (chip) setQuery(removeSearchChip(query, chip)); }
          }}
        />
      )}

      {!profileId ? (
        <div className="grid flex-1 place-items-center rounded-xl bg-bg-white-0 p-8 text-center text-paragraph-sm text-text-soft-400 ring-1 ring-inset ring-stroke-soft-200">
          请先在上方选择一个环境（Profile）。
        </div>
      ) : (
        <>
          {/* ---- list + stats drawer + detail ---- */}
          <div className="flex min-h-0 flex-1 gap-3">
            <div className="relative flex min-h-0 flex-1 flex-col">
              <section className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl bg-bg-white-0 shadow-xs ring-1 ring-inset ring-stroke-soft-200">
                {filtered.length === 0 && !statsOpen ? (
                  <CaptureEmptyState
                    captureOn={captureOn}
                    workerAlive={workerAlive}
                    disabled={!profileId || busy}
                    onStart={() => void patch({ enabled: true })}
                    hint={
                      searching
                        ? "正在搜索抓包记录…"
                        : filtering
                        ? "当前筛选条件下没有命中任何请求。可移除条件、刷新筛选结果或清空筛选。"
                        : captureOn
                          ? "还没有抓包记录。确保环境已启动并访问过网页；新请求会自动出现（可关闭自动刷新）。"
                          : "抓包开关已关闭，打开后才会开始采集。"
                    }
                  />
                ) : viewMode === "list" ? (
                  <PacketList
                    rows={filtered}
                    selectedId={selected?.id ?? null}
                    onSelect={(id) => void openDetail(id)}
                    windowStart={waterfallWindow.start}
                    windowSpan={waterfallWindow.span}
                    showWaterfall={showWaterfall}
                    emptyHint="当前筛选没有命中"
                  />
                ) : (
                  <div className="min-h-0 flex-1 overflow-y-auto p-2">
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

              {/* 统计抽屉浮在列表之上：它是一份「全量分布」，不该把列表挤窄。 */}
              {(statsOpen || trafficStatsOpen) && (
                <div className="absolute inset-y-0 right-0 z-30 flex pl-2">
                  {trafficStatsOpen ? (
                    <TrafficStatsDrawer
                      stats={trafficStats}
                      busy={trafficStatsBusy}
                      error={trafficStatsError}
                      onStart={startTrafficStatsForCurrent}
                      onStop={stopTrafficStatsForCurrent}
                      onStartAll={() => void startTrafficStatsForAll()}
                      onStopAll={() => void stopTrafficStatsForAll()}
                      onClear={clearTrafficStatsForCurrent}
                      onRefresh={() => profileId && void refreshTrafficStats(profileId)}
                      onClose={() => setTrafficStatsOpen(false)}
                    />
                  ) : (
                    <PacketStatsDrawer
                      agg={agg}
                      by={aggBy}
                      busy={aggBusy}
                      error={aggError}
                      onBy={setAggBy}
                      onRefresh={() => profileId && void loadAgg(profileId, aggBy)}
                      onClose={() => setStatsOpen(false)}
                      onApply={applyBucket}
                    />
                  )}
                </div>
              )}
            </div>

            {showDetail && !statsOpen && !trafficStatsOpen && (
              <div
                role="separator"
                aria-orientation="vertical"
                onPointerDown={splitterDown}
                onPointerMove={splitterMove}
                onPointerUp={splitterUp}
                onPointerCancel={splitterUp}
                onDoubleClick={() => setDetailWidth(360)}
                title="拖动调整详情宽度，双击复位"
                className="group -mx-1.5 flex w-3 shrink-0 cursor-col-resize items-stretch justify-center"
              >
                <div className="w-px rounded-full bg-stroke-soft-200 transition-colors group-hover:bg-primary-base" />
              </div>
            )}

            {showDetail && !statsOpen && !trafficStatsOpen && (
              <section
                style={{ width: detailWidth }}
                className="flex min-h-0 shrink-0 flex-col overflow-hidden rounded-xl bg-bg-white-0 shadow-xs ring-1 ring-inset ring-stroke-soft-200"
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
                  onPrev={selectedIndex > 0 ? () => goRelative(-1) : undefined}
                  onNext={selectedIndex >= 0 && selectedIndex < packets.length - 1 ? () => goRelative(1) : undefined}
                  onCompare={() => {
                    // 第一次点：把当前这条存成对比基准。之后在另一条上再点：
                    // 打开 A/B 对比。
                    if (!selected) return;
                    if (!diffPeer) {
                      setDiffPeer(selected);
                      return;
                    }
                    if (diffPeer.id === selected.id) {
                      // 同一条 —— 取消基准，避免卡在"设了基准但没法比"的状态。
                      setDiffPeer(null);
                      return;
                    }
                    setShowDiff(true);
                  }}
                  diffPeer={diffPeer}
                />
              </section>
            )}
          </div>

          {/* ---- 状态条：只讲「当前已加载的这几页」+ 采集器状态 ---- */}
          <div className="flex shrink-0 flex-wrap items-center gap-x-4 gap-y-1 rounded-xl bg-bg-weak-50 px-4 py-2 text-[11px] text-text-sub-600">
            <span className="flex items-center gap-1.5">
              <span
                className={`size-1.5 rounded-full ${
                  captureOn && workerAlive ? "animate-pulse bg-success-base" : "bg-text-soft-300"
                }`}
              />
              {captureOn && workerAlive ? "采集中" : "未运行"}
            </span>
            <span className="text-text-soft-400" title="只统计当前已加载的这些记录，不是全量">
              本页
            </span>
            <span>{pageStats.total.toLocaleString()} 条</span>
            {pageStats.errors > 0 && <span className="text-error-base">{pageStats.errors} 个错误</span>}
            <span>{fmtBytes(pageStats.bytes)}</span>
            <span>平均 {fmtMs(pageStats.avg)}</span>
            <span>最慢 {fmtMs(pageStats.slowest)}</span>
            {hasOlder && <span className="text-text-soft-400">还有更早的未加载</span>}
            {!hasOlder && !olderStale && pageStats.total > 0 && <span className="text-success-base">已到最早</span>}
            {olderStale && <span className="text-warning-base">更早的记录已被逐出</span>}
            <span className="ml-auto flex items-center gap-2">
              <Button
                variant="primary"
                mode="filled"
                size="2xsmall"
                onClick={openAi}
                disabled={!selected}
                className="pointer-events-auto"
              >
                AI 分析
              </Button>
            </span>
          </div>
        </>
      )}

      {/* ---- composer ---- */}
      {composing && selected && profileId && (
        <PacketComposer profileId={profileId} record={selected} onClose={() => setComposing(false)} />
      )}

      {/* ---- A/B diff ---- */}
      {showDiff && selected && diffPeer && (
        <PacketDiffDialog
          a={diffPeer}
          b={selected}
          onClose={() => setShowDiff(false)}
        />
      )}

      {/* ---- 扫异常（雷达，不写断言） ---- */}
      {showFindings && profileId && (
        <PacketFindingsDialog profileId={profileId} onClose={() => setShowFindings(false)} />
      )}

      {/* ---- import-archive ---- */}
      {showArchive && profileId && (
        <ArchiveDialog
          profileId={profileId}
          onClose={() => setShowArchive(false)}
          onLoaded={() => {
            void refreshList(profileId, activeQueryRef.current);
            void loadAgg(profileId, aggBy);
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
              checked={captureOn}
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
            {(cfg?.redact_sensitive ?? true) ? (
              <p className="m-0 text-[10.5px] leading-relaxed text-text-soft-400">
                Cookie / Set-Cookie / Authorization 等 9 个头在<b>入库前</b>就被遮成 ******** ——
                导出时再关「脱敏」也拿不回来。要导明文 Cookie，可以关掉这个开关重抓一遍，
                或者用导出页的「导出这批域名的 Cookie」（走环境 Cookie 库，不受这个开关影响）。
              </p>
            ) : (
              <p className="m-0 rounded-lg bg-warning-weak px-2.5 py-2 text-[10.5px] leading-relaxed text-text-sub-600">
                已关闭：之后新抓的请求会把 Cookie / Authorization 原样存进内存和落盘 JSONL。
                <b className="text-text-strong-950">已经遮成 ******** 的记录无法恢复</b>
                ，要明文只能重新抓一遍。这个开关不落盘，重启应用后恢复默认（开）。
              </p>
            )}
            <Switch label="自动刷新" checked={autoRefresh} onChange={setAutoRefresh} />
            <div className="flex items-center gap-1.5 border-t border-stroke-soft-200 pt-3">
              <Button
                variant="neutral"
                mode="stroke"
                size="small"
                leftIcon={<DownloadIcon className="size-3.5" />}
                onClick={() => setScreen("export")}
                disabled={pageStats.total === 0}
              >
                导出…
              </Button>
              <Button
                variant="error"
                mode="ghost"
                size="small"
                leftIcon={<DeleteIcon className="size-3.5" />}
                onClick={() => void clear()}
                disabled={(status?.count ?? 0) === 0 && packets.length === 0}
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
