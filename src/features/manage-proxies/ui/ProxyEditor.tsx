import { useEffect, useState } from "react";
import { Button, DialogModal, Select, Switch } from "@proxyshard/shardx-ui-kit";
import Badge from "../../../shared/ui/Badge";
import { Field } from "../../../shared/ui/Field";
import { NumField } from "../../../shared/ui/NumField";
import { toast } from "../../../shared/model/toast";
import type { ChainTestOutcome, ProxyEntry } from "../../../entities/proxy";
import { proxySave, proxyChainTest } from "../../../entities/proxy";
import { settingsGet } from "../../../entities/settings";
import { useT } from "../../../shared/i18n";

export function ProxyEditor({ initial, onClose, onSaved }: {
  initial: ProxyEntry;
  onClose: () => void;
  /** Hands back the saved entry, id included — the caller may want to bind it. */
  onSaved?: (p: ProxyEntry) => void;
}) {
  const [p, setP] = useState<ProxyEntry>(initial);
  const t = useT();
  const [netInfo, setNetInfo] = useState<string>("");
  const [chainBusy, setChainBusy] = useState(false);
  const [chainOut, setChainOut] = useState<ChainTestOutcome | null>(null);
  const [chainErr, setChainErr] = useState<string | null>(null);
  const runChainTest = async () => {
    setChainBusy(true);
    setChainErr(null);
    setChainOut(null);
    try {
      setChainOut(await proxyChainTest(p));
    } catch (e) {
      setChainErr(String(e));
    } finally {
      setChainBusy(false);
    }
  };
  // Show the Settings → Network environment that a chained proxy would use.
  useEffect(() => {
    let alive = true;
    settingsGet()
      .then((s) => {
        if (!alive) return;
        const mode = s.network_mode ?? "direct";
        if (mode === "custom") {
          const np = s.network_proxy;
          setNetInfo(np && np.host.trim()
            ? t("Network environment: custom → {v}", { v: `${np.host}:${np.port}` })
            : t("Network environment: custom (not configured)"));
        } else if (mode === "system") {
          setNetInfo(t("Network environment: system proxy (detected at launch)"));
        } else {
          setNetInfo(t("Network environment: local network (direct) — chaining stays off"));
        }
      })
      .catch(() => { if (alive) setNetInfo(""); });
    return () => { alive = false; };
  }, [t]);
  const save = async () => {
    if (!p.host.trim()) { toast.err("A proxy needs a host"); return; }
    try {
      const saved = await proxySave(p);
      toast.ok(initial.id ? "Proxy saved" : "Proxy added");
      onSaved?.(saved);
      onClose();
    } catch (e) { toast.err(String(e)); }
  };
  return (
    <DialogModal
      open
      onClose={onClose}
      title={initial.id ? "Edit proxy" : "New proxy"}
      confirmLabel="Save"
      onConfirm={save}
      cancelLabel="Cancel"
      onCancel={onClose}
    >
      <div className="flex flex-col gap-3 py-4">
        <Field
          label="Name"
          value={p.name}
          onChange={(v: string) => setP({ ...p, name: v })}
          placeholder={p.host ? `${p.host}:${p.port}` : "e.g. facebook — shown in the profile's proxy list"}
        />
        <div className="grid grid-cols-2 gap-3">
          <Select
            label="Type"
            size="small"
            value={p.kind}
            onChange={(v) => setP({ ...p, kind: v as ProxyEntry["kind"] })}
            options={[
              { value: "socks5", label: "SOCKS5" },
              { value: "http", label: "HTTP" },
              { value: "https", label: "HTTPS" },
            ]}
          />
          <Field label="Country" value={p.country} onChange={(v: string) => setP({ ...p, country: v })} />
        </div>
        <div className="grid grid-cols-2 gap-3">
          <Field label="Host" value={p.host} onChange={(v: string) => setP({ ...p, host: v })} />
          <NumField label="Port" value={p.port} onChange={(v) => setP({ ...p, port: v as any })} />
        </div>
        <div className="grid grid-cols-2 gap-3">
          <Field label="Username" value={p.username} onChange={(v: string) => setP({ ...p, username: v })} />
          <Field label="Password" value={p.password} onChange={(v: string) => setP({ ...p, password: v })} type="password" />
        </div>
        <div className="flex flex-col gap-1.5 rounded-lg bg-bg-weak-50 p-2.5 ring-1 ring-inset ring-stroke-soft-200">
          <Switch
            label={t("Use the network environment as an upstream proxy (chained)")}
            checked={p.use_upstream}
            onChange={(checked) => setP({ ...p, use_upstream: checked })}
          />
          {netInfo && <p className="m-0 text-paragraph-xs text-text-soft-400">{netInfo}</p>}
          {p.use_upstream && (
            <>
              <p className="m-0 text-paragraph-xs text-text-soft-400">
                {t("Traffic goes local forwarder → network environment → this proxy → the site. UDP/QUIC is off on a chain.")}
              </p>
              <div className="flex items-center gap-2 pt-1">
                <Button
                  variant="neutral"
                  mode="stroke"
                  size="xsmall"
                  isLoading={chainBusy}
                  onClick={runChainTest}
                >
                  {t("Test chain link")}
                </Button>
                {chainErr && (
                  <span className="text-paragraph-xs text-error-base" title={chainErr}>
                    {t("Chain test failed")}
                  </span>
                )}
              </div>
              {chainOut && (
                <div className="grid grid-cols-1 gap-1.5 pt-1">
                  <ChainHopRow
                    label={t("Hop 1 · network env → proxy")}
                    ok={chainOut.hop1.ok}
                    ms={chainOut.hop1.ms ?? null}
                    error={chainOut.hop1.error ?? null}
                  />
                  <ChainHopRow
                    label={t("Hop 2 · proxy → target")}
                    ok={chainOut.hop2.ok}
                    ms={chainOut.hop2.ms ?? null}
                    error={chainOut.hop2.error ?? null}
                  />
                  <ChainHopRow
                    label={t("Full chain · exit")}
                    ok={chainOut.chain.ok}
                    ms={chainOut.chain.ms ?? null}
                    error={chainOut.chain.error ?? null}
                    geo={chainOut.chain.geo ?? null}
                  />
                </div>
              )}
            </>
          )}
        </div>
      </div>
    </DialogModal>
  );
}

/// One row of the chain test result: label, ok/ms chip and optional geo.
function ChainHopRow({ label, ok, ms, error, geo }: {
  label: string;
  ok: boolean;
  ms: number | null;
  error: string | null;
  geo?: { ip?: string; country?: string; country_code?: string; city?: string; isp?: string } | null;
}) {
  const t = useT();
  return (
    <div className="flex flex-wrap items-center gap-2 text-paragraph-xs">
      <span className="min-w-32 text-text-sub-600">{label}</span>
      <Badge color={ok ? "success" : "error"} variant="filled" size="small" dot>
        {ok ? (ms != null ? `${t("OK")} ${ms} ms` : t("OK")) : t("Fail")}
      </Badge>
      {error && (
        <span className="max-w-full truncate text-error-base" title={error}>{error}</span>
      )}
      {ok && geo?.ip && (
        <span className="mono rounded-4 bg-primary-alpha-10 px-1.5 py-px text-[11.5px] text-primary-base">
          {geo.ip}
          {geo.country_code ? ` \u00b7 ${geo.country_code}` : ""}
          {geo.city ? ` \u00b7 ${geo.city}` : ""}
          {geo.isp ? ` \u00b7 ${geo.isp}` : ""}
        </span>
      )}
    </div>
  );
}
