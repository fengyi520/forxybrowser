import { useState } from "react";
import { Button } from "@proxyshard/shardx-ui-kit";
import { ChevronDownIcon, CopyIcon, DownloadIcon } from "../../shared/icons";
import { toast } from "../../shared/lib/toast";
import type { PacketRecord } from "../../entities/packets";
import { packetDecode, type PacketDecodeResult } from "../../entities/packets";
import { fmtBytes, fmtMs, fmtTime, headersText, methodColor, prettyBody, statusColor, typeColor } from "./format";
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
              {record.error && (
                <span className="rounded-[4px] bg-error-alpha-10 px-1.5 py-px text-[10.5px] font-medium text-error-base ring-1 ring-inset ring-error-alpha-24">
                  {record.error}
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

            <div className="flex items-center gap-2">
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
        )}

        {tab === "request" && (
          <div className="flex flex-col gap-3">
            <Block
              label="Post data"
              text={record.post_data ? prettyBody(record.post_data, null) : ""}
              empty="该请求没有请求体。"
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
