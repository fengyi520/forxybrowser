import { useMemo, useState } from "react";
import { Button, DialogModal, Slider, Switch } from "@proxyshard/shardx-ui-kit";
import { useT } from "../../../shared/i18n";
import type { BatchLaunchOptions } from "../../../entities/profile";

const STORE_KEY = "forxy.batchLaunchOptions";

const DEFAULTS: Required<BatchLaunchOptions> = {
  headless: false,
  concurrency: 2,
  stagger_ms: 800,
  retries: 1,
};

const loadSaved = (): Required<BatchLaunchOptions> => {
  try {
    const raw = localStorage.getItem(STORE_KEY);
    if (!raw) return DEFAULTS;
    const p = JSON.parse(raw);
    return {
      headless: !!p.headless,
      concurrency: Math.min(8, Math.max(1, Number(p.concurrency) || 2)),
      stagger_ms: Math.max(0, Number(p.stagger_ms) || 800),
      retries: Math.min(5, Math.max(0, Number(p.retries) || 1)),
    };
  } catch {
    return DEFAULTS;
  }
};

const fmtMs = (ms: number) => (ms === 0 ? "0" : ms >= 1000 ? `${(ms / 1000).toFixed(1)}s` : `${ms}ms`);

/**
 * Batch launch settings shown before firing N windows at once. The backend
 * throttles launches by concurrency, staggers each slot by `stagger_ms` and
 * retries failures, so a large batch does not spike the CPU or fail the whole
 * group on one hiccup. Choices are remembered locally for the next batch.
 */
export function BatchLaunchDialog({
  count,
  onClose,
  onConfirm,
}: {
  count: number;
  onClose: () => void;
  onConfirm: (opts: Required<BatchLaunchOptions>) => void;
}) {
  const t = useT();
  const [cfg, setCfg] = useState<Required<BatchLaunchOptions>>(loadSaved);
  const [saving, setSaving] = useState(false);
  const set = (patch: Partial<BatchLaunchOptions>) =>
    setCfg((c) => ({ ...c, ...patch }));

  const summary = useMemo(() => {
    return `${cfg.concurrency} × ${fmtMs(cfg.stagger_ms)} · ${t("retry")} x${cfg.retries}${cfg.headless ? " · headless" : ""}`;
  }, [cfg, t]);

  const confirm = () => {
    setSaving(true);
    try {
      localStorage.setItem(STORE_KEY, JSON.stringify(cfg));
    } catch {}
    onConfirm(cfg);
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title={t("Batch launch {n} profiles", { n: count })}
      subtitle={t("Windows launch in throttled waves — concurrency caps parallel launches, stagger keeps CPU low, retries recover the odd failed one. One failure never aborts the rest.")}
      confirmLabel={saving ? t("Launching…") : t("Launch")}
      onConfirm={confirm}
      isLoading={saving}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
      maxWidthClassName="max-w-md"
      footer={
        <div className="flex w-full items-center gap-2">
          <span className="mr-auto text-label-xs text-text-sub-500">{summary}</span>
          <Button variant="neutral" mode="ghost" size="small" onClick={onClose}>
            {t("Cancel")}
          </Button>
          <Button variant="primary" mode="filled" size="small" isLoading={saving} onClick={confirm}>
            {t("Launch")}
          </Button>
        </div>
      }
    >
      <div className="flex flex-col gap-5 py-4">
        <Switch
          label={t("Run headless")}
          checked={cfg.headless}
          onChange={(v) => set({ headless: v })}
        />

        <Slider
          label={t("Parallel launches")}
          min={1}
          max={8}
          step={1}
          value={cfg.concurrency}
          onChange={(v) => set({ concurrency: v })}
          valueLabel={String(cfg.concurrency)}
        />

        <Slider
          label={t("Stagger between slots")}
          min={0}
          max={3000}
          step={100}
          value={cfg.stagger_ms}
          onChange={(v) => set({ stagger_ms: v })}
          valueLabel={fmtMs(cfg.stagger_ms)}
        />

        <Slider
          label={t("Retries per failure")}
          min={0}
          max={5}
          step={1}
          value={cfg.retries}
          onChange={(v) => set({ retries: v })}
          valueLabel={String(cfg.retries)}
        />
      </div>
    </DialogModal>
  );
}
