import { useCallback, useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Alert, Button, DialogModal, Select, Switch, Textarea } from "@proxyshard/shardx-ui-kit";
import { Topbar } from "../../shared/ui/Topbar";
import { Field } from "../../shared/ui/Field";
import { AddIcon, CheckCircleIcon, DeleteIcon, EditIcon, InfoIcon, RefreshIcon } from "../../shared/icons";
import { profileList } from "../../entities/profile/model/api";
import type { ProfileMeta } from "../../entities/profile/model/types";
import { toast } from "../../shared/lib/toast";
import { clip } from "../../shared/lib/clipboard";

// ---- data shapes (mirror Rust test_case.rs / packet_diff.rs) ----

type Assertion = {
  kind: string;
  url?: string | null;
  method?: string | null;
  value?: unknown;
  label?: string | null;
};

type AssertionResult = { label: string; kind: string; passed: boolean; detail: string };

type RunResult = {
  at: string;
  passed: boolean;
  total: number;
  failed: number;
  duration_ms: number;
  observed: number;
  note: string;
  results: AssertionResult[];
};

type TestCase = {
  id: string;
  name: string;
  description: string;
  rule_set: string | null;
  throttle: Record<string, unknown> | null;
  window_ms: number;
  script_id: string | null;
  clear_before: boolean;
  assertions: Assertion[];
  created_at: string;
  updated_at: string;
  last_run: RunResult | null;
};

type KindSpec = { kind: string; label: string; needs_value: string | null; hint: string };

type Baseline = { name: string; created_at: string; endpoints: number; sample_count: number };

type MatrixResult = {
  case_name: string;
  total: number;
  passed: number;
  failed: number;
  all_passed: boolean;
  results: {
    profile_id: string;
    ok: boolean;
    duration_ms: number;
    error: string | null;
    run: RunResult | null;
  }[];
};

type DiffResult = {
  ok: boolean;
  baseline_created_at: string;
  summary: { baseline_endpoints: number; current_endpoints: number; added: number; removed: number; changed: number };
  added: { key: string; url: string; status: number | null }[];
  removed: { key: string; url: string; status: number | null }[];
  changed: {
    key: string;
    url: string;
    status?: { from: number | null; to: number | null };
    request_keys_added?: string[];
    request_keys_removed?: string[];
    response_keys_added?: string[];
    response_keys_removed?: string[];
    duration_ms?: { from: number; to: number };
  }[];
};

/// Fallback kind list if the backend call fails; keeps the picker usable.
const FALLBACK_KINDS: KindSpec[] = [
  { kind: "status_is", label: "状态码等于", needs_value: "number", hint: "匹配请求的每个响应都等于该状态码" },
  { kind: "no_server_errors", label: "无 5xx", needs_value: null, hint: "匹配范围内没有 500-599" },
  { kind: "no_request_failures", label: "无请求失败", needs_value: null, hint: "匹配范围内没有中断的请求" },
  { kind: "url_present", label: "接口出现", needs_value: null, hint: "至少抓到一个匹配请求" },
  { kind: "url_absent", label: "接口不出现", needs_value: null, hint: "一个匹配请求都没有" },
  { kind: "body_contains", label: "响应包含文本", needs_value: "text", hint: "需要开启响应体抓取" },
  { kind: "max_duration_ms", label: "最慢不超过 (ms)", needs_value: "number", hint: "匹配范围内最大耗时不超过该值" },
  { kind: "min_requests", label: "请求数不少于", needs_value: "number", hint: "匹配请求条数下限" },
  { kind: "max_requests", label: "请求数不多于", needs_value: "number", hint: "匹配请求条数上限" },
];

type AssertionDraft = { kind: string; url: string; method: string; value: string; label: string };

type CaseDraft = {
  id?: string;
  name: string;
  description: string;
  ruleSet: string;
  windowSec: string;
  clearBefore: boolean;
  assertions: AssertionDraft[];
};

function emptyDraft(): CaseDraft {
  return {
    name: "",
    description: "",
    ruleSet: "",
    windowSec: "10",
    clearBefore: true,
    assertions: [{ kind: "no_server_errors", url: "", method: "", value: "", label: "" }],
  };
}

function toDraft(c: TestCase): CaseDraft {
  return {
    id: c.id,
    name: c.name,
    description: c.description ?? "",
    ruleSet: c.rule_set ?? "",
    windowSec: String(Math.round((c.window_ms ?? 10000) / 1000)),
    clearBefore: c.clear_before ?? true,
    assertions: c.assertions.map((a) => ({
      kind: a.kind,
      url: a.url ?? "",
      method: a.method ?? "",
      value: a.value == null ? "" : String(a.value),
      label: a.label ?? "",
    })),
  };
}

function draftToInput(d: CaseDraft, kinds: KindSpec[]) {
  const assertions = d.assertions
    .filter((a) => a.kind)
    .map((a) => {
      const spec = kinds.find((k) => k.kind === a.kind);
      let value: unknown = undefined;
      const raw = a.value.trim();
      if (spec?.needs_value === "number" && raw) value = Number(raw);
      else if (spec?.needs_value === "text" && raw) value = raw;
      return {
        kind: a.kind,
        url: a.url.trim() || null,
        method: a.method.trim() || null,
        value,
        label: a.label.trim() || null,
      };
    });
  const winSec = Number(d.windowSec) || 10;
  return {
    id: d.id ?? null,
    name: d.name.trim(),
    description: d.description.trim(),
    rule_set: d.ruleSet.trim() || null,
    window_ms: Math.max(1, Math.min(600, Math.round(winSec))) * 1000,
    clear_before: d.clearBefore,
    assertions,
  };
}

function fmtAt(ts: string): string {
  if (!ts) return "";
  const d = new Date(ts);
  if (Number.isNaN(d.getTime())) return ts;
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

// ---- case editor ----

function CaseEditor({
  initial,
  kinds,
  ruleSets,
  busy,
  onSave,
  onClose,
}: {
  initial: TestCase | null;
  kinds: KindSpec[];
  ruleSets: string[];
  busy: boolean;
  onSave: (input: unknown) => void;
  onClose: () => void;
}) {
  const [draft, setDraft] = useState<CaseDraft>(() => (initial ? toDraft(initial) : emptyDraft()));
  const [err, setErr] = useState("");
  const set = <K extends keyof CaseDraft>(k: K, v: CaseDraft[K]) => setDraft((d) => ({ ...d, [k]: v }));
  const setAssertion = (i: number, patch: Partial<AssertionDraft>) =>
    setDraft((d) => ({
      ...d,
      assertions: d.assertions.map((a, idx) => (idx === i ? { ...a, ...patch } : a)),
    }));

  const submit = () => {
    if (!draft.name.trim()) return setErr("用例需要一个名字");
    if (draft.assertions.length === 0) return setErr("至少需要一条断言");
    setErr("");
    onSave(draftToInput(draft, kinds));
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title={initial ? "编辑用例" : "新建用例"}
      subtitle="用例 = 规则集（可选）+ 观测窗口 + 一组断言"
      confirmLabel="保存用例"
      onConfirm={submit}
      isLoading={busy}
      isDisabled={busy}
      cancelLabel="取消"
      onCancel={onClose}
      maxWidthClassName="max-w-2xl"
    >
      <div className="flex max-h-[70vh] flex-col gap-3 overflow-y-auto py-3">
        {err && <Alert status="error" title={err} />}

        <Field label="用例名称（必填）" value={draft.name} onChange={(v) => set("name", v)} placeholder="登录链路在弱网下的降级" />
        <Textarea
          label="说明（可选）"
          value={draft.description}
          onChange={(e) => set("description", e.target.value)}
          rows={2}
          placeholder="这个用例验证什么"
        />

        <div className="grid grid-cols-2 gap-3">
          <Select
            label="套用规则集（可选）"
            size="small"
            isSearchable={false}
            value={draft.ruleSet}
            onChange={(v) => set("ruleSet", v)}
            placeholder="不套用"
            options={[{ label: "不套用", value: "" }, ...ruleSets.map((n) => ({ label: n, value: n }))]}
          />
          <Field
            label="观测窗口（秒，1-600）"
            value={draft.windowSec}
            onChange={(v) => set("windowSec", v)}
            placeholder="10"
          />
        </div>
        <Switch
          label="运行前清空抓包缓冲（让断言只看本次流量）"
          checked={draft.clearBefore}
          onChange={(v) => set("clearBefore", v)}
        />

        <div className="mb-1 mt-2 border-t border-stroke-soft-200 pt-3 text-label-xs text-text-sub-600">断言</div>
        <div className="flex flex-col gap-3">
          {draft.assertions.map((a, i) => {
            const spec = kinds.find((k) => k.kind === a.kind);
            return (
              <div key={i} className="rounded-lg bg-bg-weak-50 p-2.5">
                <div className="flex items-center gap-2">
                  <div className="min-w-0 flex-1">
                    <Select
                      size="small"
                      isSearchable={false}
                      value={a.kind}
                      onChange={(v) => setAssertion(i, { kind: v })}
                      options={kinds.map((k) => ({ label: k.label, value: k.kind }))}
                    />
                  </div>
                  <button
                    className="cursor-pointer border-0 bg-transparent p-0 text-text-soft-400 transition-colors hover:text-error-base"
                    title="删除断言"
                    onClick={() => setDraft((d) => ({ ...d, assertions: d.assertions.filter((_, idx) => idx !== i) }))}
                  >
                    <DeleteIcon className="size-3.5" />
                  </button>
                </div>
                <div className="mt-2 grid grid-cols-[1fr_88px_120px] gap-2">
                  <Field
                    label="URL 匹配（空 = 全部，支持 * 通配）"
                    value={a.url}
                    onChange={(v) => setAssertion(i, { url: v })}
                    placeholder="*/api/login*"
                    mono
                  />
                  <Field label="方法" value={a.method} onChange={(v) => setAssertion(i, { method: v })} placeholder="POST" />
                  {spec?.needs_value ? (
                    <Field
                      label={spec.needs_value === "number" ? "值（数字）" : "值（文本）"}
                      value={a.value}
                      onChange={(v) => setAssertion(i, { value: v })}
                      placeholder={spec.needs_value === "number" ? "200" : "success"}
                    />
                  ) : (
                    <div>
                      <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">值</div>
                      <div className="mt-0.5 text-label-xs text-text-soft-400">该断言不需要</div>
                    </div>
                  )}
                </div>
                {spec && <p className="m-0 mt-1.5 text-[10.5px] text-text-soft-400">{spec.hint}</p>}
              </div>
            );
          })}
        </div>
        <div>
          <Button
            variant="neutral"
            mode="stroke"
            size="small"
            leftIcon={<AddIcon className="size-3.5" />}
            onClick={() => setDraft((d) => ({ ...d, assertions: [...d.assertions, { kind: "url_present", url: "", method: "", value: "", label: "" }] }))}
          >
            添加断言
          </Button>
        </div>
      </div>
    </DialogModal>
  );
}

// ---- page ----

export function TestCasesPage() {
  const [profiles, setProfiles] = useState<ProfileMeta[]>([]);
  const [profileId, setProfileId] = useState("");
  const [cases, setCases] = useState<TestCase[]>([]);
  const [kinds, setKinds] = useState<KindSpec[]>(FALLBACK_KINDS);
  const [ruleSets, setRuleSets] = useState<string[]>([]);
  const [error, setError] = useState("");
  const [selectedId, setSelectedId] = useState("");
  const [editing, setEditing] = useState<TestCase | null>(null);
  const [creating, setCreating] = useState(false);
  const [saving, setSaving] = useState(false);
  const [running, setRunning] = useState(false);

  // baselines
  const [baselines, setBaselines] = useState<Baseline[]>([]);
  const [baselineName, setBaselineName] = useState("");
  const [baselineBusy, setBaselineBusy] = useState(false);
  const [diff, setDiff] = useState<(DiffResult & { name: string }) | null>(null);

  // environment matrix: one case across several profiles
  const [matrixFor, setMatrixFor] = useState<TestCase | null>(null);
  const [matrixPick, setMatrixPick] = useState<string[]>([]);
  const [matrixRunning, setMatrixRunning] = useState(false);
  const [matrixResult, setMatrixResult] = useState<MatrixResult | null>(null);

  const loadCases = useCallback(async () => {
    try {
      const r = await invoke<{ cases: TestCase[] }>("test_cases_list");
      setCases(r.cases ?? []);
    } catch (e) {
      setError(String(e));
    }
  }, []);

  const loadKinds = useCallback(async () => {
    try {
      const r = await invoke<{ kinds: KindSpec[] }>("test_case_kinds");
      if (r.kinds?.length) setKinds(r.kinds);
    } catch {
      // keep the fallback list
    }
  }, []);

  const loadRuleSets = useCallback(async () => {
    try {
      const r = await invoke<{ sets: { name: string }[] }>("net_rule_sets");
      setRuleSets((r.sets ?? []).map((s) => s.name));
    } catch {
      setRuleSets([]);
    }
  }, []);

  const loadBaselines = useCallback(async (pid: string) => {
    if (!pid) return;
    try {
      const r = await invoke<{ baselines: Baseline[] }>("har_baselines_list", { profileId: pid });
      setBaselines(r.baselines ?? []);
    } catch (e) {
      setError(String(e));
    }
  }, []);

  useEffect(() => {
    void loadCases();
    void loadKinds();
    void loadRuleSets();
    profileList()
      .then((list) => {
        setProfiles(list);
        if (list.length) {
          setProfileId(list[0].id);
          void loadBaselines(list[0].id);
        }
      })
      .catch((e) => setError(String(e)));
  }, [loadCases, loadKinds, loadRuleSets, loadBaselines]);

  const saveCase = async (input: unknown) => {
    setSaving(true);
    setError("");
    try {
      await invoke("test_case_save", { input });
      setEditing(null);
      setCreating(false);
      await loadCases();
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  };

  const deleteCase = async (id: string) => {
    setError("");
    try {
      await invoke("test_case_delete", { id });
      if (selectedId === id) setSelectedId("");
      await loadCases();
    } catch (e) {
      setError(String(e));
    }
  };

  const runCase = async (id: string) => {
    if (!profileId) return;
    setRunning(true);
    setError("");
    try {
      await invoke("test_case_run", { profileId, caseId: id });
      setSelectedId(id);
      await loadCases();
    } catch (e) {
      setError(String(e));
    } finally {
      setRunning(false);
    }
  };

  const createBaseline = async () => {
    if (!profileId || !baselineName.trim()) return;
    setBaselineBusy(true);
    setError("");
    try {
      await invoke("har_baseline_create", { profileId, name: baselineName.trim() });
      setBaselineName("");
      await loadBaselines(profileId);
    } catch (e) {
      setError(String(e));
    } finally {
      setBaselineBusy(false);
    }
  };

  const runDiff = async (name: string) => {
    if (!profileId) return;
    setBaselineBusy(true);
    setError("");
    try {
      const r = await invoke<DiffResult>("har_baseline_diff", { profileId, name });
      setDiff({ ...r, name });
    } catch (e) {
      setError(String(e));
      setDiff(null);
    } finally {
      setBaselineBusy(false);
    }
  };

  const deleteBaseline = async (name: string) => {
    if (!profileId) return;
    try {
      await invoke("har_baseline_delete", { profileId, name });
      if (diff?.name === name) setDiff(null);
      await loadBaselines(profileId);
    } catch (e) {
      setError(String(e));
    }
  };

  const runMatrix = async () => {
    if (!matrixFor || matrixPick.length === 0) return;
    setMatrixRunning(true);
    setError("");
    try {
      const r = await invoke<MatrixResult>("test_case_run_matrix", {
        caseId: matrixFor.id,
        profileIds: matrixPick,
        timeoutMs: Math.max(60_000, matrixFor.window_ms + 120_000),
      });
      setMatrixResult(r);
    } catch (e) {
      setError(String(e));
    } finally {
      setMatrixRunning(false);
    }
  };

  const exportReport = async (c: TestCase) => {
    setError("");
    try {
      const r = await invoke<{ path: string; all_passed: boolean }>("test_case_report", {
        caseId: c.id,
        matrix: null,
      });
      toast.ok(`报告已生成：${r.path}`);
      await clip.write(r.path);
    } catch (e) {
      setError(String(e));
    }
  };

  const profileOptions = useMemo(() => profiles.map((p) => ({ label: p.name, value: p.id })), [profiles]);

  return (
    <div>
      <Topbar crumbs={["Workspace", "Test cases"]} />

      <div className="mb-3.5 flex items-end justify-between gap-4">
        <div>
          <h2 className="m-0 text-title-h6 text-text-strong-950">测试用例 / 基线回归</h2>
          <p className="m-0 mt-1 text-paragraph-xs text-text-soft-400">
            用例把「规则集 + 观测窗口 + 断言」固定下来，跑一次就给出通过/失败；基线用来锁住接口契约，
            重跑后 diff 出新增/消失的接口、状态码变化与字段增删。
          </p>
        </div>
      </div>

      <div className="mb-4 flex max-w-xl items-end gap-3">
        <div className="min-w-0 flex-1">
          <Select
            label="选择环境"
            size="small"
            isSearchable
            searchPlaceholder="搜索环境名称…"
            value={profileId}
            onChange={(v) => {
              setProfileId(v);
              setDiff(null);
              void loadBaselines(v);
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
          onClick={() => {
            void loadCases();
            void loadRuleSets();
            if (profileId) void loadBaselines(profileId);
          }}
        >
          刷新
        </Button>
      </div>

      {error && (
        <div className="mb-3 max-w-xl">
          <Alert status="error" title={error} />
        </div>
      )}

      <div className="grid items-start gap-4 [grid-template-columns:1.5fr_1fr]">
        {/* ---- test cases ---- */}
        <section className="rounded-xl bg-bg-white-0 p-4 ring-1 ring-inset ring-stroke-soft-200">
          <div className="mb-3 flex items-center justify-between gap-3">
            <div className="flex items-center gap-1.5 text-label-xs text-text-strong-950">
              <CheckCircleIcon className="size-4 text-primary-base" />
              测试用例
              <span className="rounded-[4px] bg-bg-weak-50 px-1.5 py-px text-[10.5px] tabular-nums text-text-sub-600">
                {cases.length}
              </span>
            </div>
            <Button
              variant="primary"
              mode="filled"
              size="2xsmall"
              leftIcon={<AddIcon className="size-3.5" />}
              onClick={() => {
                setEditing(null);
                setCreating(true);
              }}
            >
              新建用例
            </Button>
          </div>

          <p className="m-0 mb-3 flex items-start gap-1.5 text-paragraph-xs text-text-soft-400">
            <InfoIcon className="mt-0.5 size-3.5 shrink-0 text-icon-soft-400" />
            运行时先套用规则集与弱网、清空抓包，然后等满观测窗口（这段时间由人工操作 / 脚本 / API 触发流量），
            再对抓到的请求逐条断言，最后自动还原环境。
          </p>

          {cases.length === 0 ? (
            <div className="rounded-lg bg-bg-weak-50 p-6 text-center text-paragraph-xs text-text-soft-400">
              还没有用例。点「新建用例」，选几条断言（例如「无 5xx」+「登录接口出现」）就能开始。
            </div>
          ) : (
            <div className="flex flex-col divide-y divide-stroke-soft-200">
              {cases.map((c) => {
                const isSel = c.id === selectedId;
                return (
                  <div key={c.id} className={`py-2.5 ${isSel ? "bg-bg-weak-50/60" : ""}`}>
                    <div className="group flex items-center gap-3 px-1">
                      <button
                        className="min-w-0 flex-1 cursor-pointer border-0 bg-transparent p-0 text-left"
                        onClick={() => setSelectedId(isSel ? "" : c.id)}
                      >
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="text-label-xs text-text-strong-950">{c.name}</span>
                          {c.last_run ? (
                            <span
                              className={`rounded-[4px] px-1.5 py-px text-[10.5px] font-medium ring-1 ring-inset ${
                                c.last_run.passed
                                  ? "bg-success-alpha-10 text-success-base ring-success-alpha-24"
                                  : "bg-error-alpha-10 text-error-base ring-error-alpha-24"
                              }`}
                            >
                              {c.last_run.passed ? "通过" : `${c.last_run.failed} 条失败`}
                            </span>
                          ) : (
                            <span className="rounded-[4px] bg-bg-weak-50 px-1.5 py-px text-[10.5px] text-text-soft-400 ring-1 ring-inset ring-stroke-soft-200">
                              未运行
                            </span>
                          )}
                          <span className="rounded-[4px] bg-bg-weak-50 px-1.5 py-px text-[10.5px] tabular-nums text-text-sub-600">
                            {c.assertions.length} 断言 · {Math.round(c.window_ms / 1000)}s
                          </span>
                          {c.rule_set && (
                            <span className="rounded-[4px] bg-primary-alpha-10 px-1.5 py-px text-[10.5px] text-primary-base ring-1 ring-inset ring-primary-alpha-24">
                              规则集 {c.rule_set}
                            </span>
                          )}
                        </div>
                        {c.last_run && (
                          <div className="mt-0.5 text-[10.5px] text-text-soft-400">
                            上次 {fmtAt(c.last_run.at)} · 观测 {c.last_run.observed} 条 · {fmtMs(c.last_run.duration_ms)}
                          </div>
                        )}
                      </button>
                      <div className="flex shrink-0 items-center gap-1">
                        <Button
                          variant="primary"
                          mode="filled"
                          size="2xsmall"
                          isLoading={running && isSel}
                          disabled={!profileId || running}
                          onClick={() => void runCase(c.id)}
                        >
                          运行
                        </Button>
                        <Button
                          variant="neutral"
                          mode="stroke"
                          size="2xsmall"
                          disabled={running}
                          onClick={() => {
                            setMatrixPick([]);
                            setMatrixResult(null);
                            setMatrixFor(c);
                          }}
                        >
                          矩阵
                        </Button>
                        <Button
                          variant="neutral"
                          mode="ghost"
                          size="2xsmall"
                          disabled={!c.last_run}
                          onClick={() => void exportReport(c)}
                        >
                          报告
                        </Button>
                        <Button
                          variant="neutral"
                          mode="ghost"
                          size="2xsmall"
                          leftIcon={<EditIcon className="size-3.5" />}
                          onClick={() => {
                            setCreating(false);
                            setEditing(c);
                          }}
                        >
                          编辑
                        </Button>
                        <Button
                          variant="error"
                          mode="ghost"
                          size="2xsmall"
                          leftIcon={<DeleteIcon className="size-3.5" />}
                          onClick={() => void deleteCase(c.id)}
                        >
                          删除
                        </Button>
                      </div>
                    </div>

                    {isSel && c.last_run && (
                      <div className="mt-2 ml-1 flex flex-col gap-1 border-l-2 border-stroke-soft-200 pl-3">
                        {c.last_run.note && (
                          <div className="text-[10.5px] text-warning-base">{c.last_run.note}</div>
                        )}
                        {c.last_run.results.map((r, i) => (
                          <div key={i} className="flex items-start gap-2 text-[11px]">
                            <span
                              className={`mt-0.5 shrink-0 rounded-[4px] px-1 py-px text-[10px] font-medium ring-1 ring-inset ${
                                r.passed
                                  ? "bg-success-alpha-10 text-success-base ring-success-alpha-24"
                                  : "bg-error-alpha-10 text-error-base ring-error-alpha-24"
                              }`}
                            >
                              {r.passed ? "PASS" : "FAIL"}
                            </span>
                            <span className="min-w-0 text-text-sub-600">
                              <span className="text-text-strong-950">{r.label}</span>
                              <span className="text-text-soft-400"> — {r.detail}</span>
                            </span>
                          </div>
                        ))}
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          )}
        </section>

        {/* ---- HAR baselines ---- */}
        <div className="flex flex-col gap-4">
          <section className="rounded-xl bg-bg-white-0 p-4 ring-1 ring-inset ring-stroke-soft-200">
            <div className="mb-3 flex items-center gap-1.5 text-label-xs text-text-strong-950">
              <CheckCircleIcon className="size-4 text-primary-base" />
              HAR 基线（接口契约回归）
              <span className="rounded-[4px] bg-bg-weak-50 px-1.5 py-px text-[10.5px] tabular-nums text-text-sub-600">
                {baselines.length}
              </span>
            </div>
            <p className="m-0 mb-3 flex items-start gap-1.5 text-paragraph-xs text-text-soft-400">
              <InfoIcon className="mt-0.5 size-3.5 shrink-0 text-icon-soft-400" />
              基线只记结构：接口路径、参数名、响应字段、状态码与耗时。值已脱敏，因此动态 token 不会造成误报。
            </p>

            <div className="mb-3 flex items-end gap-2">
              <div className="min-w-0 flex-1">
                <Field
                  label="用当前抓包建立基线"
                  value={baselineName}
                  onChange={setBaselineName}
                  placeholder="例如：登录链路 v2.0.6"
                />
              </div>
              <Button
                variant="neutral"
                mode="stroke"
                size="small"
                isLoading={baselineBusy}
                disabled={!profileId || !baselineName.trim()}
                onClick={() => void createBaseline()}
              >
                建立
              </Button>
            </div>

            {baselines.length > 0 && (
              <div className="flex flex-col divide-y divide-stroke-soft-200">
                {baselines.map((b) => (
                  <div key={b.name} className="flex items-center gap-2 py-2">
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-label-xs text-text-strong-950">{b.name}</div>
                      <div className="text-[10.5px] text-text-soft-400">
                        {fmtAt(b.created_at)} · {b.endpoints} 个接口 · {b.sample_count} 条样本
                      </div>
                    </div>
                    <Button
                      variant="primary"
                      mode="stroke"
                      size="2xsmall"
                      isLoading={baselineBusy}
                      disabled={!profileId}
                      onClick={() => void runDiff(b.name)}
                    >
                      Diff
                    </Button>
                    <Button
                      variant="error"
                      mode="ghost"
                      size="2xsmall"
                      leftIcon={<DeleteIcon className="size-3.5" />}
                      onClick={() => void deleteBaseline(b.name)}
                    />
                  </div>
                ))}
              </div>
            )}
          </section>

          {diff && (
            <section className="rounded-xl bg-bg-white-0 p-4 ring-1 ring-inset ring-stroke-soft-200">
              <div className="mb-2 flex items-center gap-2">
                <span
                  className={`rounded-[4px] px-1.5 py-px text-[10.5px] font-medium ring-1 ring-inset ${
                    diff.ok
                      ? "bg-success-alpha-10 text-success-base ring-success-alpha-24"
                      : "bg-error-alpha-10 text-error-base ring-error-alpha-24"
                  }`}
                >
                  {diff.ok ? "无变化" : "有差异"}
                </span>
                <span className="text-label-xs text-text-strong-950">对比「{diff.name}」</span>
              </div>
              <div className="mb-3 flex flex-wrap gap-x-3 gap-y-1 text-[11px] text-text-sub-600">
                <span>基线 {diff.summary.baseline_endpoints} 个接口</span>
                <span>当前 {diff.summary.current_endpoints} 个</span>
                {diff.summary.added > 0 && <span className="text-primary-base">新增 {diff.summary.added}</span>}
                {diff.summary.removed > 0 && <span className="text-error-base">消失 {diff.summary.removed}</span>}
                {diff.summary.changed > 0 && <span className="text-warning-base">变更 {diff.summary.changed}</span>}
              </div>

              {diff.added.length > 0 && (
                <div className="mb-2">
                  <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">新增接口</div>
                  {diff.added.map((e) => (
                    <div key={e.key} className="truncate font-mono text-[10.5px] text-text-sub-600">
                      + {e.url} {e.status ?? ""}
                    </div>
                  ))}
                </div>
              )}
              {diff.removed.length > 0 && (
                <div className="mb-2">
                  <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">消失接口</div>
                  {diff.removed.map((e) => (
                    <div key={e.key} className="truncate font-mono text-[10.5px] text-text-sub-600">
                      − {e.url} {e.status ?? ""}
                    </div>
                  ))}
                </div>
              )}
              {diff.changed.length > 0 && (
                <div>
                  <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">有变化</div>
                  {diff.changed.map((c) => (
                    <div key={c.key} className="mb-1.5">
                      <div className="truncate font-mono text-[10.5px] text-text-strong-950">~ {c.url}</div>
                      <div className="pl-3 text-[10.5px] text-text-sub-600">
                        {c.status && <div>状态码 {c.status.from ?? "—"} → {c.status.to ?? "—"}</div>}
                        {c.duration_ms && (
                          <div>
                            耗时 {c.duration_ms.from}ms → {c.duration_ms.to}ms
                          </div>
                        )}
                        {c.request_keys_added?.length ? <div>请求参数新增 {c.request_keys_added.join(", ")}</div> : null}
                        {c.request_keys_removed?.length ? <div>请求参数消失 {c.request_keys_removed.join(", ")}</div> : null}
                        {c.response_keys_added?.length ? <div>响应字段新增 {c.response_keys_added.join(", ")}</div> : null}
                        {c.response_keys_removed?.length ? <div>响应字段消失 {c.response_keys_removed.join(", ")}</div> : null}
                      </div>
                    </div>
                  ))}
                </div>
              )}
            </section>
          )}
        </div>
      </div>

      {(creating || editing) && (
        <CaseEditor
          initial={editing}
          kinds={kinds}
          ruleSets={ruleSets}
          busy={saving}
          onSave={(input) => void saveCase(input)}
          onClose={() => {
            setEditing(null);
            setCreating(false);
          }}
        />
      )}

      {matrixFor && (
        <DialogModal
          open
          onClose={() => {
            setMatrixFor(null);
            setMatrixResult(null);
          }}
          title={`矩阵运行：${matrixFor.name}`}
          subtitle="同一用例逐个跑所选环境，串行执行、互不干扰"
          confirmLabel={matrixRunning ? "运行中…" : matrixResult ? "关闭" : "开始运行"}
          onConfirm={() => (matrixResult ? setMatrixFor(null) : void runMatrix())}
          isLoading={matrixRunning}
          isDisabled={matrixRunning}
          cancelLabel="取消"
          onCancel={() => {
            setMatrixFor(null);
            setMatrixResult(null);
          }}
          maxWidthClassName="max-w-xl"
        >
          <div className="flex max-h-[70vh] flex-col gap-3 overflow-y-auto py-3">
            <div className="flex flex-col gap-1">
              {profiles.map((p) => (
                <label
                  key={p.id}
                  className="flex cursor-pointer items-center gap-2 text-label-xs text-text-sub-600"
                >
                  <input
                    type="checkbox"
                    checked={matrixPick.includes(p.id)}
                    onChange={(e) =>
                      setMatrixPick((prev) =>
                        e.target.checked ? [...prev, p.id] : prev.filter((x) => x !== p.id),
                      )
                    }
                  />
                  {p.name}
                </label>
              ))}
              {profiles.length === 0 && (
                <span className="text-paragraph-xs text-text-soft-400">没有可选环境。</span>
              )}
            </div>

            {matrixResult && (
              <div className="flex flex-col gap-1.5 border-t border-stroke-soft-200 pt-3">
                <div className="flex items-center gap-2">
                  <span
                    className={`rounded-[4px] px-1.5 py-px text-[10.5px] font-medium ring-1 ring-inset ${
                      matrixResult.all_passed
                        ? "bg-success-alpha-10 text-success-base ring-success-alpha-24"
                        : "bg-error-alpha-10 text-error-base ring-error-alpha-24"
                    }`}
                  >
                    {matrixResult.all_passed ? "全部通过" : `${matrixResult.failed} 个环境失败`}
                  </span>
                  <span className="text-[10.5px] text-text-soft-400">
                    {matrixResult.passed}/{matrixResult.total} 个环境
                  </span>
                </div>
                {matrixResult.results.map((r) => {
                  const prof = profiles.find((p) => p.id === r.profile_id);
                  const failedAssertions = r.run?.results.filter((x) => !x.passed) ?? [];
                  return (
                    <div key={r.profile_id} className="flex flex-col gap-1 rounded-lg bg-bg-weak-50 p-2">
                      <div className="flex items-center gap-2">
                        <span
                          className={`rounded-[4px] px-1 py-px text-[10px] font-medium ring-1 ring-inset ${
                            r.ok
                              ? "bg-success-alpha-10 text-success-base ring-success-alpha-24"
                              : "bg-error-alpha-10 text-error-base ring-error-alpha-24"
                          }`}
                        >
                          {r.ok ? "PASS" : "FAIL"}
                        </span>
                        <span className="text-label-xs text-text-strong-950">{prof?.name ?? r.profile_id}</span>
                        <span className="ml-auto text-[10.5px] tabular-nums text-text-soft-400">
                          {fmtMs(r.duration_ms)}
                        </span>
                      </div>
                      {r.error && <div className="text-[10.5px] text-error-base">{r.error}</div>}
                      {failedAssertions.map((x, i) => (
                        <div key={i} className="text-[10.5px] text-error-base">
                          · {x.label} — {x.detail}
                        </div>
                      ))}
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        </DialogModal>
      )}
    </div>
  );
}

function fmtMs(ms: number): string {
  if (ms == null) return "—";
  if (ms < 1000) return `${Math.round(ms)} ms`;
  return `${(ms / 1000).toFixed(1)} s`;
}
