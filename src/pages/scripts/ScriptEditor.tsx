import { useState } from "react";
import { Button, DialogModal, cn } from "@proxyshard/shardx-ui-kit";
import { Field } from "../../shared/ui/Field";
import { CSSelect } from "../../shared/ui/CSSelect";
import { toast } from "../../shared/lib/toast";
import { useT } from "../../shared/i18n";
import {
  STEP_TYPES,
  describeStep,
  emptyStep,
  scriptTestStep,
  useScripts,
  type Script,
  type Step,
} from "../../entities/script";

function StepFields({ step, onChange }: { step: Step; onChange: (s: Step) => void }) {
  const t = useT();
  const num = (v: string) => (v.trim() === "" ? 0 : Number(v) || 0);
  switch (step.type) {
    case "navigate":
    case "open_tab":
      return (
        <Field
          label={step.type === "navigate" ? t("URL") : t("URL (new tab)")}
          value={step.url}
          onChange={(url) => onChange({ ...step, url })}
          placeholder="https://example.com"
          mono
        />
      );
    case "click":
      return (
        <div className="grid w-full grid-cols-[1fr_96px] gap-2">
          <Field label={t("Selector")} value={step.selector} onChange={(selector) => onChange({ ...step, selector })} placeholder="button[data-testid=login]" mono />
          <Field label={t("Index")} value={String(step.index)} onChange={(v) => onChange({ ...step, index: num(v) })} placeholder="0" mono />
        </div>
      );
    case "fill":
      return (
        <div className="grid w-full grid-cols-2 gap-2">
          <Field label={t("Selector")} value={step.selector} onChange={(selector) => onChange({ ...step, selector })} placeholder="input[name=email]" mono />
          <Field label={t("Value")} value={step.value} onChange={(value) => onChange({ ...step, value })} placeholder="user@example.com" />
        </div>
      );
    case "press":
      return (
        <div className="grid w-full grid-cols-2 gap-2">
          <Field label={t("Selector")} value={step.selector} onChange={(selector) => onChange({ ...step, selector })} placeholder="input[name=q]" mono />
          <Field label={t("Key")} value={step.key} onChange={(key) => onChange({ ...step, key })} placeholder="Enter" mono />
        </div>
      );
    case "wait_ms":
      return (
        <div className="w-40">
          <Field label={t("ms")} value={String(step.ms)} onChange={(v) => onChange({ ...step, ms: Math.max(0, num(v)) })} placeholder="1000" mono />
        </div>
      );
    case "wait_visible":
      return (
        <div className="grid w-full grid-cols-[1fr_120px] gap-2">
          <Field label={t("Selector")} value={step.selector} onChange={(selector) => onChange({ ...step, selector })} placeholder=".toast-success" mono />
          <Field label={t("Timeout ms")} value={String(step.timeout_ms)} onChange={(v) => onChange({ ...step, timeout_ms: Math.max(0, num(v)) })} placeholder="10000" mono />
        </div>
      );
    case "scroll":
      return (
        <div className="w-40">
          <Field label={t("Y offset")} value={String(step.y)} onChange={(v) => onChange({ ...step, y: num(v) })} placeholder="0" mono />
        </div>
      );
    case "eval":
      return (
        <Field
          label={t("JS expression")}
          value={step.expression}
          onChange={(expression) => onChange({ ...step, expression })}
          placeholder="document.querySelector('a')?.click()"
          mono
        />
      );
  }
}

function StepRow({
  step, index, total, testProfileId, onChange, onMove, onRemove, onTest,
}: {
  step: Step;
  index: number;
  total: number;
  testProfileId: string;
  onChange: (s: Step) => void;
  onMove: (dir: -1 | 1) => void;
  onRemove: () => void;
  onTest: () => void;
}) {
  const t = useT();
  const disabled = testProfileId === "";
  return (
    <div className="rounded-8 bg-bg-weak-50 p-2 ring-1 ring-inset ring-stroke-soft-200">
      <div className="flex items-center gap-2">
        <span className="w-6 shrink-0 text-center text-label-xs tabular-nums text-text-soft-400">{index + 1}</span>
        <div className="w-40 shrink-0">
          <CSSelect
            value={step.type}
            onChange={(type) => onChange(emptyStep(type))}
            options={STEP_TYPES.map((s) => ({ value: s, label: t(s) }))}
          />
        </div>
        <button
          type="button"
          className="min-w-0 flex-1 truncate rounded-6 border-0 bg-transparent px-1 text-left text-paragraph-xs text-text-sub-600"
          title={describeStep(step)}
        >
          <span className="mr-1.5 rounded-4 bg-bg-white-0 px-1.5 py-px font-mono text-[10px] text-text-soft-400 ring-1 ring-inset ring-stroke-soft-200">{index + 1}</span>
          {describeStep(step)}
        </button>
        <div className="flex shrink-0 items-center gap-1">
          <Button variant="neutral" mode="stroke" size="xsmall" onlyIcon onClick={() => onMove(-1)} disabled={index === 0} title={t("Move up")}>
            ↑
          </Button>
          <Button variant="neutral" mode="stroke" size="xsmall" onlyIcon onClick={() => onMove(1)} disabled={index === total - 1} title={t("Move down")}>
            ↓
          </Button>
          <Button
            variant="neutral" mode="stroke" size="xsmall" onlyIcon
            onClick={onTest} disabled={disabled} title={disabled ? t("Pick a test profile first") : t("Test this step")}
          >
            ▶
          </Button>
          <Button variant="error" mode="filled" size="xsmall" onlyIcon onClick={onRemove} title={t("Remove step")}>
            ✕
          </Button>
        </div>
      </div>
      <div className={cn("mt-2 border-t border-stroke-soft-200 pt-2", "pl-8")}>
        <StepFields step={step} onChange={onChange} />
      </div>
    </div>
  );
}

export function ScriptEditor({ initial, onClose }: { initial: Script; onClose: () => void }) {
  const t = useT();
  const save = useScripts((s) => s.save);
  const profiles = useScripts((s) => s.profiles);
  const [s, setS] = useState<Script>(() => ({ ...initial, steps: initial.steps.map((x) => ({ ...x })) }));
  const [testProfileId, setTestProfileId] = useState("");

  const setStep = (i: number, step: Step) => setS((p) => ({ ...p, steps: p.steps.map((x, k) => (k === i ? step : x)) }));
  const moveStep = (i: number, dir: -1 | 1) =>
    setS((p) => {
      const j = i + dir;
      if (j < 0 || j >= p.steps.length) return p;
      const steps = [...p.steps];
      const tmp = steps[i];
      steps[i] = steps[j];
      steps[j] = tmp;
      return { ...p, steps };
    });
  const removeStep = (i: number) => setS((p) => ({ ...p, steps: p.steps.filter((_, k) => k !== i) }));
  const addStep = (type: Step["type"]) => setS((p) => ({ ...p, steps: [...p.steps, emptyStep(type)] }));

  const testStep = async (step: Step) => {
    if (!testProfileId) return;
    try {
      await scriptTestStep(testProfileId, step);
      toast.ok(t("Step OK"));
    } catch (e) {
      toast.err(String(e));
    }
  };

  const commit = async () => {
    if (!s.name.trim()) {
      toast.err(t("The script needs a name"));
      return;
    }
    const bad = s.steps.find((x) => (x.type === "click" || x.type === "fill" || x.type === "press" || x.type === "wait_visible") && !x.selector.trim());
    if (bad) {
      toast.err(t("Every step needs a selector"));
      return;
    }
    const saved = await save(
      { id: initial.id, name: s.name.trim(), description: s.description, steps: s.steps },
      initial.id || null,
    );
    if (saved) onClose();
  };

  const profileOptions = [
    { value: "", label: t("Pick a live profile to test steps") },
    ...profiles.map((p) => ({ value: p.id, label: p.name || p.id })),
  ];

  return (
    <DialogModal
      open
      onClose={onClose}
      title={initial.id ? t("Edit script") : t("New script")}
      subtitle={t("Steps run against the profile's own fingerprint, proxy and cookies")}
      confirmLabel={t("Save")}
      onConfirm={commit}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
      maxWidthClassName="max-w-[720px]"
    >
      <div className="flex flex-col gap-3 py-4">
        <div className="grid grid-cols-[1fr_220px] gap-3">
          <Field label={t("Script name")} value={s.name} onChange={(v) => setS({ ...s, name: v })} placeholder={t("e.g. FB login + scrape")} />
          <CSSelect title={t("Test profile")} value={testProfileId} onChange={setTestProfileId} options={profileOptions} isSearchable />
        </div>
        <Field label={t("Description")} value={s.description} onChange={(v) => setS({ ...s, description: v })} placeholder={t("What this script does…")} />

        <div className="flex items-center justify-between">
          <span className="text-label-xs text-text-soft-400">
            {t("Steps ({n})", { n: s.steps.length })}
          </span>
          <div className="flex items-center gap-1.5">
            <Button variant="neutral" mode="stroke" size="small" leftIcon={<span className="text-sm leading-none">＋</span>} onClick={() => addStep("navigate")}>
              {t("Add step")}
            </Button>
          </div>
        </div>

        {s.steps.length === 0 && (
          <div className="rounded-8 bg-bg-weak-50 px-4 py-6 text-center text-paragraph-sm text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200">
            {t("No steps yet — add a step above, or record one live by clicking “Record” in the toolbar.")}
          </div>
        )}

        <div className="flex max-h-[52vh] flex-col gap-2 overflow-y-auto pr-1">
          {s.steps.map((step, i) => (
            <StepRow
              key={i}
              step={step}
              index={i}
              total={s.steps.length}
              testProfileId={testProfileId}
              onChange={(st) => setStep(i, st)}
              onMove={(dir) => moveStep(i, dir)}
              onRemove={() => removeStep(i)}
              onTest={() => testStep(step)}
            />
          ))}
        </div>
      </div>
    </DialogModal>
  );
}