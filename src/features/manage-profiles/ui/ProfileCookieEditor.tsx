import { useProfile } from "../../../entities/profile";
import { CookieEditorDialog } from "./CookieEditorDialog";

/// Store-gated CookieEditorDialog. Renders nothing while no profile is
/// targeted. Passes the live running state so the editor can label whether
/// edits hot-apply.
export function ProfileCookieEditor() {
  const target = useProfile((s) => s.cookieEditor);
  const isRunning = useProfile((s) => (target ? !!s.running[target.profile.id] : false));
  const setCookieEditor = useProfile((s) => s.setCookieEditor);
  const reload = useProfile((s) => s.reload);

  if (!target) return null;

  return (
    <CookieEditorDialog
      profile={target.profile}
      isRunning={isRunning}
      onClose={() => setCookieEditor(null)}
      onSaved={() => { setCookieEditor(null); reload(); }}
    />
  );
}
