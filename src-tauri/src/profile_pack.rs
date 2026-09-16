//! Full-profile export/import — portable `.fxprofile` archives (P0).
//!
//! A `.fxprofile` is a zip that carries everything a profile needs to move
//! across machines (or into a backup folder):
//!   profile.json             — the stored fingerprint config (verbatim)
//!   manifest.json            — export metadata (portable-readable)
//!   user-data/<KEEP>         — session, logins, site storage (same whitelist
//!                              as the trash archive; everything else is cache)
//!   portable/account-cookies.json — decrypted cookies as plain JSON
//!
//! Cookies travel as plaintext because the on-disk blob is wrapped with the
//! source machine's DPAPI key and cannot be unwrapped elsewhere. On import
//! they are re-encrypted under the destination machine's local os_crypt key.
//!
//! Id policy: the archive keeps its original id (stable fingerprint noise,
//! quick code, bookmarks/scripts references). If that id already exists on the
//! destination machine the profile is imported as a fresh copy instead — new
//! id, new quick code, re-derived noise seeds, so the two never collide.

use crate::{cookies, profile, store, trash, vault};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// File extension for a portable whole-profile archive.
pub const PACKAGE_EXT: &str = "fxprofile";
const MANIFEST_VERSION: u32 = 1;
const PACKAGE_KIND: &str = "forxy-profile";

/// Archive entry names.
const PROFILE_ENTRY: &str = "profile.json";
const MANIFEST_ENTRY: &str = "manifest.json";
const PORTABLE_COOKIES: &str = "portable/account-cookies.json";
const USERDATA_PREFIX: &str = "user-data/";

/// What `export_profile` put into the archive.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportManifest {
    pub package: String,
    pub version: u32,
    /// `@<unix_secs>` export time (project convention).
    pub exported_at: String,
    /// The profile id the archive was made from (the import target id may
    /// differ when a local profile with the same id already exists).
    pub source_id: String,
    pub name: String,
    pub folder: String,
    pub cookie_count: usize,
    pub file_count: usize,
    pub size_bytes: u64,
}

/// Result of importing one archive.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportResult {
    pub profile: profile::ProfileMeta,
    /// True when the source id was already taken and a fresh copy was created.
    pub re_ided: bool,
    pub cookie_count: usize,
    pub file_count: usize,
}

fn now_iso() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("@{s}")
}

fn zip_opts() -> zip::write::SimpleFileOptions {
    zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated)
}

/// Write one file into the zip, skipping unreadable files (running profile
/// holds a lock — better to lose one file than fail the whole export).
fn add_file<W: Write + std::io::Seek>(
    zip: &mut zip::ZipWriter<W>,
    src: &Path,
    name: &str,
    opts: zip::write::SimpleFileOptions,
) -> Result<bool> {
    let Ok(bytes) = fs::read(src) else { return Ok(false) };
    zip.start_file(name, opts)?;
    zip.write_all(&bytes)?;
    Ok(true)
}

fn add_dir<W: Write + std::io::Seek>(
    zip: &mut zip::ZipWriter<W>,
    src: &Path,
    prefix: &str,
    opts: zip::write::SimpleFileOptions,
) -> Result<u64> {
    let Ok(rd) = fs::read_dir(src) else { return Ok(0) };
    let mut n = 0u64;
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let child = format!("{prefix}/{name}");
        match entry.file_type() {
            Ok(t) if t.is_dir() => n += add_dir(zip, &entry.path(), &child, opts)?,
            Ok(_) => {
                if add_file(zip, &entry.path(), &child, opts)? {
                    n += 1;
                }
            }
            Err(_) => {}
        }
    }
    Ok(n)
}

/// Id used for the zip writer while building in memory as a Vec, or on disk.
/// Returns the manifest describing what went in.
pub fn export_profile(id: &str, dest: &Path) -> Result<ExportManifest> {
    let stored = profile::load_raw(id).with_context(|| format!("profile `{id}` unreadable"))?;

    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).with_context(|| format!("create dir {}", parent.display()))?;
    }
    let file = fs::File::create(dest).with_context(|| format!("create {}", dest.display()))?;
    let mut zip = zip::ZipWriter::new(file);
    let opts = zip_opts();
    let mut file_count = 0u64;
    let mut cookie_count = 0usize;

    zip.start_file(PROFILE_ENTRY, opts)?;
    zip.write_all(serde_json::to_string_pretty(&stored)?.as_bytes())?;
    file_count += 1;

    let udd = store::user_data_root()?.join(id);
    if udd.exists() {
        for rel in trash::KEEP {
            let src = udd.join(rel);
            if src.is_dir() {
                file_count += add_dir(&mut zip, &src, &format!("{USERDATA_PREFIX}{rel}"), opts)?;
            } else if src.is_file() {
                if add_file(&mut zip, &src, &format!("{USERDATA_PREFIX}{rel}"), opts)? {
                    file_count += 1;
                }
            }
        }
    }

    // Portable (decrypted) cookie snapshot: the bound account list when
    // present, otherwise everything in the Chromium cookie store. Plaintext so
    // the destination machine can re-encrypt under its own key.
    let portable_cookies = portable_cookies(id)?;
    cookie_count = portable_cookies.len();
    if cookie_count > 0 {
        zip.start_file(PORTABLE_COOKIES, opts)?;
        zip.write_all(serde_json::to_string_pretty(&portable_cookies)?.as_bytes())?;
        file_count += 1;
    }

    let name = stored
        .config
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("(unnamed)")
        .to_string();
    let manifest = ExportManifest {
        package: PACKAGE_KIND.into(),
        version: MANIFEST_VERSION,
        exported_at: now_iso(),
        source_id: id.to_string(),
        name: name.clone(),
        folder: stored.meta.folder.clone(),
        cookie_count,
        file_count: file_count as usize,
        size_bytes: 0,
    };
    let mut manifest = manifest;
    zip.start_file(MANIFEST_ENTRY, opts)?;
    zip.write_all(serde_json::to_string_pretty(&manifest)?.as_bytes())?;
    zip.finish()?;

    manifest.size_bytes = fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
    Ok(manifest)
}

/// Decrypted cookie list for the archive: the bound account snapshot when it
/// exists (vault-decrypted), otherwise a one-shot export from the Chromium DB.
pub fn portable_cookies(id: &str) -> Result<Vec<cookies::Cookie>> {
    let path = cookies::account_path(id)?;
    if path.exists() {
        let body = vault::read_text(&path)?;
        if let Ok(list) = serde_json::from_str::<Vec<cookies::Cookie>>(&body) {
            return Ok(list);
        }
    }
    cookies::export(id)
}

/// Import one archive. When `name_hint` is present it overrides the stored
/// profile name; when the source id collides locally the copy gets a fresh id.
pub fn import_profile(pkg: &Path, name_hint: Option<&str>) -> Result<ImportResult> {
    let file = fs::File::open(pkg).with_context(|| format!("open {}", pkg.display()))?;
    let mut zip = zip::ZipArchive::new(file)?;

    let mut stored: Option<profile::StoredProfile> = None;
    let mut portable: Option<Vec<cookies::Cookie>> = None;
    let mut userdata_files: Vec<(PathBuf, Vec<u8>)> = Vec::new();

    for i in 0..zip.len() {
        let mut f = zip.by_index(i)?;
        let Some(rel) = f.enclosed_name() else { continue };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if f.is_dir() {
            continue;
        }
        let mut buf = Vec::with_capacity(f.size() as usize);
        f.read_to_end(&mut buf)?;
        match rel_str.as_str() {
            PROFILE_ENTRY => {
                stored = Some(serde_json::from_slice(&buf)?);
            }
            PORTABLE_COOKIES => {
                portable = Some(serde_json::from_slice(&buf).unwrap_or_default());
            }
            _ => {
                if let Some(sub) = rel_str.strip_prefix(USERDATA_PREFIX) {
                    if !sub.is_empty() {
                        userdata_files.push((PathBuf::from(sub), buf));
                    }
                }
            }
        }
    }

    let mut stored = stored.context("archive has no profile.json")?;
    // The archive metadata is untrusted. The id is used to build the
    // user-data path BEFORE save_raw runs its own validation, so a crafted
    // id (`..\..\x`) could write files outside the data root. Same charset
    // rule as profile::path_for.
    if stored.meta.id.contains(['/', '\\', '.']) {
        anyhow::bail!(
            "archive profile id is not a safe identifier: {:?}",
            stored.meta.id
        );
    }
    let source_id = stored.meta.id.clone();
    let original_name = stored
        .config
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("(unnamed)")
        .to_string();

    // Collision policy: same id already here → import as a fresh copy so the
    // existing profile (and its noise fingerprint, quick code, references)
    // is never overwritten.
    let re_ided = !source_id.is_empty() && profile::path_for(&source_id).map(|p| p.exists()).unwrap_or(false);
    if re_ided {
        stored.meta.id = uuid::Uuid::new_v4().to_string();
        stored.meta.last_launched_at = None;
        stored.meta.created_at = None;
        stored.meta.pinned = false;
        stored.meta.total_runtime_ms = 0;
        stored.meta.quick_code = None;
        // Re-derive fingerprint noise from the fresh id.
        profile::clear_noise_seeds(&mut stored.config);
    } else if source_id.is_empty() {
        // No usable id in the archive: mint one here so the user-data files
        // below land in the new profile's own directory (save_raw would mint
        // a different id only later, orphaning everything written now).
        stored.meta.id = uuid::Uuid::new_v4().to_string();
        stored.meta.last_launched_at = None;
        stored.meta.created_at = None;
        stored.meta.quick_code = None;
        profile::clear_noise_seeds(&mut stored.config);
    } else {
        // Preserve the source id: stable fingerprint noise + quick code.
        stored.meta.last_launched_at = None;
    }
    // A project is a local concept; never carry a dangling project reference
    // into a fresh machine.
    stored.meta.project_id = None;
    if let Some(hint) = name_hint {
        if !hint.trim().is_empty() {
            stored
                .config
                .insert("name".into(), serde_json::Value::String(hint.trim().to_string()));
        }
    }

    // User-data lands under the (possibly fresh) id.
    let new_id = stored.meta.id.clone();
    let udd = store::user_data_root()?.join(&new_id);
    let mut file_count = 0usize;
    for (sub, buf) in &userdata_files {
        let out = udd.join(sub);
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(out, buf)?;
        file_count += 1;
    }

    // Re-encrypt portable cookies under the local os_crypt key (creates a
    // fresh Local State for never-launched profiles).
    let cookie_count = portable.unwrap_or_default();
    let n_cookies = cookie_count.len();
    if n_cookies > 0 {
        cookies::import(&new_id, &cookie_count).with_context(|| "re-encrypt imported cookies")?;
        // Mirror into the launcher's account snapshot so launches re-inject
        // session cookies too.
        let _ = cookies::account_save(&new_id, &cookie_count);
    }

    profile::save_raw(&mut stored)?;

    let meta = profile::ProfileMeta {
        id: stored.meta.id.clone(),
        name: stored
            .config
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(original_name.as_str())
            .to_string(),
        notes: stored
            .config
            .get("notes")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        proxy_id: stored.meta.proxy_id.clone(),
        engine_id: stored.meta.engine_id.clone(),
        last_launched_at: stored.meta.last_launched_at.clone(),
        created_at: stored.meta.created_at.clone(),
        pinned: stored.meta.pinned,
        folder: stored.meta.folder.clone(),
        total_runtime_ms: stored.meta.total_runtime_ms,
        color: stored.meta.color.clone(),
        extensions: stored.meta.extensions.clone(),
        quick_code: stored.meta.quick_code.clone(),
        network: stored.meta.network.clone(),
        network_proxy: stored.meta.network_proxy.clone(),
        save_data: stored.meta.save_data.clone(),
        project_id: stored.meta.project_id.clone(),
    };
    Ok(ImportResult {
        profile: meta,
        re_ided,
        cookie_count: n_cookies,
        file_count,
    })
}

/// Scan a directory for `.fxprofile` archives (used by the backup/sync dir).
pub fn list_archives(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    if !dir.is_dir() {
        return Ok(out);
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let is_archive = path
            .extension()
            .and_then(|s| s.to_str())
            .map(|e| e.eq_ignore_ascii_case(PACKAGE_EXT))
            .unwrap_or(false);
        if is_archive && path.is_file() {
            out.push(path);
        }
    }
    out.sort();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile;
    use std::env;

    fn temp_root(tag: &str) -> PathBuf {
        env::temp_dir().join(format!("forxy-pack-test-{tag}-{}", uuid::Uuid::new_v4()))
    }

    fn write_profile(id: &str, name: &str) {
        let mut stored = profile::StoredProfile::default();
        stored.meta.id = id.to_string();
        stored.config.insert("name".into(), serde_json::json!(name));
        profile::save_raw(&mut stored).expect("save profile");
        // A user-data dir with one kept file + a portable account snapshot.
        let udd = store::user_data_root().unwrap().join(id);
        std::fs::create_dir_all(udd.join("Default")).unwrap();
        std::fs::write(udd.join("Default").join("Preferences"), b"{}").unwrap();
        let cookies = vec![cookies::Cookie {
            domain: "example.com".into(),
            name: "sid".into(),
            value: "v".into(),
            path: "/".into(),
            expires: None,
            secure: true,
            http_only: true,
            same_site: None,
        }];
        cookies::account_save(id, &cookies).unwrap();
    }

    #[test]
    fn export_import_round_trip_preserves_id() {
        let _serial = store::DATA_ROOT_TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let dir = temp_root("rt");
        store::set_data_root(Some(dir.clone()));
        let id = uuid::Uuid::new_v4().to_string();
        write_profile(&id, "Alpha");

        let pkg = dir.join("alpha.fxprofile");
        let m = export_profile(&id, &pkg).expect("export");
        assert_eq!(m.source_id, id);
        assert!(m.cookie_count >= 1);

        // Importing into the same store where the id exists → re-id copy.
        let res = import_profile(&pkg, None).expect("import");
        assert!(res.re_ided, "existing id must be re-ided");
        assert_ne!(res.profile.id, id);
        assert_eq!(res.profile.name, "Alpha");
        assert!(res.cookie_count >= 1);
        // The copy has its own cookies file.
        assert!(cookies::account_path(&res.profile.id).unwrap().exists());

        store::set_data_root(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_import_into_fresh_store_keeps_id() {
        let _serial = store::DATA_ROOT_TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let src = temp_root("src");
        let dst = temp_root("dst");
        store::set_data_root(Some(src.clone()));
        let id = uuid::Uuid::new_v4().to_string();
        write_profile(&id, "Beta");

        let pkg = src.join("beta.fxprofile");
        export_profile(&id, &pkg).expect("export");

        store::set_data_root(Some(dst.clone()));
        let res = import_profile(&pkg, Some("Beta 2")).expect("import");
        assert!(!res.re_ided, "fresh store keeps the id");
        assert_eq!(res.profile.id, id);
        assert_eq!(res.profile.name, "Beta 2");
        // Cookies re-encrypted and readable.
        let list = cookies::account_list(&id).expect("read cookies");
        assert!(list.iter().any(|c| c.name == "sid"));

        store::set_data_root(None);
        let _ = std::fs::remove_dir_all(&src);
        let _ = std::fs::remove_dir_all(&dst);
    }
}
