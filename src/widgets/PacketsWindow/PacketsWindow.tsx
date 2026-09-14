import { useCallback, useEffect, useRef, useState } from "react";
import { Alert, Button, DialogModal, Input, Select, Switch } from "@proxyshard/shardx-ui-kit";
import {
  ChevronDownIcon,
  DeleteIcon,
  DownloadIcon,
  InfoIcon,
  RecordIcon,
  RefreshIcon,
  SearchIcon,
} from "../../shared/icons";
import { toast } from "../../shared/lib/toast";
import { profileList } from "../../entities/profile/model/api";
import type { ProfileMeta } from "../../entities/profile/model/types";
import {
  packetClear,
  packetConfigure,
  packetExportHar,
  packetGet,
  packetList,
  packetStatus,
} from "../../entities/packets";
import { replayImportFromPacket } from "../../entities/replays";
import type {
  PacketCaptureConfig,
  PacketCaptureStatus,
  PacketRecord,
  PacketSummary,
} from "../../entities/packets";

const TYPE_COLORS: Record<string, string> = {
  Document: "bg-primary-alpha-10 text-primary-base ring-primary-alpha-24",
  XHR: "bg-success-alpha-10 text-success-base ring-success-alpha-24",
  Fetch: "bg-success-alpha-10 text-success-base ring-success-alpha-24",
  Image: "bg-warning-alpha-10 text-warning-base ring-warning-alpha-24",
  Script: "bg-warning-alpha-10 text-warning-base ring-warning-alpha-24",
  Stylesheet: "bg-warning-alpha-10 text-warning-base ring-warning-alpha-24",
  Media: "bg-warning-alpha-10 text-warning-base ring-warning-alpha-24",
  WebSocket: "bg-error-alpha-10 text-error-base ring-error-alpha-24",
};

function typeColor(t: string): string {
  return TYPE_COLORS[t] ?? "bg-bg-weak-50 text-text-sub-600 ring-stroke-soft-200";
}

function methodColor(m: string): string {
  const up = m.toUpperCase();
  if (up === "GET") return "bg-success-alpha-10 text-success-base ring-success-alpha-24";
  if (up === "POST") return "bg-primary-alpha-10 text-primary-base ring-primary-alpha-24";
  if (up === "PUT" || up === "PATCH") return "bg-warning-alpha-10 text-warning-base ring-warning-alpha-24";
  if (up === "DELETE") return "bg-error-alpha-10 text-error-base ring-error-alpha-24";
  return "bg-bg-weak-50 text-text-sub-600 ring-stroke-soft-200";
}

function statusColor(s: number | null): string {
  if (s == null) return "bg-bg-weak-50 text-text-soft-400 ring-stroke-soft-200";
  if (s < 300) return "bg-success-alpha-10 text-success-base ring-success-alpha-24";
  if (s < 400) return "bg-warning-alpha-10 text-warning-base ring-warning-alpha-24";
  if (s < 500) return "bg-error-alpha-10 text-error-base ring-error-alpha-24";
  return "bg-error-alpha-10 text-error-base ring-error-alpha-24";
}

function fmtTime(ts: string): string {
  try {
    const d = new Date(ts);
    if (Number.isNaN(d.getTime())) return ts;
    const pad = (n: number) => String(n).padStart(2, "0");
    return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
  } catch {
    return ts;
  }
}

function fmtBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / (1024 * 1024)).toFixed(2)} MB`;
}

function headersText(h: Record<string, string> | null | undefined): string {
  if (!h) return "";
  try {
    return JSON.stringify(h, null, 2);
  } catch {
    return String(h);
  }
}

// ---- detail dialog ----

function PacketDetail({
  record,
  profileId,
  onClose,
}: {
  record: PacketRecord | null;
  profileId: string;
  onClose: () => void;
}) {
  const [tplSaving, setTplSaving] = useState(false);
  if (!record) return null;

  const saveAsTemplate = async () => {
    setTplSaving(true);
    try {
      const t = await replayImportFromPacket(profileId, record.id, "");
      toast.ok(`已存为协议模板：${t.name}`);
      onClose();
    } catch (e) {
      toast.err(`存为模板失败: ${String(e)}`);
    } finally {
      setTplSaving(false);
    }
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title="请求详情"
      maxWidthClassName="max-w-3xl"
      showClose
      footer={
        <div className="flex w-full items-center gap-2">
          <span className="mr-auto text-label-xs text-text-soft-400">存模板自动剥离 Cookie 头；重放时带该环境登录态</span>
          <Button variant="primary" mode="filled" size="small" leftIcon={<DownloadIcon className="size-4" />} isLoading={tplSaving} onClick={() => void saveAsTemplate()}>
            存为协议模板
          </Button>
        </div>
      }
    >
      <div className="flex flex-col gap-3">
        <div className="flex flex-wrap items-center gap-1.5">
          <span className="rounded-4 bg-bg-weak-50 px-1.5 py-px font-mono text-[10.5px] text-text-sub-600">{record.method}</span>
          <span className={`rounded-4 px-1.5 py-px font-mono text-[10.5px] ring-1 ring-inset ${statusColor(record.status)}`}>
            {record.status ?? "—"}
          </span>
          <span className={`rounded-4 px-1.5 py-px text-[10.5px] font-medium ring-1 ring-inset ${typeColor(record.type)}`}>
            {record.type}
          </span>
          {record.mime_type && (
            <span className="rounded-4 bg-bg-weak-50 px-1.5 py-px font-mono text-[10.5px] text-text-sub-600">{record.mime_type}</span>
          )}
          {record.error && (
            <span className="rounded-4 bg-error-alpha-10 px-1.5 py-px text-[10.5px] font-medium text-error-base ring-1 ring-inset ring-error-alpha-24">
              {record.error}
            </span>
          )}
          {(record.target_title || record.target_id) && (
            <span
              className="max-w-56 truncate rounded-4 bg-bg-weak-50 px-1.5 py-px font-mono text-[10.5px] text-text-sub-600"
              title={record.target_title ?? record.target_id ?? undefined}
            >
              {record.target_title
                ? `窗口: ${record.target_title}`
                : `target: ${record.target_id?.slice(0, 12)}`}
            </span>
          )}
        </div>

        <div className="min-w-0">
          <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">URL</div>
          <code className="mono block break-all text-label-xs text-text-strong-950">{record.url}</code>
        </div>

        {record.post_data != null && record.post_data !== "" && (
          <div>
            <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">Post data</div>
            <pre className="m-0 mt-1 max-h-48 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-bg-weak-50 p-2.5 font-mono text-[10.5px] leading-relaxed text-text-sub-600">
              {record.post_data}
            </pre>
          </div>
        )}

        <div>
          <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">Request headers</div>
          <pre className="m-0 mt-1 max-h-48 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-bg-weak-50 p-2.5 font-mono text-[10.5px] leading-relaxed text-text-sub-600">
            {headersText(record.request_headers)}
          </pre>
        </div>

        <div>
          <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">Response headers</div>
          <pre className="m-0 mt-1 max-h-48 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-bg-weak-50 p-2.5 font-mono text-[10.5px] leading-relaxed text-text-sub-600">
            {headersText(record.response_headers)}
          </pre>
        </div>

        <div>
          <div className="flex items-center justify-between gap-3">
            <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">Response body</div>
            {record.body_truncated && (
              <span className="rounded-4 bg-warning-alpha-10 px-1.5 py-px text-[10.5px] text-warning-base ring-1 ring-inset ring-warning-alpha-24">已截断</span>
            )}
          </div>
          {record.body_text ? (
            <pre className="m-0 mt-1 max-h-72 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-bg-weak-50 p-2.5 font-mono text-[10.5px] leading-relaxed text-text-sub-600">
              {record.body_text}
            </pre>
          ) : record.response_body_b64 ? (
            <pre className="m-0 mt-1 max-h-48 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-bg-weak-50 p-2.5 font-mono text-[10.5px] leading-relaxed text-text-sub-600">
              {record.response_body_b64}
            </pre>
          ) : (
            <p className="m-0 mt-1 rounded-lg bg-bg-weak-50 p-2.5 text-paragraph-xs text-text-soft-400">
              未抓取响应体（body 开关关闭，或该请求无响应体）。
            </p>
          )}
        </div>
      </div>
    </DialogModal>
  );
}

// ---- the console itself ----
//
// Lives in `widgets` rather than `pages` because it has two hosts: the Packets
// page in the launcher window and the floating packet console window. Both
// render this one component, so there is a single implementation to keep
// working — the page is a shell around it.

/// `embedded` renders the console as the whole content of a floating window:
/// no page heading (the OS window title already says what it is) and no
/// Topbar, which is a launcher-window affordance.
export function PacketsWindow({ embedded = false }: { embedded?: boolean } = {}) {
  const [profiles, setProfiles] = useState<ProfileMeta[]>([]);
  const [profileId, setProfileId] = useState("");
  const [status, setStatus] = useState<PacketCaptureStatus | null>(null);
  const [packets, setPackets] = useState<PacketSummary[]>([]);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [urlFilter, setUrlFilter] = useState("");
  const [methodFilter, setMethodFilter] = useState("");
  const [detail, setDetail] = useState<PacketRecord | null>(null);
  const [autoRefresh, setAutoRefresh] = useState(true);
  const timerRef = useRef<number | null>(null);

  const cfg: PacketCaptureConfig | null = status?.config ?? null;

  const refreshStatus = useCallback(async (pid: string) => {
    try {
      const s = await packetStatus(pid);
      setStatus(s);
      setError("");
      return s;
    } catch (e) {
      setError(String(e));
      return null;
    }
  }, []);

  const refreshList = useCallback(async (pid: string) => {
    try {
      const r = await packetList(pid, {
        limit: 300,
        url: urlFilter.trim() || undefined,
        method: methodFilter.trim() || undefined,
      });
      setPackets(r.packets);
      setError("");
      return r;
    } catch (e) {
      setError(String(e));
      return null;
    }
  }, [urlFilter, methodFilter]);

  const refreshAll = useCallback(
    async (pid: string) => {
      const s = await refreshStatus(pid);
      if (s?.config.enabled) await refreshList(pid);
    },
    [refreshStatus, refreshList],
  );

  // initial profile list (mirrors network-hooks page)
  useEffect(() => {
    void profileList().then((list) => {
      setProfiles(list);
      if (list.length > 0) {
        setProfileId(list[0].id);
        void refreshStatus(list[0].id);
      }
    });
  }, [refreshStatus]);

  // auto-refresh interval
  useEffect(() => {
    if (timerRef.current != null) {
      window.clearInterval(timerRef.current);
      timerRef.current = null;
    }
    if (!autoRefresh || !profileId) return;
    timerRef.current = window.setInterval(() => {
      void refreshAll(profileId);
    }, 3000);
    return () => {
      if (timerRef.current != null) window.clearInterval(timerRef.current);
      timerRef.current = null;
    };
  }, [autoRefresh, profileId, refreshAll]);

  const patch = async (p: Record<string, unknown>) => {
    if (!profileId) return;
    setBusy(true);
    try {
      const s = await packetConfigure(profileId, p as never);
      setStatus(s);
      // config change may re-spawn worker; refresh list to match filter state
      if (s.config.enabled) await refreshList(profileId);
      setError("");
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const clear = async () => {
    if (!profileId) return;
    setBusy(true);
    try {
      await packetClear(profileId);
      setPackets([]);
      setError("");
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const exportHar = async () => {
    if (!profileId) return;
    setBusy(true);
    try {
      const har = await packetExportHar(profileId);
      const stamp = new Date()
        .toISOString()
        .replace(/[-:T]/g, "")
        .replace(/\.\d{3}/, "")
        .replace("Z", "");
      const blob = new Blob([har], { type: "application/json;charset=utf-8" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = `packets-${profileId}-${stamp}.har`;
      document.body.appendChild(a);
      a.click();
      a.remove();
      setTimeout(() => URL.revokeObjectURL(url), 1000);
      toast.ok(`已导出 ${status?.count ?? 0} 条请求（HAR 1.2）`);
      setError("");
    } catch (e) {
      toast.err(`导出失败: ${String(e)}`);
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const openDetail = async (id: string) => {
    if (!profileId) return;
    try {
      const rec = await packetGet(profileId, id);
      setDetail(rec);
      setError("");
    } catch (e) {
      setError(String(e));
    }
  };

  return (
    <div className={embedded ? "flex min-h-0 flex-col gap-3 p-3" : undefined}>
      <PacketDetail record={detail} profileId={profileId} onClose={() => setDetail(null)} />

      {!embedded && (
        <div className="mb-3.5 flex items-end justify-between gap-4">
          <div>
            <h2 className="m-0 text-title-h6 text-text-strong-950">抓包面板（只读 Network 域）</h2>
            <p className="m-0 mt-1 text-paragraph-xs text-text-soft-400">
              只读采集环境的 HTTP 请求/响应，不暂停、不改写流量，与网络拦截规则完全共存。
              数据保存在后端内存（默认 500 条）；抓包结果也可通过本地 API / MCP 消费。
            </p>
          </div>
        </div>
      )}

      {/* ---- target + filters: one control strip ---- */}
      <div className="flex shrink-0 flex-wrap items-end gap-2.5">
        <div className="min-w-56 flex-1">
          <Select
            label="选择环境"
            size="small"
            isSearchable
            searchPlaceholder="搜索环境名称…"
            value={profileId}
            onChange={(v) => {
              setProfileId(v);
              void refreshAll(v);
            }}
            placeholder="选择一个环境"
            options={profiles.map((p) => ({ label: p.name, value: p.id }))}
          />
        </div>
        <div className="w-32">
          <Select
            label="方法"
            size="small"
            isSearchable={false}
            value={methodFilter}
            onChange={(v) => {
              setMethodFilter(v || "");
            }}
            placeholder="全部"
            options={["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"].map((m) => ({
              label: m,
              value: m,
            }))}
          />
        </div>
        <Input
          inputSize="small"
          wrapperClassName="w-52"
          placeholder="URL 关键字过滤…"
          value={urlFilter}
          onChange={(e) => setUrlFilter(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && profileId) void refreshList(profileId);
          }}
        />
        <Button
          variant="primary"
          mode="stroke"
          size="small"
          leftIcon={<SearchIcon className="size-4" />}
          onClick={() => profileId && void refreshList(profileId)}
          disabled={!profileId}
        >
          应用过滤
        </Button>
        <Button
          variant="neutral"
          mode="ghost"
          size="small"
          leftIcon={<RefreshIcon className="size-4" />}
          onClick={() => profileId && void refreshAll(profileId)}
          disabled={!profileId}
        >
          刷新
        </Button>
      </div>

      {error && (
        <div className="shrink-0">
          <Alert status="error" title={error} />
        </div>
      )}

      {!profileId ? (
        <div className="grid flex-1 place-items-center rounded-xl bg-bg-white-0 p-8 text-center text-paragraph-sm text-text-soft-400 ring-1 ring-inset ring-stroke-soft-200">
          请先在上方选择一个环境（Profile）。
        </div>
      ) : (
        <>
          {/* ---- capture controls ---- */}
          <section className="shrink-0 rounded-xl bg-bg-white-0 shadow-xs ring-1 ring-inset ring-stroke-soft-200">
            <div className="flex flex-wrap items-center gap-x-5 gap-y-2.5 px-4 py-3">
              {/* live state, left */}
              <div className="flex items-center gap-2">
                <span className="flex items-center gap-1.5 text-label-xs font-medium text-text-strong-950">
                  <span
                    className={`size-1.5 rounded-full ${
                      cfg?.enabled
                        ? "animate-pulse bg-success-base"
                        : "bg-text-soft-300"
                    }`}
                  />
                  采集
                </span>
                <span
                  className={`rounded-4 px-1.5 py-px font-mono text-[10.5px] ring-1 ring-inset ${
                    status?.worker_alive
                      ? "bg-success-alpha-10 text-success-base ring-success-alpha-24"
                      : "bg-bg-weak-50 text-text-soft-400 ring-stroke-soft-200"
                  }`}
                >
                  {status?.worker_alive ? "运行中" : "未运行"}
                </span>
                <span className="rounded-4 bg-bg-weak-50 px-1.5 py-px text-[10.5px] tabular-nums text-text-sub-600">
                  {status?.count ?? 0} 条
                </span>
              </div>

              <span className="hidden h-5 w-px bg-stroke-soft-200 sm:block" />

              {/* config switches, middle */}
              <div className="flex flex-wrap items-center gap-x-4 gap-y-2.5">
                <Switch
                  label="抓包开关"
                  checked={cfg?.enabled ?? false}
                  disabled={busy}
                  onChange={(v) => void patch({ enabled: v })}
                />
                <Switch
                  label="响应体"
                  checked={cfg?.body_capture ?? false}
                  disabled={busy}
                  onChange={(v) => void patch({ body_capture: v })}
                />
                <Switch
                  label="落盘 JSONL"
                  checked={cfg?.persist ?? false}
                  disabled={busy}
                  onChange={(v) => void patch({ persist: v })}
                />
                <Switch
                  label="敏感头脱敏"
                  checked={cfg?.redact_sensitive ?? true}
                  disabled={busy}
                  onChange={(v) => void patch({ redact_sensitive: v })}
                />
                <Switch
                  label="自动刷新"
                  checked={autoRefresh}
                  onChange={setAutoRefresh}
                />
              </div>

              {/* data actions, right */}
              <div className="ml-auto flex items-center gap-1.5">
                <Button
                  variant="neutral"
                  mode="stroke"
                  size="2xsmall"
                  leftIcon={<DownloadIcon className="size-3.5" />}
                  onClick={() => void exportHar()}
                  isLoading={busy}
                  disabled={(status?.count ?? 0) === 0}
                >
                  导出 HAR
                </Button>
                <Button
                  variant="error"
                  mode="ghost"
                  size="2xsmall"
                  leftIcon={<DeleteIcon className="size-3.5" />}
                  onClick={() => void clear()}
                  isLoading={busy}
                  disabled={(status?.count ?? 0) === 0}
                >
                  清空
                </Button>
              </div>
            </div>

            <details className="group border-t border-stroke-soft-200">
              <summary className="flex cursor-pointer list-none items-center gap-1.5 px-4 py-2 text-paragraph-xs text-text-soft-400 transition-colors hover:text-text-sub-600">
                <InfoIcon className="size-3.5 shrink-0 text-icon-soft-400" />
                采集说明
                <ChevronDownIcon className="size-3 transition-transform group-open:rotate-180" />
              </summary>
              <p className="m-0 px-4 pb-3 pl-9 text-paragraph-xs leading-relaxed text-text-soft-400">
                抓包需要在环境启动（CDP 已连接）后生效；自动覆盖该环境已打开的所有窗口与后续新开的 Tab（按 TargetId 区分来源）。
                开启「落盘 JSONL」后每条完成的请求会追加到 {`<数据目录>/packets/<profile_id>.jsonl`}。
                「敏感头脱敏」开启后 Cookie / Authorization / Set-Cookie / token 等只保留前后 4 位，默认开启。
              </p>
            </details>
          </section>

          {/* ---- packet list ---- */}
          <section className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl bg-bg-white-0 shadow-xs ring-1 ring-inset ring-stroke-soft-200">
            {/* column header — the rows are a table, so say what the columns are */}
            {packets.length > 0 && (
              <div className="flex shrink-0 items-center gap-3 border-b border-stroke-soft-200 bg-bg-weak-50/60 px-4 py-2 text-[10.5px] uppercase tracking-wide text-text-soft-400">
                <span className="w-11 shrink-0 text-center">方法</span>
                <span className="w-11 shrink-0 text-center">状态</span>
                <span className="hidden shrink-0 sm:inline">类型</span>
                <span className="min-w-0 flex-1">URL</span>
                <span className="hidden w-32 shrink-0 xl:inline">来源</span>
                <span className="hidden shrink-0 text-right md:inline">大小</span>
                <span className="shrink-0">时间</span>
              </div>
            )}
            {packets.length === 0 ? (
              <div className="grid flex-1 place-items-center px-8 py-12 text-center text-paragraph-xs text-text-soft-400">
                {cfg?.enabled
                  ? "还没有抓包记录。确保环境已启动并访问过网页；列表每 3 秒自动刷新（可关）。"
                  : "抓包开关已关闭，打开后才会开始采集。"}
              </div>
            ) : (
              <div className="min-h-0 flex-1 overflow-y-auto">
                <div className="flex flex-col divide-y divide-stroke-soft-200">
                  {packets.map((p) => (
                    <button
                      key={p.id}
                      className="group flex cursor-pointer items-center gap-3 border-0 bg-transparent px-4 py-2.5 text-left transition-colors hover:bg-bg-weak-50/70"
                      onClick={() => void openDetail(p.id)}
                    >
                      <span className={`w-11 shrink-0 rounded-4 px-1.5 py-px text-center font-mono text-[10.5px] font-medium ring-1 ring-inset ${methodColor(p.method)}`}>
                        {p.method.slice(0, 4)}
                      </span>
                      <span className={`w-11 shrink-0 rounded-4 px-1.5 py-px text-center font-mono text-[10.5px] font-medium ring-1 ring-inset ${statusColor(p.status)}`}>
                        {p.status ?? "—"}
                      </span>
                      <span className={`hidden shrink-0 rounded-4 px-1.5 py-px text-[10.5px] font-medium ring-1 ring-inset sm:inline ${typeColor(p.type)}`}>
                        {p.type}
                      </span>
                      <span className="min-w-0 flex-1 truncate font-mono text-label-xs text-text-strong-950" title={p.url}>
                        {p.url}
                      </span>
                      <span
                        className="hidden w-32 shrink-0 truncate text-[10.5px] text-text-soft-400 xl:inline"
                        title={p.target_title ?? p.target_id ?? undefined}
                      >
                        {p.target_title || (p.target_id ? `tab:${p.target_id.slice(0, 8)}` : "")}
                      </span>
                      <span className="hidden shrink-0 text-right text-[10.5px] tabular-nums text-text-soft-400 md:inline">
                        {p.has_body ? fmtBytes(p.body_bytes) : ""}
                      </span>
                      <span className="shrink-0 text-[10.5px] tabular-nums text-text-soft-400">{fmtTime(p.ts)}</span>
                      <span className="shrink-0 opacity-0 transition-opacity group-hover:opacity-100">
                        <RecordIcon className="size-3.5 text-icon-soft-400" />
                      </span>
                    </button>
                  ))}
                </div>
              </div>
            )}
          </section>
        </>
      )}
    </div>
  );
}
