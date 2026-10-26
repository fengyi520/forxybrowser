import { useEffect, useMemo, useState } from "react";
import { Button, DialogModal, Input, Select, Textarea } from "@proxyshard/shardx-ui-kit";
import { PageHead, StatsRow, Metric, Topbar, ToolbarRow, Panel } from "../../shared/ui";
import { AddIcon, KeyIcon, RefreshIcon, SparkleIcon } from "../../shared/icons";
import { useT } from "../../shared/i18n";
import { useStoreChanged } from "../../shared/hooks/useStoreChanged";
import {
  MAIL_PROVIDERS,
  MAIL_STATUSES,
  PROVIDER_LABELS,
  STATUS_LABELS,
  emptyMailbox,
  useMail,
  type MailProvider,
} from "../../entities/mail";
import { MailboxTable } from "./MailboxTable";
import { MailboxEditor } from "./MailboxEditor";
import { MessagesDrawer, PoolPanel } from "./MessagesDrawer";

/// Mailbox pool (邮箱池).
///
/// The screen answers three questions in order: how many addresses are free,
/// which ones answer, and what code each one last produced. Everything a
/// workflow needs — rent, read, return — is reachable from here so the pool can
/// be driven by hand while a flow that uses it is still being debugged.
export function EmailPage() {
  const t = useT();
  const init = useMail((s) => s.init);
  const reload = useMail((s) => s.reload);
  const stats = useMail((s) => s.stats);
  const search = useMail((s) => s.search);
  const setSearch = useMail((s) => s.setSearch);
  const providerFilter = useMail((s) => s.providerFilter);
  const setProviderFilter = useMail((s) => s.setProviderFilter);
  const statusFilter = useMail((s) => s.statusFilter);
  const setStatusFilter = useMail((s) => s.setStatusFilter);
  const setEditing = useMail((s) => s.setEditing);
  const editing = useMail((s) => s.editing);
  const setManualCodeFor = useMail((s) => s.setManualCodeFor);
  const manualCodeFor = useMail((s) => s.manualCodeFor);
  const submitManualCode = useMail((s) => s.submitManualCode);
  const releaseAll = useMail((s) => s.releaseAll);
  const testAll = useMail((s) => s.testAll);
  const createTemp = useMail((s) => s.createTemp);

  const [tempOpen, setTempOpen] = useState(false);

  useEffect(() => {
    void init();
  }, [init]);
  useStoreChanged(reload);

  return (
    <section className="flex flex-col">
      <Topbar crumbs={["Accounts & ops", "Mailboxes"]} search={search} onSearch={setSearch} />
      <PageHead
        title={t("Mailbox pool")}
        description={t("Receiving addresses a workflow can rent, wait on and return. IMAP for real mailboxes, Microsoft Graph for app-registration access, or a disposable address minted on demand.")}
        actions={
          <div className="flex items-center gap-2">
            <Button
              variant="neutral"
              mode="stroke"
              size="small"
              leftIcon={<SparkleIcon className="size-4" />}
              onClick={() => setTempOpen(true)}
            >
              {t("Disposable address")}
            </Button>
            <Button
              variant="primary"
              mode="filled"
              size="small"
              leftIcon={<AddIcon className="size-4" />}
              onClick={() => setEditing(emptyMailbox("imap"))}
            >
              {t("New mailbox")}
            </Button>
          </div>
        }
      />

      <StatsRow cols={4}>
        <Metric label={t("Mailboxes")} value={String(stats.total)} />
        <Metric label={t("Available")} value={String(stats.available)} accent />
        <Metric label={t("In use")} value={String(stats.in_use)} />
        <Metric label={t("Failing")} value={String(stats.error)} />
      </StatsRow>

      <PoolPanel />

      <div className="mt-4">
        <ToolbarRow>
          <div className="w-52">
            <Select
              size="small"
              value={providerFilter}
              onChange={(v) => setProviderFilter(v as MailProvider | "all")}
              options={[
                { value: "all", label: t("All providers") },
                ...MAIL_PROVIDERS.map((p) => ({ value: p, label: PROVIDER_LABELS[p] })),
              ]}
            />
          </div>
          <div className="w-44">
            <Select
              size="small"
              value={statusFilter}
              onChange={setStatusFilter}
              options={[
                { value: "", label: t("Any status") },
                ...MAIL_STATUSES.map((s) => ({ value: s, label: STATUS_LABELS[s] })),
              ]}
            />
          </div>
          <div className="ml-auto flex items-center gap-2">
            <Button
              variant="neutral"
              mode="stroke"
              size="small"
              leftIcon={<RefreshIcon className="size-4" />}
              onClick={() => void testAll()}
            >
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
        </ToolbarRow>
        <MailboxTable />
      </div>

      <HelperNote />

      {editing && <MailboxEditor initial={editing} onClose={() => setEditing(null)} />}
      {manualCodeFor && (
        <ManualCodeDialog
          label={manualCodeFor.address}
          onClose={() => setManualCodeFor(null)}
          onSubmit={(code, note) => void submitManualCode(manualCodeFor.id, code, note)}
        />
      )}
      {tempOpen && (
        <TempMailboxDialog
          onClose={() => setTempOpen(false)}
          onCreate={async (name, base) => {
            await createTemp(name, base);
            setTempOpen(false);
          }}
        />
      )}
      <MessagesDrawer />
    </section>
  );
}

/// The "what is this for" strip at the bottom, so the page explains the two
/// halves (a workflow node, and the SMS page's cousin) without a docs trip.
function HelperNote() {
  const t = useT();
  return (
    <Panel className="mt-4 flex items-start gap-3 p-4">
      <KeyIcon className="mt-0.5 size-4 shrink-0 text-icon-soft-400" />
      <p className="text-paragraph-xs text-text-sub-600">
        {t("A workflow uses these through three nodes: \"Rent mailbox\" takes a free address for the run, \"Wait for email code\" polls it until the code lands, and \"Return mailbox\" frees it again. Leave the mailbox id empty on the wait node and it uses whatever the run rented.")}
      </p>
    </Panel>
  );
}

function ManualCodeDialog({
  label,
  onClose,
  onSubmit,
}: {
  label: string;
  onClose: () => void;
  onSubmit: (code: string, note: string) => void;
}) {
  const t = useT();
  const [code, setCode] = useState("");
  const [note, setNote] = useState("");
  const ready = useMemo(() => code.trim().length > 0, [code]);

  return (
    <DialogModal
      open
      onClose={onClose}
      title={t("Record a code")}
      confirmLabel={t("Save")}
      onConfirm={() => ready && onSubmit(code.trim(), note.trim())}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
      maxWidthClassName="max-w-md"
    >
      <div className="flex flex-col gap-3 py-4">
        <p className="text-paragraph-xs text-text-sub-600">
          {t("Stores a code against {address} so a run that waits on it sees the same shape a polled mailbox would.", { address: label })}
        </p>
        <Input
          label={t("Code")}
          inputSize="small"
          value={code}
          autoFocus
          onChange={(e) => setCode(e.target.value)}
          className="mono"
        />
        <Textarea
          label={t("Note")}
          rows={2}
          value={note}
          onChange={(e) => setNote(e.target.value)}
          placeholder={t("where it came from")}
        />
      </div>
    </DialogModal>
  );
}

function TempMailboxDialog({
  onClose,
  onCreate,
}: {
  onClose: () => void;
  onCreate: (name: string, baseUrl: string) => Promise<void>;
}) {
  const t = useT();
  const [name, setName] = useState("");
  const [base, setBase] = useState("https://api.mail.tm");
  const [busy, setBusy] = useState(false);

  return (
    <DialogModal
      open
      onClose={onClose}
      title={t("Mint a disposable address")}
      confirmLabel={busy ? t("Creating…") : t("Create")}
      onConfirm={() => {
        if (busy) return;
        setBusy(true);
        void onCreate(name, base).finally(() => setBusy(false));
      }}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
      maxWidthClassName="max-w-md"
    >
      <div className="flex flex-col gap-3 py-4">
        <p className="text-paragraph-xs text-text-sub-600">
          {t("Asks the provider for a fresh address and adds it to the pool. The password is generated and stored with the mailbox.")}
        </p>
        <Input
          label={t("Label")}
          inputSize="small"
          value={name}
          onChange={(e) => setName(e.target.value)}
          placeholder={t("optional")}
        />
        <Input
          label={t("API base URL")}
          inputSize="small"
          value={base}
          onChange={(e) => setBase(e.target.value)}
          className="mono"
        />
      </div>
    </DialogModal>
  );
}
