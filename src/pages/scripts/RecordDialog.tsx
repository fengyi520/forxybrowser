import { useEffect, useRef, useState } from "react";
import { Button, DialogModal } from "@proxyshard/shardx-ui-kit";
import { CSSelect } from "../../shared/ui/CSSelect";
import { toast } from "../../shared/lib/toast";
import { useT } from "../../shared/i18n";
import { scriptRecordStart, scriptRecordStatus, scriptRecordStop, useScripts, type Step } from "../../entities/script";

export function RecordDialog({ onDone, onClose }: { onDone: (steps: Step[]) => void; onClose: () => void }) {
  const t = useT();
  const profiles = useScripts((s) => s.profiles);
  const [profileId, setProfileId] = useState("");
  const [phase, setPhase] = useState<"pick" | "recording" | "stopping">("pick");
  const [stepCount, setStepCount] = useState(0);
  const startedAtRef = useRef<string | null>(null);
  const phaseRef = useRef<"pick" | "recording" | "stopping">("pick");
  phaseRef.current = phase;

  // Poll the recorder while a session is live so the UI shows live progress.
  useEffect(() => {
    if (phase !== "recording" || !profileId) return;
    const timer = setInterval(async () => {
      try {
        const info = await scriptRecordStatus(profileId);
        if (info) {
          setStepCount(info.step_count);
          startedAtRef.current = info.started_at;
        }
      } catch {
        // transient
      }
    }, 1000);
    return () => clearInterval(timer);
  }, [phase, profileId]);

  const start = async () => {
    if (!profileId) {
      toast.err(t("Pick a profile to record in"));
      return;
    }
    try {
      await scriptRecordStart(profileId);
      setStepCount(0);
      setPhase("recording");
      toast.ok(t("Recording — operate the browser window now"));
    } catch (e) {
      toast.err(String(e));
    }
  };

  const stop = async (discard = false) => {
    if (phaseRef.current !== "recording" || !profileId) return;
    setPhase("stopping");
    try {
      const steps = await scriptRecordStop(profileId);
      if (discard) {
        onClose();
      } else {
        onDone(steps);
      }
    } catch (e) {
      toast.err(String(e));
      setPhase("recording");
    }
  };

  const handleClose = () => {
    if (phaseRef.current === "recording") void stop(true);
    else onClose();
  };

  const profileOptions = [
    { value: "", label: t("Pick a profile to record in") },
    ...profiles.map((p) => ({ value: p.id, label: p.name || p.id })),
  ];

  return (
    <DialogModal
      open
      onClose={handleClose}
      title={t("Record a script")}
      subtitle={t("A browser window opens on the selected environment — click, type and navigate, and every action becomes a reusable step")}
      confirmLabel={t("Start recording")}
      onConfirm={start}
      cancelLabel={t("Cancel")}
      onCancel={handleClose}
      isDisabled={phase !== "pick"}
      maxWidthClassName="max-w-[520px]"
    >
      <div className="flex flex-col gap-4 py-4">
        <CSSelect
          title={t("Environment")}
          value={profileId}
          onChange={setProfileId}
          options={profileOptions}
          isSearchable
          placeholder={t("Pick a profile to record in")}
        />

        {phase !== "pick" && (
          <div className="rounded-8 bg-primary-alpha-10 px-4 py-5 text-center ring-1 ring-inset ring-primary-alpha-24">
            <div className="text-title-h3 tabular-nums text-primary-base">{stepCount}</div>
            <div className="mt-0.5 text-label-xs text-text-sub-600">{t("steps captured so far")}</div>
            <p className="mx-auto mt-2 max-w-[380px] m-0 text-paragraph-xs text-text-sub-600">
              {t("Go to the opened browser window and do the flow naturally — clicks, text entry, scrolling and page changes are recorded. Click below when done.")}
            </p>
            <Button
              className="mt-3"
              variant="primary" mode="filled" size="small"
              onClick={() => void stop(false)}
              disabled={phaseRef.current === "stopping"}
            >
              {phaseRef.current === "stopping" ? t("Stopping…") : t("Stop & generate steps")}
            </Button>
          </div>
        )}

        {phase === "pick" && (
          <p className="m-0 text-paragraph-xs text-text-soft-400">
            {t("Recording waits for the environment to start (headed). If it is already open with CDP, it starts instantly.")}
          </p>
        )}
      </div>
    </DialogModal>
  );
}