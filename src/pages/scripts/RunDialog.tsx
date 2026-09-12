import { useState } from "react";
import { DialogModal, Switch } from "@proxyshard/shardx-ui-kit";
import { CSSelect } from "../../shared/ui/CSSelect";
import { toast } from "../../shared/lib/toast";
import { useT } from "../../shared/i18n";
import { useScripts, type Script } from "../../entities/script";

export function RunDialog({ script, onClose }: { script: Script; onClose: () => void }) {
  const t = useT();
  const profiles = useScripts((s) => s.profiles);
  const runningById = useScripts((s) => s.runningById);
  const run = useScripts((s) => s.run);
  const [profileId, setProfileId] = useState("");
  const [headless, setHeadless] = useState(false);

  const commit = async () => {
    if (!profileId) {
      toast.err(t("Pick a profile to run on"));
      return;
    }
    const started = await run(script, profileId, headless);
    if (started) onClose();
  };

  const profileOptions = profiles.map((p) => ({
    value: p.id,
    label: runningById[p.id]?.running ? `${p.name || p.id} (${t("running")})` : (p.name || p.id),
  }));

  return (
    <DialogModal
      open
      onClose={onClose}
      title={t("Run script")}
      subtitle={`${script.name} · ${script.steps.length} ${t("steps")}`}
      confirmLabel={t("Run")}
      onConfirm={commit}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
      maxWidthClassName="max-w-[520px]"
    >
      <div className="flex flex-col gap-4 py-4">
        <CSSelect
          title={t("Environment")}
          value={profileId}
          onChange={setProfileId}
          options={profileOptions}
          isSearchable
          placeholder={t("Pick a profile to run on")}
        />
        <div className="flex items-center justify-between rounded-8 bg-bg-weak-50 px-3 py-2.5 ring-1 ring-inset ring-stroke-soft-200">
          <div>
            <div className="text-label-xs text-text-strong-950">{t("Headless")}</div>
            <div className="text-paragraph-xs text-text-soft-400">{t("Run without an open window; the profile is still driven over CDP")}</div>
          </div>
          <Switch checked={headless} onChange={setHeadless} />
        </div>
        <p className="m-0 text-paragraph-xs text-text-soft-400">
          {t("The script runs against the profile's own fingerprint, proxy and cookies. Progress is reported here and pushed to your webhook.")}
        </p>
      </div>
    </DialogModal>
  );
}