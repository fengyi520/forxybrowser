//! Live fingerprint check (browserleaks-style).
//!
//! Drives the running profile's own page over CDP and asks the renderer to
//! report exactly what a website would observe: UA, platform, timezone,
//! screen, canvas/webgl/audio hashes, fonts and friends. The launcher never
//! guesses these values — they come from the engine that is actually running,
//! so the result doubles as a "did my fingerprint apply?" verifier.

use anyhow::Result;
use serde_json::Value;

use crate::cdp_min;

/// One async IIFE, kept dependency-free: it must survive any page (even
/// about:blank and chrome-error pages) and never throw.
const SNIFF_JS: &str = r##"(async () => {
  const hash = (s) => {
    // FNV-1a 32-bit, hex — stable enough to compare two environments.
    let h = 0x811c9dc5;
    for (let i = 0; i < s.length; i++) { h ^= s.charCodeAt(i); h = Math.imul(h, 0x01000193); }
    return (h >>> 0).toString(16).padStart(8, "0");
  };
  // --- WebRTC ICE candidate helpers -------------------------------------
  const parseCandidate = (raw) => {
    const t = String(raw).split(/\s+/);
    if (t.length >= 8 && t[6] === "typ") {
      return { raw, type: t[7], protocol: t[2], address: t[4], port: parseInt(t[5], 10) || 0 };
    }
    return { raw, type: "unknown", protocol: "", address: "", port: 0 };
  };
  const isPrivateIp = (ip) => {
    if (!ip) return true;
    if (ip.indexOf(":") >= 0) {
      const l = ip.toLowerCase();
      return l === "::1" || l.startsWith("fe80") || l.startsWith("fd") || l.startsWith("fc") || l.startsWith("::");
    }
    const p = ip.split(".").map(Number);
    if (p.length !== 4) return true;
    if (p[0] === 10 || p[0] === 127 || p[0] === 0 || p[0] >= 224) return true;
    if (p[0] === 169 && p[1] === 254) return true;
    if (p[0] === 172 && p[1] >= 16 && p[1] <= 31) return true;
    if (p[0] === 192 && p[1] === 168) return true;
    return false;
  };

  const out = {};
  out.userAgent = navigator.userAgent || null;
  out.platform = navigator.platform || null;
  out.language = navigator.language || null;
  out.languages = navigator.languages ? Array.from(navigator.languages) : [];
  out.timezone = (() => { try { return Intl.DateTimeFormat().resolvedOptions().timeZone; } catch (e) { return null; } })();
  out.timezoneOffset = -new Date().getTimezoneOffset();
  out.hardwareConcurrency = navigator.hardwareConcurrency ?? null;
  out.deviceMemory = navigator.deviceMemory ?? null;
  out.maxTouchPoints = navigator.maxTouchPoints ?? 0;
  out.doNotTrack = navigator.doNotTrack ?? null;
  out.cookieEnabled = navigator.cookieEnabled ?? null;
  out.webdriver = navigator.webdriver ?? null;
  out.plugins = Array.from(navigator.plugins || []).map(p => p.name);
  out.mimeTypeCount = (navigator.mimeTypes && navigator.mimeTypes.length) || 0;

  const s = window.screen || {};
  out.screen = {
    width: s.width, height: s.height, colorDepth: s.colorDepth, pixelDepth: s.pixelDepth,
    availWidth: s.availWidth, availHeight: s.availHeight,
  };
  out.window = {
    innerWidth: window.innerWidth, innerHeight: window.innerHeight,
    outerWidth: window.outerWidth, outerHeight: window.outerHeight,
    devicePixelRatio: window.devicePixelRatio || 1,
  };

  // Canvas
  out.canvas = (() => {
    try {
      const c = document.createElement("canvas"); c.width = 240; c.height = 60;
      const ctx = c.getContext("2d"); if (!ctx) return "unavailable";
      ctx.textBaseline = "top"; ctx.fillStyle = "#f60"; ctx.fillRect(10, 10, 120, 40);
      ctx.fillStyle = "#069"; ctx.font = "16px Arial"; ctx.fillText("forxybrowser", 18, 20);
      ctx.fillStyle = "rgba(102,204,0,0.7)"; ctx.font = "bold 18px sans-serif";
      ctx.fillText("Can you read me?", 30, 42);
      return hash(c.toDataURL());
    } catch (e) { return "error: " + (e && e.message); }
  })();

  // WebGL
  out.webgl = (() => {
    try {
      const gl = document.createElement("canvas").getContext("webgl") ||
                 document.createElement("canvas").getContext("experimental-webgl");
      if (!gl) return null;
      const dbg = gl.getExtension("WEBGL_debug_renderer_info");
      const param = (p) => { try { const v = gl.getParameter(p); return v ? String(v) : null; } catch (e) { return null; } };
      const vendor = dbg ? param(dbg.UNMASKED_VENDOR_WEBGL) : param(gl.VENDOR);
      const renderer = dbg ? param(dbg.UNMASKED_RENDERER_WEBGL) : param(gl.RENDERER);
      return {
        vendor,
        renderer,
        version: param(gl.VERSION),
        shadingLanguageVersion: param(gl.SHADING_LANGUAGE_VERSION),
        // Software rasteriser (SwiftShader / llvmpipe / Basic Render) means
        // "this machine has no GPU" — the loudest renderer tell there is, and
        // it contradicts any desktop-platform claim.
        software: /swiftshader|llvmpipe|softpipe|basic render|software rasterizer/i.test(String(renderer || "")),
      };
    } catch (e) { return { error: e && e.message }; }
  })();

  // Audio — compressor curve + oscillator render, kept silent (never wired
  // to the physical destination).
  out.audio = await new Promise((resolve) => {
    try {
      const Ctor = window.AudioContext || window.webkitAudioContext;
      if (!Ctor) return resolve("unavailable");
      const ac = new Ctor();
      const analyser = ac.createAnalyser();
      const comp = ac.createDynamicsCompressor();
      const osc = ac.createOscillator();
      const dest = ac.createMediaStreamDestination();
      comp.threshold.value = -50; comp.knee.value = 40; comp.ratio.value = 12;
      comp.attack.value = 0; comp.release.value = 0.25;
      osc.type = "triangle"; osc.frequency.value = 1000;
      osc.connect(comp); comp.connect(analyser); analyser.connect(dest);
      analyser.fftSize = 2048;
      const chunks = [];
      const collect = () => { const f = new Uint8Array(analyser.fftSize); analyser.getByteFrequencyData(f); chunks.push(Array.from(f.slice(0, 128)).join(",")); };
      const timer = setInterval(collect, 30);
      osc.start();
      setTimeout(() => { try { osc.stop(); ac.close(); clearInterval(timer); } catch (e) {} resolve(hash(chunks.join("|"))); }, 250);
    } catch (e) { resolve("error: " + (e && e.message)); }
  });

  // Fonts — a probe list only; real enumeration would need every family loaded.
  out.fonts = (() => {
    const probes = ["Arial","Arial Black","Comic Sans MS","Courier New","Georgia","Helvetica","Impact","Times New Roman","Trebuchet MS","Verdana","Tahoma","Segoe UI","Segoe UI Emoji","Roboto","Open Sans","Noto Sans","Noto Sans CJK SC","Microsoft YaHei","SimSun","PingFang SC","SF Pro Display","Ubuntu","Monaco","Menlo","Consolas","Cambria","Palatino Linotype"];
    try {
      if (!(document.fonts && document.fonts.check)) return [];
      return probes.filter(f => { try { return document.fonts.check('16px "' + f + '"'); } catch (e) { return false; } });
    } catch (e) { return []; }
  })();

  out.storage = {
    localStorage: (() => { try { return !!window.localStorage; } catch (e) { return false; } })(),
    sessionStorage: (() => { try { return !!window.sessionStorage; } catch (e) { return false; } })(),
    indexedDB: (() => { try { return !!window.indexedDB; } catch (e) { return false; } })(),
    openDatabase: (() => { try { return !!window.openDatabase; } catch (e) { return false; } })(),
  };
  // ---- Deep fingerprint: device APIs / WebGPU / UA-CH / network / WebRTC ----
  // Most of these only exist on secure-context pages (a real site); the first
  // data:-URL dashboard hides them by design, so we report the context too.
  out.context = {
    url: location.href,
    origin: location.origin,
    secure: !!window.isSecureContext,
  };
  out.uaClientHints = (() => {
    try {
      const d = navigator.userAgentData;
      if (!d) return null;
      return { brands: d.brands, mobile: d.mobile, platform: d.platform };
    } catch (e) { return null; }
  })();
  out.uaClientHintsHigh = await (async () => {
    try {
      if (!navigator.userAgentData || !navigator.userAgentData.getHighEntropyValues) return null;
      const v = await navigator.userAgentData.getHighEntropyValues(["architecture", "bitness", "model", "platformVersion", "fullVersionList"]);
      return { architecture: v.architecture, bitness: v.bitness, model: v.model, platformVersion: v.platformVersion, fullVersionList: v.fullVersionList };
    } catch (e) { return { error: e && e.message }; }
  })();
  out.chromeObj = (() => { try { return !!(window.chrome && (window.chrome.loadTimes || window.chrome.csi)); } catch (e) { return false; } })();
  out.pdfViewer = navigator.pdfViewerEnabled ?? null;

  out.webgpu = await (async () => {
    try {
      if (!navigator.gpu) return { present: false };
      const adapter = await navigator.gpu.requestAdapter();
      if (!adapter) return { present: true, adapter: null };
      const base = {
        vendor: adapter.vendor ?? null,
        architecture: adapter.architecture ?? null,
        device: adapter.device ?? null,
        description: adapter.description ?? null,
        featureLevel: adapter.featureLevel ?? null,
        vendorID: adapter.vendorID ?? null,
        deviceID: adapter.deviceID ?? null,
      };
      let info = null;
      try {
        if (adapter.requestAdapterInfo) {
          const i = await adapter.requestAdapterInfo();
          info = { vendor: i.vendor ?? null, architecture: i.architecture ?? null, device: i.device ?? null, description: i.description ?? null };
        }
      } catch (e) { info = null; }
      return { present: true, adapter: base, info };
    } catch (e) { return { present: false, error: e && e.message }; }
  })();

  out.deviceApis = (() => {
    try {
      return {
        usb: !!navigator.usb,
        bluetooth: !!navigator.bluetooth,
        hid: !!navigator.hid,
        serial: !!navigator.serial,
        xr: !!navigator.xr,
        keyboard: !!navigator.keyboard,
        gamepad: (() => { try { return typeof navigator.getGamepads === "function"; } catch (e) { return false; } })(),
      };
    } catch (e) { return null; }
  })();
  out.bluetoothAvailability = await (async () => {
    try { if (!navigator.bluetooth || !navigator.bluetooth.getAvailability) return null; return await navigator.bluetooth.getAvailability(); } catch (e) { return null; }
  })();
  out.battery = await (async () => {
    try {
      if (!navigator.getBattery) return null;
      const b = await navigator.getBattery();
      return { charging: b.charging, level: b.level };
    } catch (e) { return { error: e && e.message }; }
  })();
  out.mediaDevices = await (async () => {
    try {
      if (!navigator.mediaDevices || !navigator.mediaDevices.enumerateDevices) return null;
      const list = await navigator.mediaDevices.enumerateDevices();
      return { count: list.length, kinds: list.map((d) => d.kind + (d.label ? " · " + d.label : "")) };
    } catch (e) { return { error: e && e.message }; }
  })();
  out.connection = (() => {
    try {
      const c = navigator.connection || {};
      return { effectiveType: c.effectiveType ?? null, rtt: c.rtt ?? null, downlink: c.downlink ?? null, saveData: c.saveData ?? null };
    } catch (e) { return null; }
  })();
  out.webrtc = await new Promise((resolve) => {
    try {
      const pc = new RTCPeerConnection({ iceServers: [] });
      const cands = [];
      const finish = (timeout) => {
        try { pc.close(); } catch (e) {}
        // Keep raw candidate strings for the UI, plus the structured parse and
        // the public srflx/prflx IPs — the proxy-exit comparison happens
        // server-side in coherence.rs and is surfaced in the coherence list.
        const publicIps = [];
        const seen = new Set();
        for (const c of cands) {
          if (c.type !== "srflx" && c.type !== "prflx") continue;
          if (!c.address || c.address.endsWith(".local")) continue;
          if (isPrivateIp(c.address)) continue;
          if (seen.has(c.address)) continue;
          seen.add(c.address);
          publicIps.push(c.address);
        }
        resolve({ supported: true, candidates: cands.map((c) => c.raw), parsed: cands, publicIps, timeout: !!timeout });
      };
      pc.onicecandidate = (e) => { if (e.candidate) cands.push(parseCandidate(e.candidate.candidate)); else finish(false); };
      try { pc.addTransceiver("audio", { direction: "recvonly" }); } catch (e) {}
      try { pc.createDataChannel("probe"); } catch (e) {}
      pc.createOffer().then((o) => pc.setLocalDescription(o)).catch(() => { try { pc.close(); } catch (e) {} resolve({ supported: false, error: "offer failed" }); });
      setTimeout(() => finish(true), 1500);
    } catch (e) { resolve({ supported: false, error: e && e.message }); }
  });
  return out;
})()"##;

/// Run the live fingerprint check against a running profile.
pub async fn run(profile_id: &str) -> Result<Value> {
    cdp_min::evaluate(profile_id, SNIFF_JS).await
}

/// Ask the engine what it really sends on the wire.
///
/// Everything above runs inside the renderer, so it can never see the
/// `Sec-CH-UA-*` request headers — those are produced by the network stack and
/// are exactly what a server fingerprints first. This opens a background tab on
/// the launcher's own echo endpoint (a loopback origin counts as a secure
/// context, so client hints are attached) and returns the reflected headers.
pub async fn probe_http_headers(profile_id: &str) -> Result<Value> {
    let port = crate::settings::load().map(|s| s.api_port).unwrap_or(0);
    if port == 0 {
        anyhow::bail!("automation API port unknown");
    }
    let url = format!("http://127.0.0.1:{port}/__echo_headers");
    cdp_min::probe_json_page(profile_id, &url).await
}


