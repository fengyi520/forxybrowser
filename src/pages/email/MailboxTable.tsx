import { useMemo } from "react";
import { Button, Checkbox, Tooltip } from "@proxyshard/shardx-ui-kit";
import { Badge, CardHead, EmptyState, Panel } from "../../shared/ui";
import { DeleteIcon, EditIcon, EyeIcon, RefreshIcon, KeyIcon, PlayIcon, StopIcon } from "../../shared/icons";
import { useT } from "../../shared/i18n";
import { STATUS_LABELS, filterMailboxes, useMail, type MailStatus } from "../../entities/mail";
import { AddressCell, ProviderBadge } from "./MailboxEditor";

const STATUS_COLOR: Record<MailStatus, "success" | "primary" | "gray" | "error"> = {
  available: "success",
  in_use: "primary",
  disabled: "gray",
  error: "error",
};

/// The pool's main table. Every row is a receiving address plus what the pool
/// currently knows about it: who holds it, whether it answered last time, and
/// the last code it produced.
export function MailboxTable() {
  const t = useT();
  // Raw fields + a memo, never a selector that builds the array: see the note
  // on MailStore about zustand v5 and `getSnapshot` identity.
  const mailboxes = useMail((s) => s.mailboxes);
  const search = useMail((s) => s.search);
  const providerFilter = useMail((s) => s.providerFilter);
  const statusFilter = useMail((s) => s.statusFilter);
  const rows = useMemo(
    () => filterMailboxes(mailboxes, search, providerFilter, statusFilter),
    [mailboxes, search, providerFilter, statusFilter],
  );
  const selected = useMail((s) => s.selected);
  const toggleSelected = useMail((s) => s.toggleSelected);
  const setSelected = useMail((s) => s.setSelected);
  const setEditing = useMail((s) => s.setEditing);
  const setManualCodeFor = useMail((s) => s.setManualCodeFor);
  const openMessages = useMail((s) => s.openMessages);
  const remove = useMail((s) => s.remove);
  const test = useMail((s) => s.test);
  const testing = useMail((s) => s.testing);
  const allocate = useMail((s) => s.allocate);
  const release = useMail((s) => s.release);

  if (rows.length === 0) {
    return (
      <Panel>
        <EmptyState
          icon={<KeyIcon className="size-5" />}
          title={t("No mailboxes yet")}
          description={t("Add an IMAP mailbox, point at a Graph app registration, or mint a disposable address. A workflow's \"wait for email code\" node then reads the code out of it.")}
        />
      </Panel>
    );
  }

  const allSelected = rows.length > 0 && rows.every((r) => selected.includes(r.id));

  return (
    <Panel>
      <CardHead
        title={t("Mailboxes")}
        count={rows.length}
        hint={t("one row per receiving address")}
        actions={
          selected.length > 0 ? (
            <span className="text-paragraph-xs text-text-sub-600">
              {t("{n} selected", { n: selected.length })}
            </span>
          ) : null
        }
      />
      <div className="overflow-x-auto">
        <table className="w-full border-collapse text-left">
          <thead>
            <tr className="border-b border-stroke-soft-200 text-paragraph-xs text-text-soft-400">
              <th className="w-8 px-3 py-2">
                <Checkbox
                  checked={allSelected}
                  onChange={(e) => setSelected(e.target.checked ? rows.map((r) => r.id) : [])}
                />
              </th>
              <th className="px-3 py-2 font-medium">{t("Address")}</th>
              <th className="px-3 py-2 font-medium">{t("Provider")}</th>
              <th className="px-3 py-2 font-medium">{t("Status")}</th>
              <th className="px-3 py-2 font-medium">{t("Held by")}</th>
              <th className="px-3 py-2 font-medium">{t("Last check")}</th>
              <th className="px-3 py-2 text-right font-medium">{t("Actions")}</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((box) => {
              const result = testing[box.id];
              return (
                <tr key={box.id} className="border-b border-stroke-soft-200 last:border-0 hover:bg-bg-weak-50">
                  <td className="px-3 py-2 align-top">
                    <Checkbox
                      checked={selected.includes(box.id)}
                      onChange={() => toggleSelected(box.id)}
                    />
                  </td>
                  <td className="max-w-[280px] px-3 py-2 align-top">
                    <AddressCell box={box} />
                    {box.last_error && (
                      <p className="mt-0.5 text-[11px] text-[var(--color-error)]" title={box.last_error}>
                        {truncate(box.last_error, 90)}
                      </p>
                    )}
                    {result && !result.ok && (
                      <p className="mt-0.5 text-[11px] text-[var(--color-error)]">
                        {truncate(result.error, 90)}
                      </p>
                    )}
                    {result?.ok && (
                      <p className="mt-0.5 text-[11px] text-[var(--color-success)]">
                        {t("{n} message(s) · {ms} ms", { n: result.message_count, ms: result.took_ms })}
                      </p>
                    )}
                  </td>
                  <td className="px-3 py-2 align-top">
                    <ProviderBadge provider={box.provider} />
                    {box.tags.length > 0 && (
                      <div className="mt-1 flex flex-wrap gap-1">
                        {box.tags.slice(0, 3).map((tag) => (
                          <Badge key={tag} color="gray" variant="lighter" size="small">
                            {tag}
                          </Badge>
                        ))}
                      </div>
                    )}
                  </td>
                  <td className="px-3 py-2 align-top">
                    <Badge color={STATUS_COLOR[box.status]} variant="lighter" size="small" dot>
                      {STATUS_LABELS[box.status]}
                    </Badge>
                  </td>
                  <td className="px-3 py-2 align-top text-paragraph-xs text-text-sub-600">
                    {box.assigned_account_id ? (
                      <span className="mono">{truncate(box.assigned_account_id, 18)}</span>
                    ) : (
                      <span className="text-text-soft-400">—</span>
                    )}
                  </td>
                  <td className="px-3 py-2 align-top text-paragraph-xs text-text-sub-600">
                    {box.last_check_at ? shortStamp(box.last_check_at) : t("never")}
                  </td>
                  <td className="px-3 py-2 align-top">
                    <div className="flex items-center justify-end gap-1">
                      {box.provider === "manual" ? (
                        <IconAction
                          title={t("Record a code read by hand")}
                          onClick={() => setManualCodeFor(box)}
                        >
                          <KeyIcon className="size-4" />
                        </IconAction>
                      ) : (
                        <IconAction title={t("Read the mailbox now")} onClick={() => void openMessages(box)}>
                          <EyeIcon className="size-4" />
                        </IconAction>
                      )}
                      {box.provider !== "manual" && (
                        <IconAction
                          title={t("Test this mailbox")}
                          onClick={() => void test(box.id)}
                        >
                          <RefreshIcon className="size-4" />
                        </IconAction>
                      )}
                      {box.status === "in_use" ? (
                        <IconAction
                          title={t("Return to the pool")}
                          onClick={() => void release(box.id)}
                        >
                          <StopIcon className="size-4" />
                        </IconAction>
                      ) : (
                        <IconAction
                          title={t("Rent this mailbox")}
                          onClick={() => void allocate(box.id)}
                          disabled={box.status === "disabled"}
                        >
                          <PlayIcon className="size-4" />
                        </IconAction>
                      )}
                      <IconAction title={t("Edit")} onClick={() => setEditing(box)}>
                        <EditIcon className="size-4" />
                      </IconAction>
                      <IconAction title={t("Remove")} onClick={() => void remove(box.id)}>
                        <DeleteIcon className="size-4" />
                      </IconAction>
                    </div>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </Panel>
  );
}

/** Small square icon button used in the row action strip. */
function IconAction({
  title,
  onClick,
  disabled,
  children,
}: {
  title: string;
  onClick: () => void;
  disabled?: boolean;
  children: React.ReactNode;
}) {
  return (
    <Tooltip content={title}>
      <Button
        variant="neutral"
        mode="ghost"
        size="xsmall"
        disabled={disabled}
        aria-label={title}
        onClick={onClick}
        className="text-icon-soft-400 hover:text-text-strong-950"
      >
        {children}
      </Button>
    </Tooltip>
  );
}

function truncate(s: string, n: number): string {
  return s.length > n ? `${s.slice(0, n)}…` : s;
}

/** `2026-09-24T05:11:00Z` → `09-24 05:11`. */
export function shortStamp(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}
