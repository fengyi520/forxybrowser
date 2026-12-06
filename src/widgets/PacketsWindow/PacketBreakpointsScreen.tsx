import { useCallback, useEffect, useMemo, useState } from "react";
import { Alert, Button, Input, Select, Switch } from "@proxyshard/shardx-ui-kit";
import { AddIcon, CloseIcon, DeleteIcon, PauseIcon } from "../../shared/icons";
import { toast } from "../../shared/lib/toast";
import {
  breakpointContinue,
  breakpointContinueAll,
  breakpointContinueResponse,
  breakpointDeleteRule,
  breakpointFail,
  breakpointFulfill,
  breakpointGet,
  breakpointResetHits,
  breakpointTest,
  breakpointUpsertRule,
  type BreakpointHold,
  type BreakpointRule,
  type BreakpointRuleView,
  type BreakpointStage,
} from "../../entities/packets";
import { fmtBytes } from "./format";

/// 断点屏。它回答两类完全不同的问题，所以是左右两栏而不是一个弹窗：
///   左边「规则」—— 长期配置：什么请求该停、停在请求前还是响应后、最多停几次
///   右边「待决」—— 眼下的事：哪几个请求正卡着、卡了多久、命中哪条规则
/// 合成一个弹窗时，用户打开只想放行一个请求，却要先面对一堆规则表单。
///
/// 后端 C1 起支持多条规则 + 响应侧暂停点；响应侧**只能改状态码和响应头**
/// （Chromium 152 起 `Fetch.continueResponse` 不收 body），要改 body 只能
/// 「伪造响应」—— 那是不发真实请求的另一条路，界面上单独给按钮。

const RESOURCE_TYPES = [
  "Document",
  "Stylesheet",
  "Image",
  "Media",
  "Font",
  "Script",
  "XHR",
  "Fetch",
  "EventSource",
  "WebSocket",
  "Manifest",
  "Ping",
  "Other",
];

const STAGE_OPTIONS = [
  {
    id: "request" as BreakpointStage,
    label: "请求前",
    hint: "请求还没发出去。可以改 URL / 方法 / 请求头 / 请求体，再决定发不发。",
  },
  {
    id: "response" as BreakpointStage,
    label: "响应后",
    hint: "响应已经回来了。只能改状态码和响应头；想改 body 得用「伪造响应」。",
  },
];

function newRuleId(): string {
  return `r-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`;
}

function blankRule(): BreakpointRule {
  return {
    id: newRuleId(),
    name: "",
    enabled: true,
    url: "",
    method: "",
    resource_types: [],
    status: "",
    stage: "request",
    hits_limit: 0,
  };
}

function stageBadge(stage: BreakpointStage): string {
  return stage === "response"
    ? "bg-warning-alpha-10 text-warning-base ring-warning-alpha-24"
    : "bg-primary-alpha-10 text-primary-base ring-primary-alpha-24";
}

function elapsed(from: string, now: number): string {
  const t = Date.parse(from);
  if (Number.isNaN(t)) return "";
  const s = Math.max(0, Math.round((now - t) / 1000));
  if (s < 60) return `${s}s`;
  return `${Math.floor(s / 60)}m${String(s % 60).padStart(2, "0")}s`;
}

// ---------------------------------------------------------------- 规则编辑

function RuleEditor({
  draft,
  onChange,
  onSave,
  onCancel,
  busy,
}: {
  draft: BreakpointRule;
  onChange: (r: BreakpointRule) => void;
  onSave: () => void;
  onCancel: () => void;
  busy: boolean;
}) {
  const set = <K extends keyof BreakpointRule>(k: K, v: BreakpointRule[K]) => onChange({ ...draft, [k]: v });

  return (
    <div className="flex flex-col gap-3 rounded-lg bg-bg-weak-50 p-3">
      <div className="grid grid-cols-[minmax(0,1fr)_120px] gap-3">
        <Input
          label="规则名（可空）"
          inputSize="small"
          value={draft.name}
          onChange={(e) => set("name", e.target.value)}
          placeholder="例如：登录接口"
        />
        <Input
          label="最多停几次"
          inputSize="small"
          value={String(draft.hits_limit)}
          onChange={(e) => set("hits_limit", Math.max(0, Number.parseInt(e.target.value, 10) || 0))}
          placeholder="0 = 不限"
        />
      </div>

      <div className="flex flex-col gap-1.5">
        <span className="text-[10.5px] uppercase tracking-wide text-text-soft-400">暂停点</span>
        <div className="flex flex-wrap items-center gap-2">
          {STAGE_OPTIONS.map((s) => (
            <button
              key={s.id}
              type="button"
              title={s.hint}
              // 切到「请求前」时把状态码条件清掉：它只在响应后有意义，留着的话
              // 保存会被后端拒掉（「status 只在 stage=response 时有意义」）。
              onClick={() =>
                onChange(s.id === "request" ? { ...draft, stage: s.id, status: "" } : { ...draft, stage: s.id })
              }
              className={`cursor-pointer rounded-lg border-0 px-2.5 py-1 text-label-xs ring-1 ring-inset transition-colors ${
                draft.stage === s.id
                  ? "bg-primary-alpha-10 text-primary-base ring-primary-alpha-24"
                  : "bg-bg-white-0 text-text-sub-600 ring-stroke-soft-200"
              }`}
            >
              {s.label}
            </button>
          ))}
        </div>
        <p className="m-0 text-[10.5px] leading-relaxed text-text-soft-400">
          {STAGE_OPTIONS.find((s) => s.id === draft.stage)?.hint}
        </p>
      </div>

      <div className="grid grid-cols-[minmax(0,1fr)_110px] gap-3">
        <Input
          label="URL（空 = 全部，支持 * 通配；不带 * 按子串匹配）"
          inputSize="small"
          value={draft.url}
          onChange={(e) => set("url", e.target.value)}
          placeholder="*/api/login*"
          className="mono"
        />
        <Input
          label="方法"
          inputSize="small"
          value={draft.method}
          onChange={(e) => set("method", e.target.value.toUpperCase())}
          placeholder="POST"
        />
      </div>

      {draft.stage === "response" && (
        <Input
          label="状态码（空 = 不限）：>=400 / 4xx / 503 / error"
          inputSize="small"
          value={draft.status}
          onChange={(e) => set("status", e.target.value)}
          placeholder=">=400"
          className="mono"
        />
      )}

      <div className="flex flex-col gap-1.5">
        <span className="text-[10.5px] uppercase tracking-wide text-text-soft-400">
          资源类型（不勾 = 不限）
        </span>
        <div className="flex flex-wrap gap-1">
          {RESOURCE_TYPES.map((t) => {
            const on = draft.resource_types.includes(t);
            return (
              <button
                key={t}
                type="button"
                onClick={() =>
                  set(
                    "resource_types",
                    on ? draft.resource_types.filter((x) => x !== t) : [...draft.resource_types, t],
                  )
                }
                className={`cursor-pointer rounded-[6px] border-0 px-1.5 py-0.5 text-[10.5px] ring-1 ring-inset transition-colors ${
                  on
                    ? "bg-primary-alpha-10 text-primary-base ring-primary-alpha-24"
                    : "bg-bg-white-0 text-text-soft-400 ring-stroke-soft-200 hover:text-text-sub-600"
                }`}
              >
                {t}
              </button>
            );
          })}
        </div>
      </div>

      <div className="flex items-center gap-2">
        <Button variant="primary" mode="filled" size="small" isLoading={busy} onClick={onSave}>
          保存规则
        </Button>
        <Button variant="neutral" mode="ghost" size="small" onClick={onCancel}>
          取消
        </Button>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------- 待决卡片

type HoldEdits = {
  url?: string;
  method?: string;
  postData?: string;
  status?: number;
  headers?: Record<string, string>;
};

/** 待决卡片里预填的请求体上限：再大的整份塞进输入框又卡又没用（不动它就是原样放行）。 */
const HOLD_POST_DATA_EDIT_LIMIT = 64 * 1024;

function HoldCard({
  hold,
  now,
  busy,
  onRelease,
  onFulfill,
  onFail,
}: {
  hold: BreakpointHold;
  now: number;
  busy: boolean;
  onRelease: (h: BreakpointHold, edits: HoldEdits) => void;
  /** 响应侧整体伪造：不发真实请求。单独一个回调 —— 以前靠「headers 里带 `::`」
   *  这个约定区分，响应头里真出现 `::`（如 `X-Trace: a::b`）就会被当成伪造。 */
  onFulfill: (h: BreakpointHold, status: number, body: string, headers?: Record<string, string>) => void;
  onFail: (h: BreakpointHold) => void;
}) {
  const response = hold.stage === "response";
  const [open, setOpen] = useState(false);
  const [url, setUrl] = useState(hold.url);
  const [method, setMethod] = useState(hold.method);
  // 请求体只在真的改过时才回发（见 `edits`）；超过上限的不预填。
  const initialPostData =
    hold.post_data && hold.post_data.length <= HOLD_POST_DATA_EDIT_LIMIT ? hold.post_data : "";
  const [postData, setPostData] = useState(initialPostData);
  // 只写「要改 / 要加」的头，不预填现有请求头：整份原样回发容易把 Content-Length
  // 这类由浏览器自己算的头固化掉（改了请求体就对不上）。
  const [reqHeaders, setReqHeaders] = useState("");
  const [status, setStatus] = useState(String(hold.status ?? 200));
  const [respHeaders, setRespHeaders] = useState("");
  const [fulfillBody, setFulfillBody] = useState('{\n  "ok": true\n}');
  const statusNum = Number.parseInt(status, 10);
  const parsedStatus = Number.isFinite(statusNum) ? statusNum : undefined;

  const edits = (): HoldEdits =>
    response
      ? { status: parsedStatus, headers: parseHeaderLines(respHeaders) }
      : {
          url: url.trim() || undefined,
          method: method.trim().toUpperCase() || undefined,
          // 没改就不发：以前把预填的请求体 trim 后整份发回去，首尾空白被悄悄改掉，
          // 大请求体还会原样再传一遍。
          postData: postData !== initialPostData ? postData : undefined,
          headers: parseHeaderLines(reqHeaders),
        };

  return (
    <div className="rounded-lg bg-bg-weak-50 p-2.5">
      <div className="flex flex-wrap items-center gap-1.5">
        <span
          className={`shrink-0 rounded-[4px] px-1.5 py-px text-[10px] ring-1 ring-inset ${stageBadge(hold.stage)}`}
        >
          {response ? "响应后" : "请求前"}
        </span>
        <span className="shrink-0 rounded-[4px] bg-primary-alpha-10 px-1.5 py-px text-[10px] text-primary-base ring-1 ring-inset ring-primary-alpha-24">
          {hold.rule_name || hold.rule_id}
        </span>
        <span className="shrink-0 rounded-[4px] bg-bg-white-0 px-1.5 py-px font-mono text-[10px] text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200">
          {hold.method}
        </span>
        {hold.status != null && (
          <span className="shrink-0 rounded-[4px] bg-bg-white-0 px-1.5 py-px font-mono text-[10px] text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200">
            {hold.status}
          </span>
        )}
        <span className="ml-auto shrink-0 text-[10px] tabular-nums text-warning-base" title="被拦下多久了">
          {elapsed(hold.held_at, now)}
        </span>
      </div>

      <div className="mt-1 break-all font-mono text-[10.5px] leading-relaxed text-text-strong-950">{hold.url}</div>
      {hold.post_data && (
        <div className="mt-0.5 truncate font-mono text-[10px] text-text-soft-400" title={hold.post_data}>
          请求体 {fmtBytes(hold.post_data.length)}：{hold.post_data.slice(0, 120)}
        </div>
      )}

      <div className="mt-1.5 flex flex-wrap items-center gap-1.5">
        <Button
          variant="primary"
          mode="filled"
          size="2xsmall"
          isLoading={busy}
          onClick={() => onRelease(hold, open ? edits() : {})}
        >
          {open ? "按改动放行" : "放行"}
        </Button>
        <Button variant="neutral" mode="stroke" size="2xsmall" onClick={() => setOpen((v) => !v)}>
          {open ? "收起改动" : "改一改"}
        </Button>
        {response && (
          <Button
            variant="neutral"
            mode="stroke"
            size="2xsmall"
            isLoading={busy}
            title="不向真实服务端发请求，直接给页面一个响应 —— 这是响应侧唯一能改 body 的路子"
            onClick={() => onFulfill(hold, parsedStatus ?? 200, fulfillBody, parseHeaderLines(respHeaders))}
          >
            伪造响应
          </Button>
        )}
        <Button variant="error" mode="ghost" size="2xsmall" isLoading={busy} onClick={() => onFail(hold)}>
          失败
        </Button>
      </div>

      {open && (
        <div className="mt-2 flex flex-col gap-2 border-t border-stroke-soft-200 pt-2">
          {response ? (
            <>
              <Input
                label="状态码"
                inputSize="small"
                value={status}
                onChange={(e) => setStatus(e.target.value)}
                placeholder="200"
                className="mono"
              />
              <div className="flex flex-col gap-1">
                <span className="text-[10.5px] uppercase tracking-wide text-text-soft-400">
                  响应头（每行 Name: Value；留空只改状态码）
                </span>
                <textarea
                  value={respHeaders}
                  onChange={(e) => setRespHeaders(e.target.value)}
                  rows={3}
                  placeholder="X-Debug: 1"
                  className="w-full resize-y rounded-lg border-0 bg-bg-white-0 p-2 font-mono text-[10.5px] leading-relaxed text-text-strong-950 outline-none ring-1 ring-inset ring-stroke-soft-200"
                />
              </div>
              <div className="flex flex-col gap-1">
                <span className="text-[10.5px] uppercase tracking-wide text-text-soft-400">
                  伪造响应用的 body（点「伪造响应」时生效，同时带上面的状态码和响应头）
                </span>
                <textarea
                  value={fulfillBody}
                  onChange={(e) => setFulfillBody(e.target.value)}
                  rows={3}
                  className="w-full resize-y rounded-lg border-0 bg-bg-white-0 p-2 font-mono text-[10.5px] leading-relaxed text-text-strong-950 outline-none ring-1 ring-inset ring-stroke-soft-200"
                />
              </div>
              <p className="m-0 text-[10.5px] leading-relaxed text-text-soft-400">
                响应体的字节是从服务端回来的，改不了 —— 只能改状态码和响应头。想换 body 就得整份伪造，
                那条路不会真的去请求服务端。
              </p>
            </>
          ) : (
            <>
              <div className="grid grid-cols-[minmax(0,1fr)_110px] gap-2">
                <Input
                  label="改 URL"
                  inputSize="small"
                  value={url}
                  onChange={(e) => setUrl(e.target.value)}
                  className="mono"
                />
                <Input
                  label="改方法"
                  inputSize="small"
                  value={method}
                  onChange={(e) => setMethod(e.target.value.toUpperCase())}
                  placeholder="POST"
                  className="mono"
                />
              </div>
              <div className="flex flex-col gap-1">
                <span className="text-[10.5px] uppercase tracking-wide text-text-soft-400">
                  请求头（每行 Name: Value，只写要改 / 要加的；值留空 = 删掉这个头）
                </span>
                <textarea
                  value={reqHeaders}
                  onChange={(e) => setReqHeaders(e.target.value)}
                  rows={3}
                  placeholder={"X-Debug: 1\nX-Old:"}
                  className="w-full resize-y rounded-lg border-0 bg-bg-white-0 p-2 font-mono text-[10.5px] leading-relaxed text-text-strong-950 outline-none ring-1 ring-inset ring-stroke-soft-200"
                />
              </div>
              <div className="flex flex-col gap-1">
                <span className="text-[10.5px] uppercase tracking-wide text-text-soft-400">改请求体</span>
                <textarea
                  value={postData}
                  onChange={(e) => setPostData(e.target.value)}
                  rows={3}
                  className="w-full resize-y rounded-lg border-0 bg-bg-white-0 p-2 font-mono text-[10.5px] leading-relaxed text-text-strong-950 outline-none ring-1 ring-inset ring-stroke-soft-200"
                />
              </div>
            </>
          )}
        </div>
      )}
    </div>
  );
}

// ---------------------------------------------------------------- 主屏

export function PacketBreakpointsScreen({ profileId, onClose }: { profileId: string; onClose: () => void }) {
  const [rules, setRules] = useState<BreakpointRuleView[]>([]);
  const [holds, setHolds] = useState<BreakpointHold[]>([]);
  const [draft, setDraft] = useState<BreakpointRule | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const [now, setNow] = useState(Date.now());

  // 试匹配
  const [testUrl, setTestUrl] = useState("");
  const [testMethod, setTestMethod] = useState("GET");
  const [testType, setTestType] = useState("");
  const [testStatus, setTestStatus] = useState("");
  const [testResult, setTestResult] = useState<{ matched: { rule_id: string; rule_name: string } | null } | null>(
    null,
  );

  const load = useCallback(async () => {
    try {
      const r = await breakpointGet(profileId);
      setRules(r.rules ?? []);
      setHolds(r.holds ?? []);
      setErr("");
    } catch (e) {
      setErr(String(e));
    }
  }, [profileId]);

  useEffect(() => {
    void load();
    const t = window.setInterval(() => void load(), 2000);
    return () => window.clearInterval(t);
  }, [load]);

  // 计时器：待决请求「卡了多久」是这一屏最关键的信息，秒级刷新就够。
  useEffect(() => {
    const t = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(t);
  }, []);

  const save = async (rule: BreakpointRule) => {
    setBusy(true);
    try {
      const r = await breakpointUpsertRule(profileId, rule);
      setRules(r.rules ?? []);
      setDraft(null);
      toast.ok("规则已保存");
    } catch (e) {
      toast.err(`保存失败: ${String(e)}`);
    } finally {
      setBusy(false);
    }
  };

  const toggle = async (rule: BreakpointRuleView, enabled: boolean) => {
    setBusy(true);
    try {
      const r = await breakpointUpsertRule(profileId, { ...rule, enabled });
      setRules(r.rules ?? []);
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const remove = async (rule: BreakpointRuleView) => {
    setBusy(true);
    try {
      const r = await breakpointDeleteRule(profileId, rule.id);
      setRules(r.rules ?? []);
      toast.ok(`已删除「${rule.name || rule.id}」`);
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const resetHits = async (rule?: BreakpointRuleView) => {
    setBusy(true);
    try {
      const r = await breakpointResetHits(profileId, rule?.id);
      setRules(r.rules ?? []);
      toast.ok(rule ? "已清零该规则命中数" : "已清零全部命中数");
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const runTest = async () => {
    if (!testUrl.trim()) return;
    setBusy(true);
    try {
      const n = Number.parseInt(testStatus, 10);
      const r = await breakpointTest(
        profileId,
        testUrl.trim(),
        testMethod.trim() || "GET",
        testType,
        Number.isFinite(n) ? n : undefined,
      );
      setTestResult(r);
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const release = async (hold: BreakpointHold, edits: HoldEdits) => {
    setBusy(true);
    try {
      if (hold.stage === "response") {
        await breakpointContinueResponse(profileId, hold.key, edits.status, edits.headers);
      } else {
        // 请求侧：方法和请求头也能改（后端早支持，以前界面只给了 URL 和请求体）。
        await breakpointContinue(profileId, hold.key, {
          url: edits.url,
          method: edits.method,
          headers: edits.headers,
          post_data: edits.postData,
        });
      }
      await load();
    } catch (e) {
      toast.err(`放行失败: ${String(e)}`);
    } finally {
      setBusy(false);
    }
  };

  /// 响应侧整体伪造。和「按改动放行」是两条路，各走各的回调。
  const fulfill = async (hold: BreakpointHold, status: number, body: string, headers?: Record<string, string>) => {
    setBusy(true);
    try {
      await breakpointFulfill(profileId, hold.key, body, status, headers);
      await load();
    } catch (e) {
      toast.err(`伪造响应失败: ${String(e)}`);
    } finally {
      setBusy(false);
    }
  };

  const fail = async (hold: BreakpointHold) => {
    setBusy(true);
    try {
      await breakpointFail(profileId, hold.key);
      await load();
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const releaseAll = async () => {
    setBusy(true);
    try {
      const r = await breakpointContinueAll(profileId);
      toast.ok(`已放行 ${r.released} 个请求`);
      await load();
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const activeCount = useMemo(() => rules.filter((r) => r.active).length, [rules]);

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-2.5">
      <div className="flex shrink-0 flex-wrap items-center gap-2.5 rounded-xl bg-bg-white-0 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
        <PauseIcon className="size-4 text-text-sub-600" />
        <b className="text-label-sm text-text-strong-950">断点（拦停改包）</b>
        <span className="text-[10.5px] text-text-soft-400">
          {rules.length} 条规则 · {activeCount} 条生效
        </span>
        {holds.length > 0 && (
          <span className="rounded-[6px] bg-error-alpha-10 px-1.5 py-px text-[10.5px] text-error-base ring-1 ring-inset ring-error-alpha-24">
            {holds.length} 个请求正卡着
          </span>
        )}
        <span className="flex-1" />
        {holds.length > 0 && (
          <Button variant="neutral" mode="stroke" size="2xsmall" isLoading={busy} onClick={() => void releaseAll()}>
            全部放行
          </Button>
        )}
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
        {/* ---- 左：规则 ---- */}
        <section className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl bg-bg-white-0 shadow-xs ring-1 ring-inset ring-stroke-soft-200">
          <header className="flex shrink-0 items-center gap-2 border-b border-stroke-soft-200 px-3 py-2">
            <h3 className="m-0 text-label-sm text-text-strong-950">规则</h3>
            <span className="text-[10.5px] text-text-soft-400">按列表顺序取第一条命中的</span>
            <span className="flex-1" />
            <Button
              variant="neutral"
              mode="ghost"
              size="2xsmall"
              disabled={busy || rules.every((r) => r.hits === 0)}
              onClick={() => void resetHits()}
            >
              清零命中数
            </Button>
            <Button
              variant="primary"
              mode="filled"
              size="2xsmall"
              leftIcon={<AddIcon className="size-3.5" />}
              onClick={() => setDraft(blankRule())}
            >
              新建规则
            </Button>
          </header>

          <div className="min-h-0 flex-1 overflow-y-auto p-3">
            {draft && (
              <div className="mb-2">
                <RuleEditor
                  draft={draft}
                  onChange={setDraft}
                  busy={busy}
                  onSave={() => void save(draft)}
                  onCancel={() => setDraft(null)}
                />
              </div>
            )}

            {rules.length === 0 && !draft ? (
              <p className="m-0 rounded-lg bg-bg-weak-50 p-3 text-paragraph-xs leading-relaxed text-text-soft-400">
                还没有规则。断点与「网络拦截规则」是两条不同的路：规则是**自动**改写（无人值守、不阻塞），
                断点是**手动**对话（请求停住、页面等你决定）。需要人看一眼再放的走这里。
              </p>
            ) : (
              <div className="flex flex-col gap-1.5">
                {rules.map((r) => (
                  <div key={r.id} className="rounded-lg ring-1 ring-inset ring-stroke-soft-200">
                    <div className="flex flex-wrap items-center gap-2 px-2.5 py-2">
                      <Switch checked={r.enabled} onChange={(v) => void toggle(r, v)} />
                      <span className="min-w-0 truncate text-label-xs text-text-strong-950" title={r.id}>
                        {r.name || r.id}
                      </span>
                      <span
                        className={`shrink-0 rounded-[4px] px-1.5 py-px text-[10px] ring-1 ring-inset ${stageBadge(r.stage)}`}
                      >
                        {r.stage === "response" ? "响应后" : "请求前"}
                      </span>
                      {r.exhausted && (
                        <span className="shrink-0 rounded-[4px] bg-warning-alpha-10 px-1.5 py-px text-[10px] text-warning-base ring-1 ring-inset ring-warning-alpha-24">
                          已达上限
                        </span>
                      )}
                      <span className="shrink-0 text-[10.5px] tabular-nums text-text-soft-400">
                        命中 {r.hits}
                        {r.hits_limit > 0 ? `/${r.hits_limit}` : ""}
                      </span>
                      <span className="flex-1" />
                      <button
                        type="button"
                        onClick={() => void resetHits(r)}
                        className="cursor-pointer rounded-lg border-0 bg-transparent px-1.5 py-0.5 text-[10.5px] text-text-sub-600 transition-colors hover:bg-bg-weak-50"
                      >
                        重置
                      </button>
                      <button
                        type="button"
                        onClick={() => setDraft({ ...r })}
                        className="cursor-pointer rounded-lg border-0 bg-transparent px-1.5 py-0.5 text-[10.5px] text-text-sub-600 transition-colors hover:bg-bg-weak-50"
                      >
                        编辑
                      </button>
                      <button
                        type="button"
                        onClick={() => void remove(r)}
                        className="grid size-5 cursor-pointer place-items-center rounded-lg border-0 bg-transparent text-error-base transition-colors hover:bg-error-alpha-10"
                      >
                        <DeleteIcon className="size-3.5" />
                      </button>
                    </div>
                    <div className="flex flex-wrap items-center gap-1.5 border-t border-stroke-soft-200 px-2.5 py-1.5 text-[10.5px] text-text-soft-400">
                      <code className="mono">{r.url.trim() || "*（全部）"}</code>
                      {r.method && <span className="font-mono">{r.method}</span>}
                      {r.resource_types.length > 0 && <span>{r.resource_types.join(" / ")}</span>}
                      {r.stage === "response" && r.status && <span className="font-mono">status {r.status}</span>}
                    </div>
                  </div>
                ))}
              </div>
            )}

            {/* ---- 试匹配 ---- */}
            <div className="mt-4 rounded-lg bg-bg-weak-50 p-2.5">
              <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">试匹配</div>
              <p className="m-0 mt-0.5 text-[10.5px] leading-relaxed text-text-soft-400">
                干跑一次，不计数、不改任何状态。留空状态码就按「请求前」匹配。
              </p>
              <div className="mt-2 grid grid-cols-[minmax(0,1fr)_90px_110px_90px] gap-2">
                <Input
                  inputSize="small"
                  value={testUrl}
                  onChange={(e) => setTestUrl(e.target.value)}
                  placeholder="https://api.example.com/v1/login"
                  className="mono"
                />
                <Input
                  inputSize="small"
                  value={testMethod}
                  onChange={(e) => setTestMethod(e.target.value.toUpperCase())}
                  placeholder="POST"
                  className="mono"
                />
                <Select
                  size="small"
                  isSearchable={false}
                  value={testType}
                  onChange={setTestType}
                  options={[{ label: "类型不限", value: "" }, ...RESOURCE_TYPES.map((t) => ({ label: t, value: t }))]}
                />
                <Input
                  inputSize="small"
                  value={testStatus}
                  onChange={(e) => setTestStatus(e.target.value)}
                  placeholder="状态码"
                  className="mono"
                />
              </div>
              <div className="mt-2 flex items-center gap-2">
                <Button
                  variant="neutral"
                  mode="stroke"
                  size="2xsmall"
                  isLoading={busy}
                  disabled={!testUrl.trim()}
                  onClick={() => void runTest()}
                >
                  试一下
                </Button>
                {testResult && (
                  <span
                    className={`text-[10.5px] ${testResult.matched ? "text-warning-base" : "text-success-base"}`}
                  >
                    {testResult.matched
                      ? `会被「${testResult.matched.rule_name || testResult.matched.rule_id}」拦下`
                      : "不会被任何规则拦下"}
                  </span>
                )}
              </div>
            </div>
          </div>
        </section>

        {/* ---- 右：待决队列 ---- */}
        <section className="flex min-h-0 w-[380px] shrink-0 flex-col overflow-hidden rounded-xl bg-bg-white-0 shadow-xs ring-1 ring-inset ring-stroke-soft-200">
          <header className="flex shrink-0 items-center gap-2 border-b border-stroke-soft-200 px-3 py-2">
            <h3 className="m-0 text-label-sm text-text-strong-950">待决请求</h3>
            <span className="text-[10.5px] text-text-soft-400">页面正等着放行</span>
            <span className="flex-1" />
            <span className="rounded-[4px] bg-bg-weak-50 px-1.5 py-px text-[10.5px] tabular-nums text-text-sub-600">
              {holds.length}
            </span>
          </header>
          <div className="min-h-0 flex-1 overflow-y-auto p-3">
            {holds.length === 0 ? (
              <p className="m-0 rounded-lg bg-bg-weak-50 p-3 text-paragraph-xs leading-relaxed text-text-soft-400">
                {rules.some((r) => r.active)
                  ? "规则已生效，等命中的请求送上门。被拦下的请求会让页面一直转圈，看完记得放行。"
                  : "没有生效中的规则。新建一条，或把已有规则打开。"}
              </p>
            ) : (
              <div className="flex flex-col gap-2">
                {holds.map((h) => (
                  <HoldCard
                    key={h.key}
                    hold={h}
                    now={now}
                    busy={busy}
                    onRelease={release}
                    onFulfill={(h, code, body, headers) => void fulfill(h, code, body, headers)}
                    onFail={fail}
                  />
                ))}
              </div>
            )}
          </div>
        </section>
      </div>
    </div>
  );
}

/// "Name: Value" 每行一条 → map。空行忽略，没有冒号的行整条当名字（值空）。
function parseHeaderLines(text: string): Record<string, string> | undefined {
  const out: Record<string, string> = {};
  for (const raw of text.split("\n")) {
    const line = raw.trim();
    if (!line) continue;
    const i = line.indexOf(":");
    if (i < 0) out[line] = "";
    else out[line.slice(0, i).trim()] = line.slice(i + 1).trim();
  }
  return Object.keys(out).length > 0 ? out : undefined;
}
