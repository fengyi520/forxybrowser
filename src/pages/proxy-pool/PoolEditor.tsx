import { useMemo, useState } from "react";
import { Checkbox, DialogModal, Input, Select, Switch } from "@proxyshard/shardx-ui-kit";
import Badge from "../../shared/ui/Badge";
import { CountryFlag } from "../../shared/ui/CountryFlag";
import { Field } from "../../shared/ui/Field";
import { toast } from "../../shared/lib/toast";
import { useT } from "../../shared/i18n";
import { useProxyPools, type ProxyPoolEntry, type PoolStrategyType } from "../../entities/proxy-pool";

/// New / edit proxy pool dialog. Empty id = create.
export function PoolEditor({ initial, onClose }: { initial: ProxyPoolEntry; onClose: () => void }) {
  const t = useT();
  const proxies = useProxyPools((s) => s.proxies);
  const save = useProxyPools((s) => s.save);

  const [name, setName] = useState(initial.name);
  const [notes, setNotes] = useState(initial.notes);
  const [selected, setSelected] = useState<Set<string>>(new Set(initial.proxy_ids));
  const [strategyType, setStrategyType] = useState<PoolStrategyType>(initial.strategy.type);
  const [country, setCountry] = useState(
    initial.strategy.type === "country" ? initial.strategy.country.trim().toUpperCase() : "",
  );
  const [rotate, setRotate] = useState(initial.rotate_on_failure);
  const [proxyQuery, setProxyQuery] = useState("");

  const toggle = (id: string) => {
    const next = new Set(selected);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    setSelected(next);
  };

  const visibleProxies = useMemo(() => {
    const q = proxyQuery.trim().toLowerCase();
    if (!q) return proxies;
    return proxies.filter((p) =>
      (p.name || "").toLowerCase().includes(q) ||
      p.host.toLowerCase().includes(q) ||
      String(p.port).includes(q) ||
      (p.country || "").toLowerCase().includes(q),
    );
  }, [proxies, proxyQuery]);

  const matchingCountry = useMemo(() => {
    const cc = country.trim().toLowerCase();
    if (!cc) return 0;
    return proxies.filter((p) => selected.has(p.id) && (p.country || "").toLowerCase() === cc).length;
  }, [proxies, selected, country]);

  const confirm = async () => {
    if (!name.trim()) {
      toast.err(t("The pool needs a name"));
      return;
    }
    if (selected.size === 0) {
      toast.err(t("Pick at least one proxy"));
      return;
    }
    const cc = country.trim().toUpperCase();
    if (strategyType === "country" && !cc) {
      toast.err(t("Country strategy needs a country code"));
      return;
    }
    if (strategyType === "country" && matchingCountry === 0) {
      toast.err(t("None of the selected proxies is in that country — rotation would never get an IP"));
      return;
    }
    const strategy: ProxyPoolEntry["strategy"] =
      strategyType === "country" ? { type: "country", country: cc } :
      strategyType === "random" ? { type: "random" } :
      strategyType === "fastest" ? { type: "fastest" } :
      { type: "round_robin" };
    await save({
      ...initial,
      name: name.trim(),
      notes: notes.trim(),
      proxy_ids: [...selected],
      strategy,
      rotate_on_failure: rotate,
    });
  };


  return (
    <DialogModal
      open
      onClose={onClose}
      title={initial.id ? t("Edit proxy pool") : t("New proxy pool")}
      confirmLabel={t("Save")}
      onConfirm={confirm}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
      maxWidthClassName="max-w-xl"
    >
      <div className="flex flex-col gap-3 py-4">
        <div className="grid grid-cols-2 gap-3">
          <Field label={t("Pool name")} value={name} onChange={setName} placeholder={t("e.g. FB batch exit IPs")} />
          <Select
            label={t("Rotation strategy")}
            size="small"
            value={strategyType}
            onChange={(v) => setStrategyType(v as PoolStrategyType)}
            options={[
              { value: "round_robin", label: t("Round robin") },
              { value: "random", label: t("Random") },
              { value: "fastest", label: t("Fastest") },
              { value: "country", label: t("Country") },
            ]}
          />
        </div>

        {strategyType === "country" && (
          <div className="grid grid-cols-2 gap-3">
            <Field
              label={t("Country code")}
              value={country}
              onChange={(v) => setCountry(v.toUpperCase())}
              placeholder="US"
              mono
            />
            <div className="flex items-end pb-1">
              {country && (
                <span className="inline-flex items-center gap-1.5 text-paragraph-xs text-text-sub-600">
                  <CountryFlag cc={country} />
                  {matchingCountry > 0
                    ? t("{n} selected proxies match this country", { n: matchingCountry })
                    : t("No selected proxy matches this country")}
                </span>
              )}
            </div>
          </div>
        )}

        <Switch
          label={t("Skip a proxy after a failed pick")}
          checked={rotate}
          onChange={setRotate}
        />

        <div>
          <div className="mb-1.5 flex items-center justify-between gap-2">
            <span className="text-subheading-2xs text-text-soft-400">{t("Proxies in this pool")} — {t("{n} selected", { n: selected.size })}</span>
          </div>
          <Input
            inputSize="small"
            placeholder={t("Filter proxies by name / host / country…")}
            value={proxyQuery}
            onChange={(e) => setProxyQuery(e.target.value)}
          />
          <div className="mt-2 max-h-56 divide-y divide-stroke-soft-200 overflow-y-auto rounded-lg bg-bg-weak-50 ring-1 ring-inset ring-stroke-soft-200">
            {visibleProxies.length === 0 && (
              <div className="px-3 py-4 text-center text-paragraph-xs text-text-soft-400">{t("No proxies found")} — {t("add proxies on the Proxies page first")}</div>
            )}
            {visibleProxies.map((p) => (
              <label key={p.id} className="flex cursor-pointer items-center gap-2.5 px-2.5 py-1.5 transition-colors hover:bg-bg-white-0">
                <Checkbox checked={selected.has(p.id)} onChange={() => toggle(p.id)} />
                <span className="min-w-0 flex-1 truncate text-paragraph-sm text-text-strong-950">
                  {p.name || `${p.host}:${p.port}`}
                </span>
                <span className="truncate text-paragraph-xs text-text-sub-600">{p.host}:{p.port}</span>
                <Badge color="gray" variant="lighter" size="small">{p.kind.toUpperCase()}</Badge>
                {p.country && (
                  <span className="inline-flex shrink-0 items-center gap-1">
                    <CountryFlag cc={p.country} height={14} />
                    <span className="text-[10px] font-bold text-text-soft-400">{p.country}</span>
                  </span>
                )}
              </label>
            ))}
          </div>
        </div>

        <Field label={t("Notes")} value={notes} onChange={setNotes} placeholder={t("What is this pool for…")} />
      </div>
    </DialogModal>
  );
}
