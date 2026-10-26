import { useState } from "react";
import { Alert, Button, Input } from "@proxyshard/shardx-ui-kit";
import { packetAnalyze } from "../../entities/packets";
import { settingsGet, settingsSave } from "../../entities/settings";
import type { PacketAnalysis, PacketRecord } from "../../entities/packets";

const ROLE_LABEL: Record<string, string> = {
  常量: "常量",
  环境: "环境",
  时序: "时序",
  下发: "下发",
  计算: "计算",
};

function roleColor(role: string): string {
  switch (role) {
    case "常量":
      return "bg-bg-weak-50 text-text-sub-600 ring-stroke-soft-200";
    case "环境":
      return "bg-primary-alpha-10 text-primary-base ring-primary-alpha-24";
    case "时序":
      return "bg-warning-alpha-10 text-warning-base ring-warning-alpha-24";
    case "下发":
      return "bg-success-alpha-10 text-success-base ring-success-alpha-24";
    case "计算":
      return "bg-error-alpha-10 text-error-base ring-error-alpha-24";
    default:
      return "bg-bg-weak-50 text-text-sub-600 ring-stroke-soft-200";
  }
}

function Section({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <div>
      <div className="text-[10.5px] uppercase tracking-wide text-text-soft-400">{title}</div>
      <div className="mt-1">{children}</div>
    </div>
  );
}

function Bullets({ items, color }: { items: string[]; color?: string }) {
  return (
    <ul className="m-0 flex list-none flex-col gap-1 p-0">
      {items.map((s, i) => (
        <li key={i} className="flex gap-1.5 text-paragraph-xs leading-relaxed text-text-sub-600">
          <span className={`mt-1.5 size-1 shrink-0 rounded-full ${color ?? "bg-text-soft-300"}`} />
          <span className="min-w-0">{s}</span>
        </li>
      ))}
    </ul>
  );
}

/// The AI tab of the detail pane: sends the selected request (masked and
/// truncated server-side) to the configured gateway and renders the structured
/// answer. Requires the "allow packet data to leave the machine" opt-in.
export function PacketAiPanel({ profileId, record }: { profileId: string; record: PacketRecord | null }) {
  const [loading, setLoading] = useState(false);
  const [question, setQuestion] = useState("");
  const [analysis, setAnalysis] = useState<PacketAnalysis | null>(null);
  const [raw, setRaw] = useState("");
  const [error, setError] = useState("");
  /// 一键打开「允许抓包数据外发分析」：这个开关默认关闭，是 AI 分析「配好了
  /// 网关却用不了」最常见的原因，所以错误里直接给一个可点的出口。
  const [enabling, setEnabling] = useState(false);
  const gateOff = error.includes("外发分析已关闭");

  const run = async () => {
    if (!record) return;
    setLoading(true);
    setError("");
    try {
      const res = await packetAnalyze(profileId, [record.id], question.trim() || undefined);
      setAnalysis(res.analysis ?? null);
      setRaw(res.raw ?? "");
    } catch (e) {
      setError(String(e));
      setAnalysis(null);
    } finally {
      setLoading(false);
    }
  };

  const enableAndRetry = async () => {
    setEnabling(true);
    try {
      const s = await settingsGet();
      await settingsSave({ ...s, ai_packet_analysis: true });
      setError("");
      await run();
    } catch (e) {
      setError(String(e));
    } finally {
      setEnabling(false);
    }
  };

  if (!record) {
    return <p className="m-0 text-paragraph-xs text-text-soft-400">选中一条请求后即可分析。</p>;
  }

  return (
    <div className="flex flex-col gap-3">
      <p className="m-0 text-paragraph-xs leading-relaxed text-text-soft-400">
        分析前会脱敏（Cookie / Authorization / token 类值只保留前后 4 位），响应体最多送 2 KB。
        需要设置 → AI 中开启「允许抓包数据外发分析」并配置网关。
      </p>

      <Input
        inputSize="small"
        placeholder="可选：追问一个问题，例如「这个签名怎么算的」"
        value={question}
        onChange={(e) => setQuestion(e.target.value)}
      />

      <Button variant="primary" mode="filled" size="small" isLoading={loading} onClick={() => void run()}>
        {analysis ? "重新分析" : "开始分析"}
      </Button>

      {error &&
        (gateOff ? (
          <div className="flex flex-col gap-2 rounded-lg bg-warning-alpha-10 p-2.5 ring-1 ring-inset ring-warning-alpha-24">
            <span className="text-paragraph-xs leading-relaxed text-text-sub-600">{error}</span>
            <Button
              variant="primary"
              mode="filled"
              size="small"
              isLoading={enabling}
              onClick={() => void enableAndRetry()}
            >
              开启并重试
            </Button>
          </div>
        ) : (
          <Alert status="error" title={error} />
        ))}

      {analysis && (
        <div className="flex flex-col gap-3">
          {analysis.kind && (
            <span className="w-fit rounded-[4px] bg-primary-alpha-10 px-1.5 py-px text-[10.5px] font-medium text-primary-base ring-1 ring-inset ring-primary-alpha-24">
              {analysis.kind}
            </span>
          )}
          {analysis.summary && (
            <p className="m-0 text-paragraph-xs leading-relaxed text-text-strong-950">{analysis.summary}</p>
          )}

          {analysis.params && analysis.params.length > 0 && (
            <Section title="参数分类">
              <div className="flex flex-col divide-y divide-stroke-soft-200">
                {analysis.params.map((p, i) => (
                  <div key={i} className="flex items-start gap-2 py-1.5">
                    <span className="min-w-0 shrink-0 font-mono text-[11px] text-text-strong-950">{p.name}</span>
                    <span
                      className={`shrink-0 rounded-[4px] px-1 py-px text-[10px] ring-1 ring-inset ${
                        roleColor(p.role)
                      }`}
                    >
                      {ROLE_LABEL[p.role] ?? p.role}
                    </span>
                    <span className="min-w-0 text-[11px] leading-relaxed text-text-sub-600">{p.note}</span>
                  </div>
                ))}
              </div>
            </Section>
          )}

          {analysis.signature && (
            <Section title="签名推断">
              <pre className="m-0 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-bg-weak-50 p-2.5 font-mono text-[10.5px] leading-relaxed text-text-sub-600">
                {analysis.signature}
              </pre>
            </Section>
          )}

          {analysis.chain && analysis.chain.length > 0 && (
            <Section title="变量传递链">
              <pre className="m-0 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-bg-weak-50 p-2.5 font-mono text-[10.5px] leading-relaxed text-text-sub-600">
                {analysis.chain.join("\n")}
              </pre>
            </Section>
          )}

          {analysis.risks && analysis.risks.length > 0 && (
            <Section title="风控提示">
              <Bullets items={analysis.risks} color="bg-warning-base" />
            </Section>
          )}

          {analysis.replay_hints && analysis.replay_hints.length > 0 && (
            <Section title="重放注意">
              <Bullets items={analysis.replay_hints} />
            </Section>
          )}

          {!analysis.params && !analysis.summary && raw && (
            <Section title="原始输出">
              <pre className="m-0 max-h-64 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-bg-weak-50 p-2.5 font-mono text-[10.5px] leading-relaxed text-text-sub-600">
                {raw}
              </pre>
            </Section>
          )}
        </div>
      )}
    </div>
  );
}
