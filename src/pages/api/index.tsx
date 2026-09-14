import { useEffect, useRef, useState } from "react";
import { Button, Input, Switch } from "@proxyshard/shardx-ui-kit";
import { Topbar } from "../../shared/ui/Topbar";
import { CopyField } from "../../shared/ui/CopyField";
import { SettingsCard } from "../../shared/ui/SettingsCard";
import { DocsIcon, DownloadIcon, RefreshIcon } from "../../shared/icons";
import { toast } from "../../shared/model/toast";
import { useT } from "../../shared/i18n";
import type { ApiInfo, McpInstall, Settings } from "../../entities/settings";
import {
  apiInfo,
  apiRegenerateToken,
  mcpInstall,
  settingsGet,
  settingsSave,
} from "../../entities/settings";
import { ApiDocs } from "./ApiDocs";
import { ApiKeysCard } from "../../features/api-keys";

/// Everything a script — or an AI client — needs to drive this launcher:
/// the local HTTP API, the MCP server, and the reference for both.
export function ApiPage() {
  const t = useT();
  const [s, setS] = useState<Settings | null>(null);
  const [api, setApi] = useState<ApiInfo | null>(null);
  const [docsOpen, setDocsOpen] = useState(false);
  const [mcp, setMcp] = useState<McpInstall | null>(null);
  const [mcpBusy, setMcpBusy] = useState(false);
  const [saving, setSaving] = useState(false);

  const refreshApi = () => apiInfo().then(setApi).catch(() => {});

  // Enable/port save as they change: the card exists so a script can be pointed
  // at the launcher without hunting for a Save button.
  const loaded = useRef(false);
  const timer = useRef<number | undefined>(undefined);
  const sig = JSON.stringify([s?.api_enabled, s?.api_port, s?.api_token_ttl]);
  useEffect(() => {
    settingsGet().then((v) => {
      setS(v);
      requestAnimationFrame(() => { loaded.current = true; });
    });
    refreshApi();
  }, []);
  useEffect(() => {
    if (!loaded.current || !s) return;
    setSaving(true);
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => {
      settingsSave(s)
        .then(() => {
          setSaving(false);
          refreshApi();
        })
        .catch(() => setSaving(false));
    }, 400);
    return () => window.clearTimeout(timer.current);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sig]);

  const regen = async () => {
    try { setApi(await apiRegenerateToken()); toast.ok(t("Token regenerated")); }
    catch (e) { toast.err(String(e)); }
  };

  const installMcp = async () => {
    setMcpBusy(true);
    try {
      setMcp(await mcpInstall());
      toast.ok(t("MCP server installed."));
    } catch (e) { toast.err(String(e)); }
    finally { setMcpBusy(false); }
  };

  const npmCommand = mcp ? `cd "${mcp.path}" && npm install` : "";

  return (
    <section className="flex flex-col">
      <Topbar crumbs={["System", "API"]} />

      <div className="mb-3.5 flex items-end justify-between gap-4">
        <h1 className="m-0 text-title-h5 text-text-strong-950">{t("API")}</h1>
        <Button
          variant="neutral"
          mode="stroke"
          size="small"
          leftIcon={<DocsIcon className="size-4" />}
          onClick={() => setDocsOpen(true)}
        >
          {t("Documentation")}
        </Button>
      </div>

      <SettingsCard title={t("Local API server")}>
        <p className="m-0 mb-2 text-paragraph-xs text-text-soft-400">
          {t("A local HTTP API for scripting the launcher — create, configure, launch and close profiles, and get the CDP WebSocket URL of a running browser. Binds 127.0.0.1 only, Bearer token auth. Enable/port changes take effect after restarting the app.")}
        </p>
        {s && (
          <div className="flex flex-col gap-3">
            <Switch
              label={t("Enable API server")}
              checked={s.api_enabled ?? true}
              onChange={(checked) => setS({ ...s, api_enabled: checked })}
            />
            <Input
              label={t("Port")}
              inputSize="small"
              type="number"
              value={s.api_port ?? 40326}
              onChange={(e) => setS({ ...s, api_port: Number(e.target.value) || 40326 })}
            />
            {api && (
              <>
                <label className="flex flex-col gap-1.5">
                  <span className="text-label-xs text-text-sub-600">{t("Base URL")}</span>
                  <CopyField value={api.base_url} />
                </label>
                <label className="flex flex-col gap-1.5">
                  <span className="text-label-xs text-text-sub-600">{t("Bearer token")}</span>
                  <CopyField value={api.token} secret />
                </label>
                <div className="flex items-center gap-2.5">
                  <Button
                    variant="neutral"
                    mode="stroke"
                    size="small"
                    leftIcon={<RefreshIcon className="size-4" />}
                    onClick={regen}
                  >
                    {t("Regenerate token")}
                  </Button>
                  <span className="text-paragraph-xs text-text-soft-400">
                    {t("Invalidates the current token immediately.")}
                  </span>
                </div>
                <label className="flex flex-col gap-1.5">
                  <span className="text-label-xs text-text-sub-600">{t("Token lifetime (days)")}</span>
                  <Input
                    inputSize="small"
                    type="number"
                    value={Math.max(1, Math.round((s.api_token_ttl ?? 30 * 24 * 60 * 60) / 86_400))}
                    onChange={(e) => {
                      const days = Math.max(1, Math.round(Number(e.target.value) || 30));
                      setS({ ...s, api_token_ttl: days * 86_400 });
                    }}
                  />
                </label>
                <p className="m-0 text-paragraph-xs text-text-soft-400">
                  {t("New tokens are valid for {n} days; changing this only affects tokens minted afterwards.", {
                    n: Math.max(1, Math.round((s.api_token_ttl ?? 30 * 24 * 60 * 60) / 86_400)),
                  })}
                </p>
                <p className="m-0 text-paragraph-xs text-text-soft-400">
                  {saving ? t("Saving…") : t("Saved automatically.")}
                </p>
              </>
            )}
          </div>
        )}
      </SettingsCard>

      <ApiKeysCard />

      <SettingsCard title={t("MCP server")}>
        <p className="m-0 mb-2 text-paragraph-xs text-text-soft-400">
          {t("Ships inside the app — no download, works offline. Installing copies it to the app's data folder and hands you a client config with this install's URL and token already filled in. It needs Node.js ≥ 18 and its dependencies installed once (the command below). The app does not run the server; your MCP client does.")}
        </p>
        <div className="flex flex-col gap-3">
          <div className="flex items-center gap-2.5">
            <Button
              variant="primary"
              mode="lighter"
              size="small"
              leftIcon={<DownloadIcon className="size-4" />}
              isLoading={mcpBusy}
              onClick={installMcp}
            >
              {mcpBusy ? t("Installing…") : t("Install MCP server")}
            </Button>
            {mcp && (
              <span className="min-w-0 flex-1 truncate text-paragraph-xs text-text-soft-400">
                {t("Installed to {v}", { v: mcp.path })}
              </span>
            )}
          </div>
          {mcp && (
            <>
              <label className="flex flex-col gap-1.5">
                <span className="text-label-xs text-text-sub-600">{t("Install dependencies (once)")}</span>
                <CopyField value={npmCommand} />
              </label>
              <label className="flex flex-col gap-1.5">
                <span className="text-label-xs text-text-sub-600">{t("Client config")}</span>
                <textarea
                  readOnly
                  rows={11}
                  value={mcp.config}
                  className="mono w-full resize-none rounded-lg bg-bg-weak-50 p-3 text-[11px] leading-relaxed text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200"
                />
                <Button
                  variant="neutral"
                  mode="ghost"
                  size="xsmall"
                  className="self-start"
                  leftIcon={<DocsIcon className="size-4" />}
                  onClick={() => {
                    navigator.clipboard?.writeText(mcp.config).then(
                      () => toast.ok(t("Copied")),
                      (e) => toast.err(String(e)),
                    );
                  }}
                >
                  {t("Copy config")}
                </Button>
              </label>
            </>
          )}
        </div>
      </SettingsCard>

      <SettingsCard title={t("Documentation")}>
        <p className="m-0 mb-2 text-paragraph-xs text-text-soft-400">
          {t("The full reference: authentication, every endpoint, curl and Python examples, driving the started browser over CDP, and the MCP setup. Written into the app, so it always describes this build.")}
        </p>
        <Button
          variant="neutral"
          mode="stroke"
          size="small"
          leftIcon={<DocsIcon className="size-4" />}
          onClick={() => setDocsOpen(true)}
        >
          {t("Open API reference")}
        </Button>
      </SettingsCard>

      <ApiDocs open={docsOpen} onClose={() => setDocsOpen(false)} />
    </section>
  );
}
