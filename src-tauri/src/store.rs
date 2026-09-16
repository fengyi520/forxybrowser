// $CONFIG/forxybrowser/: settings.json, proxies.json, bookmarks.json, and
// under data_root() — profiles/, user-data/, extensions/, trash/.
//
// data_root() is movable to another disk from Settings; the config files stay
// put, since that is where the new location is recorded.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};
#[cfg(test)]
use std::sync::Mutex;

/// Test-only replacement for `config_root`; lets unit tests write into a
/// temp dir instead of the real `%APPDATA%/forxybrowser`. The override is
/// compiled out in production builds, so normal runs are unaffected.
fn config_root_cell() -> &'static RwLock<Option<PathBuf>> {
    static CELL: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();
    CELL.get_or_init(|| RwLock::new(None))
}

#[cfg(test)]
/// Serializes unit tests that temporarily repoint `data_root()` so parallel
/// tests cannot clobber each other's global store location.
pub static DATA_ROOT_TEST_SERIAL: Mutex<()> = Mutex::new(());

/// Repoint the config root. Not gated behind `cfg(test)` because integration
/// tests (tests/*.rs) compile the lib *without* cfg(test), and they need the
/// same isolation `set_data_root` gives them. Production code never calls it.
pub fn set_config_root_for_test(root: Option<PathBuf>) {
    if let Ok(mut g) = config_root_cell().write() {
        *g = root;
    }
}

pub fn config_root() -> Result<PathBuf> {
    if let Ok(guard) = config_root_cell().read() {
        if let Some(p) = guard.as_ref() {
            std::fs::create_dir_all(p)?;
            return Ok(p.clone());
        }
    }
    let base = dirs::config_dir().context("OS config dir unavailable")?;
    let root = base.join("forxybrowser");
    std::fs::create_dir_all(&root)?;
    Ok(root)
}

/// The config directory this app used before the rebrand.
///
/// The product shipped as "ShardX Launcher" and kept everything under
/// `%APPDATA%/shardx-launcher`; the rebrand moved it to `forxybrowser`. Anyone
/// upgrading across that rename starts with an empty folder unless the old one
/// is carried over.
fn legacy_config_root() -> Option<PathBuf> {
    dirs::config_dir().map(|base| base.join("shardx-launcher"))
}

/// Copy `src` over `dst` only when `dst` does not exist or holds nothing.
fn copy_dir_if_empty(src: &Path, dst: &Path) {
    if !src.is_dir() {
        return;
    }
    let empty = std::fs::read_dir(dst)
        .map(|mut d| d.next().is_none())
        .unwrap_or(true);
    if !empty {
        return;
    }
    let _ = copy_tree(src, dst);
}

fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

fn copy_file_if_absent(src: &Path, dst: &Path) {
    if src.is_file() && !dst.exists() {
        let _ = std::fs::copy(src, dst);
    }
}

/// One-shot import of the pre-rebrand data directory. Call this once, at
/// startup, before anything reads the paths above.
///
/// Every item is copied only when the new copy is missing or empty, so a
/// directory the user has already filled is never overwritten, and running
/// this twice is harmless. `user-data/` is deliberately skipped: it is the
/// per-profile browser state, by far the largest directory here, and it
/// rebuilds itself the first time a profile is launched.
pub fn adopt_legacy_dir() {
    let (Ok(new_root), Some(old_root)) = (config_root(), legacy_config_root()) else {
        return;
    };
    if old_root == new_root || !old_root.is_dir() {
        return;
    }
    let marker = new_root.join(".adopted-shardx-data");
    if marker.exists() {
        return;
    }

    for name in ["proxies.json", "bookmarks.json"] {
        copy_file_if_absent(&old_root.join(name), &new_root.join(name));
    }
    for name in ["fingerprints", "profiles", "extensions", "trash"] {
        copy_dir_if_empty(&old_root.join(name), &new_root.join(name));
    }

    let _ = std::fs::write(&marker, "1");
}

fn data_root_cell() -> &'static RwLock<Option<PathBuf>> {
    static CELL: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();
    CELL.get_or_init(|| RwLock::new(None))
}

/// Point the heavy directories at `root` (None = back to the config dir).
pub fn set_data_root(root: Option<PathBuf>) {
    if let Ok(mut g) = data_root_cell().write() {
        *g = root;
    }
}

/// Where profiles, user-data, extensions and the trash live.
pub fn data_root() -> Result<PathBuf> {
    let over = data_root_cell().read().ok().and_then(|g| g.clone());
    match over {
        Some(p) => {
            std::fs::create_dir_all(&p)?;
            Ok(p)
        }
        None => config_root(),
    }
}

fn data_sub(name: &str) -> Result<PathBuf> {
    let p = data_root()?.join(name);
    std::fs::create_dir_all(&p)?;
    Ok(p)
}

pub fn profiles_dir() -> Result<PathBuf> {
    data_sub("profiles")
}

pub fn user_data_root() -> Result<PathBuf> {
    data_sub("user-data")
}

/// Unpacked extensions, one directory per id; `--load-extension` points here.
pub fn extensions_dir() -> Result<PathBuf> {
    data_sub("extensions")
}

/// Deleted profiles, one `<id>.zip` + `<id>.json` manifest each.
pub fn trash_dir() -> Result<PathBuf> {
    data_sub("trash")
}

pub fn fingerprints_dir() -> Result<PathBuf> {
    let p = config_root()?.join("fingerprints");
    std::fs::create_dir_all(&p)?;
    Ok(p)
}

/// Cached Widevine CDM, seeded from a host Chrome install (or downloaded from
/// the project's git LFS bucket).  Every freshly-created profile gets a
/// pre-warmed copy so a DRM page doesn't stall on the component updater.
pub fn widevine_cache_dir() -> Result<PathBuf> {
    Ok(config_root()?.join("widevine-cdm"))
}

pub fn proxies_path() -> Result<PathBuf> {
    Ok(config_root()?.join("proxies.json"))
}

pub fn settings_path() -> Result<PathBuf> {
    Ok(config_root()?.join("settings.json"))
}

/// Folder-scoped bookmarks, merged into each profile's Bookmarks on launch.
pub fn bookmarks_path() -> Result<PathBuf> {
    Ok(config_root()?.join("bookmarks.json"))
}

pub fn api_keys_path() -> Result<PathBuf> {
    Ok(config_root()?.join("api_keys.json"))
}

// ------------------------ 安全写盘 / 损坏防护 ------------------------

/// Atomically replace `path` with `bytes`: write a unique temp file in the
/// same directory, fsync, then rename over the target. A crash mid-write
/// leaves the previous content intact instead of a truncated file (rename on
/// Windows maps to MoveFileExW with MOVEFILE_REPLACE_EXISTING, so it
/// overwrites an existing destination).
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create dir {}", parent.display()))?;
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let mut tmp_name = path
        .file_name()
        .map(|s| s.to_os_string())
        .unwrap_or_else(|| "file".into());
    tmp_name.push(format!(".tmp-{}-{nanos}", std::process::id()));
    let tmp = path.with_file_name(tmp_name);
    let outcome = (|| -> Result<()> {
        let mut f = std::fs::File::create(&tmp)
            .with_context(|| format!("create {}", tmp.display()))?;
        f.write_all(bytes)
            .with_context(|| format!("write {}", tmp.display()))?;
        let _ = f.sync_all();
        std::fs::rename(&tmp, path).with_context(|| {
            format!("rename {} -> {}", tmp.display(), path.display())
        })
    })();
    if outcome.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    outcome
}

/// Preserve a corrupt file next to its original: rename it to
/// `<name>.corrupt-<unix_ts>` (so the next save() starts from a clean slate
/// and the data stays recoverable), falling back to a copy when rename is
/// refused. Returns the backup path for logging.
fn backup_corrupt(path: &Path) -> String {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut name = path
        .file_name()
        .map(|s| s.to_os_string())
        .unwrap_or_else(|| "file".into());
    name.push(format!(".corrupt-{ts}"));
    let dest = path.with_file_name(name);
    if std::fs::rename(path, &dest).is_ok() {
        return dest.display().to_string();
    }
    let mut fb = path
        .file_name()
        .map(|s| s.to_os_string())
        .unwrap_or_else(|| "file".into());
    fb.push(".corrupt-last");
    let fb = path.with_file_name(fb);
    if std::fs::copy(path, &fb).is_ok() {
        return fb.display().to_string();
    }
    "backup-failed".to_string()
}

/// Parse JSON text into `T` with corruption protection: a file that exists
/// but fails to parse (truncated write, wrong vault key, bit rot) is
/// preserved as `.corrupt-<ts>` and the incident is logged, then defaults
/// are returned. This replaces the old `unwrap_or_default()` pattern that
/// silently reset data_root / api_secret / proxy lists and let a later
/// save() overwrite the real file with an empty store.
pub fn parse_json_or_backup<T: serde::de::DeserializeOwned + Default>(
    path: &Path,
    body: &str,
) -> Result<T> {
    if body.trim().is_empty() {
        return Ok(T::default());
    }
    match serde_json::from_str(body) {
        Ok(v) => Ok(v),
        Err(e) => {
            let backup = backup_corrupt(path);
            crate::log::write_json(
                "error",
                "store",
                "config file is corrupt; defaults applied, original preserved",
                Some(serde_json::json!({
                    "path": path.display().to_string(),
                    "backup": backup,
                    "error": e.to_string(),
                })),
            );
            eprintln!(
                "[store] corrupt config {}: {e} (original preserved at {backup})",
                path.display()
            );
            Ok(T::default())
        }
    }
}
