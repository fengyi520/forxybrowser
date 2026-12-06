import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Alert, Button, DialogModal, Input, Textarea } from "@proxyshard/shardx-ui-kit";
import { clip } from "../../shared/lib/clipboard";
import { toast } from "../../shared/lib/toast";
import type { PacketRecord } from "../../entities/packets";
import { headersText, prettyBody } from "./format";

type ReplayResult = {
  status?: number;
  headers?: Record<string, string>;
  body?: string;
  error?: string;
  [k: string]: unknown;
};

function toCurl(method: string, url: string, headers: Record<string, string>, body: string): string {
  const parts = [`curl -i -X ${method.toUpperCase()} '${url.replace(/'/g, `'\\''`)}'`];
  for (const [k, v] of Object.entries(headers)) {
    if (k.toLowerCase() === "content-length") continue;
    parts.push(`  -H '${k}: ${v.replace(/'/g, `'\\''`)}'`);
  }
  if (body) parts.push(`  --data-raw '${body.replace(/'/g, `'\\''`)}'`);
  return parts.join(" \\\n");
}

/// Composer: edit a captured request (method / URL / headers / body) and send
/// it again through the environment's own page session, so the fingerprint,
/// proxy and cookie jar are the profile's real ones. This is the "tweak and
/// resend" loop every commercial tool has; the backend (`replay_inline`) was
/// already there — this is the panel for it.
export function PacketComposer({
  profileId,
  record,
  onClose,
}: {
  profileId: string;
  record: PacketRecord;
  onClose: () => void;
}) {
  const [method, setMethod] = useState(record.method.toUpperCase());
  const [url, setUrl] = useState(record.url);
  const [headers, setHeaders] = useState(() => headersText(record.request_headers));
  const [body, setBody] = useState(record.post_data ?? "");
  const [sending, setSending] = useState(false);
  const [result, setResult] = useState<ReplayResult | null>(null);
  const [err, setErr] = useState("");

  // Re-seed when a different packet is composed.
  useEffect(() => {
    setMethod(record.method.toUpperCase());
    setUrl(record.url);
    setHeaders(headersText(record.request_headers));
    setBody(record.post_data ?? "");
    setResult(null);
    setErr("");
  }, [record]);

  const parseHeaders = (): Record<string, string> | null => {
    const t = headers.trim();
    if (!t) return {};
    try {
      const v = JSON.parse(t);
      if (typeof v !== "object" || v === null || Array.isArray(v)) {
        setErr("请求头必须是 JSON 对象");
        return null;
      }
      return v as Record<string, string>;
    } catch {
      setErr("请求头 JSON 解析失败");
      return null;
    }
  };

  const bodyMethodError = ["GET", "HEAD"].includes(method.trim().toUpperCase()) && body.length > 0
    ? "GET / HEAD 请求不能携带非空请求体（包括纯空白）。请清空请求体或修改方法后再发送。"
    : "";

  const restoreOriginal = () => {
    setMethod(record.method.toUpperCase());
    setUrl(record.url);
    setHeaders(headersText(record.request_headers));
    setBody(record.post_data ?? "");
    setResult(null);
    setErr("");
  };

  const formatJson = () => {
    try {
      setBody(JSON.stringify(JSON.parse(body), null, 2));
      setErr("");
    } catch {
      setErr("请求载荷不是有效 JSON，已保留原始文本");
    }
  };

  const send = async () => {
    if (sending) return;
    if (bodyMethodError) {
      setErr(bodyMethodError);
      return;
    }
    if (!url.trim()) {
      setErr("URL 不能为空");
      return;
    }
    const hdrs = parseHeaders();
    if (hdrs == null) return;
    setSending(true);
    setResult(null);
    setErr("");
    try {
      const r = await invoke<ReplayResult>("replay_inline", {
        profileId,
        method: method.trim().toUpperCase(),
        url: url.trim(),
        headers: Object.keys(hdrs).length ? hdrs : null,
        body: body.length > 0 ? body : null,
        vars: null,
        timeoutMs: 30_000,
      });
      setResult(r);
    } catch (e) {
      setErr(String(e));
    } finally {
      setSending(false);
    }
  };

  const copyCurl = async () => {
    const hdrs = parseHeaders();
    if (hdrs == null) return;
    await clip.write(toCurl(method, url.trim(), hdrs, body));
    toast.ok("已复制 cURL 命令");
  };

  const status = result?.status;

  return (
    <DialogModal
      open
      onClose={onClose}
      title="重发 / 改写（Composer）"
      subtitle="经该环境的指纹、代理与登录态发出，抓包面板会同步看到这次请求"
      confirmLabel={sending ? "发送中…" : "发送"}
      onConfirm={() => void send()}
      isLoading={sending}
      isDisabled={sending || Boolean(bodyMethodError)}
      cancelLabel="关闭"
      onCancel={onClose}
      maxWidthClassName="max-w-2xl"
    >
      <div className="flex max-h-[70vh] flex-col gap-3 overflow-y-auto py-3">
        {err && <Alert status="error" title={err} />}
        {bodyMethodError && <Alert status="error" title={bodyMethodError} />}

        <div className="flex flex-col gap-2 rounded-lg bg-bg-weak-50 p-2.5">
          <p className="m-0 break-all text-[11px] text-text-sub-600">
            预填来源：抓包记录 {record.method} {record.url}
          </p>
          <p className="m-0 text-[10.5px] text-text-soft-400">
            {record.post_data == null
              ? "原始请求载荷未记录，编辑框以空文本开始；无法据此判断原始请求是否有请求体。"
              : `原始请求载荷：${record.post_data.length} 个字符，按记录原文预填（含空白）。`}
          </p>
          <div>
            <Button variant="neutral" mode="stroke" size="small" onClick={restoreOriginal} disabled={sending}>
              恢复原始请求
            </Button>
          </div>
        </div>

        <div className="grid grid-cols-[110px_1fr] gap-3">
          <div>
            <Input
              label="方法"
              inputSize="small"
              value={method}
              onChange={(e) => setMethod(e.target.value.toUpperCase())}
              className="mono"
            />
          </div>
          <Input
            label="URL"
            inputSize="small"
            value={url}
            onChange={(e) => setUrl(e.target.value)}
            className="mono"
          />
        </div>
        <Textarea
          label="请求头（JSON 对象）"
          value={headers}
          onChange={(e) => setHeaders(e.target.value)}
          className="mono"
          rows={5}
        />
        <Textarea
          label={`请求载荷 Payload（原始文本，当前 ${body.length} 个字符）`}
          value={body}
          onChange={(e) => setBody(e.target.value)}
          className="mono"
          rows={4}
        />

        <div className="flex flex-wrap items-center gap-2">
          <Button variant="neutral" mode="stroke" size="small" onClick={() => void copyCurl()}>
            复制为 cURL
          </Button>
          <Button variant="neutral" mode="stroke" size="small" onClick={formatJson} disabled={sending}>
            格式化 JSON
          </Button>
          <span className="text-[10.5px] text-text-soft-400">仅点击格式化时改写 JSON；发送保留空白文本。</span>
        </div>

        {result && (
          <div className="flex flex-col gap-2 border-t border-stroke-soft-200 pt-3">
            <div className="flex items-center gap-2">
              <span
                className={`rounded-[4px] px-1.5 py-px font-mono text-[10.5px] font-medium ring-1 ring-inset ${
                  status != null && status < 400
                    ? "bg-success-alpha-10 text-success-base ring-success-alpha-24"
                    : "bg-error-alpha-10 text-error-base ring-error-alpha-24"
                }`}
              >
                {status ?? "无状态"}
              </span>
              <span className="text-[10.5px] text-text-soft-400">重放响应</span>
            </div>
            {result.error && <Alert status="error" title={result.error} />}
            {result.headers && (
              <pre className="m-0 max-h-32 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-bg-weak-50 p-2.5 font-mono text-[10.5px] leading-relaxed text-text-sub-600">
                {headersText(result.headers as Record<string, string>)}
              </pre>
            )}
            {typeof result.body === "string" && (
              <pre className="m-0 max-h-56 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-bg-weak-50 p-2.5 font-mono text-[10.5px] leading-relaxed text-text-sub-600">
                {prettyBody(result.body, null)}
              </pre>
            )}
          </div>
        )}
      </div>
    </DialogModal>
  );
}
