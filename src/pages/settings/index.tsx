import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import { Button, Input, Select, Switch, Textarea, Alert } from "@proxyshard/shardx-ui-kit";
import { RefreshIcon } from "../../shared/icons";
import { SettingsCard } from "../../shared/ui/SettingsCard";
import type { RtUpdate } from "../../shared/types";
import { Topbar } from "../../shared/ui/Topbar";
import { PageHead } from "../../shared/ui/PageHead";
import { CopyField } from "../../shared/ui/CopyField";
import { toast } from "../../shared/model/toast";
import type { Settings, ApiInfo, WebhookTestResult, AiGatewayTestResult, SystemProxyGeo, AgentPrefs, SmsPrefs } from "../../entities/settings";
import { HELPER_KINDS, WEBHOOK_EVENTS } from "../../entities/settings";
import {
  settingsGet,
  settingsSave,
  systemProxyDetect,
  systemProxyGeo,
  apiInfo,
  webhookTest,
  aiGatewayTest,
} from "../../entities/settings";
import { DataRootCard } from "../../features/manage-profiles/ui/DataRootCard";
import { AgentDocsCard } from "../../features/agent-docs/ui/AgentDocsCard";
import { useT } from "../../shared/i18n";
import { useLang, type Lang } from "../../shared/i18n/store";

/// Current version and a manual update check. It lives on this page rather
/// than the sidebar: it is a setting, not a section of its own.
function VersionCard() {
  const t = useT();
  const [info, setInfo] = useState<RtUpdate | null>(null);
  const [checking, setChecking] = useState(false);

  const check = () => {
    setChecking(true);
    invoke<RtUpdate>("launcher_update_check")
      .then(setInfo)
      .catch(() => setInfo(null))
      .finally(() => setChecking(false));
  };
  useEffect(() => { check(); }, []);

  return (
    <div className="flex flex-wrap items-center justify-between gap-3">
      <div className="flex flex-col">
        <span className="text-label-xs text-text-strong-950">
          {info ? `Forxy v${info.current}` : "Forxy v\u2026"}
        </span>
        <span className="text-paragraph-xs text-text-soft-400">
          {info === null
            ? t("Checking\u2026")
            : info.update_available
              ? t("Update available \u2192 {v}", { v: String(info.latest) })
              : info.latest
                ? t("You are on the latest version.")
                : t("Could not read the release feed.")}
        </span>
      </div>
      <div className="flex items-center gap-2">
        <Button
          variant="neutral"
          mode="stroke"
          size="small"
          leftIcon={<RefreshIcon className="size-4" />}
          isLoading={checking}
          onClick={check}
        >
          {t("Check for updates")}
        </Button>
        {info?.update_available && info.release_url && (
          <Button
            variant="primary"
            mode="filled"
            size="small"
            onClick={() => { openUrl(info.release_url as string).catch(() => {}); }}
          >
            {t("Open release page")}
          </Button>
        )}
      </div>
    </div>
  );
}

/// 全局公共缓存白名单：决定哪些 CDN 静态资源会被缓存并跨项目复用。
/// 默认覆盖 ChatGPT 系 CDN；把其他网站的静态 CDN 域名加进来，即可让
/// 那些网站的登录页/首页资源也跨项目复用（首次下载、后续命中）。
function CacheWhitelistCard() {
  const t = useT();
  const [prefixes, setPrefixes] = useState<string[]>([]);
  const [defaults, setDefaults] = useState<string[]>([]);
  /// 自动学习到的目录（与手填那部分分开显示，可单条忘掉/整体清空）。
  const [learned, setLearned] = useState<string[]>([]);
  const [autoLearn, setAutoLearn] = useState(true);
  /// 公共缓存总开关 + 共享作用域。跨账号共享同一份 bundle = 聚类信号，
  /// 批量注册场景必须用 per-profile 作用域。
  const [cacheEnabled, setCacheEnabled] = useState(true);
  const [scope, setScope] = useState<"global" | "profile">("profile");
  const [busy, setBusy] = useState(false);
  const [draft, setDraft] = useState("");

  const load = useCallback(async () => {
    try {
      const r = await invoke<{
        prefixes: string[];
        defaults: string[];
        learned_prefixes?: string[];
        auto_learn?: boolean;
        enabled?: boolean;
        scope?: "global" | "profile";
      }>("cache_whitelist_list");
      setPrefixes(r.prefixes ?? []);
      setDefaults(r.defaults ?? []);
      setLearned(r.learned_prefixes ?? []);
      setAutoLearn(r.auto_learn ?? true);
      setCacheEnabled(r.enabled ?? true);
      setScope(r.scope ?? "profile");
    } catch (e) {
      toast.err(String(e));
    }
  }, []);
  useEffect(() => { void load(); }, [load]);

  const apply = async (next: string[]) => {
    setBusy(true);
    try {
      await invoke("cache_whitelist_set", { prefixes: next });
      await load();
      toast.ok(t("Cache whitelist updated"));
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  const addPrefix = async () => {
    const p = draft.trim();
    if (!p) return;
    if (!p.startsWith("https://") || !p.slice("https://".length).split("/")[0].includes(".")) {
      toast.err(t("Prefix must start with https:// and contain a valid domain"));
      return;
    }
    if (prefixes.includes(p)) {
      toast.err(t("Prefix already in the list"));
      return;
    }
    setDraft("");
    await apply([...prefixes, p]);
  };

  const removePrefix = async (p: string) => {
    await apply(prefixes.filter((x) => x !== p));
  };

  const toggleAutoLearn = async (on: boolean) => {
    setBusy(true);
    setAutoLearn(on);
    try {
      await invoke("cache_whitelist_auto_learn", { enabled: on });
      toast.ok(on ? t("Auto-learn enabled") : t("Auto-learn disabled"));
    } catch (e) {
      setAutoLearn(!on);
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  /// 公共缓存总开关。关掉之后静态资源恢复并发预取与浏览器自身的 HTTP 缓存
  /// 查找 —— 与原生 Chrome 一致，代价是每个环境都要重下资源。
  const toggleCacheEnabled = async (on: boolean) => {
    setBusy(true);
    setCacheEnabled(on);
    try {
      await invoke("cache_whitelist_enabled", { enabled: on });
      toast.ok(on ? t("Public cache enabled") : t("Public cache disabled"));
    } catch (e) {
      setCacheEnabled(!on);
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  /// 共享作用域。ChatGPT 的 bundle 按 A/B 实验组编译，跨账号共用一份 =
  /// 服务端一眼看出是同一批账号，所以批量注册必须用 per profile。
  const changeScope = async (next: "global" | "profile") => {
    setBusy(true);
    try {
      await invoke("cache_whitelist_scope", { scope: next });
      setScope(next);
      toast.ok(t("Cache sharing scope updated"));
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  const forgetLearned = async (p: string) => {
    setBusy(true);
    try {
      await invoke("cache_whitelist_forget", { prefix: p });
      await load();
      toast.ok(t("Forgot learned prefix"));
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  const clearLearned = async () => {
    setBusy(true);
    try {
      await invoke("cache_whitelist_clear_learned");
      await load();
      toast.ok(t("Learned prefixes cleared"));
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  /// 把自动学到的目录"转正"成手填条目（学习列表被清掉后仍然生效）。
  const promoteLearned = async (p: string) => {
    if (prefixes.includes(p)) return;
    await apply([...prefixes, p]);
    await forgetLearned(p);
  };

  const resetAll = async () => {
    setBusy(true);
    try {
      await invoke("cache_whitelist_reset");
      await load();
      toast.ok(t("Cache whitelist restored to defaults"));
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="flex flex-col gap-3">
      <p className="m-0 text-paragraph-xs text-text-soft-400">
        {t("Only GET requests under these prefixes are cached into the cross-project global cache and served without network on later visits. Add another website's static CDN prefix (e.g. https://cdn.example.com/) to reuse its login/home assets across projects. Login-state responses and dynamic APIs are never cached.")}
      </p>

      <ul className="m-0 flex list-none flex-col gap-1.5 p-0">
        {prefixes.map((p) => (
          <li key={p} className="flex items-center gap-2 rounded-lg bg-bg-weak-50 px-2.5 py-1.5 ring-1 ring-inset ring-stroke-soft-200">
            <span className="min-w-0 flex-1 truncate font-mono text-paragraph-xs text-text-strong-900">{p}</span>
            {defaults.includes(p) && (
              <span className="shrink-0 rounded bg-bg-strong-900 px-1.5 py-0.5 text-[10px] font-medium text-text-soft-400">
                {t("default")}
              </span>
            )}
            <Button
              variant="neutral" mode="ghost" size="xsmall"
              disabled={busy}
              onClick={() => void removePrefix(p)}
            >
              {t("Remove")}
            </Button>
          </li>
        ))}
        {prefixes.length === 0 && (
          <li className="rounded-lg bg-bg-weak-50 px-2.5 py-2 text-paragraph-xs text-text-soft-400">
            {t("No prefixes — global cache disabled.")}
          </li>
        )}
      </ul>

      <div className="flex items-end gap-2">
        <div className="min-w-0 flex-1">
          <Input
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={(e) => { if (e.key === "Enter") void addPrefix(); }}
            placeholder="https://cdn.example.com/"
          />
        </div>
        <Button
          variant="primary" mode="filled" size="small"
          isLoading={busy}
          disabled={!draft.trim()}
          onClick={() => void addPrefix()}
        >
          {t("Add")}
        </Button>
        <Button
          variant="neutral" mode="stroke" size="small"
          isLoading={busy}
          onClick={() => void resetAll()}
        >
          {t("Restore defaults")}
        </Button>
      </div>

      {/* ---- 总开关 + 共享作用域：省流与「不被识别」之间的取舍 ---- */}
      <div className="mt-1 border-t border-stroke-soft-200 pt-3">
        <Switch
          label={t("Enable public cache")}
          checked={cacheEnabled}
          onChange={(on) => void toggleCacheEnabled(on)}
        />
        <p className="m-0 mt-1 text-[10.5px] leading-relaxed text-text-soft-400">
          {t("When off, nothing is cached or replayed and no interception is attached to those assets — static resources load concurrently again and hit the browser's own HTTP cache, exactly like a real browser. It costs traffic (every environment re-downloads the assets) but removes every difference the cache introduced.")}
        </p>

        <div className="mt-2 flex flex-col gap-1.5">
          <span className="text-subheading-2xs font-medium text-text-soft-400">
            {t("Sharing scope")}
          </span>
          <div className="flex gap-2">
            <Button
              variant={scope === "profile" ? "primary" : "neutral"}
              mode={scope === "profile" ? "filled" : "stroke"}
              size="xsmall"
              disabled={busy || !cacheEnabled}
              onClick={() => void changeScope("profile")}
            >
              {t("Per profile")}
            </Button>
            <Button
              variant={scope === "global" ? "primary" : "neutral"}
              mode={scope === "global" ? "filled" : "stroke"}
              size="xsmall"
              disabled={busy || !cacheEnabled}
              onClick={() => void changeScope("global")}
            >
              {t("Shared across profiles")}
            </Button>
          </div>
          <p className="m-0 mt-1 text-[10.5px] leading-relaxed text-text-soft-400">
            {t("ChatGPT bundles are compiled per A/B experiment, so the file hash encodes the experiment version. Sharing one copy across accounts is a clustering signal — pick per profile for bulk registration.")}
          </p>
        </div>
      </div>

      {/* ---- 自动学习：程序自己把「公开静态目录」收进白名单 ---- */}
      <div className="mt-1 border-t border-stroke-soft-200 pt-3">
        <Switch
          label={t("Auto-learn new static CDN folders")}
          checked={autoLearn}
          onChange={(on) => void toggleAutoLearn(on)}
        />
        <p className="m-0 mt-1 text-[10.5px] leading-relaxed text-text-soft-400">
          {t("On by default. A folder is learned only after two different profiles downloaded static files from it, and only when every response passed the cache gates (static MIME, no session cookie, no no-store, HTTP 200, no query string). Learned folders are cached exactly like the ones added by hand, and can be forgotten at any time — so a site changing its asset path (chatgpt.com/cdn → chatgpt.com/unauth-mweb/assets) is handled automatically instead of re-downloading every run.")}
        </p>

        {learned.length > 0 && (
          <div className="mt-2 flex flex-col gap-1.5">
            <div className="flex items-center justify-between gap-2">
              <span className="text-subheading-2xs font-medium text-text-soft-400">
                {t("Learned folders ({n})", { n: learned.length })}
              </span>
              <Button
                variant="neutral" mode="ghost" size="xsmall"
                disabled={busy}
                onClick={() => void clearLearned()}
              >
                {t("Clear learned")}
              </Button>
            </div>
            <ul className="m-0 flex list-none flex-col gap-1.5 p-0">
              {learned.map((p) => (
                <li
                  key={p}
                  className="flex items-center gap-2 rounded-lg bg-primary-alpha-10 px-2.5 py-1.5 ring-1 ring-inset ring-primary-alpha-24"
                >
                  <span className="min-w-0 flex-1 truncate font-mono text-paragraph-xs text-text-strong-900">
                    {p}
                  </span>
                  <Button
                    variant="neutral" mode="ghost" size="xsmall"
                    disabled={busy}
                    onClick={() => void promoteLearned(p)}
                  >
                    {t("Keep")}
                  </Button>
                  <Button
                    variant="neutral" mode="ghost" size="xsmall"
                    disabled={busy}
                    onClick={() => void forgetLearned(p)}
                  >
                    {t("Forget")}
                  </Button>
                </li>
              ))}
            </ul>
          </div>
        )}
      </div>
    </div>
  );
}

/// The settings page is long enough that one flat scroll stops being
/// navigable, so the cards are grouped under a few categories and only one
/// category renders at a time. The category is local state on purpose: it is
/// a view detail of this page, and putting it in the nav store would let a
/// sidebar click land the user *inside* a category they did not pick.
type SettingsCategory =
  | "general"
  | "network"
  | "agent"
  | "accounts"
  | "environment"
  | "storage"
  | "system";

const SETTINGS_CATEGORIES: { id: SettingsCategory; label: string }[] = [
  { id: "general", label: "General" },
  { id: "network", label: "Network" },
  { id: "agent", label: "AI Assistant" },
  { id: "accounts", label: "Accounts & ops" },
  { id: "environment", label: "Environment" },
  { id: "storage", label: "Storage & backup" },
  { id: "system", label: "System" },
];

export function SettingsPage() {
  const t = useT();
  const lang = useLang((s) => s.lang);
  const setLang = useLang((s) => s.setLang);
  const [cat, setCat] = useState<SettingsCategory>("general");
  const [s, setS] = useState<Settings>({
    browser_path: null,
    theme: "dark",
    language: "zh",
    geo_checker: "ip-api.com",
    screen_resolution_mode: "fingerprint",
    helper_enabled: true,
    helper_triggers: [],
    extra_args: "",
    trim_background_traffic: true,
    disable_component_update: false,
    api_enabled: true,
    api_port: 40325,
    api_log_enabled: true,
    first_screen_enabled: true,
  });
  const [api, setApi] = useState<ApiInfo | null>(null);
  const [sysProxy, setSysProxy] = useState<string | null>(null);
  const [sysGeo, setSysGeo] = useState<SystemProxyGeo | null>(null);
  const [sysGeoErr, setSysGeoErr] = useState<string | null>(null);
  const [sysGeoLoading, setSysGeoLoading] = useState(false);
  const [whTest, setWhTest] = useState<WebhookTestResult | null>(null);
  const [whTesting, setWhTesting] = useState(false);

  // AI gateway probe (test connection + model discovery)
  const [gwTest, setGwTest] = useState<AiGatewayTestResult | null>(null);
  const [gwTestErr, setGwTestErr] = useState("");
  const [gwTesting, setGwTesting] = useState(false);
  const [gwModels, setGwModels] = useState<string[]>([]);
  const [gwModelManual, setGwModelManual] = useState(false);
  const refreshApi = () => apiInfo().then(setApi).catch(() => {});
  /** Probe the exit IP/location the OS proxy hands the world. */
  const runSysGeo = async () => {
    setSysGeoLoading(true);
    setSysGeoErr(null);
    try {
      setSysGeo(await systemProxyGeo());
    } catch (e) {
      setSysGeo(null);
      setSysGeoErr(String(e));
    } finally {
      setSysGeoLoading(false);
    }
  };

  /** Probe the AI gateway upstream with the values currently in the form:
   *  latency + HTTP status for "test", and the /models list for the picker.
   *  An empty API key override falls back to the saved key server-side. */
  const runGatewayTest = async () => {
    setGwTesting(true);
    setGwTestErr("");
    setGwTest(null);
    try {
      const r = await aiGatewayTest(
        s.ai_gateway?.base_url ?? "",
        s.ai_gateway?.api_key ?? "",
      );
      setGwTest(r);
      if (r.models.length > 0) {
        setGwModels(r.models);
        setGwModelManual(false);
      }
    } catch (e) {
      setGwTestErr(String(e));
    } finally {
      setGwTesting(false);
    }
  };

  /** Patch the webhook block, keeping the other fields intact. */
  const setWebhook = (patch: Partial<NonNullable<Settings["webhook"]>>) =>
    setS({
      ...s,
      webhook: {
        enabled: s.webhook?.enabled ?? false,
        channel: s.webhook?.channel ?? "generic",
        url: s.webhook?.url ?? "",
        secret: s.webhook?.secret ?? "",
        serverchan_key: s.webhook?.serverchan_key ?? "",
        pushplus_token: s.webhook?.pushplus_token ?? "",
        wecom_url: s.webhook?.wecom_url ?? "",
        events: s.webhook?.events ?? [],
        timeout_ms: s.webhook?.timeout_ms ?? 5000,
        ...patch,
      },
    });

  /** Patch the agent preferences, keeping the other fields intact. */
  const setAgentPrefs = (patch: Partial<NonNullable<AgentPrefs>>) =>
    setS({
      ...s,
      agent_prefs: {
        language: s.agent_prefs?.language ?? "auto",
        verbosity: s.agent_prefs?.verbosity ?? "normal",
        confirm_before_action: s.agent_prefs?.confirm_before_action ?? true,
        danger_double_confirm: s.agent_prefs?.danger_double_confirm ?? true,
        memory_enabled: s.agent_prefs?.memory_enabled ?? true,
        notifications_enabled: s.agent_prefs?.notifications_enabled ?? true,
        ...patch,
      },
    });

  /** Patch the weekly report schedule, keeping the other fields intact. */
  const setReportSchedule = (patch: Partial<NonNullable<Settings["report_schedule"]>>) =>
    setS({
      ...s,
      report_schedule: {
        enabled: s.report_schedule?.enabled ?? true,
        weekday: s.report_schedule?.weekday ?? 1,
        time: s.report_schedule?.time ?? "09:00",
        ...patch,
      },
    });
  /** Patch the SMS center (接码中心) prefs, keeping the other fields intact. */
  const setSmsPrefs = (patch: Partial<NonNullable<SmsPrefs>>) =>
    setS({
      ...s,
      sms_prefs: {
        provider: s.sms_prefs?.provider ?? "5sim",
        base_url: s.sms_prefs?.base_url ?? "https://5sim.net/v1",
        api_key: s.sms_prefs?.api_key ?? "",
        poll_interval_ms: s.sms_prefs?.poll_interval_ms ?? 3000,
        expiry_secs: s.sms_prefs?.expiry_secs ?? 600,
        ...patch,
      },
    });

  // Auto-save for the whole page. The launcher reads settings from disk on
  // every window launch, so writing on change is all it takes for a new window
  // to pick up the new values — no Save click, no app restart. (A window that
  // is already open cannot swap its network: the engine takes the proxy as a
  // launch flag, which is why that card says so in plain words.)
  //
  // The three secret fields are deliberately left out of the change signal.
  // They are typed character by character, and firing on a half-typed key
  // would persist the partial value. The backend keeps the stored secret when
  // the incoming one is empty, so an auto-save triggered by some *other*
  // field cannot wipe a key either — it just carries the empty string and the
  // backend substitutes the saved one.
  const loaded = useRef(false);
  const saveTimer = useRef<number | undefined>(undefined);
  const [saveState, setSaveState] = useState<"idle" | "saving" | "saved" | "error">("idle");

  useEffect(() => {
    settingsGet().then((v) => {
      setS(v);
      // Let the resulting render settle before enabling auto-save, so the
      // values just read back are not written straight out again.
      requestAnimationFrame(() => { loaded.current = true; });
    });
    refreshApi();
    systemProxyDetect().then(setSysProxy).catch(() => {});
  }, []);

  const changeSig = JSON.stringify([
    s.browser_path, s.theme, s.language, s.geo_checker, s.screen_resolution_mode,
    s.network_mode, s.network_proxy, s.helper_enabled, s.helper_triggers, s.extra_args,
    s.trim_background_traffic, s.disable_component_update,
    s.api_enabled, s.api_port, s.api_log_enabled, s.first_screen_enabled,
    s.camera_enabled, s.ai_gateway, s.agent_prefs, s.report_schedule,
    // webhook and sms carry a secret, so compare them without it
    { ...s.webhook, secret: undefined, serverchan_key: undefined, pushplus_token: undefined },
    { ...s.sms_prefs, api_key: undefined },
  ]);
  useEffect(() => {
    if (!loaded.current) return;
    setSaveState("saving");
    window.clearTimeout(saveTimer.current);
    saveTimer.current = window.setTimeout(() => {
      settingsSave(s)
        .then(() => {
          setSaveState("saved");
          refreshApi();
        })
        .catch(() => setSaveState("error"));
    }, 400);
    return () => window.clearTimeout(saveTimer.current);
    // `s` is read inside the timer; the change signal is the serialised fields.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [changeSig]);

  return (
    <section className="flex min-h-0 flex-col">
      <Topbar crumbs={["System", "Settings"]} />
      <PageHead title={t("Settings")} />

      <div className="flex min-h-0 flex-1 gap-4">
        {/* Category rail. Local to this page — see SETTINGS_CATEGORIES. */}
        <nav className="flex w-[184px] shrink-0 flex-col gap-1">
          {SETTINGS_CATEGORIES.map((c) => (
            <button
              key={c.id}
              type="button"
              onClick={() => setCat(c.id)}
              className={`cursor-pointer rounded-lg border-0 px-2.5 py-[7px] text-left text-label-xs transition-colors ${
                cat === c.id
                  ? "bg-primary-alpha-10 text-primary-base"
                  : "bg-transparent text-text-sub-600 hover:bg-bg-weak-50 hover:text-text-strong-950"
              }`}
            >
              {t(c.label)}
            </button>
          ))}
        </nav>

        <div className="min-w-0 flex-1">
          {cat === "general" && (
            <>
      <SettingsCard title={t("Language settings")}>
        <p className="m-0 mb-2 text-paragraph-xs text-text-soft-400">
          {t("Switch the interface language. Applies immediately.")}
        </p>
        <Select
          label={t("Language")}
          size="small"
          value={lang}
          onChange={(v) => {
            const l = v as Lang;
            setLang(l); // persists + re-renders the whole UI
            setS((prev) => ({ ...prev, language: l })); // keep the form in sync
          }}
          options={[
            { value: "zh", label: "简体中文" },
            { value: "en", label: "English" },
          ]}
        />
      </SettingsCard>
            </>
          )}

          {cat === "network" && (
            <>
      <SettingsCard title={t("Network settings")}>
        <p className="m-0 mb-2 text-paragraph-xs text-text-soft-400">
          {t("The prepend (upstream) proxy for windows that have no proxy of their own. A proxy bound to a profile always wins over this.")}
          <br />
          {t("A proxy with chaining enabled uses this as its prepend hop: traffic goes network environment → proxy → site.")}
        </p>
        <div className="flex flex-col gap-3">
          <Select
            label={t("Network environment")}
            size="small"
            value={s.network_mode ?? "direct"}
            onChange={(v) => setS({ ...s, network_mode: v })}
            options={[
              { value: "direct", label: t("Local network (direct) — chaining off") },
              { value: "system", label: t("System proxy") },
              { value: "custom", label: t("Custom proxy") },
            ]}
          />
          {(s.network_mode ?? "direct") === "system" && (
            <div className="flex flex-col gap-2">
              <p className="m-0 text-paragraph-xs text-text-soft-400">
                {sysProxy
                  ? t("Detected OS proxy: {v}", { v: sysProxy })
                  : t("No OS proxy detected right now — windows will connect directly.")}
              </p>
              {sysProxy && (
                <div className="flex flex-wrap items-center gap-2">
                  <Button
                    variant="neutral"
                    mode="stroke"
                    size="small"
                    isLoading={sysGeoLoading}
                    onClick={runSysGeo}
                  >
                    {t("Test exit IP")}
                  </Button>
                  {sysGeo && (
                    <span className="text-label-xs text-text-strong-950">
                      <span className="font-mono">{sysGeo.ip}</span>
                      {[sysGeo.country, sysGeo.region, sysGeo.city].filter(Boolean).length > 0 && (
                        <> · {[sysGeo.country, sysGeo.region, sysGeo.city].filter(Boolean).join(" / ")}</>
                      )}
                      {sysGeo.isp ? <> · {sysGeo.isp}</> : null}
                    </span>
                  )}
                  {sysGeoErr && <span className="text-label-xs text-error-base">{sysGeoErr}</span>}
                </div>
              )}
            </div>
          )}
          {(s.network_mode ?? "direct") === "custom" && (
            <div className="grid grid-cols-2 gap-3">
              <Select
                label={t("Type")}
                size="small"
                value={s.network_proxy?.kind ?? "socks5"}
                onChange={(v) =>
                  setS({
                    ...s,
                    network_proxy: {
                      kind: v,
                      host: s.network_proxy?.host ?? "",
                      port: s.network_proxy?.port ?? 1080,
                      username: s.network_proxy?.username ?? "",
                      password: s.network_proxy?.password ?? "",
                    },
                  })
                }
                options={[
                  { value: "socks5", label: "SOCKS5" },
                  { value: "http", label: "HTTP" },
                  { value: "https", label: "HTTPS" },
                ]}
              />
              <Input
                label={t("Host")}
                inputSize="small"
                value={s.network_proxy?.host ?? ""}
                onChange={(e) =>
                  setS({
                    ...s,
                    network_proxy: {
                      kind: s.network_proxy?.kind ?? "socks5",
                      host: e.target.value,
                      port: s.network_proxy?.port ?? 1080,
                      username: s.network_proxy?.username ?? "",
                      password: s.network_proxy?.password ?? "",
                    },
                  })
                }
                placeholder="127.0.0.1"
              />
              <Input
                label={t("Port")}
                inputSize="small"
                type="number"
                value={s.network_proxy?.port ?? 1080}
                onChange={(e) =>
                  setS({
                    ...s,
                    network_proxy: {
                      kind: s.network_proxy?.kind ?? "socks5",
                      host: s.network_proxy?.host ?? "",
                      port: Number(e.target.value) || 0,
                      username: s.network_proxy?.username ?? "",
                      password: s.network_proxy?.password ?? "",
                    },
                  })
                }
                placeholder="1080"
              />
              <Input
                label={t("Username")}
                inputSize="small"
                value={s.network_proxy?.username ?? ""}
                onChange={(e) =>
                  setS({
                    ...s,
                    network_proxy: {
                      kind: s.network_proxy?.kind ?? "socks5",
                      host: s.network_proxy?.host ?? "",
                      port: s.network_proxy?.port ?? 1080,
                      username: e.target.value,
                      password: s.network_proxy?.password ?? "",
                    },
                  })
                }
              />
              <Input
                label={t("Password")}
                inputSize="small"
                type="password"
                value={s.network_proxy?.password ?? ""}
                onChange={(e) =>
                  setS({
                    ...s,
                    network_proxy: {
                      kind: s.network_proxy?.kind ?? "socks5",
                      host: s.network_proxy?.host ?? "",
                      port: s.network_proxy?.port ?? 1080,
                      username: s.network_proxy?.username ?? "",
                      password: e.target.value,
                    },
                  })
                }
              />
            </div>
          )}
          <p className="m-0 text-paragraph-xs text-text-soft-400">
            {t("Saved automatically. New windows use it right away; a window that is already open keeps its connection until you reopen it.")}
          </p>
        </div>
      </SettingsCard>
      <SettingsCard title={t("Proxy geo checker")}>
        <p className="m-0 mb-2 text-paragraph-xs text-text-soft-400">
          {t("Which free public IP-geo service to hit when you press the proxy Test button. All three are no-key, rate-limited.")}
        </p>
        <Select
          label={t("Provider")}
          size="small"
          value={s.geo_checker ?? "ip-api.com"}
          onChange={(v) => setS({ ...s, geo_checker: v })}
          options={[
            { value: "ip-api.com", label: "ip-api.com (45 req/min, HTTP)" },
            { value: "ipapi.co", label: "ipapi.co (1k/day, HTTPS)" },
            { value: "ipwho.is", label: "ipwho.is (10k/month, HTTPS)" },
            { value: "ippure", label: "IPPure (my.ippure.com, HTTPS)" },
          ]}
        />
      </SettingsCard>
            </>
          )}

          {cat === "agent" && (
            <>
      <SettingsCard title={t("AI gateway (OpenAI protocol)")}>
        <p className="m-0 mb-2 text-paragraph-xs text-text-soft-400">
          {t("Serves an OpenAI-compatible /v1/chat/completions whose built-in tools manage profiles and drive a CDP browser. Point any OpenAI-protocol client at this app — the gateway runs the tool loop server-side. The upstream is any chat-completions provider, e.g. your existing relay.")}
        </p>
        <div className="flex flex-col gap-3">
          <Switch
            label={t("Enable AI gateway")}
            checked={s.ai_gateway?.enabled ?? false}
            onChange={(checked) =>
              setS({
                ...s,
                ai_gateway: {
                  enabled: checked,
                  base_url: s.ai_gateway?.base_url ?? "",
                  api_key: s.ai_gateway?.api_key ?? "",
                  model: s.ai_gateway?.model ?? "",
                },
              })
            }
          />
          {(s.ai_gateway?.enabled ?? false) && (
            <>
              <Input
                label={t("Upstream base URL")}
                inputSize="small"
                value={s.ai_gateway?.base_url ?? ""}
                onChange={(e) =>
                  setS({
                    ...s,
                    ai_gateway: {
                      enabled: s.ai_gateway?.enabled ?? true,
                      base_url: e.target.value,
                      api_key: s.ai_gateway?.api_key ?? "",
                      model: s.ai_gateway?.model ?? "",
                    },
                  })
                }
                placeholder="https://api.openai.com/v1"
              />
              <Input
                label={t("Upstream API key")}
                inputSize="small"
                type="password"
                value={s.ai_gateway?.api_key ?? ""}
                onChange={(e) =>
                  setS({
                    ...s,
                    ai_gateway: {
                      enabled: s.ai_gateway?.enabled ?? true,
                      base_url: s.ai_gateway?.base_url ?? "",
                      api_key: e.target.value,
                      model: s.ai_gateway?.model ?? "",
                    },
                  })
                }
                placeholder={t("Leave empty to keep the saved key")}
              />
              {gwModels.length > 0 && !gwModelManual ? (
                <Select
                  label={t("Model")}
                  size="small"
                  isSearchable
                  searchPlaceholder={t("Search models")}
                  placeholder={t("Pick a model")}
                  value={s.ai_gateway?.model || undefined}
                  onChange={(v) =>
                    setS({
                      ...s,
                      ai_gateway: {
                        enabled: s.ai_gateway?.enabled ?? true,
                        base_url: s.ai_gateway?.base_url ?? "",
                        api_key: s.ai_gateway?.api_key ?? "",
                        model: v,
                      },
                    })
                  }
                  options={gwModels.map((m) => ({ value: m, label: m }))}
                />
              ) : (
                <Input
                  label={t("Model")}
                  inputSize="small"
                  value={s.ai_gateway?.model ?? ""}
                  onChange={(e) =>
                    setS({
                      ...s,
                      ai_gateway: {
                        enabled: s.ai_gateway?.enabled ?? true,
                        base_url: s.ai_gateway?.base_url ?? "",
                        api_key: s.ai_gateway?.api_key ?? "",
                        model: e.target.value,
                      },
                    })
                  }
                  placeholder="gpt-4o-mini"
                />
              )}
              {gwModels.length > 0 && (
                <button
                  type="button"
                  className="cursor-pointer self-start text-label-xs text-text-sub-600 hover:text-text-strong-950"
                  onClick={() => setGwModelManual(!gwModelManual)}
                >
                  {gwModelManual
                    ? t("Pick from the fetched list")
                    : t("Type a model id manually")}
                </button>
              )}
              <div className="flex flex-wrap items-center gap-2">
                <Button
                  variant="neutral"
                  mode="stroke"
                  size="small"
                  isLoading={gwTesting}
                  onClick={() => void runGatewayTest()}
                >
                  {t("Test connection")}
                </Button>
                <Button
                  variant="neutral"
                  mode="stroke"
                  size="small"
                  isLoading={gwTesting}
                  onClick={() => void runGatewayTest()}
                >
                  {t("Fetch models")}
                </Button>
                <span className="text-label-2xs text-text-soft-400">
                  {t("Probes GET /models on the upstream. Relays without that endpoint report an error — type the model id manually in that case.")}
                </span>
              </div>
              {gwTestErr && <Alert status="error" title={gwTestErr} />}
              {gwTest && !gwTestErr && (
                <Alert
                  status="success"
                  title={
                    gwTest.models.length > 0
                      ? t("Gateway OK · {ms} ms · {n} models", {
                          ms: String(gwTest.latency_ms),
                          n: String(gwTest.models.length),
                        })
                      : t("Gateway reachable, but /models returned no entries.")
                  }
                />
              )}
              <Switch
                label={t("Allow captured traffic to be sent for AI analysis")}
                checked={s.ai_packet_analysis ?? false}
                onChange={(checked) => setS({ ...s, ai_packet_analysis: checked })}
              />
              <p className="m-0 text-[10.5px] leading-relaxed text-text-soft-400">
                {t("Off by default. When on, the packet console's AI analysis may send masked request/response data to the upstream above: Cookie and token values keep only their first and last 4 characters, bodies are capped at 2 KB.")}
              </p>
            </>
          )}
          {api && (
            <>
              <label className="flex flex-col gap-1.5">
                <span className="text-label-xs text-text-sub-600">{t("Client base URL")}</span>
                <CopyField value={`${api.base_url.replace(/\/$/, "")}/v1`} />
              </label>
              <label className="flex flex-col gap-1.5">
                <span className="text-label-xs text-text-sub-600">{t("Client API key")}</span>
                <CopyField value={api.token} secret />
              </label>
              <p className="m-0 text-paragraph-xs text-text-soft-400">
                {t("The client key is the same Bearer token as the Automation API; the model and upstream key come from this page.")}
              </p>
            </>
          )}
        </div>
      </SettingsCard>

      <SettingsCard title={t("AI Assistant preferences")}>
        <p className="m-0 mb-2 text-paragraph-xs text-text-soft-400">
          {t("Baked into the Agent's system prompt and confirmation flow: reply language, how detailed answers are, whether state-changing tools ask before they run, memory, and proactive alerts. The Agent page uses these settings immediately.")}
        </p>
        <div className="flex flex-col gap-3">
          <Select
            label={t("Reply language")}
            size="small"
            value={s.agent_prefs?.language ?? "auto"}
            onChange={(v) => setAgentPrefs({ language: v })}
            options={[
              { value: "auto", label: t("Auto (follow the conversation)") },
              { value: "zh", label: "简体中文" },
              { value: "en", label: "English" },
            ]}
          />
          <Select
            label={t("Response detail")}
            size="small"
            value={s.agent_prefs?.verbosity ?? "normal"}
            onChange={(v) => setAgentPrefs({ verbosity: v })}
            options={[
              { value: "brief", label: t("Brief") },
              { value: "normal", label: t("Normal") },
              { value: "detailed", label: t("Detailed") },
            ]}
          />
          <Switch
            label={t("Confirm before state-changing actions")}
            checked={s.agent_prefs?.confirm_before_action ?? true}
            onChange={(checked) => setAgentPrefs({ confirm_before_action: checked })}
          />
          <Switch
            label={t("Double-confirm destructive actions")}
            checked={s.agent_prefs?.danger_double_confirm ?? true}
            onChange={(checked) => setAgentPrefs({ danger_double_confirm: checked })}
          />
          <Switch
            label={t("Cross-session memory")}
            checked={s.agent_prefs?.memory_enabled ?? true}
            onChange={(checked) => setAgentPrefs({ memory_enabled: checked })}
          />
          <Switch
            label={t("Proactive alerts (cookie expiry / failing proxy)")}
            checked={s.agent_prefs?.notifications_enabled ?? true}
            onChange={(checked) => setAgentPrefs({ notifications_enabled: checked })}
          />
        </div>
      </SettingsCard>

      <SettingsCard title={t("Agent documentation index")}>
        <AgentDocsCard />
      </SettingsCard>
            </>
          )}

          {cat === "accounts" && (
            <>
      <SettingsCard title={t("Weekly report schedule")}>
        <p className="m-0 mb-2 text-paragraph-xs text-text-soft-400">
          {t("The launcher auto-generates and pushes the weekly 养号 report at the chosen weekday/time. The first tick at or after that time fires once per ISO week; app restarts re-arm it.")}
        </p>
        <div className="flex flex-col gap-3">
          <Switch
            label={t("Enable scheduled weekly report")}
            checked={s.report_schedule?.enabled ?? true}
            onChange={(checked) => setReportSchedule({ enabled: checked })}
          />
          {(s.report_schedule?.enabled ?? true) && (
            <div className="flex flex-wrap items-end gap-3">
              <Select
                label={t("Weekday")}
                size="small"
                value={String(s.report_schedule?.weekday ?? 1)}
                onChange={(v) => setReportSchedule({ weekday: Number(v) || 1 })}
                options={[
                  { value: "1", label: t("Monday") },
                  { value: "2", label: t("Tuesday") },
                  { value: "3", label: t("Wednesday") },
                  { value: "4", label: t("Thursday") },
                  { value: "5", label: t("Friday") },
                  { value: "6", label: t("Saturday") },
                  { value: "7", label: t("Sunday") },
                ]}
              />
              <Input
                label={t("Time (HH:MM)")}
                inputSize="small"
                value={s.report_schedule?.time ?? "09:00"}
                onChange={(e) => {
                  const v = e.target.value || "09:00";
                  setReportSchedule({ time: v });
                }}
                placeholder="09:00"
              />
            </div>
          )}
        </div>
      </SettingsCard>

      <SettingsCard title={t("SMS center (verification codes)")}>
        <p className="m-0 mb-2 text-paragraph-xs text-text-soft-400">
          {t("Connects the built-in SMS center to a 5sim account. The API key is sealed with the rest of settings.json; leave the field empty to keep the saved key.")}
        </p>
        <div className="flex flex-col gap-3">
          <Input
            label={t("Provider")}
            inputSize="small"
            value={s.sms_prefs?.provider ?? "5sim"}
            onChange={(e) => setSmsPrefs({ provider: e.target.value || "5sim" })}
            placeholder="5sim"
          />
          <Input
            label={t("API base URL")}
            inputSize="small"
            value={s.sms_prefs?.base_url ?? "https://5sim.net/v1"}
            onChange={(e) => setSmsPrefs({ base_url: e.target.value })}
            placeholder="https://5sim.net/v1"
          />
          <Input
            label={t("API key")}
            inputSize="small"
            type="password"
            value={s.sms_prefs?.api_key ?? ""}
            onChange={(e) => setSmsPrefs({ api_key: e.target.value })}
            placeholder={t("Leave empty to keep the saved key")}
          />
          <div className="grid grid-cols-2 gap-3">
            <Input
              label={t("Poll interval (ms)")}
              inputSize="small"
              type="number"
              value={String(s.sms_prefs?.poll_interval_ms ?? 3000)}
              onChange={(e) => setSmsPrefs({ poll_interval_ms: Number(e.target.value) || 3000 })}
            />
            <Input
              label={t("Order expiry (s)")}
              inputSize="small"
              type="number"
              value={String(s.sms_prefs?.expiry_secs ?? 600)}
              onChange={(e) => setSmsPrefs({ expiry_secs: Number(e.target.value) || 600 })}
            />
          </div>
          <p className="m-0 text-paragraph-xs text-text-soft-400">
            {t("Saved automatically. Takes effect immediately — the SMS center re-reads prefs on every request.")}
          </p>
        </div>
      </SettingsCard>

      <SettingsCard title={t("Webhook notifications")}>
        <p className="m-0 mb-2 text-paragraph-xs text-text-soft-400">
          {t("POSTs a signed JSON envelope to your endpoint whenever something notable happens — profile launch success / failure / exit, cookies robot lifecycle, engine install. The empty event list subscribes to everything. This is the heartbeat your automation dashboard reads instead of parsing local logs.")}
          <br />
          {t("Events never block the launcher: one POST with a single retry, fire-and-forget.")}
        </p>
        <div className="flex flex-col gap-3">
          <Switch
            label={t("Enable webhook notifications")}
            checked={s.webhook?.enabled ?? false}
            onChange={(checked) => setWebhook({ enabled: checked })}
          />
          {(s.webhook?.enabled ?? false) && (
            <>
              <Select
                label={t("Delivery channel")}
                size="small"
                value={s.webhook?.channel ?? "generic"}
                onChange={(v) => setWebhook({ channel: v })}
                options={[
                  { value: "generic", label: t("Generic webhook (JSON envelope)") },
                  { value: "wecom_group", label: t("WeCom group robot (企业微信群机器人)") },
                  { value: "serverchan", label: t("Server酱 (SendKey)") },
                  { value: "pushplus", label: t("Pushplus (token)") },
                ]}
              />
              {(s.webhook?.channel ?? "generic") === "generic" && (
                <>
                  <Input
                    label={t("Webhook URL")}
                    inputSize="small"
                    value={s.webhook?.url ?? ""}
                    onChange={(e) => setWebhook({ url: e.target.value })}
                    placeholder="https://example.com/hooks/forxy"
                  />
                  <Input
                    label={t("Signing secret (optional)")}
                    inputSize="small"
                    type="password"
                    value={s.webhook?.secret ?? ""}
                    onChange={(e) => setWebhook({ secret: e.target.value })}
                    placeholder={t("HMAC-SHA256 — sent as X-Forxy-Signature")}
                  />
                </>
              )}
              {(s.webhook?.channel ?? "generic") === "wecom_group" && (
                <Input
                  label={t("WeCom group robot webhook")}
                  inputSize="small"
                  value={s.webhook?.wecom_url ?? ""}
                  onChange={(e) => setWebhook({ wecom_url: e.target.value })}
                  placeholder="https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=…"
                />
              )}
              {(s.webhook?.channel ?? "generic") === "serverchan" && (
                <Input
                  label={t("Server酱 SendKey")}
                  inputSize="small"
                  type="password"
                  value={s.webhook?.serverchan_key ?? ""}
                  onChange={(e) => setWebhook({ serverchan_key: e.target.value })}
                  placeholder="SCT…"
                />
              )}
              {(s.webhook?.channel ?? "generic") === "pushplus" && (
                <Input
                  label={t("Pushplus token")}
                  inputSize="small"
                  type="password"
                  value={s.webhook?.pushplus_token ?? ""}
                  onChange={(e) => setWebhook({ pushplus_token: e.target.value })}
                  placeholder="…"
                />
              )}
              <div>
                <div className="mb-1.5 text-label-xs text-text-sub-600">{t("Events")}</div>
                <p className="m-0 mb-2 text-paragraph-xs text-text-soft-400">
                  {t("Nothing selected means every event.")}
                </p>
                <div className="flex flex-wrap gap-1.5">
                  {WEBHOOK_EVENTS.map((ev) => {
                    const picked = (s.webhook?.events ?? []).includes(ev.value);
                    return (
                      <button
                        key={ev.value}
                        type="button"
                        onClick={() => {
                          const cur = s.webhook?.events ?? [];
                          setWebhook({
                            events: picked
                              ? cur.filter((x) => x !== ev.value)
                              : [...cur, ev.value],
                          });
                        }}
                        className={`rounded-6 px-2 py-1 text-paragraph-xs ring-1 ring-inset transition-colors ${
                          picked
                            ? "bg-primary-alpha-10 text-primary-base ring-primary-alpha-24"
                            : "text-text-sub-600 ring-stroke-soft-200 hover:bg-bg-weak-50"
                        }`}
                      >
                        {t(ev.label)}
                      </button>
                    );
                  })}
                </div>
              </div>
              <Input
                label={t("Timeout (ms)")}
                inputSize="small"
                type="number"
                value={String(s.webhook?.timeout_ms ?? 5000)}
                onChange={(e) => setWebhook({ timeout_ms: Math.max(500, Number(e.target.value) || 500) })}
              />
              <div className="flex flex-wrap items-center gap-2.5">
                <Button
                  variant="neutral"
                  mode="stroke"
                  size="small"
                  isLoading={whTesting}
                  onClick={async () => {
                    const cur = s.webhook;
                    if (!cur) return;
                    const ch = cur.channel ?? "generic";
                    const target =
                      ch === "wecom_group"
                        ? cur.wecom_url ?? ""
                        : ch === "serverchan"
                          ? cur.serverchan_key ?? ""
                          : ch === "pushplus"
                            ? cur.pushplus_token ?? ""
                            : cur.url ?? "";
                    if (!target.trim()) {
                      toast.err(t("Webhook target is empty"));
                      return;
                    }
                    setWhTesting(true);
                    try {
                      const res = await webhookTest(
                        {
                          enabled: true,
                          channel: ch,
                          url: cur.url ?? "",
                          secret: cur.secret ?? "",
                          serverchan_key: cur.serverchan_key ?? "",
                          pushplus_token: cur.pushplus_token ?? "",
                          wecom_url: cur.wecom_url ?? "",
                          events: cur.events ?? [],
                          timeout_ms: cur.timeout_ms ?? 5000,
                        },
                        "profile.launched",
                      );
                      setWhTest(res);
                      if (res.ok) toast.ok(t("Webhook delivered — HTTP {v}", { v: String(res.status) }));
                      else toast.err(t("Webhook responded with HTTP {v}", { v: String(res.status) }));
                    } catch (e) {
                      toast.err(String(e));
                    } finally {
                      setWhTesting(false);
                    }
                  }}
                >
                  {t("Test webhook")}
                </Button>
                {whTest && (
                  <span className="text-label-2xs text-text-soft-400">
                    HTTP {whTest.status} · {whTest.body.slice(0, 80) || "—"}
                  </span>
                )}
              </div>
            </>
          )}
        </div>
      </SettingsCard>
            </>
          )}

          {cat === "environment" && (
            <>
      <SettingsCard title={t("Startup first screen")}>
        <p className="m-0 mb-2 text-paragraph-xs text-text-soft-400">
          {t("When a profile window opens, show a dashboard first: software name and version, the active network environment, exit IP/geo, host system and the bound account cookies (domains and counts only). Close it or press the button to start browsing. Off lets windows restore their previous session directly.")}
        </p>
        <Switch
          label={t("Show first screen on launch")}
          checked={s.first_screen_enabled ?? true}
          onChange={(checked) => setS({ ...s, first_screen_enabled: checked })}
        />
      </SettingsCard>

      <SettingsCard title={t("Screen resolution")}>
        <p className="m-0 mb-2 text-paragraph-xs text-text-soft-400">
          {t("From fingerprint reports the screen carried in the bound profile (recommended for anti-detect coherence). Real lets forxybrowser expose the host monitor's actual size.")}
        </p>
        <Select
          label={t("Mode")}
          size="small"
          value={s.screen_resolution_mode ?? "fingerprint"}
          onChange={(v) => setS({ ...s, screen_resolution_mode: v })}
          options={[
            { value: "fingerprint", label: t("From fingerprint") },
            { value: "real", label: t("Real (host monitor)") },
          ]}
        />
      </SettingsCard>

      <SettingsCard title={t("Shard Helper")}>
        <p className="m-0 mb-2 text-paragraph-xs text-text-soft-400">
          {t("Watches each page for fields a generated identity fits — names, email, phone, date of birth — and offers to fill them. It only ever offers: nothing is typed until you press the button on the panel that appears. Values come from the profile's own language, and go in through the same human typing the rest of the browser uses.")}
          <br />
          {t("Never runs on a synchronised launch. In a group whatever you type in one window is mirrored into the others already, so a helper per window would find the same form ten times and offer ten prompts for one page.")}
        </p>
        <div className="flex flex-col gap-3">
          <Switch
            label={t("Enable Shard Helper")}
            checked={s.helper_enabled ?? true}
            onChange={(checked) => setS({ ...s, helper_enabled: checked })}
          />
          {(s.helper_enabled ?? true) && (
            <div>
              <div className="mb-1.5 text-label-xs text-text-sub-600">
                {t("React to")}
              </div>
              <p className="m-0 mb-2 text-paragraph-xs text-text-soft-400">
                {t("Nothing selected means every kind. Narrow it if the panel appears on forms you do not care about — a login page with an email field is still a form.")}
              </p>
              <div className="flex flex-wrap gap-1.5">
                {HELPER_KINDS.map((k) => {
                  const picked = (s.helper_triggers ?? []).includes(k.value);
                  return (
                    <button
                      key={k.value}
                      type="button"
                      onClick={() => {
                        const cur = s.helper_triggers ?? [];
                        setS({
                          ...s,
                          helper_triggers: picked
                            ? cur.filter((x) => x !== k.value)
                            : [...cur, k.value],
                        });
                      }}
                      className={`rounded-6 px-2 py-1 text-paragraph-xs ring-1 ring-inset transition-colors ${
                        picked
                          ? "bg-primary-alpha-10 text-primary-base ring-primary-alpha-24"
                          : "text-text-sub-600 ring-stroke-soft-200 hover:bg-bg-weak-50"
                      }`}
                    >
                      {t(k.label)}
                    </button>
                  );
                })}
              </div>
            </div>
          )}
        </div>
      </SettingsCard>

      <SettingsCard title={t("Profile camera")}>
        <p className="m-0 mb-2 text-paragraph-xs text-text-soft-400">
          {t("The profile gets forxybrowser's camera instead of the machine's, and shows the picture or clip you pick from the control left of the browser's app menu. Leave this on. The profile's fingerprint already names a particular camera, so handing a page the host's real one contradicts the profile and identifies the machine behind every profile on it.")}
        </p>
        <Switch
          label={t("Substitute the camera")}
          checked={s.camera_enabled ?? true}
          onChange={(checked) => setS({ ...s, camera_enabled: checked })}
        />
      </SettingsCard>

      <SettingsCard title={t("Browser background traffic")}>
        <p className="m-0 mb-2 text-paragraph-xs text-text-soft-400">
          {t("Switches off the engine's own update traffic. A profile window created from scratch carries no CRX cache, so an extension force-installed by a machine-level registry entry is pulled down again at every launch — one third-party extension measured 21-27 MiB per window. The local install is untouched: an extension still loads from the CRX file already on disk. Leave this on unless the profile is meant to update extensions like a normal browser.")}
        </p>
        <Switch
          label={t("Skip background updates")}
          checked={s.trim_background_traffic ?? true}
          onChange={(checked) => setS({ ...s, trim_background_traffic: checked })}
        />
        <p className="m-0 mt-3 mb-2 text-paragraph-xs text-text-soft-400">
          {t("Component updates are a separate channel and a separate cost: the Widevine CDM reaches the browser through it, so switching it off makes DRM video (Netflix, Spotify and the like) report the key system as unsupported. Only turn it on for automation profiles that never play protected media — it saves the per-launch component check and any component payload the store would push.")}
        </p>
        <Switch
          label={t("Skip component updates too (no DRM)")}
          checked={s.disable_component_update ?? false}
          onChange={(checked) => setS({ ...s, disable_component_update: checked })}
        />
      </SettingsCard>

      <SettingsCard title={t("Extra launch arguments")}>
        <p className="m-0 mb-2 text-paragraph-xs text-text-soft-400">
          {t("Appended to every profile launch, one per line or space-separated. They go on last, so a switch repeated here is the one the engine sees — which is also how you get to undo one of the launcher's own. Quote a value with spaces.")}
          <br />
          {t("Anything that changes what a page can measure belongs in the profile, not here: a switch applied to every profile at once makes them all alike, which is the opposite of what a profile is for.")}
        </p>
        <Textarea
          rows={3}
          className="mono"
          value={s.extra_args ?? ""}
          onChange={(e) => setS({ ...s, extra_args: e.target.value })}
          placeholder={"--disable-background-timer-throttling\n--window-size=1280,800"}
        />
      </SettingsCard>
            </>
          )}

          {cat === "storage" && (
            <>
      <SettingsCard title={t("Profile data location")}>
        <DataRootCard />
      </SettingsCard>
      <SettingsCard title={t("Global cache whitelist")}>
        <CacheWhitelistCard />
      </SettingsCard>
            </>
          )}

          {cat === "system" && (
            <>
      <SettingsCard title={t("API request logging")}>
        <p className="m-0 mb-2 text-paragraph-xs text-text-soft-400">
          {t("Writes every local API request as a JSONL line under the config folder (api_logs). Keep it on while you debug automations: a failed call leaves a line with the exact method, route, status and error, and you can replay the sequence later.")}
        </p>
        <Switch
          label={t("Log API requests")}
          checked={s.api_log_enabled ?? true}
          onChange={(checked) => setS({ ...s, api_log_enabled: checked })}
        />
      </SettingsCard>

      <SettingsCard title={t("Version & updates")}>
        <VersionCard />
      </SettingsCard>
            </>
          )}

          <div className="mt-3.5 flex items-center gap-2">
            {/* Whole-page auto-save: there is no Save button to forget to
                press, so the status line is the only feedback the user gets.
                It stays quiet when idle and while a save is pending. */}
            {saveState === "saving" && (
              <span className="text-label-xs text-text-soft-400">{t("Saving…")}</span>
            )}
            {saveState === "saved" && (
              <span className="text-label-xs text-text-soft-400">{t("All changes saved")}</span>
            )}
            {saveState === "error" && (
              <span className="text-label-xs text-error-base">
                {t("Could not save settings — retrying on the next change.")}
              </span>
            )}
          </div>
        </div>
      </div>
    </section>
  );
}
