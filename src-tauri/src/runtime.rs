//! Browser engine store: download/extract/migrate engine archives from R2.
//! Emits `runtime:progress` / `runtime:done` events to the Tauri frontend.
//!
//! Multiple engines are supported — each archive is an independently
//! installable engine (id = archive key minus `.zip`), extracted into its own
//! `<runtime>/<root_dir>/` folder. Installing is always explicit (Settings /
//! first-run gate), never automatic on app start. Extraction is staged into a
//! temp dir and swapped into place only after a successful download, so a
//! locked file can never abort a re-install halfway.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use tauri::{Emitter, Window};
use tokio::io::AsyncWriteExt;

use crate::proxy::proxy_url;
use crate::update_route::{self, UpdateRoute};

const PUB_BASE: &str = "https://pub-e57a7c60f6934eb09a6600bf2fc59cdc.r2.dev";
/// Version manifest source. Empty until the project publishes its own repo:
/// with no manifest URL the manifest is read from the local on-disk cache
/// (`remote-manifest.json`) only, and the built-in engine specs still work.
/// Archive downloads themselves always come from the project CDN (PUB_BASE).
const MANIFEST_URL: &str = "";
/// Own release repo for the launcher self-update check, as `owner/repo`.
/// Queried anonymously through the GitHub Releases API, so the repo must be
/// public; an empty value keeps the check a no-op (latest: None).
const LAUNCHER_RELEASE_REPO: &str = "fengyi520/forxybrowser";
/// Chromium version baked into the current bundle (used for Mac Framework path).
pub const CHROMIUM_VERSION: &str = "156.0.8078.48";

/// Chromium version of the engine actually installed on this machine.
///
/// Everything that advertises a version — the UA strings the extension
/// importer sends, the `engine_version` telemetry field, the profile migration
/// target — must go through this rather than the bundle constant. After an
/// engine upgrade the constant is stale, and using it drags newly-created
/// profiles back to the version the app was built against.
pub fn chromium_version() -> String {
    if let Some(spec) = active_engine_spec() {
        if let Some(v) = effective_installed_version(&load_manifest(), &spec) {
            let v = v.trim().to_string();
            if !v.is_empty() {
                return v;
            }
        }
    }
    CHROMIUM_VERSION.to_string()
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ArchiveSpec {
    pub key: String,
    pub label: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct PlatformSpec {
    pub browser: ArchiveSpec,
    pub widevine: Option<ArchiveSpec>,
}

/// Archives required for this host; None on unsupported platforms.
pub fn host_spec() -> Option<PlatformSpec> {
    let e = default_engine_spec()?;
    Some(PlatformSpec {
        browser: ArchiveSpec {
            key: e.archive_key,
            label: e.label,
        },
        widevine: e.widevine_key.map(|k| ArchiveSpec {
            key: k,
            label: "Widevine CDM".into(),
        }),
    })
}

/// One downloadable browser engine on this host. Multiple engines live side
/// by side; each is identified by its archive key (minus `.zip`) and extracted
/// into its own `<runtime>/<root_dir>/` folder.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct EngineSpec {
    /// Stable id: the archive key without the `.zip` suffix.
    pub id: String,
    pub label: String,
    pub archive_key: String,
    /// Directory the archive extracts to, under the runtime dir.
    pub root_dir: String,
    /// Relative path of the main executable inside `root_dir`.
    pub binary_rel: String,
    /// Optional Widevine CDM archive key for this engine.
    pub widevine_key: Option<String>,
    /// Directory the widevine archive extracts to (key minus `.zip`).
    pub widevine_root: Option<String>,
}

/// Engines known to this platform when the remote manifest is unreachable.
pub fn builtin_engines() -> Vec<EngineSpec> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return vec![EngineSpec {
        id: "ShardX-Mac-arm64".into(),
        label: "forxybrowser engine (macOS arm64)".into(),
        archive_key: "ShardX-Mac-arm64.zip".into(),
        root_dir: "ShardX-Mac-arm64".into(),
        binary_rel: "ShardX.app/Contents/MacOS/ShardX".into(),
        widevine_key: Some("ShardX-Widevine-Mac-arm64.zip".into()),
        widevine_root: Some("ShardX-Widevine-Mac-arm64".into()),
    }];
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    return vec![EngineSpec {
        id: "ShardX-Windows".into(),
        label: "forxybrowser engine (Windows x64)".into(),
        archive_key: "ShardX-Windows.zip".into(),
        root_dir: "ShardX-Windows".into(),
        binary_rel: "chrome.exe".into(),
        widevine_key: Some("ShardX-Widevine-Win.zip".into()),
        widevine_root: Some("ShardX-Widevine-Win".into()),
    }];
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    return vec![EngineSpec {
        id: "ShardX-Linux".into(),
        label: "forxybrowser engine (Linux x64)".into(),
        archive_key: "ShardX-Linux.zip".into(),
        root_dir: "ShardX-Linux".into(),
        binary_rel: "chrome".into(),
        widevine_key: Some("ShardX-Widevine-Linux.zip".into()),
        widevine_root: Some("ShardX-Widevine-Linux".into()),
    }];
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64")
    )))]
    vec![]
}

/// The engine used by default when neither a profile nor the settings pick one.
pub fn default_engine_spec() -> Option<EngineSpec> {
    builtin_engines().into_iter().next()
}

/// Detect extra browser engines the remote manifest advertises: any archive key
/// matching this platform's layout that is not Widevine / fingerprints. This is
/// how new engines appear without shipping a new launcher.
fn discover_engines(remote: &RemoteManifest) -> Vec<EngineSpec> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for key in remote.archives.keys() {
        if !is_platform_browser_key(key) || seen.contains(key) {
            continue;
        }
        if let Some(spec) = engine_from_key(key) {
            seen.insert(key.clone());
            out.push(spec);
        }
    }
    out
}

fn is_platform_browser_key(key: &str) -> bool {
    if key.contains("Widevine") || key.contains("Fingerprint") {
        return false;
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return key.ends_with("-Mac-arm64.zip");
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    return key.ends_with("-Windows.zip");
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    return key.ends_with("-Linux.zip");
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64")
    )))]
    false
}

/// Build an engine spec from a discovered archive key.
fn engine_from_key(key: &str) -> Option<EngineSpec> {
    let id = key.strip_suffix(".zip")?.to_string();
    let (binary_rel, widevine_key, widevine_root) = platform_layout()?;
    Some(EngineSpec {
        label: human_engine_label(&id),
        id: id.clone(),
        archive_key: key.to_string(),
        root_dir: id,
        binary_rel,
        widevine_key,
        widevine_root,
    })
}

fn human_engine_label(id: &str) -> String {
    match id {
        "ShardX-Windows" => return "forxybrowser engine (Windows x64)".into(),
        "ShardX-Mac-arm64" => return "forxybrowser engine (macOS arm64)".into(),
        "ShardX-Linux" => return "forxybrowser engine (Linux x64)".into(),
        _ => {}
    }
    id.to_string()
}

/// Binary layout conventions for this platform, shared by discovered engines.
fn platform_layout() -> Option<(String, Option<String>, Option<String>)> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return Some((
        "ShardX.app/Contents/MacOS/ShardX".into(),
        Some("ShardX-Widevine-Mac-arm64.zip".into()),
        Some("ShardX-Widevine-Mac-arm64".into()),
    ));
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    return Some((
        "chrome.exe".into(),
        Some("ShardX-Widevine-Win.zip".into()),
        Some("ShardX-Widevine-Win".into()),
    ));
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    return Some((
        "chrome".into(),
        Some("ShardX-Widevine-Linux.zip".into()),
        Some("ShardX-Widevine-Linux".into()),
    ));
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64")
    )))]
    None
}

/// Every installable engine on this host: manifest-discovered + builtin.
fn host_engines(remote: &RemoteManifest) -> Vec<EngineSpec> {
    let mut specs = discover_engines(remote);
    // Builtin specs fill gaps when the manifest is unreachable or silent about
    // a known archive id.
    for b in builtin_engines() {
        if !specs.iter().any(|s| s.id == b.id) {
            specs.push(b);
        }
    }
    specs
}

/// Runtime dir under the platform data dir; kept outside the launcher bundle.
pub fn runtime_dir() -> Result<PathBuf> {
    Ok(dirs::data_dir()
        .context("platform data dir not available")?
        .join("forxybrowser")
        .join("runtime"))
}
/// Resolve an engine spec by id: builtin first, then any archive-key layout
/// this platform knows how to run. Remote-discovered engines keep working even
/// after a manifest miss.
pub fn spec_by_id(id: &str) -> Option<EngineSpec> {
    if let Some(s) = builtin_engines().into_iter().find(|s| s.id == id) {
        return Some(s);
    }
    engine_from_key(&format!("{id}.zip"))
}

/// Every engine this host knows about without touching the network: the
/// builtin specs plus ids recorded in the local manifest.
fn known_host_engines() -> Vec<EngineSpec> {
    let mut out = builtin_engines();
    let m = load_manifest();
    for id in m.engines.keys() {
        if let Some(spec) = spec_by_id(id) {
            if !out.iter().any(|s| s.id == spec.id) {
                out.push(spec);
            }
        }
    }
    out
}

/// The engine new windows launch with: the one picked in the Engines page when
/// it is installed; otherwise the first installed engine; otherwise the
/// platform default. A pick that points at a removed engine falls through.
pub fn active_engine_spec() -> Option<EngineSpec> {
    if let Ok(s) = crate::settings::load() {
        if let Some(id) = s.engine_id.as_deref() {
            if let Some(spec) = spec_by_id(id) {
                if installed_binary(&spec) {
                    return Some(spec);
                }
            }
        }
    }
    known_host_engines()
        .into_iter()
        .find(|s| installed_binary(s))
        .or_else(default_engine_spec)
}

/// Path to the chrome binary inside the engine used for launching.
/// Kept as a back-compat alias for launch/status code that predates multi-engine.
pub fn binary_path() -> Result<PathBuf> {
    let Some(spec) = active_engine_spec() else {
        anyhow::bail!("no browser engine archive published for this platform")
    };
    engine_binary(&spec)
}

/// Absolute path to an engine's main executable.
pub fn engine_binary(spec: &EngineSpec) -> Result<PathBuf> {
    Ok(runtime_dir()?.join(&spec.root_dir).join(&spec.binary_rel))
}

/// Absolute directory an engine extracts into.
pub fn engine_dir(spec: &EngineSpec) -> Result<PathBuf> {
    Ok(runtime_dir()?.join(&spec.root_dir))
}

fn manifest_path() -> Result<PathBuf> {
    Ok(runtime_dir()?.join("manifest.json"))
}



// Bundled fingerprint library (cross-platform); seeds fingerprints dir on first run.
const FINGERPRINTS_ARCHIVE_KEY: &str = "ShardX-Fingerprints.zip";
const FINGERPRINTS_TOP_DIR: &str = "shardx-fingerprints";

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct Manifest {
    // ---- Legacy single-engine fields (kept for back-compat reads/writes) ----
    browser_etag: Option<String>,
    widevine_etag: Option<String>,
    fingerprints_etag: Option<String>,
    /// Chromium version the *already-created* profiles were last migrated to.
    /// Lets us bump saved profiles' UA + client_hints when the engine updates,
    /// independent of the fingerprint-library seed.
    #[serde(default)]
    applied_chromium_version: Option<String>,
    /// Signature (`<version>|<grease_brand>|<grease_version>`) of the engine
    /// descriptor the profiles/fingerprints were last migrated against. Migration
    /// re-runs whenever this changes — so adding grease (or any future field) to
    /// the manifest auto-triggers a re-migration even for users already on the
    /// current `applied_chromium_version`. No bump-the-constant ceremony.
    #[serde(default)]
    applied_signature: Option<String>,
    /// Build stamp of the archive currently extracted; the fallback for
    /// archives that carry no `shardx-build` file.
    #[serde(default)]
    installed_engine_build: Option<String>,
    /// Chromium version of the engine binary currently extracted on disk.
    /// The engine update is detected by comparing THIS to the manifest's
    /// `chromium_version` — robust where the etag check failed (e.g. a user who
    /// updated the app but whose stored etag already matched).
    #[serde(default)]
    installed_chromium_version: Option<String>,
    /// Per-engine install stamps, keyed by engine id. The source of truth for
    /// multi-engine installs; the legacy fields above are folded in on load.
    #[serde(default)]
    engines: HashMap<String, EngineInstallState>,
}

/// Install-state recorded per engine in the local manifest.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct EngineInstallState {
    browser_etag: Option<String>,
    widevine_etag: Option<String>,
    chromium_version: Option<String>,
    engine_build: Option<String>,
}

/// One engine's status, as reported to the UI.
#[derive(Serialize, Clone, Debug)]
pub struct EngineStatus {
    pub id: String,
    pub label: String,
    pub archive_key: String,
    pub installed: bool,
    pub binary_path: Option<PathBuf>,
    pub installed_etag: Option<String>,
    pub remote_etag: Option<String>,
    pub update_available: bool,
    pub installed_version: Option<String>,
    pub remote_version: Option<String>,
    pub engine_build: Option<String>,
    pub needs_newer_launcher: bool,
    /// True when this engine is the one new windows launch with.
    pub current: bool,
}

/// Chromium version of the engine actually on disk (ground truth), read from
/// the bundle layout: the macOS Framework `Versions/<ver>/` dir, the Windows
/// `<ver>.manifest` file. Returns `None` on Linux (no on-disk marker) — callers
/// fall back to the recorded `chromium_version`.
fn installed_version_in(root: &Path) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let versions = root
            .join("ShardX.app")
            .join("Contents")
            .join("Frameworks")
            .join("ShardX Framework.framework")
            .join("Versions");
        for ent in fs::read_dir(&versions).ok()?.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name != "Current" && name.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                return Some(name);
            }
        }
        None
    }
    #[cfg(target_os = "windows")]
    {
        // Marker is the `<version>.manifest` sidecar next to chrome.exe. Require
        // the stem to parse as a dotted version so a stray/leftover file can't
        // feed a bogus version into the update check.
        let looks_like_version =
            |s: &str| s.split('.').count() >= 2 && s.starts_with(|c: char| c.is_ascii_digit());
        // A previous version's sidecar can still sit next to the new one (the
        // extractor only overwrites). Take the highest version rather than
        // whichever entry `read_dir` happens to yield first.
        let mut best: Option<(Vec<u32>, String)> = None;
        for ent in fs::read_dir(root).ok()?.flatten() {
            let p = ent.path();
            if p.extension().and_then(|s| s.to_str()) == Some("manifest") {
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    if looks_like_version(stem) {
                        let parts: Vec<u32> =
                            stem.split('.').filter_map(|x| x.parse().ok()).collect();
                        let higher = best.as_ref().map(|(b, _)| parts > *b).unwrap_or(true);
                        if higher {
                            best = Some((parts, stem.to_string()));
                        }
                    }
                }
            }
        }
        best.map(|(_, v)| v)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = root;
        None
    }
}

/// Effective installed engine version for `spec`. Trusts the version recorded
/// at install time (authoritative — written only after a successful
/// download+extract) over re-reading it off disk, whose layout varies per-OS
/// and can carry stale files from a previous version. On-disk detection is the
/// fallback for legacy installs that predate `chromium_version`.
/// Build stamp on disk: `<engine>/shardx-build` when the archive ships one,
/// else what was recorded at install time.
fn installed_engine_build(local: &Manifest, spec: &EngineSpec) -> Option<String> {
    let from_disk = runtime_dir()
        .ok()
        .map(|base| base.join(&spec.root_dir).join("shardx-build"))
        .and_then(|p| fs::read_to_string(p).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    from_disk.or_else(|| engine_state(local, &spec.id).and_then(|s| s.engine_build.clone()))
}

fn effective_installed_version(local: &Manifest, spec: &EngineSpec) -> Option<String> {
    engine_state(local, &spec.id)
        .and_then(|s| s.chromium_version.clone())
        .or_else(|| {
            let base = runtime_dir().ok()?;
            installed_version_in(&base.join(&spec.root_dir))
        })
}

fn engine_state<'a>(local: &'a Manifest, id: &str) -> Option<&'a EngineInstallState> {
    local.engines.get(id)
}

fn load_manifest() -> Manifest {
    let Ok(p) = manifest_path() else { return Manifest::default() };
    let mut m = fs::read_to_string(p)
        .ok()
        .and_then(|s| serde_json::from_str::<Manifest>(&s).ok())
        .unwrap_or_default();
    // Fold legacy single-engine stamps into the per-engine map once, so older
    // installs keep showing as installed after the multi-engine upgrade.
    if m.engines.is_empty() && m.browser_etag.is_some() {
        if let Some(spec) = default_engine_spec() {
            m.engines.insert(
                spec.id,
                EngineInstallState {
                    browser_etag: m.browser_etag.clone(),
                    widevine_etag: m.widevine_etag.clone(),
                    chromium_version: m.installed_chromium_version.clone(),
                    engine_build: m.installed_engine_build.clone(),
                },
            );
        }
    }
    m
}

fn save_manifest(m: &Manifest) -> Result<()> {
    let p = manifest_path()?;
    fs::create_dir_all(p.parent().unwrap())?;
    crate::store::atomic_write(&p, serde_json::to_string_pretty(m)?.as_bytes())?;
    Ok(())
}

#[derive(Serialize, Clone, Debug)]
pub struct RuntimeStatus {
    pub installed: bool,
    pub binary_path: Option<PathBuf>,
    pub installed_browser_etag: Option<String>,
    pub remote_browser_etag: Option<String>,
    pub update_available: bool,
    pub spec: Option<PlatformSpec>,
    /// True once the fingerprint library bundle has been extracted.
    pub fingerprints_installed: bool,
    /// The published engine wants a newer launcher than this one. No engine
    /// update is offered while this is true — update the app first.
    pub needs_newer_launcher: bool,
    /// What the manifest asks for, when it asks for anything.
    pub min_launcher_version: Option<String>,
    pub launcher_version: String,
}
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct RemoteManifest {
    archives: std::collections::HashMap<String, String>,
    chromium_version: Option<String>,
    /// GREASE brand/version the engine emits in `sec-ch-ua`. Not derivable from
    /// the version number (it rotates per major release), so it travels in the
    /// manifest as data — migration writes it into every profile/fingerprint.
    grease_brand: Option<String>,
    grease_version: Option<String>,
    /// TLS ClientHello shape for this engine build — currently
    /// `signature_algorithms` / `cipher_suites`.  Travels as data for the same
    /// reason GREASE does: it changes with the Chromium major (152 added the
    /// ML-DSA post-quantum signature schemes 0x0904-0x0906) and cannot be
    /// derived from the version number.  A profile still advertising the
    /// previous release's list under the new user agent is a JA4 mismatch a
    /// detector reads straight out of `ja4_r`.
    tls: Option<serde_json::Value>,
    /// Which build of the engine archive this is, apart from its Chromium
    /// version. Not the manifest-wide `revision`, which also moves for a TLS
    /// or GREASE edit — those want a migration, not a fresh download.
    engine_build: Option<String>,
    /// Lowest launcher version this engine build can be driven by; absent means
    /// any. An older launcher gets a browser it cannot configure.
    min_launcher_version: Option<String>,
}

fn remote_manifest_path() -> Result<PathBuf> {
    Ok(runtime_dir()?.join("remote-manifest.json"))
}

async fn load_cached_manifest() -> RemoteManifest {
    let Ok(p) = remote_manifest_path() else {
        return RemoteManifest::default();
    };
    tokio::fs::read_to_string(&p)
        .await
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

async fn save_cached_manifest(m: &RemoteManifest) -> Result<()> {
    let p = remote_manifest_path()?;
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent)?;
    }
    crate::store::atomic_write(&p, serde_json::to_string_pretty(m)?.as_bytes())
        .map_err(|e| anyhow::anyhow!("{e:#}"))?;
    Ok(())
}

/// Short-lived cache of CDN HEAD results, keyed by archive key. Opening the
/// Engines page calls status several times; this keeps it to one probe each.
static CDN_ETAG_CACHE: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, (String, std::time::Instant)>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

const CDN_ETAG_TTL: std::time::Duration = std::time::Duration::from_secs(300);

/// Ask the CDN what ETag it is serving for one archive (HEAD, no body).
///
/// This is the fallback update signal when no version manifest is configured:
/// without it `engine_outdated()` has nothing to compare and the Engines page
/// permanently reports "up to date" even when the CDN has a newer build.
async fn probe_cdn_etag(key: &str) -> Option<String> {
    if let Ok(g) = CDN_ETAG_CACHE.lock() {
        if let Some((etag, at)) = g.get(key) {
            if at.elapsed() < CDN_ETAG_TTL {
                return Some(etag.clone());
            }
        }
    }
    let url = format!("{PUB_BASE}/{key}");
    let resp = reqwest::Client::new()
        .head(&url)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let etag = resp
        .headers()
        .get(reqwest::header::ETAG)?
        .to_str()
        .ok()?
        .trim_matches('"')
        .to_string();
    if etag.is_empty() {
        return None;
    }
    if let Ok(mut g) = CDN_ETAG_CACHE.lock() {
        g.insert(key.to_string(), (etag.clone(), std::time::Instant::now()));
    }
    Some(etag)
}

/// Fetch the version manifest: one request yielding every archive's current
/// etag + the chromium version, so install/status never poll R2/S3 per-archive.
///
/// When a remote repo is configured (MANIFEST_URL non-empty) the newest copy
/// is fetched and cached to disk, so a later offline run still knows the
/// last-seen versions. When the repo is left empty only the on-disk cache is
/// consulted (built-in engine specs keep everything working).
async fn fetch_manifest() -> RemoteManifest {
    if MANIFEST_URL.is_empty() {
        let mut m = load_cached_manifest().await;
        // No manifest source configured. Probe the public CDN so an engine
        // update is at least *visible* (ETag flip) instead of the status page
        // always reading "up to date". The version number still comes off the
        // extracted engine, so a missing manifest never blocks the upgrade.
        for spec in builtin_engines() {
            // Probe even when the cache already has the key: that cached ETag
            // is the very thing that goes stale. A successful probe replaces
            // it; a failed one keeps the last-seen value for offline runs.
            if let Some(etag) = probe_cdn_etag(&spec.archive_key).await {
                m.archives.insert(spec.archive_key, etag);
            }
        }
        return m;
    }
    async fn inner() -> Option<RemoteManifest> {
        let resp = reqwest::Client::new().get(MANIFEST_URL).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let v: serde_json::Value = resp.json().await.ok()?;
        let archives = v
            .get("archives")
            .and_then(|a| a.as_object())
            .map(|o| {
                o.iter()
                    .filter_map(|(k, val)| val.as_str().map(|s| (k.clone(), s.to_string())))
                    .collect()
            })
            .unwrap_or_default();
        let str_field = |k: &str| v.get(k).and_then(|s| s.as_str()).map(String::from);
        Some(RemoteManifest {
            archives,
            chromium_version: str_field("chromium_version"),
            grease_brand: str_field("grease_brand"),
            grease_version: str_field("grease_version"),
            tls: v.get("tls").filter(|t| t.is_object()).cloned(),
            // Written as a number or a string; both mean the same thing.
            engine_build: v.get("engine_build").and_then(|b| match b {
                serde_json::Value::String(s) => Some(s.clone()),
                serde_json::Value::Number(n) => Some(n.to_string()),
                _ => None,
            }),
            min_launcher_version: str_field("min_launcher_version"),
        })
    }
    let m = inner().await.unwrap_or_default();
    if !m.archives.is_empty() || m.chromium_version.is_some() {
        let _ = save_cached_manifest(&m).await;
    }
    m
}

/// Migrate every `*.json` in `dir` to a new engine descriptor: bump
/// `navigator.user_agent` (Chrome/<major>.0.0.0) and the version fields in
/// `client_hints` — `brand_version` / `brand_full_version` / `chrome_build` /
/// `chrome_patch` (derived from the version), plus `grease_brand` /
/// `grease_version` / `grease_full_version` (from the manifest, since GREASE
/// can't be derived from the version number). Leaves platform_version,
/// architecture, webgl, etc. intact. Returns the number of files changed.
fn migrate_dir_to(
    dir: &Path,
    chromium_version: &str,
    grease_brand: Option<&str>,
    grease_version: Option<&str>,
    tls: Option<&serde_json::Value>,
) -> Result<usize> {
    let parts: Vec<&str> = chromium_version.split('.').collect();
    if parts.len() != 4 {
        return Ok(0);
    }
    let major = parts[0];
    let build: i64 = parts[2].parse().unwrap_or(0);
    let patch: i64 = parts[3].parse().unwrap_or(0);

    let mut n = 0usize;
    for ent in fs::read_dir(dir)?.flatten() {
        let p = ent.path();
        if p.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Ok(text) = fs::read_to_string(&p) else { continue };
        let Ok(mut cfg) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
        let mut changed = false;

        // navigator.user_agent: replace the Chrome/<ver> token with major.0.0.0.
        if let Some(ua) = cfg
            .pointer("/navigator/user_agent")
            .and_then(|v| v.as_str())
            .map(String::from)
        {
            if let Some(idx) = ua.find("Chrome/") {
                let rest = &ua[idx + 7..];
                let end = rest.find(' ').unwrap_or(rest.len());
                let new_ua = format!("{}Chrome/{}.0.0.0{}", &ua[..idx], major, &rest[end..]);
                if new_ua != ua {
                    if let Some(slot) = cfg.pointer_mut("/navigator/user_agent") {
                        *slot = serde_json::Value::String(new_ua);
                        changed = true;
                    }
                }
            }
        }

        if let Some(ch) = cfg.get_mut("client_hints").and_then(|v| v.as_object_mut()) {
            let mut wants: Vec<(&str, serde_json::Value)> = vec![
                ("brand_version", serde_json::json!(major)),
                ("brand_full_version", serde_json::json!(chromium_version)),
                ("chrome_build", serde_json::json!(build)),
                ("chrome_patch", serde_json::json!(patch)),
            ];
            // GREASE — only when the manifest carries it (rotates per release).
            if let Some(gb) = grease_brand {
                wants.push(("grease_brand", serde_json::json!(gb)));
            }
            if let Some(gv) = grease_version {
                wants.push(("grease_version", serde_json::json!(gv)));
                wants.push(("grease_full_version", serde_json::json!(format!("{gv}.0.0.0"))));
            }
            for (k, want) in wants {
                if ch.get(k) != Some(&want) {
                    ch.insert(k.to_string(), want);
                    changed = true;
                }
            }
        }

        // TLS: overwrite only the keys the manifest actually carries, so a
        // profile's own `shuffle_extensions` (or any field we don't ship) is
        // preserved.  A profile with no `tls` block at all is left alone —
        // absent means "use the engine default", not "stale".
        if let (Some(want_tls), Some(cfg_tls)) = (
            tls.and_then(|t| t.as_object()),
            cfg.get_mut("tls").and_then(|v| v.as_object_mut()),
        ) {
            for (k, want) in want_tls {
                if cfg_tls.get(k) != Some(want) {
                    cfg_tls.insert(k.clone(), want.clone());
                    changed = true;
                }
            }
        }

        if changed {
            crate::store::atomic_write(&p, serde_json::to_string_pretty(&cfg)?.as_bytes())?;
            n += 1;
        }
    }
    Ok(n)
}

/// Migrate both the saved profiles AND the fingerprint library (bundled +
/// user-added) to `chromium_version`. Bundled templates are already at the new
/// version after the seed; user-added fingerprints get their UA + client_hints
/// bumped here (their custom fields are preserved).
fn migrate_all_to(
    chromium_version: &str,
    grease_brand: Option<&str>,
    grease_version: Option<&str>,
    tls: Option<&serde_json::Value>,
) -> usize {
    let mut n = 0;
    if let Ok(d) = crate::store::profiles_dir() {
        n += migrate_dir_to(&d, chromium_version, grease_brand, grease_version, tls).unwrap_or(0);
    }
    if let Ok(d) = crate::store::fingerprints_dir() {
        n += migrate_dir_to(&d, chromium_version, grease_brand, grease_version, tls).unwrap_or(0);
    }
    n
}

/// Startup hook: migrate saved profiles + the fingerprint library (bundled +
/// user-added) to the manifest's engine descriptor when not already done. One
/// GitHub-manifest GET (never S3). Guarded by a signature of
/// `<version>|<grease_brand>|<grease_version>`, so a change to the grease (or any
/// future manifest field) re-triggers migration even for users already on the
/// current version — no version bump or constant needed. Also covers users
/// whose engine auto-updated via the etag path without an explicit install.
pub async fn ensure_profiles_migrated() {
    let m = fetch_manifest().await;
    let Some(target) = m.chromium_version.clone() else { return };
    // TLS is part of the signature: without it a manifest that changes only
    // the ClientHello shape would be a no-op for anyone already on this
    // version, and their profiles would keep the previous release's JA4.
    let sig = format!(
        "{target}|{}|{}|{}",
        m.grease_brand.as_deref().unwrap_or(""),
        m.grease_version.as_deref().unwrap_or(""),
        m.tls.as_ref().map(|t| t.to_string()).unwrap_or_default(),
    );
    let mut local = load_manifest();
    if local.applied_signature.as_deref() == Some(sig.as_str()) {
        return;
    }
    let n = migrate_all_to(
        &target,
        m.grease_brand.as_deref(),
        m.grease_version.as_deref(),
        m.tls.as_ref(),
    );
    if n > 0 {
        eprintln!("[runtime] migrated {n} profile/fingerprint file(s) to {sig}");
    }
    local.applied_chromium_version = Some(target);
    local.applied_signature = Some(sig);
    let _ = save_manifest(&local);
}
/// Dotted-numeric comparison. Non-numeric parts compare as 0, which is what
/// makes "2.0.2-rc1" sort with "2.0.2" rather than below every release.
fn version_lt(a: &str, b: &str) -> bool {
    let part = |s: &str| -> Vec<u32> {
        s.split(['.', '-', '+'])
            .map(|p| p.parse::<u32>().unwrap_or(0))
            .collect()
    };
    let (va, vb) = (part(a), part(b));
    for i in 0..va.len().max(vb.len()) {
        let (x, y) = (va.get(i).copied().unwrap_or(0), vb.get(i).copied().unwrap_or(0));
        if x != y {
            return x < y;
        }
    }
    false
}

/// This launcher's own version, as published.
fn launcher_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Whether this launcher is new enough for the engine build the manifest
/// describes.
fn engine_needs_newer_launcher(m: &RemoteManifest) -> bool {
    m.min_launcher_version
        .as_deref()
        .is_some_and(|min| version_lt(launcher_version(), min))
}

/// Whether the published engine differs from the one on disk for `spec`:
/// Chromium version, `engine_build`, or the archive hash. Any one of them is
/// enough, and an unknown local value is not a mismatch.
fn engine_outdated(local: &Manifest, remote: &RemoteManifest, spec: &EngineSpec) -> bool {
    let version_moved = remote
        .chromium_version
        .as_deref()
        .is_some_and(|rv| effective_installed_version(local, spec).as_deref() != Some(rv));
    let differs = |have: Option<String>, want: Option<&str>| match (have, want) {
        (Some(h), Some(w)) => !h.is_empty() && h != w,
        _ => false,
    };
    let build_moved = differs(
        installed_engine_build(local, spec),
        remote.engine_build.as_deref(),
    );
    let hash_moved = differs(
        engine_state(local, &spec.id).and_then(|s| s.browser_etag.clone()),
        remote.archives.get(&spec.archive_key).map(|s| s.as_str()),
    );
    version_moved || build_moved || hash_moved
}

/// Status of one engine, including update availability.
fn engine_status_for(local: &Manifest, remote: &RemoteManifest, spec: &EngineSpec) -> EngineStatus {
    let bin = engine_binary(spec).ok();
    let installed = bin.as_ref().map(|p| p.exists()).unwrap_or(false);
    let state = engine_state(local, &spec.id);
    let needs_newer_launcher = engine_needs_newer_launcher(remote);
    let update_available = installed && !needs_newer_launcher && engine_outdated(local, remote, spec);
    EngineStatus {
        id: spec.id.clone(),
        label: spec.label.clone(),
        archive_key: spec.archive_key.clone(),
        installed,
        binary_path: bin.filter(|p| p.exists()),
        installed_etag: state.and_then(|s| s.browser_etag.clone()),
        remote_etag: remote.archives.get(&spec.archive_key).cloned(),
        update_available,
        installed_version: if installed {
            effective_installed_version(local, spec)
        } else {
            None
        },
        remote_version: remote.chromium_version.clone(),
        engine_build: remote.engine_build.clone(),
        needs_newer_launcher,
        current: false,
    }
}

/// List every installable engine with its current install/update state.
#[tauri::command]
pub async fn runtime_engines() -> Result<Vec<EngineStatus>, String> {
    let local = load_manifest();
    let remote = fetch_manifest().await;
    let engines = host_engines(&remote);
    let mut list: Vec<EngineStatus> = engines
        .iter()
        .map(|s| engine_status_for(&local, &remote, s))
        .collect();
    let active_id = active_engine_spec().map(|s| s.id);
    for st in &mut list {
        st.current = active_id.as_deref() == Some(st.id.as_str());
    }
    Ok(list)
}

/// Pick which installed engine new windows launch with. `None` resets to the
/// platform default. Only installed engines can be selected; returns the
/// refreshed engine list.
#[tauri::command]
pub async fn runtime_set_engine(engine_id: Option<String>) -> Result<Vec<EngineStatus>, String> {
    if let Some(id) = engine_id.as_deref() {
        let spec = spec_by_id(id).ok_or_else(|| format!("unknown engine: {id}"))?;
        if !installed_binary(&spec) {
            return Err(format!(
                "\u{5f15}\u{64ce} {id} \u{5c1a}\u{672a}\u{5b89}\u{88c5}\u{ff0c}\u{65e0}\u{6cd5}\u{8bbe}\u{4e3a}\u{9ed8}\u{8ba4}"
            ));
        }
    }
    crate::settings::update(|s| {
        s.engine_id = engine_id;
        Ok(())
    })
    .map_err(|e| e.to_string())?;
    runtime_engines().await
}

#[tauri::command]
pub async fn runtime_status() -> Result<RuntimeStatus, String> {
    let mut local = load_manifest();
    let remote = fetch_manifest().await;
    let engines = host_engines(&remote);
    let installed = engines
        .iter()
        .any(|s| engine_binary(s).map(|p| p.exists()).unwrap_or(false));
    // Manifest unreachable → everything reads None and we assume up to date.
    let needs_newer_launcher = engine_needs_newer_launcher(&remote);

    // Engines installed before build stamps have none recorded, and unknown is
    // never a mismatch — so adopt them once, or the first bump never lands.
    if remote.engine_build.is_some() {
        let mut changed = false;
        for s in &engines {
            if !engine_binary(s).map(|p| p.exists()).unwrap_or(false) {
                continue;
            }
            let mut st = local.engines.get(&s.id).cloned().unwrap_or_default();
            if st.engine_build.is_none() {
                st.engine_build = remote.engine_build.clone();
                changed = true;
            }
            if st.chromium_version.is_none() {
                if let Some(v) = runtime_dir()
                    .ok()
                    .and_then(|b| installed_version_in(&b.join(&s.root_dir)))
                {
                    st.chromium_version = Some(v);
                    changed = true;
                }
            }
            if changed {
                local.engines.insert(s.id.clone(), st);
            }
        }
        if changed {
            let _ = save_manifest(&local);
        }
    }

    // Primary engine for the legacy single-engine fields reported below:
    // prefer the first installed one, else the first advertised.
    let primary = engines
        .iter()
        .find(|s| engine_binary(s).map(|p| p.exists()).unwrap_or(false))
        .or_else(|| engines.first())
        .cloned();
    let update_available = primary
        .as_ref()
        .is_some_and(|s| !needs_newer_launcher && engine_outdated(&local, &remote, s));
    // Stamp present AND dir has ≥1 .json (catches user-nuked dir).
    let fingerprints_installed = local.fingerprints_etag.is_some()
        && crate::store::fingerprints_dir()
            .map(|d| {
                fs::read_dir(&d)
                    .map(|it| {
                        it.flatten().any(|e| {
                            e.path().extension().and_then(|s| s.to_str()) == Some("json")
                        })
                    })
                    .unwrap_or(false)
            })
            .unwrap_or(false);

    let primary_bin = primary
        .as_ref()
        .map(engine_binary)
        .and_then(Result::ok)
        .filter(|p| p.exists());

    Ok(RuntimeStatus {
        installed,
        binary_path: primary_bin,
        installed_browser_etag: primary
            .as_ref()
            .and_then(|s| engine_state(&local, &s.id).and_then(|st| st.browser_etag.clone())),
        remote_browser_etag: primary
            .as_ref()
            .and_then(|s| remote.archives.get(&s.archive_key).cloned()),
        update_available,
        spec: host_spec(),
        fingerprints_installed,
        needs_newer_launcher,
        min_launcher_version: remote.min_launcher_version,
        launcher_version: launcher_version().to_string(),
    })
}

// ---- install ----

/// Whether `spec`'s binary is present on disk.
fn installed_binary(spec: &EngineSpec) -> bool {
    engine_binary(spec).map(|p| p.exists()).unwrap_or(false)
}

/// Shared archive cache under the runtime dir: keeps one zip per archive key so
/// re-installs / re-seeds never re-download what is already on disk.
fn archive_cache_dir() -> Result<PathBuf> {
    Ok(runtime_dir()?.join("engine-cache"))
}

/// Optional manual archive source. When the directory named by
/// `FORXY_ENGINE_CACHE_DIR` (or `./engine-cache` next to the repo) holds
/// `<key>`, that file is used verbatim and no download happens: the offline /
/// dev seeding path for putting an archive into the cache by hand.
fn manual_cache_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("FORXY_ENGINE_CACHE_DIR") {
        let p = PathBuf::from(d);
        if p.is_dir() {
            return Some(p);
        }
    }
    // Packaged installs often ship an offline `engine-cache/` beside the
    // launcher, where the working directory is unreliable — check the exe's
    // own folder before falling back to the process cwd.
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let p = dir.join("engine-cache");
            if p.is_dir() {
                return Some(p);
            }
        }
    }
    let local = std::env::current_dir().ok()?.join("engine-cache");
    local.is_dir().then_some(local)
}

/// A zip archive starts with the `PK\x03\x04` local-file-header magic.
fn zip_is_valid(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = fs::File::open(path) else { return false };
    let mut head = [0u8; 4];
    f.read_exact(&mut head).is_ok() && head == [0x50, 0x4b, 0x03, 0x04]
}

fn read_etag_file(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

/// Emit a `runtime:progress` event with a given phase.
fn emit_progress(window: &Window, spec: &ArchiveSpec, phase: &str, received: u64, total: u64) {
    let percent = if total > 0 { received * 100 / total } else { 0 };
    let _ = window.emit(
        "runtime:progress",
        serde_json::json!({
            "label": spec.label,
            "phase": phase,
            "received": received,
            "total": total,
            "percent": percent,
        }),
    );
}

/// Stream `spec.key` from the CDN into a temp file then rename it into `dst`.
/// Emits per-percent download progress. Returns the archive etag.
async fn download_to(window: &Window, spec: &ArchiveSpec, cache_dir: &Path, dst: &Path) -> Result<String> {
    let url = format!("{PUB_BASE}/{}", spec.key);
    let mut resp = reqwest::Client::new().get(&url).send().await?.error_for_status()?;
    let total = resp.content_length().unwrap_or(0);
    let etag = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim_matches('"').to_string())
        .unwrap_or_default();

    // Unique temp name: two concurrent installs of the same engine (double
    // click, API + UI) used to share one `{key}.tmp` and truncate each
    // other's download, which always failed the zip validation.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = cache_dir.join(format!("{}.tmp-{}-{nanos}", spec.key, std::process::id()));
    {
        let mut out = tokio::fs::File::create(&tmp).await?;
        let mut received: u64 = 0;
        let mut last_pct: u64 = u64::MAX;
        while let Some(chunk) = resp.chunk().await? {
            out.write_all(&chunk).await?;
            received += chunk.len() as u64;
            // Emit once per integer percent.
            let pct = if total > 0 { received * 100 / total } else { 0 };
            if pct != last_pct {
                last_pct = pct;
                emit_progress(window, spec, "download", received, total);
            }
        }
        out.flush().await?;
    }

    if !zip_is_valid(&tmp) {
        let _ = fs::remove_file(&tmp);
        anyhow::bail!(
            "downloaded archive is invalid (not a zip): {}",
            dst.display()
        );
    }
    fs::rename(&tmp, dst)?;
    Ok(etag)
}

/// Extract `zip_path` into `dest`.
async fn extract_archive(zip_path: &Path, dest: &Path) -> Result<()> {
    let zip_path = zip_path.to_path_buf();
    let dest = dest.to_path_buf();
    tokio::task::spawn_blocking(move || -> Result<()> {
        // On macOS / Linux shell out to the system `unzip`: the Rust `zip`
        // crate's `extract()` does not restore symlinks (rewrites them as
        // text files) or +x bits, and Linux archives that store entries
        // out-of-order vs. their parent dirs trip its file-create with
        // ENOENT ("os error 2") before the parent dir entry is processed.
        // `unzip` handles all three correctly.
        #[cfg(unix)]
        {
            use std::process::Command;
            fs::create_dir_all(&dest)?;
            let out = Command::new("unzip")
                .arg("-q")
                .arg("-o")
                .arg(&zip_path)
                .arg("-d")
                .arg(&dest)
                .output()
                .map_err(|e| anyhow::anyhow!(
                    "system `unzip` not found ({e}); install with `apt install unzip` / `brew install unzip`"
                ))?;
            // unzip exit codes: 0 = clean, 1 = warnings (e.g. archives
            // zipped on Windows have backslashes; extraction still
            // completes correctly), 2+ = real fatal errors per unzip(1).
            let code = out.status.code().unwrap_or(-1);
            if code > 1 {
                let stderr = String::from_utf8_lossy(&out.stderr);
                anyhow::bail!(
                    "unzip failed for {} (exit {}): {}",
                    zip_path.display(),
                    code,
                    stderr.trim()
                );
            }
            return Ok(());
        }
        #[cfg(not(unix))]
        {
            let f = fs::File::open(&zip_path)?;
            let mut archive = zip::ZipArchive::new(f)?;
            archive.extract(&dest)?;
            Ok(())
        }
    })
    .await?
}

/// Maximum download attempts before giving up.
const MAX_DOWNLOAD_ATTEMPTS: u32 = 3;

/// Resolve the archive for `spec` (local cache first, else a download with
/// retry/backoff) and extract it into `base`. Emits `runtime:progress`
/// events (`download` / `retry` / `extract`) and returns the archive etag
/// (empty when the archive came from a local cache with no recorded etag).
async fn download_and_extract(window: &Window, spec: &ArchiveSpec, base: &Path) -> Result<String> {
    let cache_dir = archive_cache_dir()?;
    fs::create_dir_all(&cache_dir)?;
    let cached = cache_dir.join(&spec.key);
    let etag_path = cache_dir.join(format!("{}.etag", spec.key));

    // Cache-first: prefer a manual cache (dev/offline seed), then the
    // auto-download cache under the runtime dir.
    let mut source: Option<PathBuf> = manual_cache_dir().map(|d| d.join(&spec.key)).filter(|p| p.is_file());
    if source.is_none() && cached.is_file() {
        source = Some(cached.clone());
    }
    if let Some(p) = source {
        let etag = read_etag_file(&etag_path);
        emit_progress(window, spec, "local", 0, 0);
        extract_archive(&p, base).await?;
        #[cfg(unix)]
        {
            if let Ok(root) = runtime_dir() {
                fix_unix_exec_bits(&root);
            }
        }
        return Ok(etag);
    }

    // No cached archive: download into the cache dir (tmp -> rename), retrying
    // transient failures with a short backoff (1s / 2s / 4s).
    let mut attempt: u32 = 0;
    loop {
        attempt += 1;
        match download_to(window, spec, &cache_dir, &cached).await {
            Ok(etag) => {
                let _ = fs::write(&etag_path, &etag);
                break;
            }
            Err(e) if attempt < MAX_DOWNLOAD_ATTEMPTS => {
                eprintln!(
                    "[runtime] download {} attempt {}/{} failed: {e}",
                    spec.label, attempt, MAX_DOWNLOAD_ATTEMPTS
                );
                let _ = fs::remove_file(&cached);
                let _ = window.emit(
                    "runtime:progress",
                    serde_json::json!({
                        "label": spec.label,
                        "phase": "retry",
                        "attempt": attempt,
                        "max": MAX_DOWNLOAD_ATTEMPTS,
                        "received": 0,
                        "total": 0,
                        "percent": 0,
                    }),
                );
                let backoff = 1u64 << (attempt - 1); // 1s, 2s, 4s
                tokio::time::sleep(std::time::Duration::from_secs(backoff)).await;
            }
            Err(e) => return Err(e),
        }
    };

    emit_progress(window, spec, "extract", 0, 0);
    if let Err(e) = extract_archive(&cached, base).await {
        // A corrupt cached archive is worse than no cache: drop it so the next
        // attempt re-downloads fresh instead of failing forever on the same file.
        let _ = fs::remove_file(&cached);
        let _ = fs::remove_file(&etag_path);
        return Err(e);
    }

    // Linux/mac archives produced on Windows lose every Unix exec bit;
    // restore +x on every ELF/Mach-O file under the runtime tree (not
    // just the main binary - chrome spawns chrome_crashpad_handler,
    // chrome_sandbox, etc., and they all need the exec bit).
    #[cfg(unix)]
    {
        if let Ok(root) = runtime_dir() {
            fix_unix_exec_bits(&root);
        }
    }

    Ok(read_etag_file(&etag_path))
}

/// First-4-bytes magic check; matches ELF + every Mach-O flavour.
#[cfg(unix)]
fn fix_unix_exec_bits(root: &Path) {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    const MAGIC: &[[u8; 4]] = &[
        [0x7f, b'E', b'L', b'F'],                              // ELF
        [0xfe, 0xed, 0xfa, 0xcf], [0xcf, 0xfa, 0xed, 0xfe],   // Mach-O 64 BE/LE
        [0xfe, 0xed, 0xfa, 0xce], [0xce, 0xfa, 0xed, 0xfe],   // Mach-O 32 BE/LE
        [0xca, 0xfe, 0xba, 0xbe], [0xbe, 0xba, 0xfe, 0xca],   // Mach-O universal
    ];
    fn walk(dir: &Path, magic: &[[u8; 4]]) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for ent in entries.flatten() {
            let p = ent.path();
            let Ok(ft) = ent.file_type() else { continue };
            if ft.is_symlink() { continue; }
            if ft.is_dir() { walk(&p, magic); continue; }
            if !ft.is_file() { continue; }
            let mut head = [0u8; 4];
            let Ok(mut f) = fs::File::open(&p) else { continue };
            if f.read_exact(&mut head).is_err() { continue; }
            if !magic.iter().any(|m| *m == head) { continue; }
            if let Ok(meta) = fs::metadata(&p) {
                let mut perm = meta.permissions();
                perm.set_mode(perm.mode() | 0o111);
                let _ = fs::set_permissions(&p, perm);
            }
        }
    }
    walk(root, MAGIC);
}

/// Move the just-extracted `staging` tree into `dest`, replacing a previous
/// install. Never swallows a failed delete of the old tree: on Windows a
/// directory held open by a running browser fails with os error 32, which we
/// surface as a clear "close the windows first" error instead of aborting a
/// re-install half-way (a previous bug left half-extracted engines behind).
fn swap_staged_dir(staging: &Path, root_dir: &str, dest: &Path) -> Result<()> {
    let src = {
        let candidate = staging.join(root_dir);
        if candidate.exists() {
            candidate
        } else {
            staging.to_path_buf()
        }
    };
    match fs::remove_dir_all(dest) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            anyhow::bail!(
                "浏览器引擎文件被占用 ({}), 请先关闭所有使用该引擎的浏览器窗口再重试",
                e
            )
        }
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(&src, dest)?;
    // Best-effort: wipe leftover staging files (zip tmp, empty dirs).
    let _ = fs::remove_dir_all(staging);
    Ok(())
}

/// Download + extract `spec` into a staging dir, then swap it over the old
/// engine dir. Returns the archive etag.
async fn install_engine(window: &Window, spec: &EngineSpec, base: &Path) -> Result<String> {
    let staging = base.join(format!(".staging-{}", spec.id));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging)?;
    let browser = ArchiveSpec {
        key: spec.archive_key.clone(),
        label: spec.label.clone(),
    };
    let etag = download_and_extract(window, &browser, &staging).await?;
    swap_staged_dir(&staging, &spec.root_dir, &base.join(&spec.root_dir))?;
    Ok(etag)
}

/// Download Widevine for `spec` (when the engine ships one), then move the CDM
/// into the engine's runtime dir. No-op (None) for engines without Widevine.
async fn install_widevine(
    window: &Window,
    spec: &EngineSpec,
    base: &Path,
) -> Result<Option<String>> {
    let Some(wv_key) = &spec.widevine_key else { return Ok(None) };
    let wv = ArchiveSpec {
        key: wv_key.clone(),
        label: "Widevine CDM".into(),
    };
    let staging = base.join(format!(".staging-{}-widevine", spec.id));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging)?;
    let etag = download_and_extract(window, &wv, &staging).await?;
    place_widevine(&staging, &base.join(&spec.root_dir), spec)?;
    let _ = fs::remove_dir_all(&staging);
    Ok(Some(etag))
}

/// Move WidevineCdm from the extracted widevine staging tree into the engine's
/// runtime dir. Windows flat layout: `WidevineCdm/` sits beside chrome.exe.
#[cfg(target_os = "windows")]
fn place_widevine(staging: &Path, engine_dir: &Path, spec: &EngineSpec) -> Result<()> {
    use anyhow::Context;
    let Some(wv_root) = &spec.widevine_root else { return Ok(()) };
    let src = staging.join(wv_root).join("WidevineCdm");
    if !src.exists() {
        return Ok(());
    }
    let dst = engine_dir.join("WidevineCdm");
    if dst.exists() {
        let _ = fs::remove_dir_all(&dst);
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(&src, &dst).context("move WidevineCdm into engine dir")?;
    Ok(())
}

/// macOS framework layout: `<Framework>.framework/Versions/<ver>/Libraries/`.
#[cfg(target_os = "macos")]
fn place_widevine(staging: &Path, engine_dir: &Path, spec: &EngineSpec) -> Result<()> {
    use anyhow::Context;
    let Some(wv_root) = &spec.widevine_root else { return Ok(()) };
    let src = staging.join(wv_root).join("WidevineCdm");
    if !src.exists() {
        return Ok(());
    }
    let dst = engine_dir
        .join("ShardX.app")
        .join("Contents")
        .join("Frameworks")
        .join("ShardX Framework.framework")
        .join("Versions")
        .join(chromium_version())
        .join("Libraries")
        .join("WidevineCdm");
    if dst.exists() {
        let _ = fs::remove_dir_all(&dst);
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(&src, &dst).context("move WidevineCdm into framework")?;
    Ok(())
}

/// Linux: WidevineCdm/ next to chrome binary (flat layout).
#[cfg(target_os = "linux")]
fn place_widevine(staging: &Path, engine_dir: &Path, spec: &EngineSpec) -> Result<()> {
    use anyhow::Context;
    let Some(wv_root) = &spec.widevine_root else { return Ok(()) };
    let src = staging.join(wv_root).join("WidevineCdm");
    if !src.exists() {
        return Ok(());
    }
    let dst = engine_dir.join("WidevineCdm");
    if dst.exists() {
        let _ = fs::remove_dir_all(&dst);
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(&src, &dst).context("move WidevineCdm into engine dir")?;
    Ok(())
}

/// Download + seed fingerprint library. Bundled templates are always
/// overwritten (so version bumps propagate); user-added files are left in place.
async fn install_fingerprints(
    window: &Window,
    force: bool,
    local_etag: Option<&str>,
    remote_etag: Option<&str>,
) -> Result<Option<String>> {
    if !force {
        if let (Some(local), Some(remote)) = (local_etag, remote_etag) {
            if local == remote {
                return Ok(None);
            }
        }
    }

    let dir = crate::store::fingerprints_dir()?;
    let spec = ArchiveSpec {
        key: FINGERPRINTS_ARCHIVE_KEY.into(),
        label: "Fingerprint library".into(),
    };
    // Stage outside fingerprints_dir to keep the zip wrapper dir out of the library.
    let staging = dir.join(".staging");
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging)?;
    let etag = download_and_extract(window, &spec, &staging).await?;

    let src = staging.join(FINGERPRINTS_TOP_DIR);
    let walk = if src.exists() { src } else { staging.clone() };
    let mut added = 0;
    let mut overwritten = 0;
    for ent in fs::read_dir(&walk)? {
        let ent = ent?;
        let p = ent.path();
        if p.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        // Always overwrite bundled templates so engine-version bumps reach
        // existing libraries. User-added fingerprints (names not in the bundle)
        // are never iterated here, so they stay untouched.
        let dst = dir.join(p.file_name().unwrap());
        let existed = dst.exists();
        fs::copy(&p, &dst)?;
        if existed { overwritten += 1; } else { added += 1; }
    }
    let _ = fs::remove_dir_all(&staging);
    eprintln!("[runtime] fingerprints sync: added={added} overwritten={overwritten}");
    Ok(Some(etag))
}

/// Remove an installed engine's files + manifest stamp. Refuses while any
/// browser window is running (files may be held open; Windows os error 32).
#[tauri::command]
pub async fn runtime_uninstall(engine_id: String) -> Result<RuntimeStatus, String> {
    let remote = fetch_manifest().await;
    let spec = host_engines(&remote)
        .into_iter()
        .find(|s| s.id == engine_id)
        .ok_or_else(|| format!("unknown engine: {engine_id}"))?;

    let running = crate::process::Tracker::shared().running();
    if !running.is_empty() {
        return Err("有浏览器窗口正在运行，请先关闭所有浏览器窗口后再删除引擎。".into());
    }

    let dir = engine_dir(&spec).map_err(|e| e.to_string())?;
    match fs::remove_dir_all(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!(
                "浏览器引擎文件被占用 ({}), 请先关闭所有使用该引擎的浏览器窗口再重试",
                e
            ))
        }
    }

    let mut m = load_manifest();
    // Remove the engine's manifest stamp.
    m.engines.remove(&spec.id);
    // If the removed engine was the selected launch engine, reset the pick so
    // the next window does not silently fall back to the platform default.
    let was_selected = crate::settings::load()
        .map(|s| s.engine_id.as_deref() == Some(spec.id.as_str()))
        .unwrap_or(false);
    if was_selected {
        let _ = crate::settings::update(|s| {
            s.engine_id = None;
            Ok(())
        });
    }
    // The legacy single-engine stamps mirror the default engine only. Clear
    // them when that is the engine being removed.
    if default_engine_spec().as_ref().is_some_and(|d| d.id == spec.id) {
        m.browser_etag = None;
        m.widevine_etag = None;
        m.installed_chromium_version = None;
        m.installed_engine_build = None;
    }
    let _ = save_manifest(&m);

    runtime_status().await
}
/// Install (or force-reinstall) one engine by id and return the full status.
/// Never runs on app start: the UI calls it explicitly from Settings.
/// Install (or force-reinstall) one engine by id and return the full status.
/// Never runs on app start: the UI calls it explicitly from Settings.
/// Wrapper for `runtime_install_inner` so webhook events fire once per attempt.
#[tauri::command]
pub async fn runtime_install(
    window: Window,
    engine_id: String,
    force: bool,
) -> Result<RuntimeStatus, String> {
    let outcome = runtime_install_inner(window, engine_id.clone(), force).await;
    match &outcome {
        Ok(_) => crate::webhook::fire(
            "engine.install_done",
            serde_json::json!({
                "engine_id": engine_id,
                "force": force,
            }),
        ),
        Err(e) => crate::webhook::fire(
            "engine.install_failed",
            serde_json::json!({
                "engine_id": engine_id,
                "force": force,
                "error": e.to_string(),
            }),
        ),
    }
    outcome
}

async fn runtime_install_inner(
    window: Window,
    engine_id: String,
    force: bool,
) -> Result<RuntimeStatus, String> {
    let remote = fetch_manifest().await;
    let spec = host_engines(&remote)
        .into_iter()
        .find(|s| s.id == engine_id)
        .ok_or_else(|| format!("unknown engine: {engine_id}"))?;

    // Refused rather than installed: this build could not configure it.
    if engine_needs_newer_launcher(&remote) {
        return Err(format!(
            "This engine build needs forxybrowser {} or newer — you are on {}. Update the launcher first.",
            remote.min_launcher_version.as_deref().unwrap_or("?"),
            launcher_version(),
        ));
    }

    let base = runtime_dir().map_err(|e| e.to_string())?;
    fs::create_dir_all(&base).map_err(|e| e.to_string())?;

    let local = load_manifest();
    let installed_now = installed_binary(&spec);
    let need_browser = force || !installed_now || engine_outdated(&local, &remote, &spec);

    // A running browser holds engine files open (Windows os error 32). Refuse
    // politely instead of letting the swap fail half-way.
    let running = crate::process::Tracker::shared().running();
    if need_browser && !running.is_empty() {
        return Err("有浏览器窗口正在运行，请先关闭所有浏览器窗口后再下载/更新引擎。".into());
    }

    let browser_etag = if need_browser {
        install_engine(&window, &spec, &base)
            .await
            .map_err(|e| e.to_string())?
    } else {
        local
            .engines
            .get(&spec.id)
            .and_then(|s| s.browser_etag.clone())
            .unwrap_or_default()
    };

    let existing_wv = local
        .engines
        .get(&spec.id)
        .and_then(|s| s.widevine_etag.clone());
    let widevine_etag = if need_browser || existing_wv.is_none() {
        install_widevine(&window, &spec, &base)
            .await
            .map_err(|e| e.to_string())?
    } else {
        existing_wv
    };

    // Fingerprint seed: overwrites bundled templates, leaves user-added files;
    // skipped when the etag matches. User-added FP get version-migrated below.
    let fp_remote = remote
        .archives
        .get(FINGERPRINTS_ARCHIVE_KEY)
        .map(|s| s.as_str());
    let fp_etag = install_fingerprints(
        &window,
        force,
        local.fingerprints_etag.as_deref(),
        fp_remote,
    )
    .await
    .map_err(|e| e.to_string())?
    .or(local.fingerprints_etag.clone());

    // Migrate already-created profiles AND the fingerprint library (incl.
    // user-added) to the new engine descriptor (UA + client_hints incl. grease).
    // Runs only when the version-or-grease signature changed since last time.
    // Prefer the published manifest, then the version sidecar inside the
    // freshly extracted engine, then whatever is already installed. Never the
    // bundle constant on its own: after an upgrade that would migrate every
    // profile back to the version this build was compiled against.
    let target_ver = remote
        .chromium_version
        .clone()
        .or_else(|| engine_dir(&spec).ok().and_then(|d| installed_version_in(&d)))
        .unwrap_or_else(chromium_version);
    let sig = format!(
        "{target_ver}|{}|{}|{}",
        remote.grease_brand.as_deref().unwrap_or(""),
        remote.grease_version.as_deref().unwrap_or(""),
        remote.tls.as_ref().map(|t| t.to_string()).unwrap_or_default(),
    );
    if local.applied_signature.as_deref() != Some(sig.as_str()) {
        let n = migrate_all_to(
            &target_ver,
            remote.grease_brand.as_deref(),
            remote.grease_version.as_deref(),
            remote.tls.as_ref(),
        );
        if n > 0 {
            eprintln!("[runtime] migrated {n} profile/fingerprint file(s) to {sig}");
        }
        // The GREASE pair and the TLS ClientHello only move when the manifest
        // describes them. Saying so beats silently shipping an engine that
        // claims a new version while its GREASE/TLS still belong to the old one.
        if remote.grease_brand.is_none() || remote.grease_version.is_none() || remote.tls.is_none() {
            eprintln!(
                "[runtime] note: no GREASE/TLS descriptor for {target_ver} — UA + client_hints bumped, GREASE/TLS kept as-is"
            );
        }
    }

    let mut m = local;
    let mut st = m.engines.get(&spec.id).cloned().unwrap_or_default();
    st.browser_etag = Some(browser_etag.clone());
    st.widevine_etag = widevine_etag.clone();
    st.chromium_version = Some(target_ver.clone());
    if need_browser {
        st.engine_build = remote.engine_build.clone();
    }
    m.engines.insert(spec.id.clone(), st);

    // Keep the legacy single-engine fields in sync so any older status reader
    // still sees the primary engine's stamps.
    m.browser_etag = Some(browser_etag);
    m.widevine_etag = widevine_etag;
    m.fingerprints_etag = fp_etag;
    m.applied_chromium_version = Some(target_ver.clone());
    m.applied_signature = Some(sig);
    m.installed_chromium_version = Some(target_ver);
    if need_browser {
        m.installed_engine_build = remote.engine_build.clone();
    }
    save_manifest(&m).map_err(|e| e.to_string())?;

    let _ = window.emit("runtime:done", ());
    runtime_status().await
}

// ---- launcher self-update check ----

#[derive(Serialize, Clone, Debug)]
pub struct LauncherVersionInfo {
    pub current: String,
    pub latest: Option<String>,
    pub update_available: bool,
    pub release_url: Option<String>,
}

fn norm_ver(v: &str) -> &str {
    v.strip_prefix('v').unwrap_or(v)
}

/// Best-effort SemVer compare, lex fallback per component.
fn is_newer(latest: &str, current: &str) -> bool {
    let a: Vec<_> = norm_ver(latest).split('.').collect();
    let b: Vec<_> = norm_ver(current).split('.').collect();
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or("0");
        let y = b.get(i).copied().unwrap_or("0");
        match (x.parse::<u64>(), y.parse::<u64>()) {
            (Ok(xn), Ok(yn)) => {
                if xn != yn { return xn > yn; }
            }
            _ => {
                if x != y { return x > y; }
            }
        }
    }
    false
}

#[tauri::command]
pub async fn launcher_update_check(app: tauri::AppHandle) -> Result<LauncherVersionInfo, String> {
    let current = app.package_info().version.to_string();

    // No release repo configured: there is no update channel to query, so
    // report "no update" instead of guessing a repo.
    if LAUNCHER_RELEASE_REPO.is_empty() {
        return Ok(LauncherVersionInfo {
            current,
            latest: None,
            update_available: false,
            release_url: None,
        });
    }

    let url = format!("https://api.github.com/repos/{LAUNCHER_RELEASE_REPO}/releases/latest");
    // Same route as the update download (`update_route`): through the OS
    // proxy when it is alive, direct when it is switched on but dead.
    let mut builder = reqwest::Client::builder().user_agent(format!("forxybrowser/{current}"));
    builder = match update_route::now() {
        UpdateRoute::Proxy(entry) => builder.proxy(
            reqwest::Proxy::all(proxy_url(&entry)).map_err(|e| format!("system proxy: {e}"))?,
        ),
        UpdateRoute::Direct => builder.no_proxy(),
        UpdateRoute::Default => builder,
    };
    let client = builder.build().map_err(|e| e.to_string())?;

    let resp = client
        .get(&url)
        .timeout(std::time::Duration::from_secs(6))
        .send()
        .await;
    let Ok(resp) = resp else {
        return Ok(LauncherVersionInfo {
            current, latest: None, update_available: false, release_url: None,
        });
    };
    if !resp.status().is_success() {
        // 404/403 etc → report unknown rather than scare the user.
        return Ok(LauncherVersionInfo {
            current, latest: None, update_available: false, release_url: None,
        });
    }
    let body: serde_json::Value = match resp.json().await {
        Ok(v) => v,
        Err(_) => return Ok(LauncherVersionInfo {
            current, latest: None, update_available: false, release_url: None,
        }),
    };
    let latest = body.get("tag_name").and_then(|v| v.as_str()).map(String::from);
    let release_url = body.get("html_url").and_then(|v| v.as_str()).map(String::from);
    let update_available = match &latest {
        Some(l) => is_newer(l, &current),
        None => false,
    };
    Ok(LauncherVersionInfo { current, latest, update_available, release_url })
}

// ---- launcher self-update: download, verify, install ----

/// Progress of `launcher_update_apply`, emitted as `launcher:update`.
#[derive(Serialize, Clone, Debug)]
pub struct LauncherUpdateProgress {
    /// `download` while fetching the installer, `install` once it is complete.
    pub phase: &'static str,
    pub received: u64,
    /// The installer's `Content-Length`, when the server sent one.
    pub total: Option<u64>,
}

fn emit_update_progress(
    app: &tauri::AppHandle,
    phase: &'static str,
    received: u64,
    total: Option<u64>,
) {
    let _ = app.emit(
        "launcher:update",
        LauncherUpdateProgress {
            phase,
            received,
            total,
        },
    );
}

/// Download the newest release, verify its signature and install it.
///
/// On Windows the installer takes over from there: this process exits as soon
/// as the installer is launched, and the installer restarts the app.
#[tauri::command]
pub async fn launcher_update_apply(app: tauri::AppHandle) -> Result<(), String> {
    use tauri_plugin_updater::UpdaterExt;

    let handle = app.clone();
    let mut builder = app.updater_builder().on_before_exit(move || {
        handle.cleanup_before_exit();
        // A quit from the tray closes every profile window in RunEvent::Exit.
        // The installer path exits the process from here instead and would
        // leave those engines running until the next start's orphan sweep.
        #[cfg(windows)]
        crate::process::kill_all_sync();
    });
    builder = match update_route::now() {
        UpdateRoute::Proxy(entry) => builder.proxy(
            url::Url::parse(&proxy_url(&entry)).map_err(|e| format!("system proxy: {e}"))?,
        ),
        UpdateRoute::Direct => builder.no_proxy(),
        UpdateRoute::Default => builder,
    };
    // The manifest is a few KB: when GitHub cannot be reached, say so quickly.
    let mut update = builder
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?
        .check()
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "the release feed has no version newer than this one".to_string())?;
    // The installer is a few MB on what may be a slow link.
    update.timeout = Some(std::time::Duration::from_secs(10 * 60));

    let mut received = 0u64;
    let bytes = update
        .download(
            |chunk, total| {
                received += chunk as u64;
                emit_update_progress(&app, "download", received, total);
            },
            || emit_update_progress(&app, "install", 0, None),
        )
        .await
        .map_err(|e| e.to_string())?;
    update.install(&bytes).map_err(|e| e.to_string())
}
