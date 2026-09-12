import { useEffect, useState } from "react";
import { DialogModal, Select, Switch } from "@proxyshard/shardx-ui-kit";
import { Field } from "../../../shared/ui/Field";
import { NumField } from "../../../shared/ui/NumField";
import { toast } from "../../../shared/model/toast";
import type { ProxyEntry } from "../../../entities/proxy";
import { proxySave } from "../../../entities/proxy";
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
            <p className="m-0 text-paragraph-xs text-text-soft-400">
              {t("Traffic goes local forwarder → network environment → this proxy → the site. UDP/QUIC is off on a chain.")}
            </p>
          )}
        </div>
      </div>
    </DialogModal>
  );
}
