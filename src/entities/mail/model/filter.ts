import type { MailProvider, Mailbox } from "./types";

/// Filter mailboxes the way the pool table shows them.
///
/// Deliberately a pure function rather than a store method. Calling it from a
/// zustand selector (`useMail((s) => s.visible())`) returns a **new array on
/// every call**, and zustand v5 feeds selectors through `useSyncExternalStore`,
/// whose `getSnapshot` must return a cached value — a fresh reference each call
/// reads as "the snapshot changed" on every check, so React re-renders forever
/// and throws #185 (Maximum update depth exceeded). Select the raw fields and
/// memoise this instead.
export function filterMailboxes(
  mailboxes: Mailbox[],
  search: string,
  providerFilter: MailProvider | "all",
  statusFilter: string,
): Mailbox[] {
  const q = search.trim().toLowerCase();
  return mailboxes.filter((m) => {
    if (providerFilter !== "all" && m.provider !== providerFilter) return false;
    if (statusFilter && m.status !== statusFilter) return false;
    if (!q) return true;
    return (
      m.address.toLowerCase().includes(q) ||
      m.name.toLowerCase().includes(q) ||
      m.notes.toLowerCase().includes(q) ||
      m.tags.some((t) => t.toLowerCase().includes(q))
    );
  });
}
