import { useEffect, useState } from "react";
import { Button, Input, Select } from "@proxyshard/shardx-ui-kit";
import { SettingsCard } from "../../../shared/ui/SettingsCard";
import { toast } from "../../../shared/model/toast";
import { useT } from "../../../shared/i18n";
import {
  captchaPrefsGet,
  captchaPrefsSet,
  captchaProviders,
  captchaTest,
  type CaptchaPrefsView,
  type CaptchaProviderInfo,
} from "../../../entities/captcha";

const TEST_KINDS = [
  { value: "recaptchav2", label: "reCAPTCHA v2" },
  { value: "recaptchav3", label: "reCAPTCHA v3" },
  { value: "hcaptcha", label: "hCaptcha" },
  { value: "turnstile", label: "Cloudflare Turnstile" },
  { value: "text", label: "图形字符码（需传 base64 图片）" },
];

/// 打码平台（Captcha pipeline · M0）配置卡片：key 走 vault 加密存储（独立
/// 于 settings.json，避免两处竞争）；回显的是 mask 值，保存时空值 /
/// "masked:" 前缀会被后端忽略，不会把掩码写回。
export function CaptchaSettingsCard() {
  const t = useT();
  const [providers, setProviders] = useState<CaptchaProviderInfo[]>([]);
  const [prefs, setPrefs] = useState<CaptchaPrefsView | null>(null);
  const [keys, setKeys] = useState<Record<string, string>>({});
  const [timeoutSecs, setTimeoutSecs] = useState(90);
  const [saving, setSaving] = useState(false);
  const [loadErr, setLoadErr] = useState<string | null>(null);
  // test form
  const [tProvider, setTProvider] = useState("");
  const [tKind, setTKind] = useState("recaptchav2");
  const [tSiteKey, setTSiteKey] = useState("");
  const [tPageUrl, setTPageUrl] = useState("");
  const [tImageB64, setTImageB64] = useState("");
  const [testing, setTesting] = useState(false);
  const [testOut, setTestOut] = useState<string | null>(null);

  const refresh = () => {
    setLoadErr(null);
    Promise.all([captchaProviders(), captchaPrefsGet()])
      .then(([ps, p]) => {
        setProviders(ps);
        setPrefs(p);
        setKeys(p.keys);
        setTimeoutSecs(p.timeout_secs);
        if (!tProvider && ps.length > 0) setTProvider(ps[0].id);
      })
      .catch((e) => setLoadErr(String(e)));
  };
  useEffect(() => { refresh(); }, []);

  const save = async () => {
    setSaving(true);
    try {
      const out = await captchaPrefsSet({ timeout_secs: timeoutSecs, keys });
      setPrefs(out);
      setKeys(out.keys);
      setTimeoutSecs(out.timeout_secs);
      toast.ok(t("Saved"));
    } catch (e) {
      toast.err(String(e));
    } finally {
      setSaving(false);
    }
  };

  const runTest = async () => {
    const task: Record<string, unknown> = { kind: tKind };
    if (tKind === "text") {
      task.image = tImageB64.trim();
    } else {
      task.site_key = tSiteKey.trim();
      task.page_url = tPageUrl.trim();
    }
    setTesting(true);
    setTestOut(null);
    try {
      const r = await captchaTest(tProvider, task as never);
      setTestOut(`✅ ${r.kind} · ${r.took_ms} ms · source ${r.source} · ${r.value.slice(0, 80)}${r.value.length > 80 ? "…" : ""}`);
    } catch (e) {
      setTestOut(`❌ ${String(e)}`);
    } finally {
      setTesting(false);
    }
  };

  const pipelineLabel = prefs && prefs.pipeline_order.length > 0
    ? prefs.pipeline_order.join(" → ")
    : (providers.map((p) => p.id).join(" → "));

  return (
    <SettingsCard title={t("Captcha pipeline (打码平台)")}>
      <p className="m-0 mb-2 text-paragraph-xs text-text-soft-400">
        {t("Keys are sealed in a vault-sealed captcha.json (independent of settings.json). Token kinds solve automatically during protocol replay and return {{captcha}} into the variable pool; verification order follows the pipeline below.")}
      </p>
      {loadErr && <p className="mb-2 text-paragraph-xs text-error-base">{String(loadErr)}</p>}
      <div className="flex flex-col gap-3">
        <div className="rounded-lg border border-stroke-soft-200 bg-bg-weak-50 px-3 py-2 text-label-xs text-text-soft-400">
          {t("Pipeline order")}: {pipelineLabel}
        </div>
        {providers.map((p) => (
          <Input
            key={p.id}
            label={`${p.display} — ${p.id}${p.key_masked ? ` · ${p.key_masked}` : ""}`}
            inputSize="small"
            type="password"
            placeholder={p.key_masked ? p.key_masked : t("API key（vault 加密存储）")}
            value={keys[p.id] ?? ""}
            onChange={(e) => setKeys((k) => ({ ...k, [p.id]: e.target.value }))}
          />
        ))}
        <div className="grid grid-cols-2 gap-3">
          <Input
            label={t("Timeout (s)")}
            inputSize="small"
            type="number"
            value={String(timeoutSecs)}
            onChange={(e) => setTimeoutSecs(Number(e.target.value) || 90)}
          />
          <div className="flex items-end">
            <Button size="small" mode="filled" variant="primary" isLoading={saving} onClick={() => void save()}>
              {t("Save")}
            </Button>
          </div>
        </div>

        <div className="border-t border-stroke-soft-200 pt-3">
          <div className="mb-2 text-label-xs text-text-strong-950">{t("Test a provider")}</div>
          <div className="grid gap-3 lg:grid-cols-2">
            <Select
              label={t("Provider")}
              size="small"
              isSearchable={false}
              value={tProvider}
              onChange={(v) => setTProvider(v || "")}
              options={providers.map((p) => ({ value: p.id, label: p.display }))}
            />
            <Select
              label={t("Kind")}
              size="small"
              isSearchable={false}
              value={tKind}
              onChange={(v) => setTKind(v || "recaptchav2")}
              options={TEST_KINDS}
            />
            {tKind === "text" ? (
              <Input
                label={t("Image base64")}
                inputSize="small"
                placeholder="iVBORw0KGgo…"
                value={tImageB64}
                onChange={(e) => setTImageB64(e.target.value)}
              />
            ) : (
              <>
                <Input
                  label={t("Site key")}
                  inputSize="small"
                  value={tSiteKey}
                  onChange={(e) => setTSiteKey(e.target.value)}
                />
                <Input
                  label={t("Page URL")}
                  inputSize="small"
                  value={tPageUrl}
                  onChange={(e) => setTPageUrl(e.target.value)}
                />
              </>
            )}
          </div>
          <div className="mt-3 flex flex-col gap-2">
            <div className="flex items-center gap-2">
              <Button size="small" mode="stroke" variant="neutral" isLoading={testing} onClick={() => void runTest()}>
                {t("Test now")}
              </Button>
              <span className="text-label-xs text-text-soft-400">
                {t("Sends a real create-task + poll to the provider; network/cost apply.")}
              </span>
            </div>
            {testOut && <p className="m-0 break-all text-paragraph-xs text-text-soft-400">{testOut}</p>}
          </div>
        </div>
      </div>
    </SettingsCard>
  );
}
