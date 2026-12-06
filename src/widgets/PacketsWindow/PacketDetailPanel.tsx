import { useState } from "react";
import { Button } from "@proxyshard/shardx-ui-kit";
import { ChevronDownIcon, CopyIcon, DownloadIcon } from "../../shared/icons";
import { toast } from "../../shared/lib/toast";
import type { PacketRecord } from "../../entities/packets";
import { packetDecode, type PacketDecodeResult } from "../../entities/packets";
import { fmtBytes, fmtMs, fmtTime, headersText, methodColor, prettyBody, statusColor, typeColor, errorKindLabel, errorKindHint } from "./format";
import { PacketFramesPanel } from "./PacketFramesPanel";

export type DetailTab = "overview" | "request" | "response" | "timing" | "frames" | "ai";

const TABS: { id: DetailTab; label: string }[] = [
  { id: "overview", label: "概览" },
  { id: "request", label: "请求" },
  { id: "response", label: "响应" },
  { id: "timing", label: "时序" },
  { id: "frames", label: "帧" },
  { id: "ai", label: "AI 分析" },
];

const TIMING_ROWS: { key: keyof NonNullable<PacketRecord["timings"]>; label: string; color: string }[] = [
  { key: "blocked", label: "排队与代理", color: "#a3a3a3" },
  { key: "dns", label: "DNS 查询", color: "#fa7319" },
  { key: "connect", label: "TCP 连接", color: "#535efd" },
  { key: "ssl", label: "TLS 握手", color: "#7f77dd" },
  { key: "send", label: "发送请求", color: "#1fc16b" },
  { key: "wait", label: "等待响应", color: "#5dcaa5" },
  { key: "receive", label: "接收数据", color: "#378add" },
];

/** 缓存命中来源。与 `cached`（有没有走真实网络）是两个口径：这条是"哪一层"。 */
const CACHE_SOURCE_LABEL: Record<string, string> = {
  "public-cache": "公共缓存命中",
  disk: "磁盘缓存",
  memory: "内存缓存",
  revalidated: "304 复用",
};

/** 按名字取头（CDP 给的大小写不保证一致）。 */
function headerOf(headers: Record<string, string> | undefined, name: string): string | undefined {
  if (!headers) return undefined;
  const hit = Object.keys(headers).find((k) => k.toLowerCase() === name.toLowerCase());
  return hit ? headers[hit] : undefined;
}

/** 请求头 Cookie：`a=1; b=2` → 名字/值列表。 */
function cookiePairs(raw: string | undefined): { name: string; value: string }[] {
  if (!raw) return [];
  return raw
    .split(";")
    .map((s) => s.trim())
    .filter(Boolean)
    .map((s) => {
      const i = s.indexOf("=");
      return i < 0 ? { name: s, value: "" } : { name: s.slice(0, i).trim(), value: s.slice(i + 1) };
    });
}

/** Set-Cookie：首段是 name=value，其余是 Domain/Path/Expires 等属性。 */
function setCookieParts(raw: string): { name: string; value: string; attrs: string } {
  const segs = raw
    .split(";")
    .map((s) => s.trim())
    .filter(Boolean);
  const head = segs[0] ?? "";
  const i = head.indexOf("=");
  return {
    name: i < 0 ? head : head.slice(0, i),
    value: i < 0 ? "" : head.slice(i + 1),
    attrs: segs.slice(1).join("; "),
  };
}

function Field({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="min-w-0">
      <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">{label}</div>
      <div className="mt-0.5 text-label-xs text-text-strong-950">{children}</div>
    </div>
  );
}

function Block({ label, text, empty }: { label: string; text: string; empty: string }) {
  return (
    <div>
      <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">{label}</div>
      {text ? (
        <pre className="m-0 mt-1 max-h-56 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-bg-weak-50 p-2.5 font-mono text-[10.5px] leading-relaxed text-text-sub-600">
          {text}
        </pre>
      ) : (
        <p className="m-0 mt-1 rounded-lg bg-bg-weak-50 p-2.5 text-paragraph-xs text-text-soft-400">{empty}</p>
      )}
    </div>
  );
}

/// 请求发起者。回答「这个请求为什么会出现」——风控排查上报源时，光有 URL 判不出
/// 是页面业务发的还是第三方 SDK 发的，栈才是证据。
function InitiatorBlock({ initiator }: { initiator: NonNullable<PacketRecord["initiator"]> }) {
  if (!initiator.type && !initiator.url && !initiator.stack?.length) return null;
  return (
    <div className="rounded-lg bg-bg-weak-50 p-2.5">
      <div className="flex items-center gap-1.5">
        <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">发起者</div>
        {initiator.type && (
          <span className="rounded-[4px] bg-bg-soft-200 px-1.5 py-px font-mono text-[10.5px] text-text-sub-600">
            {initiator.type}
          </span>
        )}
      </div>
      {initiator.url && (
        <code className="mono mt-1 block break-all text-[10.5px] text-text-sub-600">{initiator.url}</code>
      )}
      {!!initiator.stack?.length && (
        <div className="mt-1 flex flex-col gap-0.5">
          {initiator.stack.map((f, i) => (
            <code key={i} className="mono block break-all text-[10.5px] text-text-soft-400">
              {f}
            </code>
          ))}
        </div>
      )}
    </div>
  );
}

/// Cookie 视图：请求带去了什么、响应改写了什么。
///
/// 多 profile 场景下这是"session 有没有串"的第一现场 —— 同一个 URL 在两个
/// profile 里带的 Cookie 不同才是正常的，相同才说明隔离没生效。
function CookieBlock({ record }: { record: PacketRecord }) {
  const sent = cookiePairs(headerOf(record.request_headers, "cookie"));
  const raw = headerOf(record.response_headers, "set-cookie");
  const setList = raw
    ? raw
        .split(/\r?\n/)
        .map((s) => s.trim())
        .filter(Boolean)
        .map(setCookieParts)
    : [];
  if (!sent.length && !setList.length) {
    return (
      <div className="rounded-lg bg-bg-weak-50 p-2.5">
        <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">Cookie</div>
        <div className="mt-1 text-[10.5px] text-text-soft-400">
          本次请求未带 Cookie，响应也没有 Set-Cookie
        </div>
      </div>
    );
  }
  return (
    <div className="flex flex-col gap-2 rounded-lg bg-bg-weak-50 p-2.5">
      <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">Cookie</div>
      {sent.length > 0 && (
        <div className="flex flex-col gap-0.5">
          <div className="text-[10.5px] text-text-sub-600">请求带去 {sent.length} 个</div>
          {sent.map((c) => (
            <code key={c.name} className="mono block break-all text-[10.5px] text-text-sub-600">
              <span className="text-text-strong-950">{c.name}</span>
              <span className="text-text-soft-400">=</span>
              {c.value}
            </code>
          ))}
        </div>
      )}
      {setList.length > 0 && (
        <div className="flex flex-col gap-0.5">
          <div className="text-[10.5px] text-text-sub-600">响应下发 {setList.length} 个</div>
          {setList.map((c) => {
            const before = sent.find((s) => s.name === c.name);
            const tag = !before ? "新增" : before.value === c.value ? "未变" : "改写";
            const cls =
              tag === "新增"
                ? "bg-success-alpha-10 text-success-base"
                : tag === "改写"
                  ? "bg-warning-alpha-10 text-warning-base"
                  : "bg-bg-soft-200 text-text-soft-400";
            return (
              <div key={c.name} className="flex items-start gap-1.5">
                <span className={`shrink-0 rounded-[4px] px-1 py-px text-[10px] ${cls}`}>{tag}</span>
                <code className="mono min-w-0 break-all text-[10.5px] text-text-sub-600">
                  <span className="text-text-strong-950">{c.name}</span>
                  <span className="text-text-soft-400">=</span>
                  {c.value}
                  {c.attrs && <span className="text-text-soft-400"> · {c.attrs}</span>}
                </code>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}

const DECODER_LABELS: Record<string, string> = {
  sse: "SSE 事件流",
  json: "JSON 结构",
  msgpack: "MessagePack",
  grpc: "gRPC 帧",
  "base64-text": "文本",
};

/// 剪贴板。WebView 里 `navigator.clipboard` 在非安全上下文下可能是 undefined，
/// 所以带一层降级；失败就明确报错，不要静默吞掉（用户会以为复制成功了）。
async function copyText(text: string): Promise<void> {
  if (!text) return;
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
    } else {
      const ta = document.createElement("textarea");
      ta.value = text;
      ta.style.position = "fixed";
      ta.style.top = "-1000px";
      document.body.appendChild(ta);
      ta.select();
      document.execCommand("copy");
      document.body.removeChild(ta);
    }
    toast.ok(`已复制 ${text.length} 字符`);
  } catch (e) {
    toast.err(`复制失败: ${String(e)}`);
  }
}

/** P3：响应体的本地结构化解码。点击才解码（不是每条记录都值得跑），纯本地
 *  不联网；解码器选择与字段映射都在 Rust 侧（packet_decode），这里只渲染。 */
function DecodeBlock({ profileId, packetId }: { profileId: string; packetId: string }) {
  const [loading, setLoading] = useState(false);
  const [result, setResult] = useState<PacketDecodeResult | null>(null);
  const [error, setError] = useState<string | null>(null);

  const run = async () => {
    setLoading(true);
    setError(null);
    try {
      setResult(await packetDecode(profileId, packetId));
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  };

  const payload = result ? (({ decoded, packet_id, decoder, note, ...rest }) => rest)(result) : null;
  const text = payload
    ? result?.decoder === "base64-text"
      ? String((payload as { text?: string }).text ?? "")
      : JSON.stringify(payload, null, 2)
    : "";

  return (
    <div>
      <div className="flex items-center justify-between gap-3">
        <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">结构化解析</div>
        <div className="flex items-center gap-1.5">
          {result?.decoder && (
            <span className="rounded-[4px] bg-primary-alpha-10 px-1.5 py-px text-[10.5px] font-medium text-primary-base ring-1 ring-inset ring-primary-alpha-24">
              {DECODER_LABELS[result.decoder] ?? result.decoder}
            </span>
          )}
          {text && (
            <button
              type="button"
              onClick={() => void copyText(text)}
              title="复制解析结果"
              className="grid size-5 cursor-pointer place-items-center rounded-lg border-0 bg-transparent text-text-sub-600 transition-colors hover:bg-bg-weak-50"
            >
              <CopyIcon className="size-3.5" />
            </button>
          )}
        </div>
      </div>
      {result ? (
        result.decoded ? (
          <pre className="m-0 mt-1 max-h-64 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-bg-weak-50 p-2.5 font-mono text-[10.5px] leading-relaxed text-text-sub-600">
            {text}
          </pre>
        ) : (
          <p className="m-0 mt-1 rounded-lg bg-bg-weak-50 p-2.5 text-paragraph-xs text-text-soft-400">
            {result.note ?? "没有可识别的格式。"}
          </p>
        )
      ) : (
        <div className="mt-1 flex items-center gap-2 rounded-lg bg-bg-weak-50 p-2.5">
          <p className="m-0 flex-1 text-paragraph-xs text-text-soft-400">
            把响应体在本地解析成结构化形式（SSE 事件 / JSON 形状 / MessagePack / gRPC 帧），数据不出机器。
          </p>
          <Button variant="neutral" mode="stroke" size="small" isLoading={loading} onClick={run}>
            解码
          </Button>
        </div>
      )}
      {error && <p className="m-0 mt-1 text-paragraph-xs text-error-base">解码失败：{error}</p>}
    </div>
  );
}

function TimingPanel({ record }: { record: PacketRecord }) {
  const t = record.timings;
  if (!t) {
    return (
      <p className="m-0 rounded-lg bg-bg-weak-50 p-3 text-paragraph-xs text-text-soft-400">
        这条请求没有时序数据（Chromium 未上报 ResourceTiming，或记录来自旧版本落盘文件）。
      </p>
    );
  }
  const phases = TIMING_ROWS.filter((r) => (t[r.key] ?? -1) >= 0);
  const total = phases.reduce((acc, r) => acc + Math.max(0, t[r.key] as number), 0);
  return (
    <div className="flex flex-col gap-3">
      <div className="flex h-2 w-full overflow-hidden rounded-full bg-bg-weak-50">
        {phases.map((r) => {
          const v = Math.max(0, t[r.key] as number);
          return (
            <div
              key={r.key}
              style={{ width: total > 0 ? `${(v / total) * 100}%` : "0%", background: r.color }}
              title={`${r.label} ${Math.round(v)} ms`}
            />
          );
        })}
      </div>
      <div className="flex flex-col divide-y divide-stroke-soft-200">
        {TIMING_ROWS.map((r) => (
          <div key={r.key} className="flex items-center gap-2 py-1.5">
            <span className="size-2 shrink-0 rounded-full" style={{ background: r.color }} />
            <span className="text-label-xs text-text-sub-600">{r.label}</span>
            <span className="ml-auto text-label-xs tabular-nums text-text-strong-950">
              {(t[r.key] ?? -1) < 0 ? "—" : `${Math.round(t[r.key] as number)} ms`}
            </span>
          </div>
        ))}
      </div>
      {record.ttfb_ms != null && (
        <div className="rounded-lg bg-bg-weak-50 p-2.5 text-paragraph-xs text-text-sub-600">
          首字节耗时 {fmtMs(record.ttfb_ms)}，总耗时 {fmtMs(record.duration_ms)}
        </div>
      )}
    </div>
  );
}

/// 响应体的三种看法，刻意分开而不是自动猜：
///   原始   —— 服务端回来的字节，一字不改（排查编码/签名问题时唯一可信的）
///   美化   —— JSON 缩进（不是 JSON 就原样显示，并说明「没变」）
///   结构化 —— 走 Rust 的 packet_decode（SSE 事件 / MessagePack / gRPC 帧…）
type BodyMode = "raw" | "pretty" | "decoded";

const BODY_MODES: { id: BodyMode; label: string; hint: string }[] = [
  { id: "raw", label: "原始", hint: "服务端返回的原文，不做任何加工" },
  { id: "pretty", label: "美化", hint: "JSON 按缩进展开；不是 JSON 就原样显示" },
  { id: "decoded", label: "结构化", hint: "本地解码成结构化形式（SSE / MessagePack / gRPC…），数据不出机器" },
];

function ResponseBody({ profileId, record }: { profileId: string; record: PacketRecord }) {
  const [mode, setMode] = useState<BodyMode>("pretty");

  const raw = record.body_text ?? "";
  const b64 = record.response_body_b64 ?? "";
  const hasText = raw.length > 0;
  const pretty = hasText ? prettyBody(raw, record.mime_type) : "";
  const shown = mode === "raw" ? raw : pretty;
  const unchanged = hasText && pretty === raw;
  const active = BODY_MODES.find((m) => m.id === mode) ?? BODY_MODES[0];

  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center gap-1.5">
        <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">Response body</div>
        <div className="flex shrink-0 items-center gap-1 rounded-lg bg-bg-weak-50 p-0.5">
          {BODY_MODES.map((m) => (
            <button
              key={m.id}
              type="button"
              onClick={() => setMode(m.id)}
              title={m.hint}
              className={`shrink-0 cursor-pointer rounded-[6px] border-0 px-1.5 py-0.5 text-[10.5px] transition-colors ${
                mode === m.id
                  ? "bg-bg-white-0 text-text-strong-950 shadow-xs"
                  : "bg-transparent text-text-soft-400 hover:text-text-sub-600"
              }`}
            >
              {m.label}
            </button>
          ))}
        </div>
        {record.body_truncated && (
          <span className="rounded-[4px] bg-warning-alpha-10 px-1.5 py-px text-[10.5px] text-warning-base ring-1 ring-inset ring-warning-alpha-24">
            已截断
          </span>
        )}
        <span className="flex-1" />
        {(hasText || b64) && mode !== "decoded" && (
          <button
            type="button"
            onClick={() => void copyText(shown)}
            title="复制当前显示的内容"
            className="grid size-5 cursor-pointer place-items-center rounded-lg border-0 bg-transparent text-text-sub-600 transition-colors hover:bg-bg-weak-50"
          >
            <CopyIcon className="size-3.5" />
          </button>
        )}
      </div>

      {mode === "decoded" ? (
        <DecodeBlock profileId={profileId} packetId={record.id} />
      ) : hasText ? (
        <>
          <pre className="m-0 max-h-72 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-bg-weak-50 p-2.5 font-mono text-[10.5px] leading-relaxed text-text-sub-600">
            {shown}
          </pre>
          {mode === "pretty" && unchanged && (
            <p className="m-0 text-[10.5px] text-text-soft-400">
              内容不是 JSON（MIME {record.mime_type ?? "未知"}），「美化」视图与「原始」一致。
            </p>
          )}
          {mode === "raw" && shown !== pretty && (
            <p className="m-0 text-[10.5px] text-text-soft-400">
              这是未格式化的原文（{fmtBytes(raw.length)}）。切「美化」可看 JSON 缩进。
            </p>
          )}
        </>
      ) : b64 ? (
        <>
          <pre className="m-0 max-h-56 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-bg-weak-50 p-2.5 font-mono text-[10.5px] leading-relaxed text-text-sub-600">
            {b64}
          </pre>
          <p className="m-0 text-[10.5px] text-text-soft-400">
            二进制响应体，存的是 base64（{fmtBytes(b64.length)}）。切「结构化」看能否解出格式。
          </p>
        </>
      ) : record.pending ? (
        <p className="m-0 rounded-lg bg-bg-weak-50 p-2.5 text-paragraph-xs text-text-soft-400">
          请求还在进行中，响应体要等它结束才能取到（这条记录结束后会自动刷新）。
        </p>
      ) : record.body_missing ? (
        <p className="m-0 rounded-lg bg-bg-weak-50 p-2.5 text-paragraph-xs text-text-soft-400">
          响应体没取到（{record.body_missing}）。
          <br />
          常见原因：响应已被浏览器从缓冲里淘汰、流式 / 推流响应没有完整正文、正文超出抓取上限。这不是请求失败 —— 状态码和耗时都正常。
        </p>
      ) : (
        <p className="m-0 rounded-lg bg-bg-weak-50 p-2.5 text-paragraph-xs text-text-soft-400">
          未抓取响应体（body 开关关闭，或该请求无响应体）。
        </p>
      )}

      <p className="m-0 text-[10.5px] text-text-soft-400">当前视图：{active.hint}</p>
    </div>
  );
}

export type PacketDetailPanelProps = {
  profileId: string;
  record: PacketRecord | null;
  tab: DetailTab;
  onTab: (t: DetailTab) => void;
  onClose: () => void;
  onSaveTemplate: () => void;
  savingTemplate: boolean;
  onCompose: () => void;
  aiSlot: React.ReactNode;
  /// 在当前**已加载**的列表里前后翻。只覆盖内存里那一页，不跨页取 ——
  /// 跨页翻会触发一次网络查询，看起来像卡住。
  onPrev?: () => void;
  onNext?: () => void;
  /// 与另一条请求做逐字段对比（A/B diff）。传 null = 还没选对比对象。
  onCompare?: (peer: PacketRecord | null) => void;
  /// 已经选好的对比对象（用于按钮文案：显示对方 URL）。
  diffPeer?: PacketRecord | null;
};

/// Right-hand (or bottom, in the floating window) detail pane. Kept as a
/// docked panel instead of the old modal so several packets can be inspected
/// in a row without dismissing anything.
export function PacketDetailPanel({
  profileId,
  record,
  tab,
  onTab,
  onClose,
  onSaveTemplate,
  savingTemplate,
  onCompose,
  aiSlot,
  onPrev,
  onNext,
  onCompare,
  diffPeer,
}: PacketDetailPanelProps) {
  if (!record) {
    return (
      <div className="flex min-h-0 flex-1 flex-col">
        <div className="grid flex-1 place-items-center px-6 text-center text-paragraph-xs text-text-soft-400">
          选中左侧任意一条请求查看详情。
        </div>
      </div>
    );
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex items-center gap-3 border-b border-stroke-soft-200 px-3">
        <div className="flex min-w-0 flex-1 gap-1 overflow-x-auto">
          {TABS.map((t) => (
            <button
              key={t.id}
              onClick={() => onTab(t.id)}
              className={`shrink-0 border-0 bg-transparent px-1 pb-2 pt-2.5 text-label-xs transition-colors ${
                tab === t.id
                  ? "border-b-2 border-primary-base text-text-strong-950"
                  : "text-text-soft-400 hover:text-text-sub-600"
              }`}
            >
              {t.label}
            </button>
          ))}
        </div>
        <div className="flex shrink-0 items-center gap-0.5">
          <button
            type="button"
            disabled={!onPrev}
            onClick={() => onPrev?.()}
            title="上一条（↑ / K）"
            className="grid size-6 cursor-pointer place-items-center rounded-lg border-0 bg-transparent text-text-sub-600 transition-colors hover:bg-bg-weak-50 disabled:cursor-not-allowed disabled:opacity-30"
          >
            <ChevronDownIcon className="size-3.5 rotate-180" />
          </button>
          <button
            type="button"
            disabled={!onNext}
            onClick={() => onNext?.()}
            title="下一条（↓ / J）"
            className="grid size-6 cursor-pointer place-items-center rounded-lg border-0 bg-transparent text-text-sub-600 transition-colors hover:bg-bg-weak-50 disabled:cursor-not-allowed disabled:opacity-30"
          >
            <ChevronDownIcon className="size-3.5" />
          </button>
        </div>
        <button
          onClick={onClose}
          className="shrink-0 border-0 bg-transparent text-label-xs text-text-soft-400 transition-colors hover:text-text-sub-600"
        >
          收起
        </button>
      </div>

      <div className="flex shrink-0 flex-col gap-2 border-b border-stroke-soft-200 p-3">
        <div className="flex flex-wrap items-center gap-2">
          <Button
            variant="primary"
            mode="filled"
            size="small"
            leftIcon={<DownloadIcon className="size-4" />}
            isLoading={savingTemplate}
            onClick={onSaveTemplate}
          >
            存为协议模板
          </Button>
          <Button variant="neutral" mode="stroke" size="small" onClick={onCompose}>
            重发 / 改写
          </Button>
        </div>
        <p className="m-0 text-[10.5px] leading-relaxed text-text-soft-400">
          存模板会自动剥离 Cookie 头；重放时带该环境登录态。
        </p>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto p-3">
        {tab === "overview" && (
          <div className="flex flex-col gap-3">
            <div className="flex flex-wrap items-center gap-1.5">
              <span
                className={`rounded-[4px] px-1.5 py-px font-mono text-[10.5px] ring-1 ring-inset ${methodColor(record.method)}`}
              >
                {record.method}
              </span>
              <span
                className={`rounded-[4px] px-1.5 py-px font-mono text-[10.5px] ring-1 ring-inset ${statusColor(record.status)}`}
              >
                {record.status ?? "—"}
              </span>
              <span
                className={`rounded-[4px] px-1.5 py-px text-[10.5px] font-medium ring-1 ring-inset ${typeColor(record.type)}`}
              >
                {record.type}
              </span>
              {record.protocol && (
                <span className="rounded-[4px] bg-bg-weak-50 px-1.5 py-px font-mono text-[10.5px] text-text-sub-600">
                  {record.protocol}
                </span>
              )}
              {record.cache_source && (
                <span className="rounded-[4px] bg-success-alpha-10 px-1.5 py-px text-[10.5px] font-medium text-success-base ring-1 ring-inset ring-success-alpha-24">
                  {CACHE_SOURCE_LABEL[record.cache_source] ?? record.cache_source}
                </span>
              )}
              {record.error && (
                <span
                  title={`${record.error}${
                    record.error_kind ? ` · ${errorKindHint(record.error_kind)}` : ""
                  }`}
                  className="rounded-[4px] bg-error-alpha-10 px-1.5 py-px text-[10.5px] font-medium text-error-base ring-1 ring-inset ring-error-alpha-24"
                >
                  {record.error_kind ? errorKindLabel(record.error_kind) : record.error}
                </span>
              )}
            </div>

            <Field label="URL">
              <code className="mono block break-all text-[11px]">{record.url}</code>
            </Field>

            <div className="grid grid-cols-2 gap-3">
              <Field label="耗时">{fmtMs(record.duration_ms)}</Field>
              <Field label="首字节">{fmtMs(record.ttfb_ms)}</Field>
              <Field label="大小">
                {fmtBytes(record.encoded_data_length ?? record.body_bytes ?? 0)}
              </Field>
              <Field label="时间">{fmtTime(record.ts)}</Field>
              {record.mime_type && <Field label="MIME">{record.mime_type}</Field>}
              {record.remote_ip && (
                <Field label="远端">
                  {record.remote_ip}
                  {record.remote_port ? `:${record.remote_port}` : ""}
                </Field>
              )}
              {(record.target_title || record.target_id) && (
                <Field label="来源">{record.target_title || `tab:${record.target_id?.slice(0, 8)}`}</Field>
              )}
            </div>

            {/* 失败原因单独成行：徽章只有分类名，原始 net::ERR_* 得能直接看到，
                否则「拦截」和「DNS」在界面上还是同一个红块。 */}
            {record.error && (
              <div className="rounded-8 bg-error-alpha-10/60 p-2.5 ring-1 ring-inset ring-error-alpha-24">
                <div className="mb-1 flex items-center gap-1.5">
                  <span className="text-[11px] font-semibold text-error-base">
                    {record.error_kind ? errorKindLabel(record.error_kind) : "加载失败"}
                  </span>
                  {record.error_kind && (
                    <span className="text-[10.5px] text-text-soft-400">· {errorKindHint(record.error_kind)}</span>
                  )}
                </div>
                <code className="mono block break-all text-[10.5px] text-text-sub-600">{record.error}</code>
              </div>
            )}

            {record.initiator && <InitiatorBlock initiator={record.initiator} />}
            <CookieBlock record={record} />

            <div className="flex items-center gap-2">
              {onCompare && (
                <Button
                  variant="neutral"
                  mode="stroke"
                  size="small"
                  onClick={() => onCompare(diffPeer ?? null)}
                  title={
                    diffPeer
                      ? `与 ${diffPeer.method} ${diffPeer.url.slice(0, 48)} 对比`
                      : "选中这条作为对比基准"
                  }
                >
                  {diffPeer ? "对比已选基准" : "设为对比基准"}
                </Button>
              )}
            </div>
          </div>
        )}

        {tab === "request" && (
          <div className="flex flex-col gap-3">
            <Block
              label="请求载荷 Payload"
              text={record.post_data ?? ""}
              empty={record.post_data == null ? "未记录请求载荷，无法据此判断原始请求是否有请求体。" : "已记录请求载荷：0 个字符。"}
            />
            <Block label="Request headers" text={headersText(record.request_headers)} empty="没有请求头。" />
          </div>
        )}

        {tab === "response" && (
          <div className="flex flex-col gap-3">
            <Block label="Response headers" text={headersText(record.response_headers)} empty="没有响应头。" />
            <ResponseBody profileId={profileId} record={record} />
          </div>
        )}

        {tab === "timing" && <TimingPanel record={record} />}
        {tab === "frames" && <PacketFramesPanel profileId={profileId} record={record} />}
        {tab === "ai" && aiSlot}
      </div>
    </div>
  );
}
