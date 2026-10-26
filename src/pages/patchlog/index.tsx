import { Fragment, useState, type ReactNode } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { Button, cn } from "@proxyshard/shardx-ui-kit";
import { Topbar } from "../../shared/ui/Topbar";
import Badge from "../../shared/ui/Badge";
import { LockedIcon, StarOutlineIcon, ChevronDownIcon } from "../../shared/icons";
import { withUtm } from "../../shared/lib/utils";
import { useT } from "../../shared/i18n";
import data from "./patchlog.json";

/** The log is data, in patchlog.json; this module only draws it. */

type Block =
  | { type: "p" | "note"; text: string }
  | { type: "code"; text: string }
  | { type: "list"; items: string[] };

type Entry = {
  id: string;
  title: string;
  /** One line under the title: what it is, before any detail. */
  lead: string;
  tag?: string;
  /** Which half of the product changed: the engine, or the launcher. */
  scope?: "browser" | "launcher";
  locked?: boolean;
  blocks: Block[];
};

type Release = { version: string; date: string; entries: Entry[] };

const RELEASES = data.releases as Release[];
/** Newest release, and the one the picker starts on. */
const LATEST = RELEASES[0];

/** "new" is an addition, anything else reads as a correction. */
const tagColor = (tag: string) => (tag === "new" ? "success" : "primary");

const SCOPE_LABEL: Record<string, string> = {
  browser: "Browser",
  launcher: "Launcher",
};

/** Inline markup, deliberately tiny: `code`, **strong**, *emphasis*. */
function Rich({ text }: { text: string }) {
  const parts = text.split(/(`[^`]+`|\*\*[^*]+\*\*|\*[^*]+\*)/g);
  return (
    <>
      {parts.map((p, i) => {
        if (p.startsWith("`") && p.endsWith("`") && p.length > 2) {
          return (
            <code
              key={i}
              className="rounded bg-bg-weak-50 px-1 py-0.5 font-mono text-[11px] text-text-strong-950"
            >
              {p.slice(1, -1)}
            </code>
          );
        }
        if (p.startsWith("**") && p.endsWith("**") && p.length > 4) {
          return (
            <strong key={i} className="text-text-strong-950">
              {p.slice(2, -2)}
            </strong>
          );
        }
        if (p.startsWith("*") && p.endsWith("*") && p.length > 2) {
          return <em key={i}>{p.slice(1, -1)}</em>;
        }
        return <Fragment key={i}>{p}</Fragment>;
      })}
    </>
  );
}

function Blocks({ blocks }: { blocks: Block[] }) {
  return (
    <>
      {blocks.map((b, i) => {
        const spaced = i === 0 ? "" : "mt-2";
        if (b.type === "code") {
          return (
            <pre
              key={i}
              className={cn(
                "m-0 overflow-x-auto rounded-lg bg-bg-weak-50 p-3 font-mono text-[11px] leading-relaxed text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200",
                i === 0 ? "" : "mt-2.5",
              )}
            >
              {b.text}
            </pre>
          );
        }
        if (b.type === "list") {
          return (
            <ul key={i} className={cn("m-0 flex list-none flex-col gap-1.5 p-0", spaced)}>
              {b.items.map((it, j) => (
                <li key={j} className="flex gap-2 text-paragraph-xs text-text-sub-600">
                  <span className="mt-[7px] size-1 shrink-0 rounded-full bg-text-soft-400" />
                  <span>
                    <Rich text={it} />
                  </span>
                </li>
              ))}
            </ul>
          );
        }
        return (
          <p
            key={i}
            className={cn(
              "m-0 text-paragraph-xs",
              b.type === "note" ? "text-text-soft-400" : "text-text-sub-600",
              spaced,
            )}
          >
            <Rich text={b.text} />
          </p>
        );
      })}
    </>
  );
}

function ReleasePicker({
  value,
  onChange,
}: {
  value: Release;
  onChange: (r: Release) => void;
}) {
  const [open, setOpen] = useState(false);
  return (
    <div className="relative">
      <button
        type="button"
        className="flex cursor-pointer items-center gap-2 rounded-lg border-0 bg-bg-weak-50 px-2.5 py-[7px] text-label-xs text-text-strong-950 ring-1 ring-inset ring-stroke-soft-200 transition-colors hover:bg-bg-white-0"
        onClick={() => setOpen((v) => !v)}
      >
        <span>v{value.version}</span>
        {value === LATEST && (
          <Badge color="success" variant="filled" size="small">
            latest
          </Badge>
        )}
        <span
          className={cn(
            "grid place-items-center text-icon-soft-400 transition-transform",
            open && "rotate-180",
          )}
        >
          <ChevronDownIcon className="size-4" />
        </span>
      </button>

      {open && (
        <>
          {/* Click anywhere else and the list goes away. */}
          <div className="fixed inset-0 z-10" onClick={() => setOpen(false)} />
          <div className="absolute right-0 z-20 mt-1.5 min-w-[190px] overflow-hidden rounded-xl bg-bg-white-0 p-1 shadow-lg ring-1 ring-stroke-soft-200">
            {RELEASES.map((r) => (
              <button
                key={r.version}
                type="button"
                className={cn(
                  "flex w-full cursor-pointer items-center justify-between gap-3 rounded-lg border-0 px-2.5 py-2 text-left text-label-xs transition-colors",
                  r === value
                    ? "bg-primary-alpha-10 text-primary-base"
                    : "bg-transparent text-text-sub-600 hover:bg-bg-weak-50",
                )}
                onClick={() => {
                  onChange(r);
                  setOpen(false);
                }}
              >
                <span>v{r.version}</span>
                <span className="text-paragraph-xs text-text-soft-400">{r.date}</span>
              </button>
            ))}
          </div>
        </>
      )}
    </div>
  );
}

function LockNotice() {
  const t = useT();
  return (
    <div className="mt-2.5 flex flex-col gap-2 rounded-lg bg-warning-alpha-16 p-3 ring-1 ring-inset ring-warning-base/30">
      <div className="flex items-center gap-2 text-label-xs text-text-strong-950">
        <span className="text-warning-base">
          <LockedIcon className="size-[15px]" />
        </span>
        <span>
          {t("Ships at {n} stars on the repository", {
            n: data.starsRequired.toLocaleString("en-US"),
          })}
        </span>
      </div>
      <p className="m-0 text-paragraph-xs text-text-sub-600">
        The code is in the tree behind a build flag. Released binaries are built with it
        off, and the vocabulary is not compiled in either — a command name left in a
        shipped binary is exactly the kind of string that gets found and matched against a
        product.
      </p>
      {data.repoUrl && (
        <div>
          <Button
            size="xsmall"
            variant="neutral"
            mode="stroke"
            onClick={() => openUrl(withUtm(data.repoUrl)).catch(() => {})}
          >
            <span className="mr-1.5 inline-grid place-items-center align-middle">
              <StarOutlineIcon className="size-[14px]" />
            </span>
            Star the repository
          </Button>
        </div>
      )}
    </div>
  );
}

function EntryCard({ entry }: { entry: Entry }): ReactNode {
  return (
    <article className="rounded-xl bg-bg-white-0 p-4 ring-1 ring-inset ring-stroke-soft-200">
      <div className="flex flex-wrap items-center gap-2">
        <h2 className="m-0 text-label-sm text-text-strong-950">{entry.title}</h2>
        <span className="rounded-4 bg-bg-weak-50 px-1.5 py-0.5 text-[10.5px] font-bold uppercase tracking-[0.5px] text-text-soft-400">
          {SCOPE_LABEL[entry.scope ?? "browser"]}
        </span>
        {entry.tag && (
          <Badge color={tagColor(entry.tag)} variant="filled" size="small">
            {entry.tag}
          </Badge>
        )}
        {entry.locked && (
          <Badge color="warning" variant="filled" size="small">
            locked
          </Badge>
        )}
      </div>
      <p className="m-0 mb-2.5 mt-1 max-w-[80ch] text-paragraph-xs text-text-soft-400">
        {entry.lead}
      </p>
      <div className="max-w-[80ch]">
        <Blocks blocks={entry.blocks} />
      </div>
      {entry.locked && <LockNotice />}
    </article>
  );
}

export function PatchLogPage() {
  const t = useT();
  const [release, setRelease] = useState<Release>(LATEST);

  return (
    <section className="flex flex-col">
      <Topbar crumbs={["System", "Patch log"]} />

      <div className="mb-1.5 flex items-start justify-between gap-4">
        <h1 className="m-0 text-title-h5 text-text-strong-950">Patch log</h1>
        <ReleasePicker value={release} onChange={setRelease} />
      </div>

      {/* Translated piecewise: the two <strong> labels sit mid-sentence, and a
          single key cannot span an element boundary. Chinese keeps the same
          order, so the split reads correctly in both languages. */}
      <p className="m-0 mb-3.5 max-w-[70ch] text-paragraph-xs text-text-soft-400">
        {t("What changed, and why.")}{" "}
        <strong>{t("Browser")}</strong>{" "}
        {t("entries live in the patched core itself — a page cannot tell them from what a stock Chromium does.")}{" "}
        <strong>{t("Launcher")}</strong>{" "}
        {t("entries are this app: what a profile is made of, and what it starts with.")}
      </p>

      <div className="mb-3 flex items-center gap-2.5">
        <span className="text-subheading-2xs text-text-soft-400">
          v{release.version} · {release.date}
        </span>
        <span className="h-px flex-1 bg-stroke-soft-200" />
        <span className="text-paragraph-xs text-text-soft-400">
          {release.entries.length} {release.entries.length === 1 ? "change" : "changes"}
        </span>
      </div>

      <div className="flex flex-col gap-2.5 pb-6">
        {release.entries.map((e) => (
          <EntryCard key={e.id} entry={e} />
        ))}
      </div>
    </section>
  );
}
