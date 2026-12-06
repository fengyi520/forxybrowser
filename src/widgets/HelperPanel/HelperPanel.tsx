import { useEffect, useRef, useState } from "react";
import {
  helperFields, helperFill, helperMaskFields, helperRestoreAndRead,
  helperClose, helperDismiss, type HelperField, type HelperReadback,
} from "../../entities/profile/model/api";
import { useT } from "../../shared/i18n";
import { SyncIcon } from "../../shared/icons";
import { dragWindowOnMouseDown } from "../../shared/lib/dragWindow";

/** What a kind is called to a person. */
const LABELS: Record<string, string> = {
  first_name: "First name", last_name: "Last name", full_name: "Full name",
  email: "Email", username: "Username", phone: "Phone", country: "Country", city: "City",
  postal_code: "Postcode", street: "Address",
  birth_day: "Birth day", birth_month: "Birth month", birth_year: "Birth year",
  birth_date: "Date of birth", gender: "Gender",
};

const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

/**
 * Shard Helper: offers to fill a form the browser noticed. It only ever offers —
 * nothing is typed until the button is pressed — and closes itself once the page
 * has nothing left to fill.
 *
 * Each field kind can be unchecked. Unchecked kinds are masked read-only in the
 * page before fill, so the engine's human-typing pass skips them; the masks are
 * restored afterwards. Values are read back with CDP for the operator to see.
 */
export function HelperPanel({ profile }: { profile: string }) {
  const t = useT();
  const [fields, setFields] = useState<HelperField[]>([]);
  const [busy, setBusy] = useState(false);
  const [filled, setFilled] = useState(0);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [readback, setReadback] = useState<HelperReadback[]>([]);
  // Track the kinds we saw so a re-offer with different kinds resets selection.
  const seenKinds = useRef("");

  useEffect(() => {
    let alive = true;
    const tick = async () => {
      try {
        const r = await helperFields(profile);
        if (!alive) return;
        const next = r?.fields ?? [];
        setFields(next);
        // Nothing left to fill — the page moved on, or the browser closed.
        if (next.length === 0) void helperClose();
      } catch { void helperClose(); }
    };
    void tick();
    const id = setInterval(tick, 1200);
    return () => { alive = false; clearInterval(id); };
  }, [profile]);

  const kinds = [...new Set(fields.map((f) => f.kind))];
  const kindKey = kinds.join("|");

  // A new set of kinds (next form step) resets selection and the last values.
  useEffect(() => {
    if (kindKey === seenKinds.current) return;
    seenKinds.current = kindKey;
    setSelected(new Set(kindKey ? kindKey.split("|") : []));
    setReadback([]);
  }, [kindKey]);

  const toggle = (kind: string) => {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(kind)) next.delete(kind);
      else next.add(kind);
      return next;
    });
  };

  const chosen = kinds.filter((k) => selected.has(k));
  const allSelected = chosen.length === kinds.length;

  const fill = async () => {
    setBusy(true);
    setReadback([]);
    try {
      // Mask everything the operator left unchecked. If CDP can't reach the
      // page, masking returns 0 and the engine fills as it always did.
      const masked = allSelected ? 0 : await helperMaskFields(profile, chosen);
      const windows = await helperFill(profile);
      setFilled(windows);

      // The fill command only queues the engine's human typing. Read back a few
      // times to catch the values once they land; restore the masked fields on
      // the first pass so a slow page still gets its attributes back.
      let values: HelperReadback[] = [];
      for (let i = 0; i < 8; i++) {
        await sleep(400);
        try {
          values = await helperRestoreAndRead(profile);
          if (values.some((v) => v.value)) break;
        } catch { /* page may be mid-navigation; retry */ }
      }
      setReadback(values);
      if (masked > 0 && values.length === 0) {
        try { await helperRestoreAndRead(profile); } catch { /* best effort */ }
      }
    } catch {
      // Shown by the next poll.
    } finally {
      setBusy(false);
    }
  };

  const valueFor = (kind: string): string | null =>
    readback.find((v) => v.kind === kind)?.value ?? null;

  return (
    <div
      onMouseDown={dragWindowOnMouseDown}
      className="flex h-screen w-screen flex-col rounded-12 bg-bg-white-0 ring-1 ring-inset ring-stroke-soft-200"
    >
      <div className="flex shrink-0 select-none items-center gap-2 px-3 pt-2.5 pb-1">
        <SyncIcon className="size-4 shrink-0 text-primary-base" />
        <div className="flex-1 truncate text-label-xs text-text-strong-950">
          Fillable form
        </div>
        <button type="button" onMouseDown={(e) => e.stopPropagation()} onClick={() => void helperDismiss(profile)}
                title="Dismiss"
                className="rounded-4 px-1.5 text-paragraph-xs text-text-soft-400 hover:bg-bg-weak-50">
          ✕
        </button>
      </div>

      <div className="min-h-0 flex-1 overflow-auto px-3 pb-1">
        {/* In a group each window fills with its own person. */}
        <div className="flex flex-wrap gap-1">
          {kinds.map((k) => {
            const on = selected.has(k);
            const v = valueFor(k);
            return (
              <button
                key={k}
                type="button"
                onMouseDown={(e) => e.stopPropagation()}
                onClick={() => toggle(k)}
                title={t("Click to include or skip this field")}
                className={`flex flex-col items-start rounded-6 px-1.5 py-0.5 text-left text-paragraph-xs ring-1 ring-inset transition-colors ${
                  on
                    ? "bg-primary-alpha-10 text-primary-base ring-primary-alpha-24"
                    : "text-text-soft-400 ring-stroke-soft-200 hover:bg-bg-weak-50"
                }`}
              >
                <span>{LABELS[k] ?? k}</span>
                {v !== null && (
                  <span className="max-w-40 truncate text-text-sub-600" title={v}>
                    {v}
                  </span>
                )}
              </button>
            );
          })}
        </div>
      </div>

      <div className="shrink-0 px-3 pb-3 pt-1">
        <button
          type="button"
          onMouseDown={(e) => e.stopPropagation()}
          disabled={busy || chosen.length === 0}
          onClick={() => void fill()}
          className="w-full rounded-8 bg-primary-base py-1.5 text-label-xs text-static-white hover:bg-primary-darker disabled:opacity-50"
        >
          {filled > 1
            ? t("Filled {n} windows — fill again", { n: String(filled) })
            : filled === 1
              ? t("Fill again")
              : allSelected
                ? t("Fill {n} fields", { n: String(chosen.length) })
                : t("Fill {n} selected", { n: String(chosen.length) })}
        </button>
      </div>
    </div>
  );
}
