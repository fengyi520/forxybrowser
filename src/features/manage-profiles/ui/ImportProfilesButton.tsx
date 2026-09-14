import { useState } from "react";
import { Button } from "@proxyshard/shardx-ui-kit";
import { DownloadIcon } from "../../../shared/icons";
import { useT } from "../../../shared/i18n";
import { ImportProfilesDialog } from "./ImportProfilesDialog";

export function ImportProfilesButton() {
  const t = useT();
  const [open, setOpen] = useState(false);
  return (
    <>
      <Button
        variant="neutral"
        mode="stroke"
        size="small"
        leftIcon={<DownloadIcon className="size-4" />}
        onClick={() => setOpen(true)}
        title={t("Import profiles from file")}
      >
        {t("Import")}
      </Button>
      <ImportProfilesDialog open={open} onClose={() => setOpen(false)} />
    </>
  );
}
