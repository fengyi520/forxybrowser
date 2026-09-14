import { Button } from "@proxyshard/shardx-ui-kit";
import { UploadIcon } from "../../../shared/icons";
import { useProfile } from "../../../entities/profile";
import { useT } from "../../../shared/i18n";

/** Import portable `.fxprofile` archives picked from disk (multi-select). */
export function ImportFxProfilesButton() {
  const t = useT();
  const importFxProfiles = useProfile((s) => s.importFxProfiles);
  return (
    <Button
      variant="neutral"
      mode="stroke"
      size="small"
      leftIcon={<UploadIcon className="size-4" />}
      onClick={importFxProfiles}
      title={t("Import portable .fxprofile archives from disk")}
    >
      {t("Import .fx")}
    </Button>
  );
}
