import { useMemo } from "react";
import { Button, Checkbox } from "@proxyshard/shardx-ui-kit";
import Badge from "../../shared/ui/Badge";
import { DeleteIcon, EditIcon, RefreshIcon } from "../../shared/icons";
import { useT } from "../../shared/i18n";
import { useAccounts, ACCOUNT_STATUSES, type AccountEntry } from "../../entities/account";

const STATUS_COLORS: Record<AccountEntry["status"], "gray" | "information" | "success" | "warning" | "error"> = {
  new: "gray",
  warming: "information",
  stable: "success",
  risk: "warning",
  verification: "warning",
  banned: "error",
};

export function AccountStatusBadge({ status }: { status: AccountEntry["status"] }) {
  const t = useT();
  return (
    <Badge color={STATUS_COLORS[status] ?? "gray"} variant="filled" size="small">
      {t(`Account status: ${status}`)}
    </Badge>
  );
}

export function AccountCookieBadge({ account, onCheck }: { account: AccountEntry; onCheck: (id: string) => void }) {
  const t = useT();
  const s = account.cookie_status;
  if (s === "ok") {
    return <Badge color="success" variant="filled" size="small" dot title={account.cookie_checked_at ?? undefined}>{t("Cookies OK")}</Badge>;
  }
  if (s === "empty") {
    return <Badge color="warning" variant="filled" size="small" dot title={account.cookie_checked_at ?? undefined}>{t("Cookies empty")}</Badge>;
  }
  if (s === "no_profile") {
    return <Badge color="gray" variant="filled" size="small">{t("No profile bound")}</Badge>;
  }
  return (
    <button
      type="button"
      className="cursor-pointer border-0 bg-transparent p-0 text-paragraph-xs text-text-sub-600 underline decoration-dotted underline-offset-2 transition-colors hover:text-primary-base"
      onClick={() => onCheck(account.id)}
      title={t("Check cookies")}
    >
      {t("Never checked")}
    </button>
  );
}

export function AccountRow({ account }: { account: AccountEntry }) {
  const t = useT();
  const selected = useAccounts((s) => s.selected.has(account.id));
  const select = useAccounts((s) => s.select);
  const setEditing = useAccounts((s) => s.setEditing);
  const remove = useAccounts((s) => s.remove);
  const checkCookies = useAccounts((s) => s.checkCookies);
  const profileName = useAccounts((s) => s.profileName);
  const proxyName = useAccounts((s) => s.proxyName);

  return (
    <div className="relative border-t border-stroke-soft-200 first:border-t-0">
      <div className="a-cols transition-colors hover:bg-bg-weak-50">
        <div>
          <Checkbox
            checked={selected}
            onChange={() => select(account.id, !selected)}
            title={t("Select account")}
          />
        </div>
        <div>
          <Badge color="primary" variant="light" size="small">{account.platform || "other"}</Badge>
        </div>
        <div className="min-w-0">
          <div className="truncate text-label-sm text-text-strong-950">{account.account_name}</div>
          {account.tags.length > 0 && (
            <div className="mt-0.5 flex flex-wrap gap-1">
              {account.tags.slice(0, 4).map((tag) => (
                <Badge key={tag} color="gray" variant="lighter" size="small">{tag}</Badge>
              ))}
              {account.tags.length > 4 && (
                <span className="text-paragraph-xs text-text-soft-400">+{account.tags.length - 4}</span>
              )}
            </div>
          )}
        </div>
        <div className="min-w-0 truncate text-paragraph-sm text-text-sub-600">{profileName(account.profile_id)}</div>
        <div className="min-w-0 truncate text-paragraph-sm text-text-sub-600" title={account.proxy_id ?? undefined}>{proxyName(account.proxy_id)}</div>
        <div><AccountStatusBadge status={account.status} /></div>
        <div><AccountCookieBadge account={account} onCheck={() => checkCookies(account.id)} /></div>
        <div className="text-paragraph-sm tabular-nums text-text-sub-600">{account.registered_at ?? "—"}</div>
        <div className="flex justify-end gap-1">
          <Button variant="neutral" mode="stroke" size="xsmall" onlyIcon onClick={() => checkCookies(account.id)} title={t("Check cookies")} leftIcon={<RefreshIcon />} />
          <Button variant="neutral" mode="stroke" size="xsmall" onlyIcon onClick={() => setEditing(account)} title={t("Edit")} leftIcon={<EditIcon />} />
          <Button variant="error" mode="filled" size="xsmall" onlyIcon onClick={() => remove(account.id)} title={t("Delete")} leftIcon={<DeleteIcon />} />
        </div>
      </div>
    </div>
  );
}

function FilterChip({ active, onClick, children }: { active: boolean; onClick: () => void; children: React.ReactNode }) {
  return (
    <button
      type="button"
      onClick={onClick}
      className={`cursor-pointer rounded-md border-0 px-2 py-0.5 text-label-xs transition-colors ${
        active ? "bg-primary-alpha-10 text-primary-base" : "bg-bg-weak-50 text-text-sub-600 hover:text-text-strong-950"
      }`}
    >
      {children}
    </button>
  );
}

export function AccountTable() {
  const t = useT();
  const accounts = useAccounts((s) => s.accounts);
  const statusFilter = useAccounts((s) => s.statusFilter);
  const platformFilter = useAccounts((s) => s.platformFilter);
  const search = useAccounts((s) => s.search);
  const stats = useAccounts((s) => s.stats);
  const setStatusFilter = useAccounts((s) => s.setStatusFilter);
  const setPlatformFilter = useAccounts((s) => s.setPlatformFilter);

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    return accounts.filter((a) => {
      if (statusFilter !== "all" && a.status !== statusFilter) return false;
      if (platformFilter !== "all" && a.platform !== platformFilter) return false;
      if (!q) return true;
      return (
        a.account_name.toLowerCase().includes(q) ||
        a.platform.toLowerCase().includes(q) ||
        a.tags.some((tag) => tag.toLowerCase().includes(q)) ||
        a.notes.toLowerCase().includes(q)
      );
    });
  }, [accounts, statusFilter, platformFilter, search]);

  const platformOptions = useMemo(() => {
    const seen = new Set<string>();
    for (const a of accounts) seen.add(a.platform);
    return [...seen].sort();
  }, [accounts]);

  return (
    <div className="flex flex-col gap-2.5">
      <div className="flex flex-wrap items-center gap-1.5">
        <span className="mr-1 text-subheading-2xs text-text-soft-400">{t("Status")}:</span>
        <FilterChip active={statusFilter === "all"} onClick={() => setStatusFilter("all")}>
          {t("All")} {stats ? `(${stats.total})` : ""}
        </FilterChip>
        {ACCOUNT_STATUSES.map((s) => (
          <FilterChip key={s} active={statusFilter === s} onClick={() => setStatusFilter(statusFilter === s ? "all" : s)}>
            {t(`Account status: ${s}`)}
            {stats ? ` (${stats.by_status[s] ?? 0})` : ""}
          </FilterChip>
        ))}
      </div>
      {platformOptions.length > 1 && (
        <div className="flex flex-wrap items-center gap-1.5">
          <span className="mr-1 text-subheading-2xs text-text-soft-400">{t("Platform")}:</span>
          <FilterChip active={platformFilter === "all"} onClick={() => setPlatformFilter("all")}>
            {t("All")}
          </FilterChip>
          {platformOptions.map((p) => (
            <FilterChip key={p} active={platformFilter === p} onClick={() => setPlatformFilter(platformFilter === p ? "all" : p)}>
              {p}
            </FilterChip>
          ))}
        </div>
      )}
      <div className="overflow-hidden rounded-12 bg-bg-white-0 shadow-[var(--shadow-xs)] ring-1 ring-inset ring-stroke-soft-200">
        <div className="a-cols w-full border-b border-stroke-soft-200 bg-bg-weak-50 text-subheading-2xs text-text-soft-400">
          <div></div>
          <div>{t("Platform")}</div>
          <div>{t("Account")}</div>
          <div>{t("Profile")}</div>
          <div>{t("Proxy")}</div>
          <div>{t("Status")}</div>
          <div>{t("Cookies")}</div>
          <div>{t("Registered")}</div>
          <div className="text-right">{t("Actions")}</div>
        </div>
        {filtered.map((a) => <AccountRow key={a.id} account={a} />)}
        {accounts.length === 0 && (
          <div className="flex flex-col items-center gap-2.5 px-6 py-14 text-center">
            <div className="grid size-14 place-items-center rounded-[14px] bg-primary-alpha-10 text-primary-base ring-1 ring-inset ring-primary-alpha-24">
              <span className="text-title-h3">👤</span>
            </div>
            <h3 className="m-0 text-label-sm text-text-strong-950">{t("No accounts yet")}</h3>
            <p className="m-0 max-w-[420px] text-paragraph-sm text-text-sub-600">
              {t("Register accounts from your profiles or add them by hand, then track cookie health as you operate them.")}
            </p>
          </div>
        )}
        {accounts.length > 0 && filtered.length === 0 && (
          <div className="px-6 py-10 text-center text-paragraph-sm text-text-soft-400">
            {t("No accounts match the current filters.")}
          </div>
        )}
      </div>
    </div>
  );
}