//! One-file whole-data backup / restore (P1).
//!
//! A backup archive is a zip holding every profile (fingerprint config +
//! account-bearing user-data files), the fingerprint template library, and the
//! launcher config — with anything DPAPI-protected (cookies, settings,
//! proxies, api keys) carried as decrypted portable plaintext so the archive
//! restores on any Windows machine.
//!
//!   manifest.json                        — metadata
//!   profiles/<id>.json                   — every stored profile
//!   user-data/<id>/<KEEP>                — kept user-data per profile
//!   portable/account-cookies/<id>.json   — decrypted cookie snapshots
//!   fingerprints/<file>.json             — fingerprint template library
//!   config/settings.json                 — decrypted portable
//!   config/proxies.json                  — decrypted portable
//!   config/bookmarks.json
//!   config/api_keys.json                 — decrypted portable
//!
//! Restore policy (safe by design, never clobbers local state):
//!   * profiles: only when the id does not exist locally (a local profile is
//!     never overwritten — it may be running or newer).
//!   * config:   only when the destination file is absent.
//!   * fingerprints: same-name files are kept.

use crate::{cookies, profile, store, trash, vault};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const BACKUP_KIND: &str = "forxy-backup";
const BACKUP_VERSION: u32 = 1;

/// What a backup archive contains.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupManifest {
    pub package: String,
    pub version: u32,
    /// `@<unix_secs>` creation time (project convention).
    pub created_at: String,
    pub profile_count: usize,
    pub cookie_count: usize,
    pub fingerprint_count: usize,
    pub config_files: Vec<String>,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RestoreReport {
    pub restored_profiles: usize,
    pub restored_userdata_files: usize,
    pub restored_cookies: usize,
    pub restored_fingerprints: usize,
    pub restored_config: Vec<String>,
    pub skipped_profiles: Vec<String>,
    pub skipped_config: Vec<String>,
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
        let child = format!("{prefix}/{}", entry.file_name().to_string_lossy());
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

/// Portable (decrypted) snapshot of a stored text config file; absent file →
/// None.
/// The launcher config a backup carries, as `(archive name, path on disk)`.
///
/// A round trip has to cover every store a user can put real work into. The
/// entries below the original four arrived with the RPA / mailbox /
/// subscription work: a restore that dropped a user's workflows or their
/// mailbox pool would be worse than no restore, because it looks like it
/// worked.
fn config_targets() -> Result<Vec<(&'static str, PathBuf)>> {
    Ok(vec![
        ("settings.json", store::settings_path()?),
        ("proxies.json", store::proxies_path()?),
        ("bookmarks.json", store::bookmarks_path()?),
        ("api_keys.json", store::api_keys_path()?),
        ("workflows.json", crate::workflow::path()?),
        ("mail.json", crate::mail::path()?),
        ("proxy_subs.json", crate::proxy_sub::path()?),
        ("proxy_health.json", crate::proxy_health::path()?),
        // Deliberately absent: workflow_runs.json. It is operational history
        // (500 runs with per-node payloads) rather than configuration, and
        // another install's run log is a confusing thing to inherit.
    ])
}

fn portable_text(path: &Path) -> Result<Option<String>> {
    if !path.exists() {
        return Ok(None);
    }
    let body = vault::read_text(path)?;
    if body.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(body))
}

/// Build the archive at `dest`; returns the manifest.
pub fn backup_all(dest: &Path) -> Result<BackupManifest> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).with_context(|| format!("create dir {}", parent.display()))?;
    }
    let file = fs::File::create(dest).with_context(|| format!("create {}", dest.display()))?;
    let mut zip = zip::ZipWriter::new(file);
    let opts = zip_opts();
    let mut profile_count = 0usize;
    let mut cookie_count = 0usize;
    let mut fingerprint_count = 0usize;

    // Profiles + kept user-data + portable cookies.
    for p in profile::list_all()? {
        let id = p.id.clone();
        let stored = match profile::load_raw(&id) {
            Ok(s) => s,
            Err(_) => continue,
        };
        let profile_json = match serde_json::to_string_pretty(&stored) {
            Ok(s) => s,
            Err(_) => continue,
        };
        zip.start_file(format!("profiles/{id}.json"), opts)?;
        zip.write_all(profile_json.as_bytes())?;
        profile_count += 1;

        let udd = store::user_data_root()?.join(&id);
        if udd.exists() {
            for rel in trash::KEEP {
                let src = udd.join(rel);
                let name = format!("user-data/{id}/{rel}");
                if src.is_dir() {
                    let _ = add_dir(&mut zip, &src, &name, opts);
                } else if src.is_file() {
                    let _ = add_file(&mut zip, &src, &name, opts);
                }
            }
        }
        // Decrypted cookie snapshot (bonded accounts / session cookies).
        let path = cookies::account_path(&id)?;
        if let Ok(Some(body)) = portable_text(&path) {
            zip.start_file(format!("portable/account-cookies/{id}.json"), opts)?;
            zip.write_all(body.as_bytes())?;
            cookie_count += 1;
        }
    }

    // Fingerprint template library.
    if let Ok(fdir) = store::fingerprints_dir() {
        if let Ok(rd) = fs::read_dir(&fdir) {
            for entry in rd.flatten() {
                let path = entry.path();
                if path.extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                let name = format!("fingerprints/{}", entry.file_name().to_string_lossy());
                if add_file(&mut zip, &path, &name, opts)? {
                    fingerprint_count += 1;
                }
            }
        }
    }

    // Launcher config (decrypted portable).
    let mut config_files = Vec::new();
    for (rel, p) in config_targets()? {
        if let Ok(Some(body)) = portable_text(&p) {
            zip.start_file(format!("config/{rel}"), opts)?;
            zip.write_all(body.as_bytes())?;
            config_files.push(rel.to_string());
        }
    }

    let manifest = BackupManifest {
        package: BACKUP_KIND.into(),
        version: BACKUP_VERSION,
        created_at: now_iso(),
        profile_count,
        cookie_count,
        fingerprint_count,
        config_files,
        size_bytes: 0,
    };
    zip.start_file("manifest.json", opts)?;
    zip.write_all(serde_json::to_string_pretty(&manifest)?.as_bytes())?;
    zip.finish()?;

    let mut m = manifest;
    m.size_bytes = fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
    Ok(m)
}

/// Restore from a backup archive; never overwrites existing local state.
pub fn restore_backup(pkg: &Path) -> Result<RestoreReport> {
    let file = fs::File::open(pkg).with_context(|| format!("open {}", pkg.display()))?;
    let mut zip = zip::ZipArchive::new(file)?;
    let mut report = RestoreReport::default();
    let mut pending_profiles: Vec<(String, Vec<u8>)> = Vec::new();
    let mut pending_userdata: Vec<(String, PathBuf, Vec<u8>)> = Vec::new();
    let mut pending_cookies: Vec<(String, Vec<u8>)> = Vec::new();
    let mut pending_fingerprints: Vec<(String, Vec<u8>)> = Vec::new();
    let mut pending_config: Vec<(String, Vec<u8>)> = Vec::new();
    let mut manifest_profile_count = None;

    for i in 0..zip.len() {
        let mut f = zip.by_index(i)?;
        let Some(rel) = f.enclosed_name() else { continue };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if f.is_dir() {
            continue;
        }
        let mut buf = Vec::with_capacity(f.size() as usize);
        f.read_to_end(&mut buf)?;

        if let Some(id) = rel_str.strip_prefix("profiles/").and_then(|s| s.strip_suffix(".json")) {
            if !id.contains(['/', '\\']) {
                pending_profiles.push((id.to_string(), buf));
            }
        } else if let Some(rest) = rel_str.strip_prefix("user-data/") {
            let mut parts = rest.splitn(2, '/');
            if let (Some(id), Some(sub)) = (parts.next(), parts.next()) {
                if !sub.is_empty() {
                    pending_userdata.push((id.to_string(), PathBuf::from(sub), buf));
                }
            }
        } else if let Some(id) = rel_str
            .strip_prefix("portable/account-cookies/")
            .and_then(|s| s.strip_suffix(".json"))
        {
            if !id.contains(['/', '\\']) {
                pending_cookies.push((id.to_string(), buf));
            }
        } else if let Some(name) = rel_str.strip_prefix("fingerprints/") {
            pending_fingerprints.push((name.to_string(), buf));
        } else if let Some(name) = rel_str.strip_prefix("config/") {
            pending_config.push((name.to_string(), buf));
        } else if rel_str == "manifest.json" {
            if let Ok(m) = serde_json::from_slice::<BackupManifest>(&buf) {
                manifest_profile_count = Some(m.profile_count);
            }
        }
    }

    // Profiles — only when the id is free locally.
    let mut restored: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (id, body) in pending_profiles {
        let free = !profile::path_for(&id).map(|p| p.exists()).unwrap_or(false);
        if !free {
            report.skipped_profiles.push(id);
            continue;
        }
        let Ok(mut stored) = serde_json::from_slice::<profile::StoredProfile>(&body) else {
            continue;
        };
        stored.meta.id = id.clone();
        stored.meta.last_launched_at = None;
        if profile::save_raw(&mut stored).is_ok() {
            report.restored_profiles += 1;
            restored.insert(id.clone());
        }
    }

    // User-data — only for freshly restored profiles.

    for (id, sub, buf) in pending_userdata {
        if !restored.contains(&id) {
            continue;
        }
        let out = store::user_data_root()?.join(&id).join(&sub);
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent)?;
        }
        if fs::write(&out, buf).is_ok() {
            report.restored_userdata_files += 1;
        }
    }

    // Portable cookies → re-encrypt for freshly restored profiles.
    for (id, body) in pending_cookies {
        if !restored.contains(&id) {
            continue;
        }
        if let Ok(list) = serde_json::from_slice::<Vec<cookies::Cookie>>(&body) {
            if cookies::import(&id, &list).is_ok() {
                report.restored_cookies += list.len();
            }
        }
    }

    // Fingerprints — keep same-name local files.
    if let Ok(fdir) = store::fingerprints_dir() {
        fs::create_dir_all(&fdir).ok();
        for (name, buf) in pending_fingerprints {
            if name.contains(['/', '\\']) {
                continue;
            }
            let out = fdir.join(&name);
            if out.exists() {
                continue;
            }
            if fs::write(&out, buf).is_ok() {
                report.restored_fingerprints += 1;
            }
        }
    }

    // Config — only when the destination file is absent (never clobber a
    // live local config).
    // One table, both directions. The export and the import used to be two
    // hand-written lists, which is exactly how a file ends up being backed up
    // and then silently ignored on restore.
    let targets: std::collections::HashMap<String, PathBuf> = config_targets()?
        .into_iter()
        .map(|(name, path)| (name.to_string(), path))
        .collect();

    for (name, buf) in pending_config {
        let Some(out) = targets.get(&name).cloned() else {
            continue;
        };
        if out.exists() {
            report.skipped_config.push(name);
            continue;
        }
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent).ok();
        }
        // Restore as portable plaintext, then a vault migration upgrades it.
        if fs::write(&out, &buf).is_ok() {
            report.restored_config.push(name);
        }
    }

    let _ = manifest_profile_count;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    fn temp_root(tag: &str) -> PathBuf {
        env::temp_dir().join(format!("forxy-backup-test-{tag}-{}", uuid::Uuid::new_v4()))
    }

    #[test]
    fn backup_restore_round_trip() {
        let _serial = store::DATA_ROOT_TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let src = temp_root("src");
        let dst = temp_root("dst");
        store::set_data_root(Some(src.clone()));

        let id = uuid::Uuid::new_v4().to_string();
        let mut stored = profile::StoredProfile::default();
        stored.meta.id = id.clone();
        stored.config.insert("name".into(), serde_json::json!("R"));
        profile::save_raw(&mut stored).unwrap();
        let udd = store::user_data_root().unwrap().join(&id);
        std::fs::create_dir_all(udd.join("Default")).unwrap();
        std::fs::write(udd.join("Default").join("Preferences"), b"{}").unwrap();
        let cookies = vec![cookies::Cookie {
            domain: "x.com".into(),
            name: "t".into(),
            value: "1".into(),
            path: "/".into(),
            expires: None,
            secure: false,
            http_only: false,
            same_site: None,
        }];
        cookies::account_save(&id, &cookies).unwrap();

        let pkg = src.join("all.forxybackup");
        let m = backup_all(&pkg).expect("backup");
        assert_eq!(m.profile_count, 1);
        assert!(m.cookie_count >= 1);

        // Restore into an empty store.
        store::set_data_root(Some(dst.clone()));
        let r = restore_backup(&pkg).expect("restore");
        assert_eq!(r.restored_profiles, 1);
        assert!(r.restored_cookies >= 1);
        assert!(r.restored_userdata_files >= 1);
        assert!(profile::path_for(&id).unwrap().exists());

        // Same machine / second restore → id now taken → skipped, no clobber.
        let r2 = restore_backup(&pkg).expect("restore again");
        assert_eq!(r2.restored_profiles, 0);
        assert_eq!(r2.skipped_profiles, vec![id.clone()]);

        store::set_data_root(None);
        let _ = std::fs::remove_dir_all(&src);
        let _ = std::fs::remove_dir_all(&dst);
    }
}
