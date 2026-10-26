import { useEffect, useMemo, useState } from "react";
import { Button, Input, SegmentControl, Textarea } from "@proxyshard/shardx-ui-kit";
import { useT } from "../../../shared/i18n";
import { toast } from "../../../shared/lib/toast";
import { Field } from "../../../shared/ui/Field";
import { NumField } from "../../../shared/ui/NumField";
import { Pair } from "../../../shared/ui/Pair";
import { PortList } from "../../../shared/ui/PortList";
import { CSSelect } from "../../../shared/ui/CSSelect";
import { SelectField } from "../../../shared/ui/SelectField";
import { ColorSwatches } from "../../../shared/ui/ColorSwatches";
import { ExtensionPicker } from "./ExtensionPicker";
import { ProxySelect } from "./ProxySelect";
import { invoke } from "@tauri-apps/api/core";
import type { RtEngineStatus } from "../../../shared/types";
import { HOST_OS } from "../../../shared/lib/utils";
import {
  AUTO_TZ, TIMEZONES, LOCALES,
  MEMORY_OPTIONS, CPU_OPTIONS, MEDIA_COUNT_OPTIONS, OS_OPTIONS,
  MOBILE_DEVICE_PRESETS,
} from "../../../shared/constants";
import type { ProfileForm, GeoMode, WebRtcMode, ProfileNetworkMode, ProfileUpstreamProxy, SaveDataMode } from "../../../entities/profile";
import type { FingerprintEntry } from "../../../entities/fingerprint";
import { fingerprintNew } from "../../../entities/fingerprint";
import { parseUpstreamString } from "../../../entities/proxy";
import type { ProxyEntry } from "../../../entities/proxy";
import { enrichPicksForPreset, fromStored, snapDeviceMemory } from "../../../entities/profile";

function SectionHeading({ children }: { children: React.ReactNode }) {
  return (
    <div className="mb-0.5 flex items-center gap-1.5 text-subheading-2xs text-primary-base">
      {children}
    </div>
  );
}

/// Render a structured upstream endpoint as a paste-able proxy line.
const proxyToLine = (up: ProfileUpstreamProxy) =>
  up.username
    ? `${up.kind}://${up.username}:${up.password}@${up.host}:${up.port}`
    : `${up.kind}://${up.host}:${up.port}`;

export function InlineEditor({
  draft, setDraft, proxies, fingerprints, onSave, onCancel, embedded,
}: {
  draft: ProfileForm;
  setDraft: (f: ProfileForm) => void;
  proxies: ProxyEntry[];
  fingerprints: FingerprintEntry[];
  onSave: () => void;
  onCancel: () => void;
  /** Set when rendered inside a dialog: drops the row chrome (blue rail, own
   *  background, top border) that only makes sense in the table. */
  embedded?: boolean;
}) {
  const f = draft;
  const t = useT();

  const [randomizing, setRandomizing] = useState(false);
  const applyRandom = async () => {
    if (randomizing) return;
    setRandomizing(true);
    try {
      if (f.device_mode === "mobile") {
        // Mobile randomize is self-contained: draw a random phone preset and
        // fill UA / viewport / touch / client-hints fields — no Rust call.
        const p = MOBILE_DEVICE_PRESETS[Math.floor(Math.random() * MOBILE_DEVICE_PRESETS.length)];
        setDraft({
          ...f,
          mobile_preset_id: p.id,
          user_agent: p.ua,
          hardware_concurrency: p.hardware_concurrency,
          device_memory: p.device_memory,
          platform_version: p.platform_version,
          max_touch_points: p.max_touch_points,
        });
        toast.ok(t("Randomized a fresh fingerprint"));
        return;
      }
      const cfg = await fingerprintNew(osFilter);
      const next = fromStored(cfg);
      // Refresh the OS tabs so the form matches what actually came back.
      if (cfg?.navigator?.platform) setOsFilter(cfg.navigator.platform);
      setDraft({
        ...next,
        // User-owned identity/attachments survive a re-roll.
        name: f.name,
        notes: f.notes,
        proxy_id: f.proxy_id,
        engine_id: f.engine_id,
        color: f.color,
        extensions: f.extensions,
        network: f.network,
        network_proxy: f.network_proxy,
      });
      toast.ok(t("Randomized a fresh fingerprint"));
    } catch (e) {
      toast.err(String(e));
    } finally {
      setRandomizing(false);
    }
  };

  const u = <K extends keyof ProfileForm>(k: K, v: ProfileForm[K]) => setDraft({ ...f, [k]: v });

  // Profile-level custom network proxy: one paste-able line <-> structured
  // UpstreamProxy. Parsed on each keystroke with the same parser Settings uses.
  const [customLine, setCustomLine] = useState<string>(() =>
    f.network === "custom" && f.network_proxy ? proxyToLine(f.network_proxy) : "",
  );
  const [customErr, setCustomErr] = useState<string | null>(null);
  useEffect(() => {
    // Sync only when the mode *enters* custom — typing updates f.network_proxy
    // and must not reset the input text.
    if (f.network === "custom") {
      setCustomLine(f.network_proxy ? proxyToLine(f.network_proxy) : "");
      setCustomErr(null);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [f.network]);

  const onCustomLine = (line: string) => {
    setCustomLine(line);
    const up = parseUpstreamString(line);
    setCustomErr(
      up ? null : line.trim() ? t("Not a proxy line — host:port or scheme://user:pass@host:port") : null,
    );
    u("network_proxy", up);
  };
  const setNetworkMode = (m: ProfileNetworkMode) => {
    u("network", m);
    // Keep the hint honest when leaving custom.
    if (m !== "custom") setCustomErr(null);
  };

  // OS filter init from bound fingerprint's platform; new profile uses host OS.
  const currentFp = fingerprints.find((x) => x.id === f.gpu_preset_id);
  const [osFilter, setOsFilter] = useState<string>(
    (currentFp?.platform as string) ?? HOST_OS
  );
  const gpusForOs = useMemo(
    () => fingerprints.filter((fp) => fp.platform === osFilter),
    [fingerprints, osFilter],
  );

  // Installed engines for the per-profile engine pick; [] on error keeps the
  // editor usable (only the global-default option remains).
  const [engines, setEngines] = useState<RtEngineStatus[] | null>(null);
  useEffect(() => {
    let alive = true;
    invoke<RtEngineStatus[]>("runtime_engines")
      .then((list) => { if (alive) setEngines(list); })
      .catch(() => { if (alive) setEngines([]); });
    return () => { alive = false; };
  }, []);
  const installedEngines = (engines ?? []).filter((e) => e.installed);
  // A pinned engine that was uninstalled since falls back to the global default.
  const engineValue = installedEngines.some((e) => e.id === f.engine_id)
    ? (f.engine_id as string)
    : "__default__";

  /// Pick GPU = full fingerprint snap; toStored carries lib.payload at save.
  const setGpu = async (id: string) => {
    const fp = fingerprints.find((x) => x.id === id);
    if (!fp) return;
    const nav = fp.payload?.navigator ?? {};
    // Ask Rust for the same hw + platform_version triplet save uses.
    let picks: { hardware_concurrency?: number; device_memory?: number; platform_version?: string } = {};
    try {
      picks = await enrichPicksForPreset(id);
    } catch {
      // Fall back to preset's nav defaults if Rust enrich fails.
    }
    setDraft({
      ...f,
      gpu_preset_id: id,
      hardware_concurrency: picks.hardware_concurrency ?? nav.hardware_concurrency ?? f.hardware_concurrency,
      device_memory: snapDeviceMemory(
        picks.device_memory ?? nav.device_memory ?? f.device_memory,
      ),
      platform_version: picks.platform_version ?? f.platform_version,
      user_agent: nav.user_agent ?? f.user_agent,
    });
  };

  // Snap unknown / empty gpu_preset_id to a random GPU of the active OS.
  useEffect(() => {
    if (fingerprints.length === 0) return;
    const exists = fingerprints.some((g) => g.id === f.gpu_preset_id);
    if (!exists) {
      const pool = gpusForOs.length > 0 ? gpusForOs : fingerprints;
      const pick = pool[Math.floor(Math.random() * pool.length)];
      if (pick) setGpu(pick.id);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [fingerprints, osFilter, f.gpu_preset_id]);

  const pickOs = (os: string) => {
    setOsFilter(os);
    // Switch GPU to first of new OS if current doesn't match.
    if (currentFp && currentFp.platform !== os) {
      const first = fingerprints.find((g) => g.platform === os);
      if (first) setGpu(first.id);
    }
  };

  /// Apply a mobile device preset: UA, viewport, touch and client-hints fields.
  const setMobilePreset = (id: string) => {
    const p = MOBILE_DEVICE_PRESETS.find((x) => x.id === id);
    if (!p) return;
    setDraft({
      ...f,
      device_mode: "mobile",
      mobile_preset_id: id,
      user_agent: p.ua,
      hardware_concurrency: p.hardware_concurrency,
      device_memory: p.device_memory,
      platform_version: p.platform_version,
      max_touch_points: p.max_touch_points,
    });
  };

  /// Toggle between desktop fingerprint-library flow and phone emulation.
  const setDeviceMode = (m: "desktop" | "mobile") => {
    if (m === f.device_mode) return;
    if (m === "mobile") {
      setMobilePreset(MOBILE_DEVICE_PRESETS[0].id);
      return;
    }
    // Back to desktop: re-snap the UA/hardware from the bound library
    // fingerprint (the library only holds desktop donors, so gpu_preset_id is
    // always desktop — the mobile preset never touched it).
    const fp = fingerprints.find((x) => x.id === f.gpu_preset_id);
    const nav = fp?.payload?.navigator ?? {};
    setDraft({
      ...f,
      device_mode: "desktop",
      mobile_preset_id: "",
      max_touch_points: 0,
      user_agent: nav.user_agent ?? f.user_agent,
    });
  };

  return (
    <div
      className={
        embedded
          ? "px-1 pb-1 pt-2"
          : "inline-editor relative border-t border-stroke-soft-200 bg-bg-weak-50 px-[18px] py-3.5 pl-[22px]"
      }
    >
      {!embedded && <div className="absolute left-0 top-0 h-full w-[3px] bg-primary-base" />}
      <div className="grid grid-cols-3 gap-4">
        {/* ----- col 1: identity + hardware ----- */}
        <div className="flex flex-col gap-4">
          <SectionHeading>Identity</SectionHeading>
          <Field label="Profile name" value={f.name} onChange={(v) => u("name", v)} placeholder="e.g. shop-pl-1" />

          <label className="flex flex-col gap-1">
            <span className="text-label-base font-medium text-text-strong-900">{t("Device mode")}</span>
            <SegmentControl
              size="small"
              className="w-full *:flex-1"
              value={f.device_mode}
              items={[
                { value: "desktop", label: t("Desktop") },
                { value: "mobile", label: t("Mobile") },
              ]}
              onChange={(v) => setDeviceMode(v as "desktop" | "mobile")}
            />
          </label>

          {f.device_mode === "mobile" ? (
            <label className="flex flex-col gap-1">
              <span className="text-label-base font-medium text-text-strong-900">{t("Mobile device preset")}</span>
              <CSSelect
                value={f.mobile_preset_id}
                onChange={(v) => setMobilePreset(v)}
                options={MOBILE_DEVICE_PRESETS.map((p) => ({ value: p.id, label: p.label }))}
              />
              <span className="text-paragraph-xs text-text-soft-400">
                {t("Emulates a phone viewport, touch points, mobile UA and client hints.")}
              </span>
            </label>
          ) : (
            <>
              <label className="flex flex-col gap-1">
                <span className="text-label-base font-medium text-text-strong-900">Operating system</span>
                <SegmentControl
                  size="small"
                  className="w-full *:flex-1"
                  value={osFilter}
                  items={OS_OPTIONS.map((o) => ({ value: o.id, label: o.label }))}
                  onChange={pickOs}
                />
              </label>

              <div className="flex items-end gap-2">
                <label className="flex min-w-0 flex-1 flex-col gap-1">
                  <CSSelect
                    value={f.gpu_preset_id}
                    onChange={(v) => setGpu(v)}
                    title="GPU / device (from Fingerprint Library)"
                    placeholder={`— no ${osFilter} fingerprints in library —`}
                    options={gpusForOs.map((g) => ({ value: g.id, label: g.label }))}
                  />
                </label>
                <Button
                  variant="neutral"
                  mode="stroke"
                  size="small"
                  className="shrink-0"
                  disabled={randomizing}
                  onClick={applyRandom}
                >
                  {randomizing ? "…" : t("Randomize fingerprint")}
                </Button>
              </div>
            </>
          )}

          <Field label="User-Agent" value={f.user_agent} onChange={(v) => u("user_agent", v)} mono />

          <div className="grid grid-cols-2 gap-3">
            <SelectField
              label="CPU cores"
              value={f.hardware_concurrency}
              onChange={(v) => u("hardware_concurrency", v)}
              options={CPU_OPTIONS}
            />
            <SelectField
              label="Memory (GB)"
              value={f.device_memory}
              onChange={(v) => u("device_memory", v)}
              options={MEMORY_OPTIONS}
            />
          </div>

          <label className="flex flex-col gap-1">
            <span className="text-label-base font-medium text-text-strong-900">Proxy</span>
            <ProxySelect
              value={f.proxy_id}
              proxies={proxies}
              onChange={(id) => u("proxy_id", id)}
            />
          </label>

          <label className="flex flex-col gap-1">
            <span className="text-label-base font-medium text-text-strong-900">{t("Network environment")}</span>
            <CSSelect
              value={f.network}
              onChange={(v) => setNetworkMode(v as ProfileNetworkMode)}
              options={[
                { value: "global", label: t("Follow global (Settings)") },
                { value: "direct", label: t("Local network (direct)") },
                { value: "system", label: t("System proxy") },
                { value: "custom", label: t("Custom proxy") },
              ]}
            />
          </label>
          {f.network === "system" && (
            <p className="m-0 -mt-1 text-paragraph-xs text-text-soft-400">
              {t("The OS proxy is detected at launch and becomes this window's network environment.")}
            </p>
          )}
          {f.network === "custom" && (
            <div className="-mt-1 flex flex-col gap-1">
              <Input
                inputSize="small"
                className="mono"
                value={customLine}
                onChange={(e) => onCustomLine(e.target.value)}
                placeholder="socks5://user:pass@host:port"
              />
              {customErr ? (
                <span className="text-paragraph-xs text-error-base">{customErr}</span>
              ) : f.network_proxy ? (
                <span className="mono text-paragraph-xs text-text-sub-600">
                  {f.network_proxy.kind.toUpperCase()} {f.network_proxy.host}:{f.network_proxy.port}
                  {f.network_proxy.username ? ` · ${f.network_proxy.username}` : ""}
                </span>
              ) : (
                <span className="text-paragraph-xs text-text-soft-400">
                  {t("No custom proxy set — falls back to the global custom proxy at launch.")}
                </span>
              )}
            </div>
          )}

          <label className="flex flex-col gap-1">
            <span className="text-label-base font-medium text-text-strong-900">
              {t("Data saver (省流) mode")}
            </span>
            <CSSelect
              value={f.save_data}
              onChange={(v) => u("save_data", v as SaveDataMode)}
              options={[
                { value: "off", label: t("Off (load everything)") },
                { value: "images", label: t("Images") },
                { value: "images_video", label: t("Images + video") },
                { value: "images_video_font", label: t("Images + video + fonts") },
              ]}
            />
            <p className="m-0 -mt-1 text-paragraph-xs text-text-soft-400">
              {t("Blocks heavy downloads (images, optionally video/fonts) at the network layer; scripts, styles and XHR/fetch are never blocked. Captcha pages need this switched back to Off because their graphic-challenge images are blocked too.")}
            </p>
          </label>

          <label className="flex flex-col gap-1">
            <span className="text-label-base font-medium text-text-strong-900">Engine</span>
            {engines === null ? (
              <div className="flex min-h-[34px] items-center rounded-8 bg-bg-weak-50 px-2.5 text-paragraph-xs text-text-soft-400 ring-1 ring-inset ring-stroke-soft-200">
                Loading engines…
              </div>
            ) : (
              <CSSelect
                value={engineValue}
                onChange={(v) => u("engine_id", v === "__default__" ? null : v)}
                options={[
                  { value: "__default__", label: "Default (global engine)" },
                  ...installedEngines.map((e) => ({ value: e.id, label: e.label })),
                ]}
              />
            )}
          </label>

          <ColorSwatches
            label="Colour"
            value={f.color}
            onChange={(v) => u("color", v)}
          />
        </div>

        {/* ----- col 2: locale + noise ----- */}
        <div className="flex flex-col gap-4">
          <SectionHeading>Locale</SectionHeading>
          <div className="grid grid-cols-2 gap-3">
            <label className="flex flex-col gap-1">
             
              <CSSelect
                value={f.timezone}
                title="Timezone"
                onChange={(v) => u("timezone", v)}
                options={TIMEZONES.map((tz) => ({
                  value: tz,
                  label: tz === AUTO_TZ ? "Auto (from proxy geo)" : tz,
                }))}
              />
            </label>
            <label className="flex flex-col gap-1">
             
              <CSSelect
                title="Language"
                value={f.language}
                onChange={(v) => u("language", v)}
                options={LOCALES.map((l) => ({ value: l.code, label: l.label }))}
              />
            </label>
          </div>

          <div className="mt-1.5">
            <SectionHeading>Noise</SectionHeading>
          </div>
          <div className="grid grid-cols-2 gap-2 gap-x-3">
            <Pair label="Canvas"        value={f.noise_canvas}        on={(v) => u("noise_canvas", v)} />
            <Pair label="WebGL"         value={f.noise_webgl}         on={(v) => u("noise_webgl", v)} />
            <Pair label="Audio"         value={f.noise_audio}         on={(v) => u("noise_audio", v)} />
            <Pair label="Client rects"  value={f.noise_client_rects}  on={(v) => u("noise_client_rects", v)} />
            <Pair label="Sensors"       value={f.noise_sensors}       on={(v) => u("noise_sensors", v)} />
            <Pair label="Fonts"         value={f.noise_fonts}         on={(v) => u("noise_fonts", v)} onText="Noise" />
          </div>

          <PortList
            label="Ports to block"
            value={f.blocked_ports}
            onChange={(v) => u("blocked_ports", v)}
          />
        </div>

        {/* ----- col 3: privacy + media + notes ----- */}
        <div className="flex flex-col gap-4">
          <SectionHeading>Privacy</SectionHeading>
          <div className="grid grid-cols-2 gap-3">
            <label className="flex flex-col gap-1">
              <CSSelect
                title="WebRTC"
                value={f.webrtc}
                onChange={(v) => u("webrtc", v as WebRtcMode)}
                options={[
                  { value: "auto", label: "Auto" },
                  { value: "tcp_only", label: "TCP only" },
                  { value: "block", label: "Block" },
                ]}
              />
            </label>
            <label className="flex flex-col gap-1">
              <CSSelect
                title="Do Not Track"
                value={f.do_not_track ? "1" : "0"}
                onChange={(v) => u("do_not_track", v === "1")}
                options={[
                  { value: "0", label: "Off" },
                  { value: "1", label: "On (send DNT: 1)" },
                ]}
              />
            </label>
          </div>

          <label className="flex flex-col gap-1">
            <span className="text-label-base font-medium text-text-strong-900">Geolocation</span>
            <SegmentControl
              size="small"
              className="w-full *:flex-1"
              value={f.geo_mode}
              items={(["auto", "manual"] as GeoMode[]).map((m) => ({
                value: m,
                label: m === "auto" ? "Auto (from proxy)" : "Manual coords",
              }))}
              onChange={(v) => u("geo_mode", v as GeoMode)}
            />
          </label>
          {f.geo_mode === "manual" && (
            <div className="grid grid-cols-3 gap-3">
              <NumField label="Latitude" value={f.geo_lat} onChange={(v) => u("geo_lat", v)} step={0.0001} />
              <NumField label="Longitude" value={f.geo_lng} onChange={(v) => u("geo_lng", v)} step={0.0001} />
              <NumField label="Accuracy m" value={f.geo_accuracy} onChange={(v) => u("geo_accuracy", v)} />
            </div>
          )}

          <div className="mt-2.5">
            <SectionHeading>Media devices</SectionHeading>
          </div>
          <div className="grid grid-cols-3 gap-3">
            <SelectField label="Mic in" value={f.media_audio_in} onChange={(v) => u("media_audio_in", v)} options={MEDIA_COUNT_OPTIONS} />
            <SelectField label="Speakers" value={f.media_audio_out} onChange={(v) => u("media_audio_out", v)} options={MEDIA_COUNT_OPTIONS} />
            <SelectField label="Webcam" value={f.media_video_in} onChange={(v) => u("media_video_in", v)} options={MEDIA_COUNT_OPTIONS} />
          </div>

          <div className="mt-2.5">
            <SectionHeading>Extensions</SectionHeading>
          </div>
          <ExtensionPicker
            value={f.extensions}
            onChange={(v) => u("extensions", v)}
          />

          <Textarea
            label="Notes"
            rows={2}
            value={f.notes}
            onChange={(e) => u("notes", e.target.value)}
            placeholder="Free-form notes…"
          />
        </div>
      </div>
      <div className="mt-4 flex justify-end gap-2.5 border-t border-stroke-soft-200 pt-3.5">
        <Button variant="neutral" mode="stroke" size="small" onClick={onCancel}>Cancel</Button>
        <Button variant="primary" mode="filled" size="small" onClick={onSave}>
          {f.id ? "Save changes" : "Create profile"}
        </Button>
      </div>
    </div>
  );
}
