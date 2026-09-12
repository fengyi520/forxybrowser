import { useEffect, useState } from "react";
import { Button, DialogModal, Input, Slider, Switch } from "@proxyshard/shardx-ui-kit";
import { toast } from "../../../shared/model/toast";
import { useT } from "../../../shared/i18n";
import type { ProfileMeta } from "../../../entities/profile";
import {
  robotConfigGet, robotConfigSave, robotStart, robotStop, robotRunning,
  type RobotConfig,
} from "../../../entities/profile";

const DEFAULT_ROBOT: RobotConfig = {
  enabled: false,
  scroll_speed: 5,
  dwell_ms: 4000,
  no_images: false,
  no_videos: false,
  close_after: true,
  headless: false,
  urls: [],
};

const fmtDwell = (ms: number) => `${(ms / 1000).toFixed(1)}s`;

/**
 * Cookies robot settings for one profile. The robot opens the profile's own
 * environment (fingerprint, proxy, bound cookies) and browses a few sites
 * with human-like pauses, so a fresh window builds browsing history instead
 * of being flagged as brand-new.
 */
export function RobotDialog({
  profile,
  isRunning,
  onClose,
  onSaved,
}: {
  profile: ProfileMeta;
  isRunning: boolean;
  onClose: () => void;
  onSaved: () => void;
}) {
  const t = useT();
  const [cfg, setCfg] = useState<RobotConfig>(DEFAULT_ROBOT);
  const [url, setUrl] = useState("");
  const [running, setRunning] = useState(false);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    let alive = true;
    setLoading(true);
    Promise.all([robotConfigGet(profile.id), robotRunning(profile.id)])
      .then(([c, r]) => {
        if (!alive) return;
        setCfg(c);
        setRunning(r);
      })
      .catch((e) => toast.err(String(e)))
      .finally(() => { if (alive) setLoading(false); });
    return () => { alive = false; };
  }, [profile.id]);

  const save = async (thenRun = false) => {
    setSaving(true);
    try {
      await robotConfigSave(profile.id, cfg);
      toast.ok(t("Robot settings saved"));
      if (thenRun) {
        const started = await robotStart(profile.id);
        setRunning(started);
        toast.ok(started ? t("Robot started") : t("Robot is already running"));
      }
      onSaved();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setSaving(false);
    }
  };

  const stop = async () => {
    try {
      await robotStop(profile.id);
      setRunning(false);
      toast.ok(t("Robot stopped"));
    } catch (e) {
      toast.err(String(e));
    }
  };

  const addUrl = () => {
    const u = url.trim();
    if (!u) return;
    if (cfg.urls.includes(u)) { setUrl(""); return; }
    setCfg((c) => ({ ...c, urls: [...c.urls, u] }));
    setUrl("");
  };

  const removeUrl = (u: string) =>
    setCfg((c) => ({ ...c, urls: c.urls.filter((x) => x !== u) }));

  return (
    <DialogModal
      open
      onClose={onClose}
      title={`${t("Cookies robot")} \u2014 ${profile.name}`}
      subtitle={
        isRunning || running
          ? t("The window is running — you can start the robot on top of it, or it stays in the background.")
          : t("The robot opens the profile window with its fingerprint, proxy and bound cookies, then builds browsing history.")
      }
      confirmLabel={saving ? t("Saving…") : t("Save")}
      onConfirm={() => save(false)}
      isLoading={saving}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
      maxWidthClassName="max-w-xl"
      footer={
        <div className="flex w-full items-center gap-2">
          {running ? (
            <Button variant="error" mode="filled" size="small" onClick={stop}>
              {t("Stop robot")}
            </Button>
          ) : (
            <Button variant="neutral" mode="stroke" size="small" onClick={() => save(true)}>
              {t("Save & run now")}
            </Button>
          )}
          <span className="ml-auto flex items-center gap-2">
            <Button variant="neutral" mode="ghost" size="small" onClick={onClose}>
              {t("Cancel")}
            </Button>
            <Button variant="primary" mode="filled" size="small" isLoading={saving} onClick={() => save(false)}>
              {t("Save")}
            </Button>
          </span>
        </div>
      }
    >
      <div className="flex flex-col gap-5 py-4">
        {loading ? (
          <div className="flex h-40 items-center justify-center text-label-sm text-text-sub-600">
            {t("Loading settings…")}
          </div>
        ) : (
          <>
            <Switch
              label={t("Auto-run when this profile starts")}
              checked={cfg.enabled}
              onChange={(v) => setCfg((c) => ({ ...c, enabled: v }))}
            />

            <div className="grid grid-cols-2 gap-5">
              <Slider
                label={t("Scroll speed")}
                min={1}
                max={10}
                step={1}
                value={cfg.scroll_speed}
                onChange={(v) => setCfg((c) => ({ ...c, scroll_speed: v }))}
                valueLabel={String(cfg.scroll_speed)}
              />
              <Slider
                label={t("Dwell per page")}
                min={500}
                max={30000}
                step={500}
                value={cfg.dwell_ms}
                onChange={(v) => setCfg((c) => ({ ...c, dwell_ms: v }))}
                valueLabel={fmtDwell(cfg.dwell_ms)}
              />
            </div>

            <div className="grid grid-cols-2 gap-3">
              <Switch
                label={t("Don't load images")}
                checked={cfg.no_images}
                onChange={(v) => setCfg((c) => ({ ...c, no_images: v }))}
              />
              <Switch
                label={t("Don't load videos")}
                checked={cfg.no_videos}
                onChange={(v) => setCfg((c) => ({ ...c, no_videos: v }))}
              />
              <Switch
                label={t("Close window when finished")}
                checked={cfg.close_after}
                onChange={(v) => setCfg((c) => ({ ...c, close_after: v }))}
              />
              <Switch
                label={t("Run headless")}
                checked={cfg.headless}
                onChange={(v) => setCfg((c) => ({ ...c, headless: v }))}
              />
            </div>

            <div className="flex flex-col gap-2">
              <span className="text-label-xs font-medium text-text-sub-600">
                {t("Sites to visit")}
                {cfg.urls.length === 0 ? ` ${t("(default seed list)")}` : ""}
              </span>
              <div className="flex gap-2">
                <Input
                  className="flex-1"
                  placeholder="https://example.com"
                  value={url}
                  onChange={(e) => setUrl(e.target.value)}
                  onKeyDown={(e) => { if (e.key === "Enter") { e.preventDefault(); addUrl(); } }}
                  inputSize="small"
                />
                <Button variant="neutral" mode="stroke" size="small" onClick={addUrl}>
                  {t("Add")}
                </Button>
              </div>
              {cfg.urls.length > 0 && (
                <div className="flex max-h-24 flex-col gap-1 overflow-auto rounded-lg border border-stroke-soft-200 p-2">
                  {cfg.urls.map((u) => (
                    <div key={u} className="flex items-center gap-2 text-label-xs text-text-strong-950">
                      <span className="min-w-0 flex-1 truncate">{u}</span>
                      <button
                        type="button"
                        onClick={() => removeUrl(u)}
                        className="text-text-sub-400 hover:text-error-600"
                        title={t("Remove")}
                      >
                        {"\u2715"}
                      </button>
                    </div>
                  ))}
                </div>
              )}
            </div>
          </>
        )}
      </div>
    </DialogModal>
  );
}
