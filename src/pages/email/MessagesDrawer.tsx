import { useEffect, useState } from "react";
import { Button } from "@proxyshard/shardx-ui-kit";
import { Badge, EmptyState, Panel } from "../../shared/ui";
import { DownloadIcon, RefreshIcon } from "../../shared/icons";
import { clip } from "../../shared/lib/clipboard";
import { toast } from "../../shared/lib/toast";
import { useT } from "../../shared/i18n";
import { useMail } from "../../entities/mail";
import { shortStamp } from "./MailboxTable";

/// Right-hand drawer that reads one mailbox: the message list, the body of the
/// selected one, and a one-click copy of whatever code was extracted.
///
/// The point of this screen is the code, so it is the loudest thing on it —
/// a run that is waiting on a mailbox usually has a person watching.
export function MessagesDrawer() {
  const t = useT();
  const box = useMail((s) => s.viewing);
  const messages = useMail((s) => s.messages);
  const loading = useMail((s) => s.messagesLoading);
  const error = useMail((s) => s.messagesError);
  const bodies = useMail((s) => s.bodies);
  const loadBody = useMail((s) => s.loadBody);
  const close = useMail((s) => s.closeMessages);
  const openMessages = useMail((s) => s.openMessages);

  const [openId, setOpenId] = useState<string | null>(null);

  useEffect(() => {
    if (openId) void loadBody(openId);
  }, [openId, loadBody]);

  if (!box) return null;

  return (
    <aside className="fixed right-0 top-[var(--titlebar-h)] z-40 flex h-[calc(100vh-var(--titlebar-h))] w-[460px] flex-col border-l border-stroke-soft-200 bg-bg-white-0 shadow-[var(--shadow-lg)]">
      <div className="flex items-center gap-2 border-b border-stroke-soft-200 px-4 py-3">
        <div className="min-w-0 flex-1">
          <p className="truncate text-label-sm font-semibold text-text-strong-950">{box.address}</p>
          <p className="text-paragraph-xs text-text-soft-400">
            {t("{n} message(s)", { n: messages.length })}
          </p>
        </div>
        <Button
          variant="neutral"
          mode="stroke"
          size="xsmall"
          leftIcon={<RefreshIcon className="size-4" />}
          onClick={() => void openMessages(box)}
        >
          {t("Refresh")}
        </Button>
        <Button variant="neutral" mode="ghost" size="xsmall" onClick={close}>
          {t("Close")}
        </Button>
      </div>

      {loading && <p className="px-4 py-3 text-paragraph-xs text-text-soft-400">{t("Reading the mailbox…")}</p>}

      {error && (
        <div className="m-4 rounded-lg bg-[var(--color-error-background)] px-3 py-2 text-paragraph-xs text-[var(--color-error)]">
          {error}
        </div>
      )}

      {!loading && !error && messages.length === 0 && (
        <EmptyState
          icon={<DownloadIcon className="size-5" />}
          title={t("Nothing in this mailbox")}
          description={t("Mail arrives here when a service sends its verification message. Use Refresh once it should have landed.")}
        />
      )}

      <div className="min-h-0 flex-1 overflow-y-auto">
        {messages.map((m) => {
          const isOpen = openId === m.id;
          const body = bodies[m.id];
          return (
            <div key={m.id} className="border-b border-stroke-soft-200 px-4 py-3">
              <button
                type="button"
                className="w-full text-left"
                onClick={() => setOpenId(isOpen ? null : m.id)}
              >
                <div className="flex items-start gap-2">
                  <span className="min-w-0 flex-1">
                    <span className="block truncate text-label-xs font-medium text-text-strong-950">
                      {m.subject || t("(no subject)")}
                    </span>
                    <span className="block truncate text-paragraph-xs text-text-soft-400">
                      {m.from || "—"} · {m.received_at ? shortStamp(m.received_at) : ""}
                    </span>
                  </span>
                  {m.code && (
                    <Badge color="success" variant="lighter" size="small">
                      {m.code}
                    </Badge>
                  )}
                </div>
                {!isOpen && m.intro && (
                  <p className="mt-1 line-clamp-2 text-paragraph-xs text-text-sub-600">{m.intro}</p>
                )}
              </button>

              {isOpen && (
                <div className="mt-2">
                  {m.code && (
                    <Button
                      variant="primary"
                      mode="filled"
                      size="xsmall"
                      className="mb-2"
                      onClick={() => void copyCode(m.code!, t)}
                    >
                      {t("Copy code {code}", { code: m.code })}
                    </Button>
                  )}
                  <pre className="max-h-72 overflow-auto whitespace-pre-wrap break-words rounded-lg bg-bg-weak-50 p-3 text-[11px] leading-5 text-text-sub-600">
                    {body === undefined ? t("Loading…") : body || m.intro || t("(empty body)")}
                  </pre>
                </div>
              )}
            </div>
          );
        })}
      </div>

      <div className="border-t border-stroke-soft-200 px-4 py-2 text-paragraph-xs text-text-soft-400">
        {t("Bodies are read on demand; the preview is whatever the provider sent with the list.")}
      </div>
    </aside>
  );
}

async function copyCode(code: string, t: (s: string) => string) {
  const ok = await clip.write(code);
  if (ok) toast.ok(t("Code copied"));
  else toast.err(t("Could not copy"));
}

/// The pool panel: rent, return, and test every mailbox at once.
export function PoolPanel() {
  const t = useT();
  const stats = useMail((s) => s.stats);
  const releaseAll = useMail((s) => s.releaseAll);
  const testAll = useMail((s) => s.testAll);

  return (
    <Panel className="p-4">
      <div className="flex flex-wrap items-center gap-x-6 gap-y-3">
        <Stat label={t("In the pool")} value={stats.total} />
        <Stat label={t("Available")} value={stats.available} accent />
        <Stat label={t("In use")} value={stats.in_use} />
        <Stat label={t("Disabled")} value={stats.disabled} />
        <Stat label={t("Failing")} value={stats.error} danger={stats.error > 0} />
        <div className="ml-auto flex items-center gap-2">
          <Button variant="neutral" mode="stroke" size="small" onClick={() => void testAll()}>
            {t("Test all")}
          </Button>
          <Button
            variant="neutral"
            mode="stroke"
            size="small"
            disabled={stats.in_use === 0}
            onClick={() => void releaseAll()}
          >
            {t("Return all")}
          </Button>
        </div>
      </div>
      {stats.by_provider.length > 0 && (
        <div className="mt-3 flex flex-wrap items-center gap-2 border-t border-stroke-soft-200 pt-3">
          <span className="text-paragraph-xs text-text-soft-400">{t("By provider")}:</span>
          {stats.by_provider.map(([provider, n]) => (
            <Badge key={provider} color="gray" variant="lighter" size="small">
              {provider} · {n}
            </Badge>
          ))}
        </div>
      )}
    </Panel>
  );
}

function Stat({
  label,
  value,
  accent,
  danger,
}: {
  label: string;
  value: number;
  accent?: boolean;
  danger?: boolean;
}) {
  return (
    <div className="flex flex-col">
      <span className="text-paragraph-xs text-text-soft-400">{label}</span>
      <span
        className={
          "text-title-h6 font-semibold " +
          (danger
            ? "text-[var(--color-error)]"
            : accent
              ? "text-[var(--color-primary-base)]"
              : "text-text-strong-950")
        }
      >
        {value}
      </span>
    </div>
  );
}
