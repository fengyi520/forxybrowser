import { ToolbarRow } from "../../shared/ui";
import { LibraryFolderButton, ImportFromFileButton, PasteJsonButton } from "../../features/manage-fingerprints";

export function FingerprintToolbar() {
  return (
    <ToolbarRow className="!mb-0">
      <LibraryFolderButton />
      <ImportFromFileButton />
      <PasteJsonButton />
    </ToolbarRow>
  );
}
