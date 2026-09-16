import { useCallback, useEffect, useState } from "react";
import { Button } from "@proxyshard/shardx-ui-kit";
import { packetFrames, type PacketRecord, type WsFrame } from "../../entities/packets";
import { mergeOlder } from "../../entities/packets/model/merge";
import { fmtClock } from "./format";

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
    [profileId, record],
  );

  useEffect(() => {
    void load(null);
  }, [load]);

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
      <div className="flex items-center gap-2">
        <span className="text-[10.5px] text-text-soft-400">
          已加载 {frames.length} 帧{older > 0 ? `，更早的还有 ${older} 条` : ""}
        </span>
        <Button variant="neutral" mode="ghost" size="2xsmall" isLoading={loading} onClick={() => void load(null)}>
          刷新
        </Button>
        {cursor != null && (
          <Button variant="neutral" mode="stroke" size="2xsmall" onClick={() => void load(cursor)}>
            加载更早的 {FRAME_PAGE} 帧
          </Button>
        )}
        {stale && (
          <span className="text-[10.5px] text-warning-base">更早的帧已被上限逐出，先刷新</span>
        )}
      </div>

      {frames.length === 0 ? (
        <p className="m-0 rounded-lg bg-bg-weak-50 p-3 text-paragraph-xs text-text-soft-400">
          还没有捕获到这条连接的帧。环境运行中产生的收发帧会出现在这里（二进制帧以 base64 保存，超过 8 KB 截断）。
        </p>
      ) : (
        <div className="flex flex-col divide-y divide-stroke-soft-200">
          {frames.map((f) => {
            const dir = dirBadge(f);
            const open = expanded === f.id;
            return (
              <div key={f.id} className="py-1.5">
                <button
                  className="flex w-full cursor-pointer items-center gap-2 border-0 bg-transparent p-0 text-left"
                  onClick={() => setExpanded(open ? null : f.id)}
                >
                  <span className={`shrink-0 rounded-[4px] px-1 py-px text-[10px] ring-1 ring-inset ${dir.cls}`}>
                    {dir.label}
                  </span>
                  <span className="shrink-0 text-[10px] tabular-nums text-text-soft-400">{fmtClock(f.ts)}</span>
                  <span className={`shrink-0 text-[10.5px] font-medium ${kindColor(f)}`}>{f.kind}</span>
                  <span className="ml-auto shrink-0 text-[10px] tabular-nums text-text-soft-400">
                    {f.len} B{f.truncated ? "（截断）" : ""}
                  </span>
                </button>
                {open && (
                  <pre className="m-0 mt-1 max-h-48 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-bg-weak-50 p-2 font-mono text-[10.5px] leading-relaxed text-text-sub-600">
                    {f.payload || "（无载荷）"}
                  </pre>
                )}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
