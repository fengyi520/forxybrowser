import { useCallback, useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Alert, Button, DialogModal, Select, Switch, Textarea, PageHead, Panel, CardHead, Badge, Field, Topbar, type BadgeColor } from "../../shared/ui";
import { AddIcon, DeleteIcon, EditIcon, FilterIcon, InfoIcon, RefreshIcon } from "../../shared/icons";
import { profileList } from "../../entities/profile/model/api";
import type { ProfileMeta } from "../../entities/profile/model/types";
import { open } from "@tauri-apps/plugin-dialog";
import { saveTextAs, readTextFile } from "../../shared/lib/utils";
import { toast } from "../../shared/lib/toast";

// ---- data shapes (mirror Rust fetch_intercept::NetRule / cdp_min lists) ----

type NetRule = {
  id: string;
  url: string;
  method?: string | null;
  block?: string | null;
  request?: {
    url?: string;
    method?: string;
    headers?: Record<string, string>;
    post_data?: string;
  } | null;
  response?: {
    status?: number;
    headers?: Record<string, string>;
    content_type?: string;
    body?: string;
    mock?: unknown;
    mock_status?: number;
  } | null;
  /** Latency / failure injection: makes matched requests slow and/or flaky. */
  fault?: {
    delay_ms?: number;
    /** Share of matched requests to fail, 0-100. */
    error_rate?: number;
    /** CDP error reason for injected failures (default Failed). */
    error_reason?: string;
  } | null;
};

type RuleSet = { name: string; rules: NetRule[]; updated_at: string };

type Throttle = {
  latency_ms?: number | null;
  download_bps?: number | null;
  upload_bps?: number | null;
  offline?: boolean;
};

type InitScriptInfo = { index: number; chars: number; preview: string };

const BLOCK_REASONS = [
  "BlockedByClient",
  "Failed",
  "Aborted",
  "AccessDenied",
  "ConnectionFailed",
  "InternetDisconnected",
  "TimedOut",
];

// ---- rule tag helpers ----

type TagSpec = { label: string; color: BadgeColor };
function ruleTags(r: NetRule): TagSpec[] {
  const out: TagSpec[] = [];
  if (r.block) {
    out.push({ label: "Block", color: "error" });
  }
  if (r.response?.mock !== undefined && r.response?.mock !== null) {
    out.push({ label: "Mock", color: "primary" });
  }
  const req = r.request;
  if (req && (req.url || req.method || (req.headers && Object.keys(req.headers).length) || req.post_data)) {
    out.push({ label: "Req改写", color: "gray" });
  }
  const resp = r.response;
  if (resp && (resp.status || resp.content_type || (resp.headers && Object.keys(resp.headers).length))) {
    out.push({ label: "Resp改写", color: "gray" });
  }
  if (resp?.body) {
    out.push({ label: "替换body", color: "primary" });
  }
  const f = r.fault;
  if (f && (f.delay_ms || f.error_rate)) {
    const bits: string[] = [];
    if (f.delay_ms) bits.push(`+${f.delay_ms}ms`);
    if (f.error_rate) bits.push(`${f.error_rate}%失败`);
    out.push({
      label: `注入 ${bits.join(" ")}`,
      color: "warning",
    });
  }
  return out;
}

function headerJSON(h?: Record<string, string> | null): string {
  try {
    return h && Object.keys(h).length ? JSON.stringify(h, null, 2) : "";
  } catch {
    return "";
  }
}

// ---- rule editor draft ----

type Draft = {
  id: string;
  url: string;
  method: string;
  block: string;
  reqUrl: string;
  reqMethod: string;
  reqHeaders: string;
  reqPostData: string;
  respStatus: string;
  respContentType: string;
  respHeaders: string;
  respBody: string;
  respMock: string;
  respMockStatus: string;
  faultDelay: string;
  faultRate: string;
  faultReason: string;
};

function emptyDraft(): Draft {
  return {
    id: `r_${Date.now().toString(36)}${Math.random().toString(36).slice(2, 8)}`,
    url: "",
    method: "",
    block: "",
    reqUrl: "",
    reqMethod: "",
    reqHeaders: "",
    reqPostData: "",
    respStatus: "",
    respContentType: "",
    respHeaders: "",
    respBody: "",
    respMock: "",
    respMockStatus: "",
    faultDelay: "",
    faultRate: "",
    faultReason: "",
  };
}

function toDraft(r: NetRule): Draft {
  return {
    id: r.id,
    url: r.url,
    method: r.method ?? "",
    block: r.block ?? "",
    reqUrl: r.request?.url ?? "",
    reqMethod: r.request?.method ?? "",
    reqHeaders: headerJSON(r.request?.headers),
    reqPostData: r.request?.post_data ?? "",
    respStatus: r.response?.status != null ? String(r.response.status) : "",
    respContentType: r.response?.content_type ?? "",
    respHeaders: headerJSON(r.response?.headers),
    respBody: r.response?.body ?? "",
    respMock: r.response?.mock != null ? JSON.stringify(r.response.mock, null, 2) : "",
    respMockStatus: r.response?.mock_status != null ? String(r.response.mock_status) : "",
    faultDelay: r.fault?.delay_ms ? String(r.fault.delay_ms) : "",
    faultRate: r.fault?.error_rate ? String(r.fault.error_rate) : "",
    faultReason: r.fault?.error_reason ?? "",
  };
}

function parseHeadersJson(s: string): { ok: true; value: Record<string, string> } | { ok: false; msg: string } {
  const t = s.trim();
  if (!t) return { ok: true, value: {} };
  try {
    const v = JSON.parse(t);
    if (typeof v !== "object" || v === null || Array.isArray(v)) {
      return { ok: false, msg: "必须是 JSON 对象，例如 {\"X-Token\": \"abc\"}" };
    }
    for (const [k, val] of Object.entries(v)) {
      if (typeof val !== "string") return { ok: false, msg: `Header ${k} 的值必须是字符串` };
    }
    return { ok: true, value: v as Record<string, string> };
  } catch {
    return { ok: false, msg: "JSON 解析失败，请检查格式" };
  }
}

function toRule(d: Draft): { ok: true; rule: NetRule } | { ok: false; msg: string } {
  if (!d.url.trim()) return { ok: false, msg: "URL 匹配不能为空" };
  if (!d.id.trim()) return { ok: false, msg: "规则 id 缺失" };

  const hdr = parseHeadersJson(d.reqHeaders);
  if (!hdr.ok) return hdr;
  const respHdr = parseHeadersJson(d.respHeaders);
  if (!respHdr.ok) return respHdr;

  let respMock: unknown = undefined;
  if (d.respMock.trim()) {
    try {
      respMock = JSON.parse(d.respMock);
    } catch {
      return { ok: false, msg: "Mock JSON 解析失败，请检查格式" };
    }
  }

  const status = d.respStatus.trim() ? Number(d.respStatus) : undefined;
  if (status !== undefined && (Number.isNaN(status) || status < 100 || status > 599)) {
    return { ok: false, msg: "响应状态码必须是 100-599 之间的数字" };
  }
  const mockStatus = d.respMockStatus.trim() ? Number(d.respMockStatus) : undefined;
  if (mockStatus !== undefined && (Number.isNaN(mockStatus) || mockStatus < 100 || mockStatus > 599)) {
    return { ok: false, msg: "Mock 状态码必须是 100-599 之间的数字" };
  }

  const request =
    d.reqUrl || d.reqMethod || Object.keys(hdr.value).length || d.reqPostData
      ? {
          url: d.reqUrl || undefined,
          method: d.reqMethod || undefined,
          headers: Object.keys(hdr.value).length ? hdr.value : undefined,
          post_data: d.reqPostData || undefined,
        }
      : undefined;
  const response =
    status !== undefined ||
    d.respContentType ||
    Object.keys(respHdr.value).length ||
    d.respBody ||
    respMock !== undefined ||
    mockStatus !== undefined
      ? {
          status,
          content_type: d.respContentType || undefined,
          headers: Object.keys(respHdr.value).length ? respHdr.value : undefined,
          body: d.respBody || undefined,
          mock: respMock,
          mock_status: mockStatus,
        }
      : undefined;

  const delayMs = d.faultDelay.trim() ? Number(d.faultDelay) : undefined;
  if (delayMs !== undefined && (Number.isNaN(delayMs) || delayMs < 0 || delayMs > 600_000)) {
    return { ok: false, msg: "延迟注入必须是 0-600000 的毫秒数" };
  }
  const errorRate = d.faultRate.trim() ? Number(d.faultRate) : undefined;
  if (errorRate !== undefined && (Number.isNaN(errorRate) || errorRate < 0 || errorRate > 100)) {
    return { ok: false, msg: "失败率必须是 0-100 之间的百分比" };
  }
  const fault =
    delayMs || errorRate
      ? {
          delay_ms: delayMs ?? 0,
          error_rate: errorRate ?? 0,
          error_reason: d.faultReason.trim() || undefined,
        }
      : undefined;

  const rule: NetRule = {
    id: d.id.trim(),
    url: d.url.trim(),
    method: d.method.trim() || undefined,
    block: d.block || undefined,
    request,
    response,
    fault,
  };
  if (!rule.block && !rule.request && !rule.response && !rule.fault) {
    return { ok: false, msg: "规则至少需要一个动作：拦截(Block)、请求改写、响应改写或故障注入" };
  }
  return { ok: true, rule };
}

// ---- rule editor modal ----

function RuleEditor({
  initial,
  busy,
  onSave,
  onClose,
}: {
  initial: NetRule | null;
  busy: boolean;
  onSave: (rule: NetRule) => void;
  onClose: () => void;
}) {
  const [draft, setDraft] = useState<Draft>(() => (initial ? toDraft(initial) : emptyDraft()));
  const [err, setErr] = useState("");
  const set = <K extends keyof Draft>(k: K, v: Draft[K]) => setDraft((d) => ({ ...d, [k]: v }));

  const submit = () => {
    const r = toRule(draft);
    if (!r.ok) {
      setErr(r.msg);
      return;
    }
    setErr("");
    onSave(r.rule);
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title={initial ? "编辑网络规则" : "新建网络规则"}
      subtitle={initial ? `id: ${initial.id}` : "id 自动生成，保存后按 id 覆盖"}
      confirmLabel="保存规则"
      onConfirm={submit}
      isLoading={busy}
      isDisabled={busy}
      cancelLabel="取消"
      onCancel={onClose}
      maxWidthClassName="max-w-2xl"
    >
      <div className="flex max-h-[70vh] flex-col gap-3 overflow-y-auto py-3">
        {err && <Alert status="error" title={err} />}

        <Field label="URL 匹配（必填，* 为通配，无通配即子串匹配）" value={draft.url} onChange={(v) => set("url", v)} placeholder="https://api.example.com/*" mono />
        <Field label="请求方法过滤（可选，留空 = 全部，如 GET / POST）" value={draft.method} onChange={(v) => set("method", v)} placeholder="GET" />
        <Select
          label="拦截行为（可选，与改写互斥优先）"
          size="small"
          value={draft.block}
          onChange={(v) => set("block", v)}
          placeholder="不拦截"
          options={[{ label: "不拦截", value: "" }, ...BLOCK_REASONS.map((b) => ({ label: b, value: b }))]}
        />

        <div className="mb-1 mt-2 border-t border-stroke-soft-200 pt-3 text-label-xs text-text-sub-600">
          请求改写（协议级，对浏览器发出的请求生效）
        </div>
        <Field label="改写 URL（可选）" value={draft.reqUrl} onChange={(v) => set("reqUrl", v)} mono />
        <Field label="改写方法（可选）" value={draft.reqMethod} onChange={(v) => set("reqMethod", v)} mono />
        <div>
          <Textarea
            label="请求头覆盖/新增（可选，JSON 对象）"
            value={draft.reqHeaders}
            onChange={(e) => set("reqHeaders", e.target.value)}
            placeholder={'{"X-Api-Key": "sk-xxx"}'}
            className="mono"
            rows={3}
          />
        </div>
        <Field label="替换 POST body（可选，仅对带 body 的请求生效）" value={draft.reqPostData} onChange={(v) => set("reqPostData", v)} mono />

        <div className="mb-1 mt-2 border-t border-stroke-soft-200 pt-3 text-label-xs text-text-sub-600">
          响应改写（对真实响应改状态码/头；body 与 Mock 为合成响应、不发真实请求）
        </div>
        <div className="grid grid-cols-2 gap-3">
          <Field label="响应状态码（可选）" value={draft.respStatus} onChange={(v) => set("respStatus", v)} placeholder="200" />
          <Field label="Content-Type 覆盖（可选）" value={draft.respContentType} onChange={(v) => set("respContentType", v)} placeholder="application/json" />
        </div>
        <div>
          <Textarea
            label="响应头覆盖/新增（可选，JSON 对象）"
            value={draft.respHeaders}
            onChange={(e) => set("respHeaders", e.target.value)}
            placeholder={'{"Access-Control-Allow-Origin": "*"}'}
            className="mono"
            rows={3}
          />
        </div>
        <div>
          <Textarea
            label="替换响应体（可选，原始文本，命中后不再发起真实请求）"
            value={draft.respBody}
            onChange={(e) => set("respBody", e.target.value)}
            placeholder='{"ok": true}'
            className="mono"
            rows={4}
          />
        </div>
        <div>
          <Textarea
            label="Mock 响应（可选，JSON 对象，完全不打网络；与替换响应体二选一）"
            value={draft.respMock}
            onChange={(e) => set("respMock", e.target.value)}
            placeholder='{"code": 0, "data": []}'
            className="mono"
            rows={4}
          />
        </div>
        <Field label="Mock 状态码（可选，默认 200）" value={draft.respMockStatus} onChange={(v) => set("respMockStatus", v)} placeholder="200" />

        <div className="mb-1 mt-2 border-t border-stroke-soft-200 pt-3 text-label-xs text-text-sub-600">
          故障注入（让命中的请求变慢 / 按比例失败，用来验证降级、重试与超时处理）
        </div>
        <div className="grid grid-cols-2 gap-3">
          <Field
            label="附加延迟 ms（可选）"
            value={draft.faultDelay}
            onChange={(v) => set("faultDelay", v)}
            placeholder="3000"
          />
          <Field
            label="失败率 %（可选，0-100）"
            value={draft.faultRate}
            onChange={(v) => set("faultRate", v)}
            placeholder="30"
          />
        </div>
        <Select
          label="注入失败的错误类型（可选，默认 Failed）"
          size="small"
          value={draft.faultReason}
          onChange={(v) => set("faultReason", v)}
          placeholder="默认 (Failed)"
          options={[{ label: "默认 (Failed)", value: "" }, ...BLOCK_REASONS.map((b) => ({ label: b, value: b }))]}
        />
      </div>
    </DialogModal>
  );
}

// ---- page ----

export function NetworkHooksPage() {
  const [profiles, setProfiles] = useState<ProfileMeta[]>([]);
  const [profileId, setProfileId] = useState("");
  const [rules, setRules] = useState<NetRule[]>([]);
  const [scripts, setScripts] = useState<InitScriptInfo[]>([]);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [editing, setEditing] = useState<NetRule | null>(null);
  const [creating, setCreating] = useState(false);
  const [source, setSource] = useState("");
  const [injecting, setInjecting] = useState(false);
  const [saving, setSaving] = useState(false);
  // Reusable rule sets + network shaping (限速/弱网/离线)
  const [ruleSets, setRuleSets] = useState<RuleSet[]>([]);
  const [setName, setSetName] = useState("");
  const [setPick, setSetPick] = useState("");
  const [throttle, setThrottle] = useState<Throttle | null>(null);
  const [thLatency, setThLatency] = useState("");
  const [thDown, setThDown] = useState("");
  const [thUp, setThUp] = useState("");
  const [thOffline, setThOffline] = useState(false);
  const [thBusy, setThBusy] = useState(false);

  const refreshRuleSets = useCallback(async () => {
    try {
      const r = await invoke<{ sets: RuleSet[] }>("net_rule_sets");
      setRuleSets(r.sets ?? []);
    } catch (e) {
      setError(String(e));
    }
  }, []);

  const refreshThrottle = useCallback(async (pid: string) => {
    try {
      const r = await invoke<{ throttle: Throttle | null }>("net_throttle_get", { profileId: pid });
      const th = r.throttle ?? null;
      setThrottle(th);
      setThLatency(th?.latency_ms != null ? String(th.latency_ms) : "");
      // Stored in bytes/sec; the form speaks KB/s because that is how people
      // think about bandwidth caps.
      setThDown(th?.download_bps != null ? String(Math.round(th.download_bps / 1024)) : "");
      setThUp(th?.upload_bps != null ? String(Math.round(th.upload_bps / 1024)) : "");
      setThOffline(th?.offline ?? false);
    } catch (e) {
      setError(String(e));
    }
  }, []);

  const refresh = useCallback(async (pid: string) => {
    setError("");
    try {
      const [rv, sv] = await Promise.all([
        invoke<{ rules: NetRule[] }>("net_rules_list", { profileId: pid }),
        invoke<InitScriptInfo[]>("init_scripts_list", { profileId: pid }),
      ]);
      setRules(rv.rules ?? []);
      setScripts(sv ?? []);
      void refreshThrottle(pid);
    } catch (e) {
      setError(String(e));
    }
  }, []);

  useEffect(() => {
    let alive = true;
    void refreshRuleSets();
    profileList()
      .then((list) => {
        if (!alive) return;
        setProfiles(list);
        if (list.length) {
          setProfileId(list[0].id);
          void refresh(list[0].id);
        }
      })
      .catch((e) => {
        if (alive) setError(String(e));
      });
    return () => {
      alive = false;
    };
  }, [refresh, refreshRuleSets]);

  const saveRule = async (rule: NetRule) => {
    if (!profileId) return;
    setSaving(true);
    setError("");
    try {
      await invoke("net_rule_set", { profileId, rule });
      setEditing(null);
      setCreating(false);
      await refresh(profileId);
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  };

  const removeRule = async (id: string) => {
    if (!profileId) return;
    try {
      await invoke("net_rule_remove", { profileId, ruleId: id });
      await refresh(profileId);
    } catch (e) {
      setError(String(e));
    }
  };

  const clearRules = async () => {
    if (!profileId) return;
    setBusy(true);
    setError("");
    try {
      await invoke("net_rules_clear", { profileId });
      await refresh(profileId);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const inject = async () => {
    if (!profileId || !source.trim()) return;
    setInjecting(true);
    setError("");
    try {
      await invoke("init_script_inject", { profileId, source });
      setSource("");
      await refresh(profileId);
    } catch (e) {
      setError(String(e));
    } finally {
      setInjecting(false);
    }
  };

  const removeScript = async (index: number) => {
    if (!profileId) return;
    try {
      await invoke("init_script_remove", { profileId, index });
      await refresh(profileId);
    } catch (e) {
      setError(String(e));
    }
  };

  // ---- rule sets ----

  const saveCurrentAsSet = async () => {
    if (!setName.trim() || rules.length === 0) return;
    setSaving(true);
    setError("");
    try {
      await invoke("net_rule_set_save", { name: setName.trim(), rules });
      setSetName("");
      await refreshRuleSets();
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  };

  const applySet = async () => {
    if (!profileId || !setPick) return;
    setBusy(true);
    setError("");
    try {
      await invoke("net_rule_set_apply", { profileId, name: setPick });
      await refresh(profileId);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const deleteSet = async () => {
    if (!setPick) return;
    setError("");
    try {
      await invoke("net_rule_set_delete", { name: setPick });
      setSetPick("");
      await refreshRuleSets();
    } catch (e) {
      setError(String(e));
    }
  };

  // ---- rule-set import / export (share one setup as a .json file) ----
  const [ioBusy, setIoBusy] = useState(false);

  const exportSet = async () => {
    if (!setPick) return;
    const set = ruleSets.find((s) => s.name === setPick);
    if (!set) return;
    setIoBusy(true);
    setError("");
    try {
      const stamp = new Date().toISOString().replace(/[-:T]/g, "").replace(/\.\d{3}/, "").replace("Z", "");
      const payload = {
        type: "forxybrowser/net-rules",
        version: 1,
        name: set.name,
        exported_at: new Date().toISOString(),
        count: set.rules.length,
        rules: set.rules,
      };
      const safe = set.name.replace(/[^\w\u4e00-\u9fa5-]+/g, "-").replace(/^-+|-+$/g, "") || "rules";
      const saved = await saveTextAs(
        `net-rules-${safe}-${stamp}.json`,
        JSON.stringify(payload, null, 2),
        [{ name: "JSON", extensions: ["json"] }],
      );
      if (saved) toast.ok(`已导出规则集「${set.name}」（${set.rules.length} 条）`);
    } catch (e) {
      setError(String(e));
    } finally {
      setIoBusy(false);
    }
  };

  const importSet = async () => {
    setIoBusy(true);
    setError("");
    try {
      const picked = await open({
        multiple: false,
        directory: false,
        filters: [{ name: "JSON", extensions: ["json"] }],
      });
      if (typeof picked !== "string") return;
      const raw = await readTextFile(picked);
      const data = JSON.parse(raw) as {
        type?: string;
        version?: number;
        name?: string;
        rules?: NetRule[];
      };
      if (data.type !== "forxybrowser/net-rules" || !Array.isArray(data.rules) || data.rules.length === 0) {
        setError("不是有效的规则集文件（缺少 type: forxybrowser/net-rules 或 rules 为空）");
        return;
      }
      for (const r of data.rules) {
        if (!r || typeof r.id !== "string" || !r.id.trim() || typeof r.url !== "string" || !r.url.trim()) {
          setError("规则集文件里有无效规则（id/url 缺失）");
          return;
        }
        if (!r.block && !r.request && !r.response && !r.fault) {
          setError(`规则「${r.url}」没有任何动作（block/request/response/fault）`);
          return;
        }
      }
      const name = (data.name ?? "imported").trim() || "imported";
      await invoke("net_rule_set_save", { name, rules: data.rules });
      await refreshRuleSets();
      setSetPick(name);
      toast.ok(`已导入规则集「${name}」（${data.rules.length} 条规则）`);
    } catch (e) {
      setError(String(e));
    } finally {
      setIoBusy(false);
    }
  };

  // ---- network shaping ----

  const applyThrottle = async () => {
    if (!profileId) return;
    setThBusy(true);
    setError("");
    const kbps = (s: string) => (s.trim() ? Math.round(Number(s) * 1024) : undefined);
    try {
      await invoke("net_throttle_set", {
        profileId,
        throttle: {
          latency_ms: thLatency.trim() ? Number(thLatency) : undefined,
          download_bps: kbps(thDown),
          upload_bps: kbps(thUp),
          offline: thOffline,
        },
      });
      await refreshThrottle(profileId);
    } catch (e) {
      setError(String(e));
    } finally {
      setThBusy(false);
    }
  };

  const clearThrottle = async () => {
    if (!profileId) return;
    setThBusy(true);
    setError("");
    try {
      await invoke("net_throttle_set", { profileId, throttle: null });
      await refreshThrottle(profileId);
    } catch (e) {
      setError(String(e));
    } finally {
      setThBusy(false);
    }
  };

  const profileOptions = useMemo(
    () => profiles.map((p) => ({ label: p.name, value: p.id })),
    [profiles],
  );
  const selectedName = useMemo(
    () => profiles.find((p) => p.id === profileId)?.name ?? "",
    [profiles, profileId],
  );

  return (
    <div>
      <Topbar crumbs={["Workspace", "Network hooks"]} />

      <PageHead
        title="网络拦截 / 引擎级注入"
        description="给指定环境配置协议级请求/响应改写（方案B）、故障注入（延迟 / 失败率 / 弱网）与引擎级初始化脚本（方案A）。规则与规则集写入 net-rules.json，环境启动时自动重放；初始化脚本需要环境处于运行状态。"
        actions={
          <>
            <div className="min-w-56">
              <Select
                label="选择环境"
                size="small"
                isSearchable
                searchPlaceholder="搜索环境名称…"
                value={profileId}
                onChange={(v) => {
                  setProfileId(v);
                  void refresh(v);
                }}
                placeholder="选择一个环境"
                options={profileOptions}
              />
            </div>
            <Button
              variant="neutral"
              mode="ghost"
              size="small"
              leftIcon={<RefreshIcon className="size-4" />}
              onClick={() => profileId && void refresh(profileId)}
            >
              刷新
            </Button>
          </>
        }
      />

      {error && (
        <div className="mb-4 max-w-xl">
          <Alert status="error" title={error} />
        </div>
      )}

      {!profileId ? (
        <div className="rounded-xl bg-bg-white-0 p-8 text-center text-paragraph-sm text-text-soft-400 ring-1 ring-inset ring-stroke-soft-200">
          请先在上方选择一个环境（Profile）。
        </div>
      ) : (
        <div className="grid items-start gap-4 [grid-template-columns:1.5fr_1fr]">
          {/* ---- 网络拦截规则（方案B） ---- */}
          <Panel>
            <CardHead
              icon={<FilterIcon className="size-4 text-primary-base" />}
              title="网络拦截规则（协议级）"
              count={rules.length}
              actions={
                <>
                  {rules.length > 0 && (
                    <Button variant="error" mode="ghost" size="2xsmall" leftIcon={<DeleteIcon className="size-3.5" />} onClick={clearRules} isLoading={busy}>
                      清空
                    </Button>
                  )}
                  <Button variant="primary" mode="filled" size="2xsmall" leftIcon={<AddIcon className="size-3.5" />} onClick={() => { setEditing(null); setCreating(true); }}>
                    新建规则
                  </Button>
                </>
              }
            />

            <p className="m-0 mb-3 flex items-start gap-1.5 px-4 text-paragraph-xs text-text-soft-400">
              <InfoIcon className="mt-0.5 size-3.5 shrink-0 text-icon-soft-400" />
              规则按顺序匹配，命中即生效，并已持久化（重启启动器后仍保留）。浏览器窗口会话中的导航、图片、脚本、XHR/fetch 都会被拦截。
              每条规则可叠加「故障注入」：加延迟、按比例失败，用来测降级与重试。
            </p>

            {rules.length === 0 ? (
              <div className="mx-4 mb-4 rounded-lg bg-bg-weak-50 p-6 text-center text-paragraph-xs text-text-soft-400">
                还没有规则。点「新建规则」添加：可中断请求（Block）、改写请求（URL/方法/头/body）、
                改写真实响应（状态码/头）或返回合成/Mock 响应。
              </div>
            ) : (
              <div className="flex flex-col divide-y divide-stroke-soft-200">
                {rules.map((r) => (
                  <div key={r.id} className="group flex items-center gap-3 px-4 py-2.5">
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <code className="mono text-label-xs text-text-strong-950" title={r.url}>{r.url}</code>
                        {r.method && (
                          <span className="rounded-[4px] bg-bg-weak-50 px-1.5 py-px font-mono text-[10.5px] text-text-sub-600">{r.method}</span>
                        )}
                        {ruleTags(r).map((tag) => (
                          <Badge key={tag.label} color={tag.color} size="small">
                            {tag.label}
                          </Badge>
                        ))}
                      </div>
                      <div className="mt-0.5 truncate text-[11px] text-text-soft-400 mono" title={r.id}>{r.id}</div>
                    </div>
                    <div className="flex shrink-0 items-center gap-1 opacity-0 transition-opacity group-hover:opacity-100">
                      <Button variant="neutral" mode="ghost" size="2xsmall" leftIcon={<EditIcon className="size-3.5" />} onClick={() => { setCreating(false); setEditing(r); }}>
                        编辑
                      </Button>
                      <Button variant="error" mode="ghost" size="2xsmall" leftIcon={<DeleteIcon className="size-3.5" />} onClick={() => void removeRule(r.id)}>
                        删除
                      </Button>
                    </div>
                  </div>
                ))}
              </div>
            )}
          </Panel>

          {/* ---- 引擎级注入脚本（方案A） ---- */}
          <div className="flex flex-col gap-4">
          <Panel>
            <CardHead
              icon={<FilterIcon className="size-4 text-primary-base" />}
              title="引擎级注入脚本"
              count={scripts.length}
            />

            <p className="m-0 mb-3 flex items-start gap-1.5 px-4 text-paragraph-xs text-text-soft-400">
              <InfoIcon className="mt-0.5 size-3.5 shrink-0 text-icon-soft-400" />
              注入的脚本会在当前页面立即执行，并在此环境之后每个新文档创建时自动运行（引擎级，页面 JS 无法删除）。
              需要环境正在运行。
            </p>

            {scripts.length > 0 && (
              <div className="mb-3 flex flex-col gap-2 px-4">
                {scripts.map((s) => (
                  <div key={s.index} className="group rounded-lg bg-bg-weak-50 p-2.5">
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-[10.5px] tabular-nums text-text-soft-400">#{s.index} · {s.chars} 字符</span>
                      <button
                        className="cursor-pointer border-0 bg-transparent p-0 text-text-soft-400 transition-colors hover:text-error-base"
                        title="删除脚本"
                        onClick={() => void removeScript(s.index)}
                      >
                        <DeleteIcon className="size-3.5" />
                      </button>
                    </div>
                    <pre className="m-0 mt-1 whitespace-pre-wrap break-all font-mono text-[10.5px] leading-relaxed text-text-sub-600">{s.preview}</pre>
                  </div>
                ))}
              </div>
            )}

            <div className="flex flex-col gap-2 px-4 pb-4">
              <Textarea
                label="注入脚本（JS 源码）"
                value={source}
                onChange={(e) => setSource(e.target.value)}
                placeholder={'window.__fxNet = { addRule(){}, removeRule(){}, hits: 0 };'}
                className="mono"
                rows={6}
              />
              <div className="flex justify-end">
                <Button
                  variant="primary"
                  mode="filled"
                  size="small"
                  leftIcon={<AddIcon className="size-3.5" />}
                  isLoading={injecting}
                  disabled={injecting || !source.trim()}
                  onClick={() => void inject()}
                >
                  注入到 {selectedName || "该环境"}
                </Button>
              </div>
            </div>
          </Panel>

          {/* ---- 弱网注入（限速 / 离线） ---- */}
          <Panel>
            <CardHead
              icon={<FilterIcon className="size-4 text-warning-base" />}
              title="弱网注入（限速 / 离线）"
              actions={throttle ? <Badge color="warning" size="small">生效中</Badge> : undefined}
            />
            <p className="m-0 mb-3 flex items-start gap-1.5 px-4 text-paragraph-xs text-text-soft-400">
              <InfoIcon className="mt-0.5 size-3.5 shrink-0 text-icon-soft-400" />
              让该环境的每个窗口都走慢速网络（CDP 级），用来验证加载态、重试与超时处理。
            </p>
            <div className="flex flex-col gap-3 px-4 pb-4">
              <div className="grid grid-cols-2 gap-3">
                <Field label="延迟 ms" value={thLatency} onChange={setThLatency} placeholder="800" />
                <Field label="下载 KB/s" value={thDown} onChange={setThDown} placeholder="50" />
                <Field label="上传 KB/s" value={thUp} onChange={setThUp} placeholder="20" />
              </div>
              <Switch label="离线（完全断网）" checked={thOffline} onChange={setThOffline} />
              <div className="flex items-center gap-2">
                <Button variant="primary" mode="filled" size="small" isLoading={thBusy} onClick={() => void applyThrottle()}>
                  应用
                </Button>
                <Button
                  variant="neutral"
                  mode="stroke"
                  size="small"
                  isLoading={thBusy}
                  disabled={!throttle}
                  onClick={() => void clearThrottle()}
                >
                  清除
                </Button>
                <span className="text-[10.5px] text-text-soft-400">留空 = 不限制该方向</span>
              </div>
            </div>
          </Panel>

          {/* ---- 规则集（可复用） ---- */}
          <Panel>
            <CardHead
              icon={<FilterIcon className="size-4 text-text-soft-400" />}
              title="规则集（可复用）"
              count={ruleSets.length}
            />
            <p className="m-0 mb-3 flex items-start gap-1.5 px-4 text-paragraph-xs text-text-soft-400">
              <InfoIcon className="mt-0.5 size-3.5 shrink-0 text-icon-soft-400" />
              把当前规则存成命名规则集，之后一键套用到任意环境（含故障注入规则）。套用会替换该环境现有规则；
              规则与规则集都写入 net-rules.json，重启仍在。
            </p>
            <div className="flex flex-col gap-3 px-4 pb-4">
              <div className="flex items-end gap-2">
                <div className="min-w-0 flex-1">
                  <Field
                    label="保存当前规则为"
                    value={setName}
                    onChange={setSetName}
                    placeholder="例如：第三方接口全失败"
                  />
                </div>
                <Button
                  variant="neutral"
                  mode="stroke"
                  size="small"
                  isLoading={saving}
                  disabled={!setName.trim() || rules.length === 0}
                  onClick={() => void saveCurrentAsSet()}
                >
                  保存
                </Button>
              </div>
              <div className="flex items-end gap-2">
                <div className="min-w-0 flex-1">
                  <Select
                    label="套用规则集"
                    size="small"
                    isSearchable={false}
                    placeholder="选择一个规则集"
                    value={setPick}
                    onChange={setSetPick}
                    options={ruleSets.map((s) => ({ label: `${s.name}（${s.rules.length} 条）`, value: s.name }))}
                  />
                </div>
                <Button
                  variant="primary"
                  mode="filled"
                  size="small"
                  isLoading={busy}
                  disabled={!setPick}
                  onClick={() => void applySet()}
                >
                  套用
                </Button>
                <Button variant="error" mode="ghost" size="small" disabled={!setPick} onClick={() => void deleteSet()}>
                  删除
                </Button>
              </div>
              <div className="flex items-end gap-2">
                <Button
                  variant="neutral" mode="stroke" size="small" isLoading={ioBusy}
                  disabled={!setPick}
                  onClick={() => void exportSet()}
                >
                  导出选中
                </Button>
                <Button
                  variant="neutral" mode="stroke" size="small" isLoading={ioBusy}
                  onClick={() => void importSet()}
                >
                  从文件导入
                </Button>
                <span className="text-[10.5px] text-text-soft-400">导出为 JSON 文件，可直接分享给他人导入</span>
              </div>
            </div>
          </Panel>
          </div>
        </div>
      )}

      {(creating || editing) && (
        <RuleEditor initial={editing} busy={saving} onSave={(rule) => void saveRule(rule)} onClose={() => { setEditing(null); setCreating(false); }} />
      )}
    </div>
  );
}
