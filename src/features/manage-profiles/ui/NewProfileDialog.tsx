import { DialogModal } from "@proxyshard/shardx-ui-kit";
import { useProfile } from "../../../entities/profile";
import { useT } from "../../../shared/i18n";
import { InlineEditor } from "./InlineEditor";

/// "New profile" opens this rather than an inline row: the editor is three
/// columns wide, and a table row is the wrong shape for it.
///
/// The open state is derived from the profile store (`expanded === "__new__"`),
/// so saving or cancelling closes the dialog with nothing extra to keep in
/// sync — and editing an existing row still uses the inline editor.
export function NewProfileDialog() {
  const t = useT();
  const expanded = useProfile((s) => s.expanded);
  const draft = useProfile((s) => s.draft);
  const setDraft = useProfile((s) => s.setDraft);
  const proxies = useProfile((s) => s.proxies);
  const fingerprints = useProfile((s) => s.fingerprints);
  const saveDraft = useProfile((s) => s.saveDraft);
  const cancelEdit = useProfile((s) => s.cancelEdit);

  const open = expanded === "__new__" && !!draft;

  return (
    <DialogModal
      open={open}
      onClose={cancelEdit}
      title={t("New profile")}
      hideFooter
      maxWidthClassName="w-[1060px] max-w-[calc(100vw-2rem)]"
      bodyClassName="px-4 pb-2 pt-1"
    >
      {draft && (
        <InlineEditor
          embedded
          draft={draft}
          setDraft={setDraft}
          proxies={proxies}
          fingerprints={fingerprints}
          onSave={saveDraft}
          onCancel={cancelEdit}
        />
      )}
    </DialogModal>
  );
}
