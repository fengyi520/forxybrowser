import { useCallback, useEffect, useMemo, useState } from "react";
import { Button } from "@proxyshard/shardx-ui-kit";
import { CopyIcon } from "../../shared/icons";
import { toast } from "../../shared/lib/toast";
import { packetFrames, type PacketRecord, type WsFrame } from "../../entities/packets";
import { mergeOlder } from "../../entities/packets/model/merge";
import { fmtClock, prettyBody } from "./format";

function dirBadge(f: WsFrame): { label: string; cls: string } {
  if (f.direction === "send") return { label: "↑ 发", cls: "bg-primary-alpha-10 text-primary-base ring-primary-alpha-24" };
  if (f.direction === "recv") return { label: "↓ 收", cls: "bg-success-alpha-10 text-success-base ring-success-alpha-24" };
  return { label: "·", cls: "bg-bg-weak-50 text-text-soft-400 ring-stroke-soft-200" };
}

function kindColor(f: WsFrame): string {
  switch (f.kind) {
    case "text":
    case "sse":
      return "text-text-strong-950";
    case "binary":
      return "text-warning-base";
    case "ping":
    case "pong":
    case "open":
    case "close":
      return "text-text-soft-400";
    case "error":
      return "text-error-base";
    default:
      return "text-text-sub-600";
  }
}

/// 一页取多少帧。以前「加载更多」是把 limit 越调越大（200 → 700 → 1200…），
/// 每点一次都把已经加载的帧重传一遍；现在用 seq 游标只取下一页（P1-γ）。
const FRAME_PAGE = 200;

type DirFilter = "" | "send" | "recv" | "lifecycle";

const DIR_CHIPS: { id: DirFilter; label: string; title: string }[] = [
  { id: "", label: "全部", title: "收发与生命周期事件全看" },
  { id: "send", label: "↑ 发", title: "只看客户端发出的帧" },
  { id: "recv", label: "↓ 收", title: "只看服务端发回的帧" },
  { id: "lifecycle", label: "生命周期", title: "只看 open / close / error 这类连接事件" },
];

/// What a WebSocket / SSE connection actually carried. Scoped by URL because
/// the CDP connection id never reaches the packet summary; frame events only
/// carry ids, the capture worker resolves them back to URLs.
export function PacketFramesPanel({ profileId, record }: { profileId: string; record: PacketRecord | null }) {
  const [frames, setFrames] = useState<WsFrame[]>([]);
  /// 游标窗口里更早的帧还剩多少（`has_more` 时才有意义）。
  const [older, setOlder] = useState(0);
  const [cursor, setCursor] = useState<number | null>(null);
  const [stale, setStale] = useState(false);
  const [loading, setLoading] = useState(false);
  const [expanded, setExpanded] = useState<string | null>(null);
  /// 方向筛选走后端（`FrameQuery.direction`），否则「只看发的」会在一页 200 帧
  /// 里被收帧挤掉大半，翻十页也凑不齐。
  const [dir, setDir] = useState<DirFilter>("");
  /// 载荷关键字只在**已加载**的帧里过滤 —— 帧载荷没有服务端索引，全量搜会把
  /// 整个缓冲区读进内存。界面上明确写「已加载」，不假装是全量。
  const [needle, setNeedle] = useState("");
  const [pretty, setPretty] = useState(true);

  /// `before` 为空 = 刷新（回到最新的一页，整表替换）；否则 = 加载更早的一页
  /// （接在当前内容**上面** —— 帧按旧→新展示，更早的自然在上方）。
  const load = useCallback(
    async (before: number | null) => {
      if (!profileId || !record) return;
      setLoading(true);
      try {
        // P2：握手记录带 ws_id 时按连接精确查（走后端 by_ws_id 索引）；
        // 老数据（历史 JSONL / 导入）没有 ws_id，退回按 URL 通配匹配。
        const r = await packetFrames(profileId, {
          limit: FRAME_PAGE,
          url: record.url,
          ...(record.ws_id ? { ws_id: record.ws_id } : {}),
          ...(dir ? { direction: dir } : {}),
          ...(before != null ? { before_seq: before } : {}),
        });
        const rows = r.frames ?? [];
        setFrames((prev) => (before == null ? rows : mergeOlder(prev, rows, false)));
        setOlder(r.has_more ? Math.max(r.total - r.count, 0) : 0);
        setCursor(r.has_more ? (r.next_cursor ?? null) : null);
        setStale(!!r.stale);
      } catch {
        // Keep the previous frames; the status bar carries hard errors.
      } finally {
        setLoading(false);
      }
    },
    [profileId, record, dir],
  );

  useEffect(() => {
    void load(null);
  }, [load]);

  const shown = useMemo(() => {
    const n = needle.trim().toLowerCase();
    if (!n) return frames;
    return frames.filter(
      (f) => f.payload.toLowerCase().includes(n) || f.kind.toLowerCase().includes(n) || f.url.toLowerCase().includes(n),
    );
  }, [frames, needle]);

  const counts = useMemo(() => {
    let send = 0;
    let recv = 0;
    let life = 0;
    for (const f of frames) {
      if (f.direction === "send") send += 1;
      else if (f.direction === "recv") recv += 1;
      else life += 1;
    }
    return { send, recv, life };
  }, [frames]);

  const copyFrame = async (f: WsFrame) => {
    try {
      await navigator.clipboard.writeText(f.payload ?? "");
      toast.ok(`已复制 ${(f.payload ?? "").length} 字符`);
    } catch (e) {
      toast.err(`复制失败: ${String(e)}`);
    }
  };

  if (!record) {
    return <p className="m-0 text-paragraph-xs text-text-soft-400">选中一条请求后查看帧。</p>;
  }

  const isSocket = record.type === "WebSocket" || record.type === "EventSource";
  if (!isSocket) {
    return (
      <p className="m-0 rounded-lg bg-bg-weak-50 p-3 text-paragraph-xs text-text-soft-400">
        这条请求不是 WebSocket / SSE 连接，没有帧数据。
      </p>
    );
  }

  return (
    <div className="flex flex-col gap-2">
      {/* 方向筛选：服务端求值（direction），所以切一下就是一次新查询 */}
      <div className="flex flex-wrap items-center gap-1.5">
        <div className="flex shrink-0 items-center gap-1 rounded-lg bg-bg-weak-50 p-0.5">
          {DIR_CHIPS.map((c) => (
            <button
              key={c.id || "all"}
              type="button"
              title={c.title}
              onClick={() => setDir(c.id)}
              className={`shrink-0 cursor-pointer rounded-[6px] border-0 px-1.5 py-0.5 text-[10.5px] transition-colors ${
                dir === c.id
                  ? "bg-bg-white-0 text-text-strong-950 shadow-xs"
                  : "bg-transparent text-text-soft-400 hover:text-text-sub-600"
              }`}
            >
              {c.label}
              {c.id === "" && frames.length > 0 ? ` ${frames.length}` : ""}
              {c.id === "send" && counts.send > 0 ? ` ${counts.send}` : ""}
              {c.id === "recv" && counts.recv > 0 ? ` ${counts.recv}` : ""}
              {c.id === "lifecycle" && counts.life > 0 ? ` ${counts.life}` : ""}
            </button>
          ))}
        </div>
        <input
          value={needle}
          onChange={(e) => setNeedle(e.target.value)}
          placeholder="在已加载的帧里找关键字…"
          className="h-6 min-w-32 flex-1 rounded-lg bg-bg-weak-50 px-2 text-[10.5px] text-text-strong-950 outline-none ring-1 ring-inset ring-stroke-soft-200 placeholder:text-text-soft-400"
        />
        <button
          type="button"
          onClick={() => setPretty((v) => !v)}
          title="帧载荷是 JSON 时按缩进显示"
          className={`shrink-0 cursor-pointer rounded-lg border-0 px-2 py-0.5 text-[10.5px] ring-1 ring-inset transition-colors ${
            pretty
              ? "bg-primary-alpha-10 text-primary-base ring-primary-alpha-24"
              : "bg-bg-white-0 text-text-sub-600 ring-stroke-soft-200"
          }`}
        >
          JSON 美化
        </button>
      </div>

      <div className="flex flex-wrap items-center gap-2">
        <span className="text-[10.5px] text-text-soft-400">
          已加载 {frames.length} 帧
          {needle.trim() && `，其中 ${shown.length} 帧命中「${needle.trim()}」`}
          {older > 0 ? `，更早的还有 ${older} 条` : ""}
        </span>
        <Button variant="neutral" mode="ghost" size="2xsmall" isLoading={loading} onClick={() => void load(null)}>
          刷新
        </Button>
        {cursor != null && (
          <Button variant="neutral" mode="stroke" size="2xsmall" onClick={() => void load(cursor)}>
            加载更早的 {FRAME_PAGE} 帧
          </Button>
        )}
        {stale && <span className="text-[10.5px] text-warning-base">更早的帧已被上限逐出，先刷新</span>}
      </div>

      {frames.length === 0 ? (
        <p className="m-0 rounded-lg bg-bg-weak-50 p-3 text-paragraph-xs text-text-soft-400">
          {dir
            ? "这个方向上还没有帧。换成「全部」看看另一个方向。"
            : "还没有捕获到这条连接的帧。环境运行中产生的收发帧会出现在这里（二进制帧以 base64 保存，超过 8 KB 截断）。"}
        </p>
      ) : shown.length === 0 ? (
        <p className="m-0 rounded-lg bg-bg-weak-50 p-3 text-paragraph-xs text-text-soft-400">
          已加载的 {frames.length} 帧里没有命中「{needle.trim()}」的。关键字搜索只看已加载的部分，可以点「加载更早的」继续找。
        </p>
      ) : (
        <div className="flex flex-col divide-y divide-stroke-soft-200">
          {shown.map((f) => {
            const d = dirBadge(f);
            const open = expanded === f.id;
            return (
              <div key={f.id} className="py-1.5">
                <button
                  className="flex w-full cursor-pointer items-center gap-2 border-0 bg-transparent p-0 text-left"
                  onClick={() => setExpanded(open ? null : f.id)}
                >
                  <span className={`shrink-0 rounded-[4px] px-1 py-px text-[10px] ring-1 ring-inset ${d.cls}`}>
                    {d.label}
                  </span>
                  <span className="shrink-0 text-[10px] tabular-nums text-text-soft-400">{fmtClock(f.ts)}</span>
                  <span className={`shrink-0 text-[10.5px] font-medium ${kindColor(f)}`}>{f.kind}</span>
                  <span className="ml-auto shrink-0 text-[10px] tabular-nums text-text-soft-400">
                    {f.len} B{f.truncated ? "（截断）" : ""}
                  </span>
                </button>
                {open && (
                  <div className="mt-1 flex flex-col gap-1">
                    <div className="flex items-center gap-1.5">
                      <span className="text-[10px] text-text-soft-400">
                        {f.direction === "send" ? "客户端 → 服务端" : f.direction === "recv" ? "服务端 → 客户端" : "连接事件"}
                      </span>
                      <span className="flex-1" />
                      <button
                        type="button"
                        onClick={() => void copyFrame(f)}
                        title="复制载荷"
                        className="grid size-5 cursor-pointer place-items-center rounded-lg border-0 bg-transparent text-text-sub-600 transition-colors hover:bg-bg-weak-50"
                      >
                        <CopyIcon className="size-3.5" />
                      </button>
                    </div>
                    <pre className="m-0 max-h-48 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-bg-weak-50 p-2 font-mono text-[10.5px] leading-relaxed text-text-sub-600">
                      {f.payload ? (pretty ? prettyBody(f.payload, "json") : f.payload) : "（无载荷）"}
                    </pre>
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
