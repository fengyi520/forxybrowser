import { useEffect, useMemo, useState } from "react";
import { Alert, Button } from "@proxyshard/shardx-ui-kit";
import { save as saveDialog } from "@tauri-apps/plugin-dialog";
import { openPath } from "@tauri-apps/plugin-opener";
import { CloseIcon, DownloadIcon, FolderIcon } from "../../shared/icons";
import { toast } from "../../shared/lib/toast";
import {
  packetExport,
  packetExportCookies,
  packetExportEstimate,
  type PacketAggregateTotals,
  type PacketCookieFormat,
  type PacketExportEstimate,
  type PacketExportFormat,
  type PacketExportScope,
  type PacketQuery,
} from "../../entities/packets";
import { fmtBytes } from "./format";

/// 导出屏。三种范围 × 四种格式 × 几个开关，全部显式摆出来 —— 导出最容易出错的
/// 不是「写不出来」，而是「写出来了但不是你要的那批」。所以范围永远写清条数，
/// 脱敏永远写清会不会泄漏凭据。

const FORMATS: {
  id: PacketExportFormat;
  label: string;
  ext: string;
  hint: string;
  /** 这个格式吃不吃「带正文」 */
  usesBodies: boolean;
}[] = [
  {
    id: "har",
    label: "HAR 1.2",
    ext: "har",
    hint: "通用交换格式。Chrome DevTools / Charles / Postman 都能直接打开；Cookie 同时写进 cookies 数组和 Cookie 头。",
    usesBodies: true,
  },  {
    id: "jsonl",
    label: "JSONL",
    ext: "jsonl",
    hint: "每条一行完整记录，能被「装载历史」原样灌回控制台继续搜。",
    usesBodies: true,
  },
  {
    id: "csv",
    label: "CSV",
    ext: "csv",
    hint: "一行一条，固定列（方法/状态/域/URL/大小/耗时）。给 Excel 对账用。",
    usesBodies: false,
  },
  {
    id: "urls",
    label: "URL 清单",
    ext: "txt",
    hint: "纯 URL 每行一条。丢给字典生成、爬虫范围确认最省事。",
    usesBodies: false,
  },
];

const SCOPES: { id: PacketExportScope; label: string; hint: string }[] = [  { id: "all", label: "全部已捕获", hint: "当前缓冲区里的全部记录，不受列表筛选影响" },
  {
    id: "filtered",
    label: "当前筛选",
    hint: "只导命中列表搜索条件的那些。全量求值，不止当前这一页。",
  },
  { id: "selected", label: "仅选中", hint: "只导列表中勾选/当前选中的那几条" },
];

const RECENT_KEY = "forxy.packet-export.recent";

/// Cookie 出口。跟上面四种「抓包记录格式」不是一回事：这些文件的值来自环境
/// 的 Cookies 库，抓包只决定范围。
const COOKIE_FORMATS: { id: PacketCookieFormat; label: string; ext: string; hint: string }[] = [
  {
    id: "json",
    label: "JSON jar",
    ext: "json",
    hint: "EditThisCookie / 指纹浏览器通用的 JSON cookie jar，可直接导入别的环境。",
  },
  {
    id: "netscape",
    label: "Netscape",
    ext: "txt",
    hint: "curl -b cookies.txt / requests / wget 都能直接吃。",
  },
  {
    id: "header",
    label: "Cookie 头",
    ext: "txt",
    hint: "按域名分组的 `Cookie: a=1; b=2`，贴进 Postman 或脚本。",
  },
];

/// `20261207-153000`（本地时区无关，纯 UTC 时间戳，只用来避免重名）。
function stamp(): string {
  return new Date()
    .toISOString()
    .replace(/[-:T]/g, "")
    .replace(/\.\d{3}/, "")
    .replace("Z", "");
}

type Recent = { path: string; format: string; exported: number; bytes: number; at: number };

function loadRecent(): Recent[] {
  try {
    const raw = localStorage.getItem(RECENT_KEY);
    if (!raw) return [];
    const arr = JSON.parse(raw);
    return Array.isArray(arr) ? (arr as Recent[]).slice(0, 5) : [];
  } catch {
    return [];
  }
}

export function PacketExportScreen({
  profileId,
  totals,
  pageCount,
  query,
  /** 当前筛选是否生效（false 时「当前筛选」等价于「全部」） */
  filtering,
  selectedIds,
  onClose,
  onExported,
}: {
  profileId: string;
  totals: PacketAggregateTotals | null;
  pageCount: number;
  query: PacketQuery;
  filtering: boolean;
  selectedIds: string[];
  onClose: () => void;
  onExported?: () => void;
}) {
  const [format, setFormat] = useState<PacketExportFormat>("har");
  const [scope, setScope] = useState<PacketExportScope>("all");
  const [bodies, setBodies] = useState(true);
  const [redact, setRedact] = useState(true);
  const [dedupe, setDedupe] = useState(false);
  /// 明文 HAR 的二次确认：关掉脱敏 + 选 HAR = 一份可以直接用的登录态文件，
  /// 点一次就写盘太容易误发。确认过才允许导出，换格式 / 重新勾脱敏都作废。
  const [plaintextAck, setPlaintextAck] = useState(false);
  const [cookieFmt, setCookieFmt] = useState<PacketCookieFormat>("json");
  const [cookieBusy, setCookieBusy] = useState(false);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const [recent, setRecent] = useState<Recent[]>([]);

  useEffect(() => setRecent(loadRecent()), []);

  const fmt = FORMATS.find((f) => f.id === format) ?? FORMATS[0];

  // 选「仅选中」但没选中任何东西 → 退回「全部」，否则用户会点出一个空文件。
  useEffect(() => {
    if (scope === "selected" && selectedIds.length === 0) setScope("all");
    if (scope === "filtered" && !filtering) setScope("all");
  }, [scope, selectedIds.length, filtering]);

  /// 后端实算的预估：与导出同口径、同序列化，只累计字节数不落盘。选项变化后
  /// 防抖重取；聚合的条数变了也重取，采集中数字才是新的。
  const queryKey = JSON.stringify(query);
  const selectedKey = selectedIds.join("\n");
  // 采集中条数一直在变。每次实算都要把缓冲区过一遍，所以不跟着条数走，固定
  // 15 秒重算一次。
  const [tick, setTick] = useState(0);
  useEffect(() => {
    const t = window.setInterval(() => setTick((n) => n + 1), 15_000);
    return () => window.clearInterval(t);
  }, []);
  // 实算结果连同「它是按哪组选项算的」一起存：选项一变，旧结果立刻作废（退回
  // 粗估），不会拿上一组选项的数字顶一会儿。条数变化不进 key —— 采集中条数
  // 一直在变，进了 key 就会不停地「实算 ↔ 粗估」来回闪。
  const estimateKey = `${profileId}|${format}|${scope}|${bodies}|${redact}|${dedupe}|${queryKey}|${selectedKey}`;
  const [measured, setMeasured] = useState<{ key: string; value: PacketExportEstimate } | null>(null);
  useEffect(() => {
    let cancelled = false;
    const t = window.setTimeout(() => {
      packetExportEstimate(
        profileId,
        format,
        scope,
        { bodies, redact, dedupe },
        scope === "filtered" ? (JSON.parse(queryKey) as PacketQuery) : undefined,
        scope === "selected" && selectedKey ? selectedKey.split("\n") : undefined,
      )
        .then((r) => {
          if (!cancelled) setMeasured({ key: estimateKey, value: r });
        })
        .catch(() => {
          // 这个环境没有抓包状态（导出同样会失败）：保留粗估，错误在导出时才报。
        });
    }, 250);
    return () => {
      cancelled = true;
      window.clearTimeout(t);
    };
  }, [estimateKey, tick]);
  const live = measured && measured.key === estimateKey ? measured.value : null;

  /// 粗估兜底，只在后端还没回的那一小会儿用。以前界面上只有这一份：字节是拿
  /// **传输字节**（压缩后）乘系数算的，而导出写的是解压后的正文，能差十几倍。
  const fallback = useMemo(() => {
    const allCount = totals?.count ?? 0;
    const allBytes = totals?.bytes ?? 0;
    const count =
      scope === "all" ? allCount : scope === "filtered" ? pageCount : selectedIds.length;
    let bytes = allCount > 0 ? Math.round((allBytes * count) / allCount) : 0;
    if (format === "urls") bytes = count * 80;
    else if (format === "csv") bytes = count * 220;
    else if (!bodies) bytes = bytes * 0.4 + count * 400;
    else bytes = bytes * 1.35 + count * 600;
    if (format === "har") bytes = Math.round(bytes * 1.15);
    if (format === "urls" && dedupe) bytes = Math.round(bytes * 0.7);
    return { count, bytes: Math.max(bytes, 0) };
  }, [scope, format, bodies, dedupe, totals, pageCount, selectedIds.length]);

  const estimate = live ?? fallback;
  /// 正文在这份导出里占的比例。只有实算过、且这个格式带正文时才有。
  const bodyShare =
    live && bodies && fmt.usesBodies && live.bytes > 0 ? 1 - live.bytes_no_bodies / live.bytes : null;

  const needsAck = format === "har" && !redact && !plaintextAck;

  const run = async () => {
    if (needsAck) {
      setErr("明文 HAR 会带出可直接复用的登录态 —— 先确认风险再导出");
      return;
    }
    setBusy(true);
    setErr("");
    try {
      const path = await saveDialog({
        defaultPath: `packets-${profileId}-${stamp()}.${fmt.ext}`,
        filters: [{ name: fmt.label, extensions: [fmt.ext] }],
      });
      if (typeof path !== "string") return; // 用户取消

      const r = await packetExport(
        profileId,
        path,
        format,
        scope,
        { bodies, redact, dedupe },
        scope === "filtered" ? query : undefined,
        scope === "selected" ? selectedIds : undefined,
      );

      const next: Recent[] = [
        { path: r.path, format: r.format, exported: r.exported, bytes: r.bytes, at: Date.now() },
        ...recent.filter((x) => x.path !== r.path),
      ].slice(0, 5);
      setRecent(next);
      try {
        localStorage.setItem(RECENT_KEY, JSON.stringify(next));
      } catch {
        // 隐私模式下 localStorage 可能不可写 —— 只是丢一份「最近导出」，
        // 不影响本次导出本身。
      }

      toast.ok(`已导出 ${r.exported} 条（${fmtBytes(r.bytes)}）`);
      onExported?.();
      const dir = r.path.replace(/[/\\][^/\\]*$/, "");
      try {
        await openPath(dir);
      } catch {}
    } catch (e) {
      setErr(String(e));
      toast.err(`导出失败: ${String(e)}`);
    } finally {
      setBusy(false);
    }
  };

  /// 按抓包范围导出 Cookie。
  ///
  /// 值的来源是**该环境的 Cookies 库**（解密后的全量快照），抓包记录在这里只
  /// 负责回答「要哪些域名」：记录里的 `Cookie` 头可能已在采集期被遮成
  /// `********`，而且只有那一次请求发出去的那几个。想拿到能直接复用的登录态，
  /// 只有这条路。
  const runCookies = async () => {
    setCookieBusy(true);
    setErr("");
    try {
      const ext = cookieFmt === "json" ? "json" : "txt";
      const path = await saveDialog({
        defaultPath: `cookies-${profileId}-${stamp()}.${ext}`,
        filters: [{ name: cookieFmt === "json" ? "JSON cookie jar" : "Cookie 文本", extensions: [ext] }],
      });
      if (typeof path !== "string") return;
      const r = await packetExportCookies(
        profileId,
        path,
        cookieFmt,
        scope,
        scope === "filtered" ? query : undefined,
        scope === "selected" ? selectedIds : undefined,
      );
      toast.ok(
        `已导出 ${r.exported} 个 Cookie（${r.domains} 个域名，命中 ${r.hosts.length}/${r.hosts_total} 个站点）`,
      );
      const dir = r.path.replace(/[/\\][^/\\]*$/, "");
      try {
        await openPath(dir);
      } catch {}
    } catch (e) {
      setErr(String(e));
      toast.err(`导出 Cookie 失败: ${String(e)}`);
    } finally {
      setCookieBusy(false);
    }
  };

  const openRecent = async (p: string) => {
    const dir = p.replace(/[/\\][^/\\]*$/, "");
    try {
      await openPath(dir);
    } catch (e) {
      toast.err(`打开目录失败: ${String(e)}`);
    }
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-2.5">
      <div className="flex shrink-0 items-center gap-2.5 rounded-xl bg-bg-white-0 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
        <DownloadIcon className="size-4 text-text-sub-600" />
        <b className="text-label-sm text-text-strong-950">导出</b>
        <span className="text-[10.5px] text-text-soft-400">Rust 侧流式写盘，多大都不会撑爆内存</span>
        <span className="flex-1" />
        <button
          type="button"
          onClick={onClose}
          className="grid size-6 cursor-pointer place-items-center rounded-lg border-0 bg-transparent text-text-sub-600 transition-colors hover:bg-bg-weak-50"
        >
          <CloseIcon className="size-3.5" />
        </button>
      </div>

      {err && <Alert status="error" title={err} />}

      <div className="flex min-h-0 flex-1 gap-3">
        <section className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto rounded-xl bg-bg-white-0 p-4 shadow-xs ring-1 ring-inset ring-stroke-soft-200">
          {/* ---- 范围 ---- */}
          <div className="flex flex-col gap-2">
            <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">导出范围</div>
            <div className="flex flex-col gap-1.5">
              {SCOPES.map((s) => {
                const disabled = (s.id === "selected" && selectedIds.length === 0) || (s.id === "filtered" && !filtering);
                // 计数只在能给准时给：`all` 来自全量聚合、`selected` 是本地集合。
                // `filtered` 的真值要全扫候选集才拿得到（列表路径刻意不做 total），
                // 所以这里只给一个下界 —— 已加载的那几页全都命中筛选，真值只会更多。
                const n = s.id === "all" ? (`${totals?.count ?? 0} 条`) : s.id === "selected" ? `${selectedIds.length} 条` : `≥ ${pageCount} 条`;
                return (
                  <button
                    key={s.id}
                    type="button"
                    disabled={disabled}
                    onClick={() => setScope(s.id)}
                    className={`flex cursor-pointer items-center gap-2.5 rounded-lg border-0 px-2.5 py-2 text-left ring-1 ring-inset transition-colors disabled:cursor-not-allowed disabled:opacity-40 ${
                      scope === s.id
                        ? "bg-primary-alpha-10 ring-primary-alpha-24"
                        : "bg-bg-white-0 ring-stroke-soft-200 hover:bg-bg-weak-50"
                    }`}
                  >
                    <span
                      className={`grid size-3.5 shrink-0 place-items-center rounded-full ring-1 ring-inset ${
                        scope === s.id ? "bg-primary-base ring-primary-base" : "bg-bg-white-0 ring-stroke-soft-200"
                      }`}
                    >
                      {scope === s.id && <span className="size-1.5 rounded-full bg-white" />}
                    </span>
                    <span className="min-w-0">
                      <span className="text-label-xs text-text-strong-950">{s.label}</span>
                      <span className="ml-2 text-[10.5px] tabular-nums text-text-sub-600">{n}</span>
                      <span className="mt-0.5 block text-[10.5px] leading-relaxed text-text-soft-400">{s.hint}</span>
                    </span>
                  </button>
                );
              })}
            </div>
          </div>

          {/* ---- 格式 ---- */}
          <div className="flex flex-col gap-2">
            <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">文件格式</div>
            <div className="grid grid-cols-2 gap-1.5">
              {FORMATS.map((f) => (
                <button
                  key={f.id}
                  type="button"
                  onClick={() => setFormat(f.id)}
                  className={`cursor-pointer rounded-lg border-0 px-2.5 py-2 text-left ring-1 ring-inset transition-colors ${
                    format === f.id
                      ? "bg-primary-alpha-10 ring-primary-alpha-24"
                      : "bg-bg-white-0 ring-stroke-soft-200 hover:bg-bg-weak-50"
                  }`}
                >
                  <div className="flex items-center gap-1.5">
                    <span className="text-label-xs text-text-strong-950">{f.label}</span>
                    <span className="font-mono text-[10px] text-text-soft-400">.{f.ext}</span>
                  </div>
                  <div className="mt-0.5 text-[10.5px] leading-relaxed text-text-soft-400">{f.hint}</div>
                </button>
              ))}
            </div>
          </div>

          {/* ---- 内容开关 ---- */}
          <div className="flex flex-col gap-2">
            <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">内容</div>
            <label
              className={`flex items-start gap-2 ${fmt.usesBodies ? "cursor-pointer" : "cursor-not-allowed opacity-45"}`}
            >
              <input
                type="checkbox"
                checked={bodies && fmt.usesBodies}
                disabled={!fmt.usesBodies}
                onChange={(e) => setBodies(e.target.checked)}
                className="mt-0.5 size-3.5 accent-[var(--color-primary-base)]"
              />
              <span>
                <span className="text-label-xs text-text-strong-950">带请求体 / 响应体</span>
                <span className="mt-0.5 block text-[10.5px] leading-relaxed text-text-soft-400">
                  {fmt.usesBodies
                    ? "关掉只剩元数据，文件能小一两个数量级。"
                    : `${fmt.label} 本来就不含正文。`}
                </span>
              </span>
            </label>

            <label className="flex cursor-pointer items-start gap-2">
              <input
                type="checkbox"
                checked={redact}
                onChange={(e) => {
                  setRedact(e.target.checked);
                  setPlaintextAck(false);
                }}
                className="mt-0.5 size-3.5 accent-[var(--color-primary-base)]"
              />
              <span>
                <span className="text-label-xs text-text-strong-950">脱敏</span>
                <span className="mt-0.5 block text-[10.5px] leading-relaxed text-text-soft-400">
                  {redact
                    ? "敏感头、密钥类查询参数、JSON 里的凭据字段都会被遮成 ********。"
                    : "关掉导出的是明文凭据（Cookie / Bearer / 密钥参数都在文件里）—— 只在对内留档时这么做。"}
                </span>
              </span>
            </label>

            {format === "urls" && (
              <label className="flex cursor-pointer items-start gap-2">
                <input
                  type="checkbox"
                  checked={dedupe}
                  onChange={(e) => setDedupe(e.target.checked)}
                  className="mt-0.5 size-3.5 accent-[var(--color-primary-base)]"
                />
                <span>
                  <span className="text-label-xs text-text-strong-950">URL 去重</span>
                  <span className="mt-0.5 block text-[10.5px] leading-relaxed text-text-soft-400">
                    同一个 URL 只留一条（轮询接口会重复几百次）。
                  </span>
                </span>
              </label>
            )}
          </div>

          {/* ---- Cookie 导出：值来自环境的 Cookies 库，抓包只决定范围 ---- */}
          <div className="flex flex-col gap-2 border-t border-stroke-soft-200 pt-3">
            <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">Cookie</div>
            <p className="m-0 text-[10.5px] leading-relaxed text-text-soft-400">
              抓包记录里没有 Cookie 库，只有「抓到了哪些站点」。这里按上面的<b className="text-text-sub-600">范围</b>
              收集域名，再从该环境的 Cookies 库导出完整明文（domain / path / expires / httpOnly /
              sameSite 都在）—— 采集期的「敏感头脱敏」不影响这条路径。
            </p>
            <div className="flex items-center gap-1.5">
              {COOKIE_FORMATS.map((f) => (
                <button
                  key={f.id}
                  type="button"
                  onClick={() => setCookieFmt(f.id)}
                  className={`cursor-pointer rounded-lg border-0 px-2 py-1 text-[10.5px] ring-1 ring-inset transition-colors ${
                    cookieFmt === f.id
                      ? "bg-primary-alpha-10 text-text-strong-950 ring-primary-alpha-24"
                      : "bg-bg-white-0 text-text-sub-600 ring-stroke-soft-200 hover:bg-bg-weak-50"
                  }`}
                >
                  {f.label}
                </button>
              ))}
            </div>
            <p className="m-0 text-[10px] leading-relaxed text-text-soft-400">
              {COOKIE_FORMATS.find((f) => f.id === cookieFmt)?.hint}
            </p>
            <Button
              variant="neutral"
              mode="stroke"
              size="small"
              leftIcon={<DownloadIcon className="size-3.5" />}
              isLoading={cookieBusy}
              onClick={() => void runCookies()}
            >
              导出这批域名的 Cookie…
            </Button>
          </div>
        </section>

        {/* ---- 右：预估 + 最近导出 ---- */}
        <section className="flex min-h-0 w-[340px] shrink-0 flex-col overflow-hidden rounded-xl bg-bg-white-0 shadow-xs ring-1 ring-inset ring-stroke-soft-200">
          <header className="shrink-0 border-b border-stroke-soft-200 px-3 py-2">
            <h3 className="m-0 text-label-sm text-text-strong-950">将要导出</h3>
          </header>
          <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto p-3">
            <div className="rounded-lg bg-bg-weak-50 p-3">
              <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">预计</div>
              <div className="mt-1 text-label-sm text-text-strong-950">
                {estimate.count.toLocaleString()} 条
                <span className="ml-2 text-[10.5px] font-normal text-text-sub-600">
                  约 {fmtBytes(estimate.bytes)}
                </span>
              </div>
              <div className="mt-1 text-[10.5px] leading-relaxed text-text-soft-400">
                {live
                  ? "条数与大小按导出的同一口径实算（JSON 正文导出时会被压缩，实际文件可能略小）；缓冲区还在变的话，以导出结果为准。"
                  : "条数与大小是粗估，正在按导出口径实算…"}
              </div>
              {live && bodyShare != null && bodyShare >= 0.5 && (
                <div className="mt-1 text-[10.5px] leading-relaxed text-text-soft-400">
                  正文占约 {Math.round(bodyShare * 100)}%：导出写的是解压后的内容，比列表里的
                  传输体积大。取消「带请求体 / 响应体」后约 {fmtBytes(live.bytes_no_bodies)}。
                </div>
              )}
            </div>

            {needsAck && (
              <Alert status="warning" title="明文 HAR = 一份能直接用的登录态">
                <div className="flex flex-col gap-2">
                  <span>
                    关掉「脱敏」后，Cookie / Authorization / 密钥类参数会以明文写进这份
                    .har。拿到文件的人可以直接复用这个环境的登录态 —— 别外发、别进仓库。
                  </span>
                  <Button
                    variant="error"
                    mode="stroke"
                    size="small"
                    onClick={() => setPlaintextAck(true)}
                  >
                    我了解风险，继续导出
                  </Button>
                </div>
              </Alert>
            )}

            <Button
              variant="primary"
              mode="filled"
              size="small"
              leftIcon={<DownloadIcon className="size-4" />}
              isLoading={busy}
              disabled={(estimate.count === 0 && scope !== "filtered") || needsAck}
              onClick={() => void run()}
            >
              选择位置并导出
            </Button>
            {estimate.count === 0 && scope !== "filtered" && (
              <p className="m-0 text-[10.5px] leading-relaxed text-text-soft-400">
                这个范围里没有记录 —— 换个范围，或先去抓点东西。
              </p>
            )}

            <div className="flex flex-col gap-1.5">
              <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">最近导出</div>
              {recent.length === 0 ? (
                <p className="m-0 rounded-lg bg-bg-weak-50 p-3 text-paragraph-xs text-text-soft-400">
                  还没有导出过。
                </p>
              ) : (
                recent.map((r) => (
                  <button
                    key={r.path}
                    type="button"
                    onClick={() => void openRecent(r.path)}
                    title={r.path}
                    className="flex cursor-pointer items-center gap-2 rounded-lg border-0 bg-bg-weak-50 px-2.5 py-2 text-left transition-colors hover:bg-soft-200"
                  >
                    <FolderIcon className="size-3.5 shrink-0 text-text-sub-600" />
                    <span className="min-w-0 flex-1">
                      <span className="block truncate font-mono text-[10.5px] text-text-strong-950">
                        {r.path.replace(/^.*[/\\]/, "")}
                      </span>
                      <span className="text-[10px] text-text-soft-400">
                        {r.format} · {r.exported} 条 · {fmtBytes(r.bytes)}
                      </span>
                    </span>
                  </button>
                ))
              )}
            </div>
          </div>
        </section>
      </div>
    </div>
  );
}
