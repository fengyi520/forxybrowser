import { useCallback, useEffect, useMemo, useState } from "react";
import { Alert, Button, DialogModal, Input, Select, Switch, Textarea } from "@proxyshard/shardx-ui-kit";
import { Topbar } from "../../shared/ui/Topbar";
import { Metric } from "../../shared/ui/Metric";
import { CSSelect } from "../../shared/ui/CSSelect";
import { PageHead, StatsRow, Panel } from "../../shared/ui";
import { confirmModal } from "../../shared/model/confirm";
import { toast } from "../../shared/lib/toast";
import { saveTextAs } from "../../shared/lib/utils";
import {
  AddIcon,
  CopyIcon,
  DeleteIcon,
  DownloadIcon,
  EditIcon,
  InfoIcon,
  NavPacketsIcon,
  NavScriptsIcon,
  PlayIcon,
  RefreshIcon,
} from "../../shared/icons";
import { profileList } from "../../entities/profile/model/api";
import type { ProfileMeta } from "../../entities/profile/model/types";
import { packetList } from "../../entities/packets";
import type { PacketSummary } from "../../entities/packets";
import {
  emptyReplayInput,
  replayDelete,
  replayExportCode,
  replayImportFromPacket,
  replayList,
  replayRun,
  replayRunBatch,
  replaySave,
} from "../../entities/replays";
import type {
  ReplayBatchResult,
  ReplayOverrides,
  ReplayRunResult,
  ReplayTemplate,
  ReplayTemplateInput,
} from "../../entities/replays";

// ---- shared helpers ----

function fmtTime(ts: string | null | undefined): string {
  if (!ts) return "\u2014";
  try {
    const d = new Date(ts);
    if (Number.isNaN(d.getTime())) return ts;
    const pad = (n: number) => String(n).padStart(2, "0");
    return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
  } catch {
    return ts;
  }
}

function methodColor(m: string): string {
  const up = m.toUpperCase();
  if (up === "GET") return "bg-success-alpha-10 text-success-base ring-success-alpha-24";
  if (up === "POST") return "bg-primary-alpha-10 text-primary-base ring-primary-alpha-24";
  if (up === "PUT" || up === "PATCH") return "bg-warning-alpha-10 text-warning-base ring-warning-alpha-24";
  if (up === "DELETE") return "bg-error-alpha-10 text-error-base ring-error-alpha-24";
  return "bg-bg-weak-50 text-text-sub-600 ring-stroke-soft-200";
}

function statusColor(s: number | null | undefined): string {
  if (s == null) return "bg-bg-weak-50 text-text-soft-400 ring-stroke-soft-200";
  if (s < 300) return "bg-success-alpha-10 text-success-base ring-success-alpha-24";
  if (s < 400) return "bg-warning-alpha-10 text-warning-base ring-warning-alpha-24";
  return "bg-error-alpha-10 text-error-base ring-error-alpha-24";
}

type ParseResult<T> = { ok: true; value: T } | { ok: false; error: string };

function parseObject(text: string, allowAnyValue: boolean): ParseResult<Record<string, string>> {
  const t = text.trim();
  if (!t) return { ok: true, value: {} };
  try {
    const v = JSON.parse(t);
    if (v && typeof v === "object" && !Array.isArray(v)) {
      const out: Record<string, string> = {};
      for (const [k, val] of Object.entries(v as Record<string, unknown>)) {
        out[k] = typeof val === "string" ? val : allowAnyValue ? JSON.stringify(val) : String(val);
      }
      return { ok: true, value: out };
    }
    return { ok: false, error: "必须是 JSON 对象，例如 {\"Authorization\": \"Bearer xxx\"}" };
  } catch (e) {
    return { ok: false, error: `JSON 解析失败: ${String(e)}` };
  }
}

function parseVars(text: string): ParseResult<Record<string, unknown>> {
  const t = text.trim();
  if (!t) return { ok: true, value: {} };
  try {
    const v = JSON.parse(t);
    if (v && typeof v === "object" && !Array.isArray(v)) {
      return { ok: true, value: v as Record<string, unknown> };
    }
    return { ok: false, error: "vars 必须是 JSON 对象，例如 {\"phone\": \"13800000000\"}" };
  } catch (e) {
    return { ok: false, error: `JSON 解析失败: ${String(e)}` };
  }
}

function parseBatchItems(text: string): { items: ReplayOverrides[]; errors: string[] } {
  const lines = text.split(/\r?\n/).map((l) => l.trim()).filter(Boolean);
  const items: ReplayOverrides[] = [];
  const errors: string[] = [];
  lines.forEach((line, i) => {
    try {
      const v = JSON.parse(line) as unknown;
      if (v && typeof v === "object" && !Array.isArray(v)) {
        items.push(v as ReplayOverrides);
      } else {
        errors.push(`第 ${i + 1} 行不是 JSON 对象`);
      }
    } catch (e) {
      errors.push(`第 ${i + 1} 行解析失败: ${String(e)}`);
    }
  });
  return { items, errors };
}

function prettyBody(body?: string | null): string {
  if (!body) return "(无响应体)";
  try {
    return JSON.stringify(JSON.parse(body), null, 2);
  } catch {
    return body;
  }
}

async function copyText(text: string, what = "内容"): Promise<void> {
  try {
    await navigator.clipboard.writeText(text);
    toast.ok(`已复制${what}`);
  } catch {
    toast.err("复制失败");
  }
}

const METHOD_OPTIONS = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"].map((m) => ({
  label: m,
  value: m,
}));

// ---- editor (create / update) ----

function TemplateEditor({
  initial,
  onClose,
  onSaved,
}: {
  initial: ReplayTemplate | null;
  onClose: () => void;
  onSaved: (t: ReplayTemplate) => void;
}) {
  const [draft, setDraft] = useState<ReplayTemplateInput>(() =>
    initial
      ? {
          id: initial.id,
          name: initial.name,
          description: initial.description,
          method: initial.method || "GET",
          url: initial.url,
          headers: initial.headers,
          body: initial.body,
          vars: initial.vars,
          params_js: initial.params_js,
          captcha_kind: initial.captcha_kind,
          captcha_site_key: initial.captcha_site_key,
          captcha_page_url: initial.captcha_page_url,
          captcha_js: initial.captcha_js,
          expect_status: initial.expect_status,
          expect_contains: initial.expect_contains,
          retry: initial.retry,
          retry_delay_ms: initial.retry_delay_ms,
          timeout_ms: initial.timeout_ms,
        }
      : emptyReplayInput(),
  );
  const [headersText, setHeadersText] = useState(() => JSON.stringify(initial?.headers ?? {}, null, 2));
  const [varsText, setVarsText] = useState(() => JSON.stringify(initial?.vars ?? {}, null, 2));
  const [expectStatusText, setExpectStatusText] = useState(() => (initial?.expect_status ?? []).join(","));
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");

  const set = (patch: Partial<ReplayTemplateInput>) => setDraft((d) => ({ ...d, ...patch }));

  const num = (s: string, fallback: number): number => {
    const n = Number(s);
    return Number.isFinite(n) && n >= 0 ? Math.floor(n) : fallback;
  };

  const save = async () => {
    if (!draft.name.trim()) {
      setError("请填写模板名称");
      return;
    }
    if (!draft.url.trim()) {
      setError("请填写请求 URL");
      return;
    }
    const h = parseObject(headersText, false);
    if (!h.ok) {
      setError(h.error);
      return;
    }
    const v = parseVars(varsText);
    if (!v.ok) {
      setError(v.error);
      return;
    }
    const rawStatus = expectStatusText.split(",").map((s) => s.trim()).filter(Boolean);
    const expect_status: number[] = [];
    for (const s of rawStatus) {
      const n = Number(s);
      if (!Number.isFinite(n)) {
        setError(`expect_status 里的「${s}」不是数字（用逗号分隔，例如 200,201）`);
        return;
      }
      expect_status.push(Math.floor(n));
    }
    setSaving(true);
    setError("");
    try {
      const saved = await replaySave({
        ...draft,
        headers: h.value,
        vars: v.value,
        expect_status,
      });
      toast.ok(saved.id ? "已更新模板" : "已创建模板");
      onSaved(saved);
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title={initial ? "编辑协议模板" : "新建协议模板"}
      subtitle="模板在环境自己的页面会话内 fetch 重放：指纹 / TLS / 代理 / 登录态 cookie 全部来自该环境（三件套护城河）。"
      maxWidthClassName="max-w-3xl"
      showClose
      footer={
        <div className="flex w-full items-center gap-2">
          <span className="mr-auto text-label-xs text-text-soft-400">{`{{var}} 占位符会在重放前解析`}</span>
          <Button variant="neutral" mode="ghost" size="small" onClick={onClose}>取消</Button>
          <Button variant="primary" mode="filled" size="small" isLoading={saving} onClick={() => void save()}>
            保存
          </Button>
        </div>
      }
    >
      <div className="flex flex-col gap-4 py-4">
        {error && <Alert status="error" title={error} />}
        <div className="flex flex-wrap items-end gap-3">
          <div className="min-w-52 flex-1">
            <Input label="模板名称 *" inputSize="small" placeholder="例如：注册接口 / AI 对话" value={draft.name} onChange={(e) => set({ name: e.target.value })} />
          </div>
          <div className="w-36">
            <Select
              label="方法"
              size="small"
              isSearchable={false}
              value={draft.method}
              onChange={(v) => set({ method: v || "GET" })}
              options={METHOD_OPTIONS}
            />
          </div>
        </div>
        <div>
          <Input
            label="URL"
            inputSize="small"
            placeholder="https://api.example.com/v1/register"
            value={draft.url}
            onChange={(e) => set({ url: e.target.value })}
          />
        </div>
        <div>
          <Input
            label="描述"
            inputSize="small"
            placeholder="这个请求是干什么的（可选）"
            value={draft.description}
            onChange={(e) => set({ description: e.target.value })}
          />
        </div>

        <div className="grid gap-3 lg:grid-cols-2">
          <div className="flex flex-col gap-1">
            <Textarea
              label="请求头 Headers (JSON)"
              rows={5}
              value={headersText}
              onChange={(e) => setHeadersText(e.target.value)}
              className="font-mono text-[11px]"
            />
            <p className="m-0 flex items-start gap-1 text-paragraph-xs text-text-soft-400">
              <InfoIcon className="mt-0.5 size-3 shrink-0" />
              Cookie 系头不填：页面内重放自动带该环境自己的登录态。
            </p>
          </div>
          <div className="flex flex-col gap-1">
            <Textarea
              label="请求体 Body"
              rows={5}
              value={draft.body}
              onChange={(e) => set({ body: e.target.value })}
              className="font-mono text-[11px]"
            />
            <p className="m-0 flex items-start gap-1 text-paragraph-xs text-text-soft-400">
              <InfoIcon className="mt-0.5 size-3 shrink-0" />
              支持 {"{{phone}}"} 这类占位符。
            </p>
          </div>
        </div>

        <div className="grid gap-3 lg:grid-cols-2">
          <div className="flex flex-col gap-1">
            <Textarea
              label="变量 vars (JSON)"
              rows={4}
              value={varsText}
              onChange={(e) => setVarsText(e.target.value)}
              className="font-mono text-[11px]"
            />
            <p className="m-0 flex items-start gap-1 text-paragraph-xs text-text-soft-400">
              <InfoIcon className="mt-0.5 size-3 shrink-0" />
              静态变量池；批量重放时每行覆盖。
            </p>
          </div>
          <div className="flex flex-col gap-1">
            <Textarea
              label="签名参数 params_js（防重放/加密参数）"
              rows={4}
              value={draft.params_js}
              onChange={(e) => set({ params_js: e.target.value })}
              placeholder={'return { ts: Date.now(), sign: "..." }  // {{ts}} 填入 URL/Header/Body'}
              className="font-mono text-[11px]"
            />
            <p className="m-0 flex items-start gap-1 text-paragraph-xs text-text-soft-400">
              <InfoIcon className="mt-0.5 size-3 shrink-0" />
              页面上下文 JS，重放前执行；返回对象并入变量池。
            </p>
          </div>
        </div>

        <div className="grid gap-3 lg:grid-cols-2">
          <div className="flex flex-col gap-3">
            <Select
              label="验证码管线类型（打码平台 M0）"
              size="small"
              isSearchable={false}
              value={draft.captcha_kind || "none"}
              onChange={(v) => set({ captcha_kind: v || "" })}
              options={[
                { value: "none", label: "不处理" },
                { value: "recaptchav2", label: "reCAPTCHA v2" },
                { value: "recaptchav3", label: "reCAPTCHA v3" },
                { value: "hcaptcha", label: "hCaptcha" },
                { value: "turnstile", label: "Cloudflare Turnstile" },
                { value: "text", label: "图形字符码（需 captcha_js）" },
                { value: "slider", label: "滑块（M1 行为型）" },
                { value: "click", label: "点选（M1 行为型）" },
              ]}
            />
            <p className="m-0 flex items-start gap-1 text-paragraph-xs text-text-soft-400">
              <InfoIcon className="mt-0.5 size-3 shrink-0" />
              token 类（reCAPTCHA/Turnstile）走内置打码平台管线，结果写入 {"{{captcha}}"}；图形码/滑块/点选请在 captcha_js 自行接平台。
            </p>
          </div>
          <div className="flex flex-col gap-3">
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <Input
                label="Site Key"
                inputSize="small"
                placeholder="6Lcxxxxx"
                value={draft.captcha_site_key}
                onChange={(e) => set({ captcha_site_key: e.target.value })}
              />
              <Input
                label="页面 URL"
                inputSize="small"
                placeholder="https://example.com/login"
                value={draft.captcha_page_url}
                onChange={(e) => set({ captcha_page_url: e.target.value })}
              />
            </div>
            <p className="m-0 flex items-start gap-1 text-paragraph-xs text-text-soft-400">
              <InfoIcon className="mt-0.5 size-3 shrink-0" />
              输出：{"{{captcha}}"} 值 + {"{{captcha_source}}"} 来源 + {"{{captcha_record_id}}"}。API key 在「设置 → 打码平台」里配置（vault 加密）。
            </p>
          </div>
        </div>

        <div className="flex flex-col gap-1">
          <Textarea
            label="验证码集成 captcha_js（打码平台/本地识别）"
            rows={2}
            value={draft.captcha_js}
            onChange={(e) => set({ captcha_js: e.target.value })}
            placeholder={'return { captcha: "从打码 API 拿到的值" }  // {{captcha}} 填入请求；留空跳过'}
            className="font-mono text-[11px]"
          />
        </div>

        <div className="grid gap-3 sm:grid-cols-3">
          <Input
            label="期望状态码（逗号分隔，空=任意 2xx/3xx）"
            inputSize="small"
            placeholder="200,201"
            value={expectStatusText}
            onChange={(e) => setExpectStatusText(e.target.value)}
          />
          <Input
            label="响应必须包含"
            inputSize="small"
            placeholder="例如：success"
            value={draft.expect_contains}
            onChange={(e) => set({ expect_contains: e.target.value })}
          />
          <Input
            label="失败自动重试次数"
            inputSize="small"
            type="number"
            value={String(draft.retry)}
            onChange={(e) => set({ retry: num(e.target.value, 0) })}
          />
        </div>
        <div className="grid gap-3 sm:grid-cols-2">
          <Input
            label="重试间隔 ms"
            inputSize="small"
            type="number"
            value={String(draft.retry_delay_ms)}
            onChange={(e) => set({ retry_delay_ms: num(e.target.value, 1000) })}
          />
          <Input
            label="超时 ms"
            inputSize="small"
            type="number"
            value={String(draft.timeout_ms)}
            onChange={(e) => set({ timeout_ms: num(e.target.value, 30000) })}
          />
        </div>
      </div>
    </DialogModal>
  );
}

// ---- run ----

function RunDialog({ template, onClose }: { template: ReplayTemplate; onClose: () => void }) {
  const [profiles, setProfiles] = useState<ProfileMeta[]>([]);
  const [profileId, setProfileId] = useState("");
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<ReplayRunResult | null>(null);
  const [error, setError] = useState("");

  useEffect(() => {
    void profileList()
      .then(setProfiles)
      .catch((e) => setError(String(e)));
  }, []);

  const run = async () => {
    if (!profileId) {
      toast.err("请选择要重放的环境（需先启动并有 CDP）");
      return;
    }
    setBusy(true);
    setError("");
    try {
      const r = await replayRun(profileId, template.id, undefined);
      setResult(r);
      if (r.auth_required) {
        toast.info("检测到登录态失效（401/403）— 请去该环境浏览器重新登录一次");
      } else if (r.ok) {
        toast.ok(`重放成功 HTTP ${r.status ?? "?"}`);
      } else {
        toast.err(r.error ? `重放失败: ${r.error}` : `未通过断言 HTTP ${r.status ?? "?"}`);
      }
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title="重放模板"
      subtitle={`${template.method} ${template.url}`}
      maxWidthClassName="max-w-2xl"
      footer={
        <div className="flex w-full items-center gap-2">
          <span className="mr-auto text-label-xs text-text-soft-400">
            {busy ? <span className="flex items-center gap-1.5"><span className="inline-block size-2 animate-pulse rounded-full bg-primary-base" />请求在环境页面会话内执行中…</span> : "请求从该环境的真实浏览器网络栈发出"}
          </span>
          <Button variant="neutral" mode="ghost" size="small" onClick={onClose}>关闭</Button>
          <Button variant="primary" mode="filled" size="small" isLoading={busy} onClick={() => void run()}>
            开始重放
          </Button>
        </div>
      }
    >
      <div className="flex flex-col gap-4 py-4">
        <CSSelect
          title="选择环境（需已启动）"
          value={profileId}
          onChange={setProfileId}
          options={profiles.map((p) => ({ value: p.id, label: p.name || p.id }))}
          isSearchable
          placeholder="选择一个环境"
        />
        {error && <Alert status="error" title={error} />}
        {result && (
          <div className="flex flex-col gap-2.5 rounded-xl bg-bg-weak-50 p-3 ring-1 ring-inset ring-stroke-soft-200">
            <div className="flex flex-wrap items-center gap-2">
              <span className={`rounded-4 px-1.5 py-px font-mono text-[10.5px] ring-1 ring-inset ${statusColor(result.status)}`}>
                HTTP {result.status ?? "\u2014"}
              </span>
              {result.time_ms != null && (
                <span className="rounded-4 bg-bg-weak-50 px-1.5 py-px font-mono text-[10.5px] text-text-sub-600">
                  {result.time_ms} ms
                </span>
              )}
              {result.attempt != null && (
                <span className="rounded-4 bg-bg-weak-50 px-1.5 py-px text-[10.5px] text-text-sub-600">第 {result.attempt} 次尝试</span>
              )}
              {result.ok === true && <span className="rounded-4 bg-success-alpha-10 px-1.5 py-px text-[10.5px] text-success-base ring-1 ring-inset ring-success-alpha-24">通过断言</span>}
              {result.ok === false && <span className="rounded-4 bg-error-alpha-10 px-1.5 py-px text-[10.5px] text-error-base ring-1 ring-inset ring-error-alpha-24">未通过</span>}
              {result.retrying && <span className="rounded-4 bg-warning-alpha-10 px-1.5 py-px text-[10.5px] text-warning-base ring-1 ring-inset ring-warning-alpha-24">将自动重试…</span>}
            </div>
            {result.auth_required && (
              <Alert
                status="warning"
                title="登录态可能已失效（401/403）"
              >
                去该环境的浏览器窗口里重新登录一次，再回来重放即可（cookie 自动保鲜，无需改模板）。
              </Alert>
            )}
            {result.missing_vars_hint && <Alert status="warning" title={result.missing_vars_hint} />}
            {(result.dropped_headers?.names?.length ?? 0) > 0 && (
              <Alert
                status="information"
                title={`没有发出这些请求头：${(result.dropped_headers?.names ?? []).join(", ")}`}
              >
                {result.dropped_headers?.reason}
              </Alert>
            )}
            {result.error && <Alert status="error" title={`执行错误: ${result.error}`} />}
            {result.finalUrl && (
              <div className="min-w-0">
                <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">最终 URL</div>
                <code className="block break-all font-mono text-label-xs text-text-sub-600">{result.finalUrl}</code>
              </div>
            )}
            <div className="min-w-0">
              <div className="flex items-center justify-between">
                <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">响应头</div>
                <button
                  className="flex cursor-pointer items-center gap-1 border-0 bg-transparent p-0 text-[10.5px] text-primary-base"
                  onClick={() => void copyText(JSON.stringify(result.headers ?? {}, null, 2), "响应头")}
                >
                  <CopyIcon className="size-3" /> 复制
                </button>
              </div>
              <pre className="m-0 mt-1 max-h-36 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-bg-white-0 p-2.5 font-mono text-[10.5px] leading-relaxed text-text-sub-600">
                {JSON.stringify(result.headers ?? {}, null, 2)}
              </pre>
            </div>
            <div className="min-w-0">
              <div className="flex items-center justify-between">
                <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">响应体</div>
                <div className="flex items-center gap-2">
                  {result.bodyTruncated && <span className="rounded-4 bg-warning-alpha-10 px-1.5 py-px text-[10.5px] text-warning-base">已截断 2MB</span>}
                  <button
                    className="flex cursor-pointer items-center gap-1 border-0 bg-transparent p-0 text-[10.5px] text-primary-base"
                    onClick={() => void copyText(result.body ?? "", "响应体")}
                  >
                    <CopyIcon className="size-3" /> 复制
                  </button>
                </div>
              </div>
              <pre className="m-0 mt-1 max-h-72 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-bg-white-0 p-2.5 font-mono text-[10.5px] leading-relaxed text-text-sub-600">
                {prettyBody(result.body)}
              </pre>
            </div>
          </div>
        )}
        <p className="m-0 text-paragraph-xs text-text-soft-400">
          在页面会话内请求 = 环境自己的 TLS/JA3 指纹、代理出口、cookie 与 header 顺序。裸 requests 脚本做不到这一点。
        </p>
      </div>
    </DialogModal>
  );
}

// ---- batch ----

function BatchDialog({ template, onClose }: { template: ReplayTemplate; onClose: () => void }) {
  const [profiles, setProfiles] = useState<ProfileMeta[]>([]);
  const [profileId, setProfileId] = useState("");
  const [busy, setBusy] = useState(false);
  const [itemsText, setItemsText] = useState("");
  const [stopOnError, setStopOnError] = useState(true);
  const [result, setResult] = useState<ReplayBatchResult | null>(null);
  const [error, setError] = useState("");

  useEffect(() => {
    void profileList()
      .then(setProfiles)
      .catch((e) => setError(String(e)));
  }, []);

  const seedExample = () => {
    const keys = Object.keys(template.vars ?? {});
    const lines =
      keys.length > 0
        ? keys.map((k) => JSON.stringify({ vars: { [k]: `${k}-示例值` } }))
        : [JSON.stringify({ vars: {} })];
    setItemsText(lines.join("\n"));
  };

  const run = async () => {
    if (!profileId) {
      toast.err("请选择要重放的环境（需先启动并有 CDP）");
      return;
    }
    const { items, errors } = parseBatchItems(itemsText);
    if (errors.length > 0) {
      setError(errors.join("；"));
      return;
    }
    if (items.length === 0) {
      setError("请至少填写一行覆盖项（每行一个 JSON）");
      return;
    }
    setBusy(true);
    setError("");
    try {
      const r = await replayRunBatch(profileId, template.id, items, stopOnError);
      setResult(r);
      if (r.failed === 0) toast.ok(`批量完成 ${r.count} 条，全部通过`);
      else toast.err(`批量完成 ${r.count} 条，失败 ${r.failed} 条`);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title="批量重放（按变量循环 / 多账号）"
      subtitle={template.name}
      maxWidthClassName="max-w-3xl"
      showClose
      footer={
        <div className="flex w-full items-center gap-2">
          <Button variant="neutral" mode="ghost" size="small" onClick={seedExample}>
            生成示例
          </Button>
          <span className="mr-auto text-label-xs text-text-soft-400">{result ? `共 ${result.count} 条，失败 ${result.failed} 条` : "每行一个 JSON 覆盖项"}</span>
          <Button variant="neutral" mode="ghost" size="small" onClick={onClose}>关闭</Button>
          <Button variant="primary" mode="filled" size="small" isLoading={busy} onClick={() => void run()}>
            开始批量
          </Button>
        </div>
      }
    >
      <div className="flex flex-col gap-4 py-4">
        <CSSelect
          title="选择环境（需已启动）"
          value={profileId}
          onChange={setProfileId}
          options={profiles.map((p) => ({ value: p.id, label: p.name || p.id }))}
          isSearchable
          placeholder="选择一个环境"
        />
        <Textarea
          label="覆盖项（每行一个 JSON，支持 headers / body / vars / timeout_ms）"
          rows={6}
          value={itemsText}
          onChange={(e) => setItemsText(e.target.value)}
          placeholder={'{"vars": {"phone": "13800000000", "token": "a"}}\n{"vars": {"phone": "13900000000", "token": "b"}, "headers": {"X-Trace": "1"}}'}
          className="font-mono text-[11px]"
        />
        <div className="flex items-center justify-between rounded-8 bg-bg-weak-50 px-3 py-2.5 ring-1 ring-inset ring-stroke-soft-200">
          <div>
            <div className="text-label-xs text-text-strong-950">遇到失败即停止</div>
            <div className="text-paragraph-xs text-text-soft-400">停止后已跑完的行仍会展示结果</div>
          </div>
          <Switch checked={stopOnError} onChange={setStopOnError} />
        </div>
        {error && <Alert status="error" title={error} />}
        {result && result.rows.length > 0 && (
          <div className="overflow-hidden rounded-xl ring-1 ring-inset ring-stroke-soft-200">
            <div className="grid grid-cols-[48px_44px_64px_1fr] gap-2 border-b border-stroke-soft-200 bg-bg-weak-50 px-3 py-2 text-subheading-2xs text-text-soft-400">
              <div>#</div>
              <div>结果</div>
              <div>状态</div>
              <div>说明</div>
            </div>
            {result.rows.map((row) => (
              <div
                key={row.index ?? 0}
                className="grid grid-cols-[48px_44px_64px_1fr] items-center gap-2 border-b border-stroke-soft-200 px-3 py-1.5 last:border-b-0"
              >
                <div className="font-mono text-[10.5px] text-text-sub-600">{row.index ?? 0}</div>
                <div>
                  {row.ok ? (
                    <span className="text-success-base">{"\u2713"}</span>
                  ) : (
                    <span className="text-error-base">{"\u2717"}</span>
                  )}
                </div>
                <div className="font-mono text-[10.5px] text-text-sub-600">{row.status ?? ""}</div>
                <div className="min-w-0 truncate text-[10.5px] text-text-sub-600" title={row.error || `${row.time_ms ?? ""} ms`}>
                  {row.error || `${row.time_ms ?? ""} ms${row.auth_required ? " · 登录态失效" : ""}`}
                </div>
              </div>
            ))}
          </div>
        )}
      </div>
    </DialogModal>
  );
}

// ---- export ----

function ExportDialog({ template, onClose }: { template: ReplayTemplate; onClose: () => void }) {
  const [lang, setLang] = useState<"curl" | "python">("curl");
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    let cancelled = false;
    setBusy(true);
    setError("");
    replayExportCode(template.id, lang)
      .then((r) => {
        if (!cancelled) setCode(r.code);
      })
      .catch((e) => {
        if (!cancelled) setError(String(e));
      })
      .finally(() => {
        if (!cancelled) setBusy(false);
      });
    return () => {
      cancelled = true;
    };
  }, [lang, template.id]);

  const download = async () => {
    // Native save dialog + Rust write — blob anchor downloads are dropped by
    // the Tauri WebView, so the browser-style download never saved a file.
    const name = `${template.name.replace(/[^\w\u4e00-\u9fa5-]+/g, "_") || "replay"}.${lang === "python" ? "py" : "sh"}`;
    await saveTextAs(name, code, [
      { name: lang === "python" ? "Python" : "Shell", extensions: [lang === "python" ? "py" : "sh"] },
    ]);
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title="导出开发者代码"
      subtitle="模板一键投喂外部程序；动态占位符 {{var}} 保留，提示如何统一替换。"
      maxWidthClassName="max-w-2xl"
      showClose
      footer={
        <div className="flex w-full items-center gap-2">
          <span className="mr-auto text-label-xs text-text-soft-400">裸 requests 无浏览器 TLS/指纹，注意风控</span>
          <Button variant="neutral" mode="stroke" size="small" leftIcon={<CopyIcon className="size-4" />} onClick={() => void copyText(code, "代码")}>
            复制
          </Button>
          <Button variant="neutral" mode="stroke" size="small" leftIcon={<DownloadIcon className="size-4" />} onClick={download}>
            下载
          </Button>
          <Button variant="neutral" mode="ghost" size="small" onClick={onClose}>关闭</Button>
        </div>
      }
    >
      <div className="flex flex-col gap-3 py-4">
        <div className="w-44">
          <Select
            label="语言"
            size="small"
            isSearchable={false}
            value={lang}
            onChange={(v) => setLang(v === "python" ? "python" : "curl")}
            options={[
              { label: "curl", value: "curl" },
              { label: "Python requests", value: "python" },
            ]}
          />
        </div>
        {error && <Alert status="error" title={error} />}
        <pre className="m-0 max-h-[420px] overflow-auto whitespace-pre-wrap break-all rounded-lg bg-bg-weak-50 p-3 font-mono text-[11px] leading-relaxed text-text-sub-600">
          {busy ? "生成中…" : code || "（空）"}
        </pre>
      </div>
    </DialogModal>
  );
}

// ---- import from captured packet ----

function ImportDialog({
  onClose,
  onImported,
}: {
  onClose: () => void;
  onImported: (t: ReplayTemplate) => void;
}) {
  const [profiles, setProfiles] = useState<ProfileMeta[]>([]);
  const [profileId, setProfileId] = useState("");
  const [packets, setPackets] = useState<PacketSummary[]>([]);
  const [packetId, setPacketId] = useState("");
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [loadingPackets, setLoadingPackets] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    void profileList()
      .then(setProfiles)
      .catch((e) => setError(String(e)));
  }, []);

  const loadPackets = async (pid: string) => {
    if (!pid) {
      setPackets([]);
      return;
    }
    setLoadingPackets(true);
    try {
      const r = await packetList(pid, { limit: 200 });
      setPackets(r.packets);
      setPacketId("");
    } catch (e) {
      setError(String(e));
    } finally {
      setLoadingPackets(false);
    }
  };

  const doImport = async () => {
    if (!profileId || !packetId) {
      setError("请先选择环境和抓包记录");
      return;
    }
    setBusy(true);
    setError("");
    try {
      const t = await replayImportFromPacket(profileId, packetId, name);
      toast.ok(`已存为模板：${t.name}`);
      onImported(t);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title="从抓包导入模板"
      subtitle="选择一条抓包记录 → 一键存为协议模板（Cookie 系头自动剥离，重放时带该环境登录态）。"
      maxWidthClassName="max-w-xl"
      confirmLabel={busy ? "导入中…" : "存为模板"}
      onConfirm={() => void doImport()}
      isLoading={busy}
      cancelLabel="取消"
      onCancel={onClose}
    >
      <div className="flex flex-col gap-4 py-4">
        <CSSelect
          title="环境（抓包来源）"
          value={profileId}
          onChange={(v) => {
            setProfileId(v);
            void loadPackets(v);
          }}
          options={profiles.map((p) => ({ value: p.id, label: p.name || p.id }))}
          isSearchable
          placeholder="选择环境"
        />
        <div className="flex flex-col gap-1">
          <CSSelect
            title={loadingPackets ? "加载抓包记录…" : `抓包记录（${packets.length} 条）`}
            value={packetId}
            onChange={setPacketId}
            options={packets.map((p) => ({
              value: p.id,
              label: `${p.method} ${p.status ?? "\u2014"} ${p.url}`,
            }))}
            isSearchable
            searchPlaceholder="按 URL 搜索…"
            placeholder={profileId ? (packets.length === 0 ? "该环境暂无抓包记录" : "选择一条记录") : "先选择环境"}
          />
          <p className="m-0 text-paragraph-xs text-text-soft-400">去「抓包面板」打开采集开关并访问网页后，这里会出现记录。</p>
        </div>
        <Input
          label="模板名称（留空自动生成）"
          inputSize="small"
          placeholder="例如：注册接口"
          value={name}
          onChange={(e) => setName(e.target.value)}
        />
        {error && <Alert status="error" title={error} />}
      </div>
    </DialogModal>
  );
}

// ---- page ----

export function ReplaysPage() {
  const [templates, setTemplates] = useState<ReplayTemplate[]>([]);
  const [search, setSearch] = useState("");
  const [editing, setEditing] = useState<ReplayTemplate | "new" | null>(null);
  const [running, setRunning] = useState<ReplayTemplate | null>(null);
  const [batch, setBatch] = useState<ReplayTemplate | null>(null);
  const [exporting, setExporting] = useState<ReplayTemplate | null>(null);
  const [importOpen, setImportOpen] = useState(false);
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(true);

  const refresh = useCallback(async () => {
    try {
      setTemplates(await replayList());
      setError("");
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const del = async (t: ReplayTemplate) => {
    const ok = await confirmModal({
      title: "删除模板",
      message: `确定删除协议模板「${t.name}」？此操作不可恢复。`,
      danger: true,
    });
    if (!ok) return;
    try {
      await replayDelete(t.id);
      toast.ok("已删除");
      void refresh();
    } catch (e) {
      toast.err(String(e));
    }
  };

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return templates;
    return templates.filter(
      (t) =>
        t.name.toLowerCase().includes(q) ||
        t.description.toLowerCase().includes(q) ||
        t.url.toLowerCase().includes(q),
    );
  }, [templates, search]);

  const stats = useMemo(() => {
    const runs = templates.reduce((n, t) => n + t.run_count, 0);
    const failed = templates.filter((t) => t.last_run_result?.startsWith("\u274c")).length;
    return { runs, failed };
  }, [templates]);

  return (
    <section className="flex flex-col">
      <Topbar crumbs={["Workspace", "Replays"]} search={search} onSearch={setSearch} />
      <PageHead
        title="协议重放器"
        description="把抓包变成可复用模板，在环境自己的页面会话内重放 —— 请求走该环境真实 Chromium 网络栈，自动带指纹 / TLS / 代理 / 登录态 cookie（三件套护城河），支持签名参数、验证码、断言重试、批量与导出。"
        actions={
          <>
            <Button variant="neutral" mode="stroke" size="small" leftIcon={<RefreshIcon className="size-4" />} onClick={() => void refresh()}>
              刷新
            </Button>
            <Button variant="neutral" mode="stroke" size="small" leftIcon={<NavPacketsIcon className="size-4" />} onClick={() => setImportOpen(true)}>
              从抓包导入
            </Button>
            <Button variant="primary" mode="filled" size="small" leftIcon={<AddIcon className="size-4" />} onClick={() => setEditing("new")}>
              新建模板
            </Button>
          </>
        }
      />

      <StatsRow cols={3}>
        <Metric label="模板" value={String(templates.length)} />
        <Metric label="累计运行" value={String(stats.runs)} />
        <div
          className={
            stats.failed > 0
              ? "relative [&>div]:ring-error-alpha-24 [&>div>div:nth-child(2)]:text-error-base"
              : "relative"
          }
        >
          <Metric label="最近失败" value={String(stats.failed)} />
          {stats.failed > 0 && (
            <span className="absolute right-3 top-3 size-2 animate-pulse rounded-full bg-error-base" />
          )}
        </div>
      </StatsRow>

      {error && (
        <div className="mb-4">
          <Alert status="error" title={error} />
        </div>
      )}

      <Panel>
        <div className="grid grid-cols-[minmax(0,1fr)_64px_72px_150px_auto] items-center gap-3 border-b border-stroke-soft-200 bg-bg-weak-50 px-4 py-2.5 text-subheading-2xs text-text-soft-400">
          <div>模板</div>
          <div>方法</div>
          <div className="text-right">运行</div>
          <div>上次运行</div>
          <div className="text-right">操作</div>
        </div>

        {loading ? (
          <div className="px-6 py-12 text-center text-paragraph-sm text-text-soft-400">加载中…</div>
        ) : filtered.length === 0 ? (
          <div className="flex flex-col items-center gap-2.5 px-6 py-14 text-center">
            <div className="grid size-14 place-items-center rounded-[14px] bg-primary-alpha-10 text-primary-base ring-1 ring-inset ring-primary-alpha-24">
              <NavScriptsIcon className="size-6" />
            </div>
            <h3 className="m-0 text-label-sm text-text-strong-950">{templates.length === 0 ? "还没有协议模板" : "没有匹配的模板"}</h3>
            <p className="m-0 max-w-[460px] text-paragraph-sm text-text-sub-600">
              {templates.length === 0
                ? "去「抓包面板」抓一条请求，点「存为模板」；或点右上角「新建模板」手写一个。"
                : "换个关键字试试。"}
            </p>
          </div>
        ) : (
          <div className="flex flex-col">
            {filtered.map((t) => (
              <div
                key={t.id}
                className="grid grid-cols-[minmax(0,1fr)_64px_72px_150px_auto] items-center gap-3 border-b border-stroke-soft-200 px-4 py-3 transition-colors last:border-b-0 hover:bg-bg-weak-50"
              >
                <div className="min-w-0">
                  <div className="flex min-w-0 items-center gap-2">
                    <span className="truncate text-label-sm text-text-strong-950">{t.name || "(未命名)"}</span>
                    {t.source_packet_id && (
                      <span className="hidden shrink-0 rounded-4 bg-primary-alpha-10 px-1.5 py-px text-[10px] text-primary-base ring-1 ring-inset ring-primary-alpha-24 sm:inline">
                        来自抓包
                      </span>
                    )}
                  </div>
                  <div className="mt-0.5 truncate font-mono text-[11px] text-text-sub-600" title={t.url}>
                    {t.url}
                  </div>
                </div>
                <div>
                  <span className={`rounded-4 px-1.5 py-px font-mono text-[10.5px] ring-1 ring-inset ${methodColor(t.method)}`}>
                    {t.method.slice(0, 4)}
                  </span>
                </div>
                <div className="text-right text-paragraph-sm tabular-nums text-text-sub-600">{t.run_count}</div>
                <div className="min-w-0">
                  {t.last_run_at ? (
                    <>
                      <div className="text-paragraph-xs text-text-sub-600">{fmtTime(t.last_run_at)}</div>
                      <div
                        className={`truncate text-paragraph-xs ${t.last_run_result?.startsWith("\u274c") ? "text-error-base" : "text-text-soft-400"}`}
                        title={t.last_run_result ?? undefined}
                      >
                        {t.last_run_result}
                      </div>
                    </>
                  ) : (
                    <span className="text-paragraph-xs text-text-soft-400">从未运行</span>
                  )}
                </div>
                <div className="flex justify-end gap-1">
                  <Button variant="primary" mode="filled" size="xsmall" leftIcon={<PlayIcon />} onClick={() => setRunning(t)} title="重放">
                    重放
                  </Button>
                  <Button variant="neutral" mode="stroke" size="xsmall" onlyIcon onClick={() => setBatch(t)} title="批量重放" leftIcon={<CopyIcon />} />
                  <Button variant="neutral" mode="stroke" size="xsmall" onlyIcon onClick={() => setExporting(t)} title="导出代码" leftIcon={<DownloadIcon />} />
                  <Button variant="neutral" mode="stroke" size="xsmall" onlyIcon onClick={() => setEditing(t)} title="编辑" leftIcon={<EditIcon />} />
                  <Button variant="neutral" mode="stroke" size="xsmall" onlyIcon onClick={() => void del(t)} title="删除" leftIcon={<DeleteIcon />} />
                </div>
              </div>
            ))}
          </div>
        )}
      </Panel>

      {editing !== null && (
        <TemplateEditor initial={editing === "new" ? null : editing} onClose={() => setEditing(null)} onSaved={() => { setEditing(null); void refresh(); }} />
      )}
      {running && <RunDialog template={running} onClose={() => setRunning(null)} />}
      {batch && <BatchDialog template={batch} onClose={() => setBatch(null)} />}
      {exporting && <ExportDialog template={exporting} onClose={() => setExporting(null)} />}
      {importOpen && <ImportDialog onClose={() => setImportOpen(false)} onImported={() => { setImportOpen(false); void refresh(); }} />}
    </section>
  );
}
