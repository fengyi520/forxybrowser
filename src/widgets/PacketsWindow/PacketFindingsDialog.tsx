import { useCallback, useEffect, useState } from "react";
import { Button, DialogModal, Select } from "@proxyshard/shardx-ui-kit";
import { packetArchiveList, packetFindings, type PacketFinding, type PacketFindingsResult } from "../../entities/packets";
import { AlertIcon, CheckCircleIcon, RefreshIcon } from "../../shared/icons";
import { cn } from "@proxyshard/shardx-ui-kit";

/// 五类信号的展示口径。`severity` 由后端给（error/warn），这里只管文案：
/// kind 是稳定的机器可读值，文案在展示层翻译 —— 跟 error_kind 一个道理。
const KIND_LABEL: Record<string, string> = {
  server_error: "服务端错误",
  request_failed: "请求失败",
  new_domain: "新域名",
  latency_regressed: "延迟劣化",
  request_spike: "请求尖峰",
};

const KIND_HINT: Record<string, string> = {
  server_error: "5xx 响应，通常是上游挂了",
  request_failed: "加载失败（DNS / TLS / 拦截 / 超时）",
  new_domain: "基线里没见过的域名，可能是埋点或灰度端点",
  latency_regressed: "同一个接口比基线慢了一大截",
  request_spike: "同一接口的请求数明显多于基线",
};

/// 扫异常弹窗：不建用例、不写断言，随手问一句「这轮哪里不对劲」。
///
/// 与用例里的 findings 是同一个引擎（`packet_findings::scan`）。不给基线时
/// 只报绝对信号（5xx / 失败请求）；选了归档才做相对判断。
export function PacketFindingsDialog({
  profileId,
  onClose,
}: {
  profileId: string;
  onClose: () => void;
}) {
  const [limit, setLimit] = useState("500");
  const [baseline, setBaseline] = useState("");
  const [archives, setArchives] = useState<{ name: string }[]>([]);
  const [result, setResult] = useState<PacketFindingsResult | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");

  useEffect(() => {
    packetArchiveList()
      .then((r) => setArchives(r.archives ?? []))
      .catch(() => setArchives([]));
  }, []);

  const run = useCallback(async () => {
    setBusy(true);
    setErr("");
    try {
      const r = await packetFindings(profileId, Number(limit) || 500, baseline || undefined);
      setResult(r);
    } catch (e) {
      setErr(String(e));
      setResult(null);
    } finally {
      setBusy(false);
    }
  }, [profileId, limit, baseline]);

  // 打开就扫一次：这个弹窗的用处就是"现在扫一下"，再点一次按钮是多余的。
  useEffect(() => {
    void run();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const findings: PacketFinding[] = result?.findings ?? [];
  const clean = result != null && findings.length === 0;

  return (
    <DialogModal
      open
      onClose={onClose}
      icon={<AlertIcon className="size-5 text-warning-base" />}
      title="扫描异常"
      subtitle="只看信号，不判成败 —— 断言才是硬门槛。给了基线才会比新域名 / 延迟劣化。"
      confirmLabel="关闭"
      onConfirm={onClose}
      hideCancel
      maxWidthClassName="max-w-[620px]"
    >
      <div className="flex flex-col gap-3 py-3">
        <div className="flex flex-wrap items-end gap-2">
          <div className="w-32">
            <Select
              label="扫描条数"
              size="small"
              isSearchable={false}
              value={limit}
              onChange={(v) => setLimit(String(v))}
              options={[
                { value: "200", label: "最近 200 条" },
                { value: "500", label: "最近 500 条" },
                { value: "2000", label: "最近 2000 条" },
                { value: "20000", label: "全部（上限 2 万）" },
              ]}
            />
          </div>
          <div className="w-56">
            <Select
              label="对比基线"
              size="small"
              value={baseline}
              onChange={(v) => setBaseline(String(v))}
              options={[
                { value: "", label: "不对比（只看绝对信号）" },
                ...archives.map((a) => ({ value: a.name, label: a.name })),
              ]}
              isSearchable
            />
          </div>
          <Button
            variant="primary"
            mode="filled"
            size="small"
            isLoading={busy}
            leftIcon={<RefreshIcon className="size-4" />}
            onClick={() => void run()}
          >
            重新扫描
          </Button>
        </div>

        {err && <p className="m-0 text-paragraph-xs text-error-base">扫描失败：{err}</p>}

        {result && (
          <div className="flex flex-wrap items-center gap-2 text-[11px] text-text-sub-600">
            <span>扫描 {result.scanned.toLocaleString()} 条</span>
            <span className={result.errors > 0 ? "text-error-base" : "text-text-soft-400"}>
              {result.errors} 个错误
            </span>
            <span className={result.warnings > 0 ? "text-warning-base" : "text-text-soft-400"}>
              {result.warnings} 个提示
            </span>
            {result.baseline && <span className="text-text-soft-400">对比基线 {result.baseline}</span>}
          </div>
        )}

        {clean && (
          <div className="flex items-center gap-2 rounded-8 bg-success-alpha-10 p-3 ring-1 ring-inset ring-success-alpha-24">
            <CheckCircleIcon className="size-4 shrink-0 text-success-base" />
            <span className="text-[11.5px] text-text-sub-600">
              没扫出异常。注意这只覆盖绝对信号，要判断「变慢了 / 多了新域名」需要选一个基线。
            </span>
          </div>
        )}

        {findings.length > 0 && (
          <div className="flex max-h-[42vh] flex-col gap-1.5 overflow-y-auto">
            {findings.map((f, i) => (
              <div
                key={`${f.kind}-${i}`}
                className={cn(
                  "rounded-8 p-2.5 ring-1 ring-inset",
                  f.severity === "error"
                    ? "bg-error-alpha-10 ring-error-alpha-24"
                    : "bg-warning-alpha-10 ring-warning-alpha-24",
                )}
              >
                <div className="flex items-center gap-1.5">
                  <AlertIcon
                    className={cn(
                      "size-3.5 shrink-0",
                      f.severity === "error" ? "text-error-base" : "text-warning-base",
                    )}
                  />
                  <span
                    className={cn(
                      "text-[11px] font-semibold",
                      f.severity === "error" ? "text-error-base" : "text-warning-base",
                    )}
                  >
                    {KIND_LABEL[f.kind] ?? f.kind}
                  </span>
                  <span className="truncate text-[10.5px] text-text-soft-400">
                    {KIND_HINT[f.kind] ?? ""}
                  </span>
                </div>
                <p className="m-0 mt-1 break-all text-[11px] text-text-sub-600">{f.detail}</p>
                {f.url && (
                  <code className="mono mt-0.5 block truncate text-[10.5px] text-text-soft-400" title={f.url}>
                    {f.url}
                  </code>
                )}
              </div>
            ))}
          </div>
        )}
      </div>
    </DialogModal>
  );
}
