//! DPAPI-backed vault for launcher-side sensitive files.
//!
//! Two layers:
//!   1. A 256-bit master key, generated once, wrapped with Windows DPAPI, and
//!      stored at `<config_root>/vault.key` (magic `FORXYVLT1`). The key is
//!      machine+user scoped, so another Windows account cannot unwrap it.
//!   2. Each sensitive file (`account_cookies.json`, `proxies.json`,
//!      `settings.json`) is sealed as `FORXYV1\n` + nonce(12) + AES-256-GCM
//!      ciphertext+tag(16), so the plaintext is never on disk.
//!
//! Legacy plaintext files keep working: reads that see no magic return the
//! raw bytes, and `migrate_file` upgrades them in place. On non-Windows the
//! crate compiles with the seal as an identity (no DPAPI/AES-GCM dependency
//! there — the target platform is Windows).

use anyhow::{anyhow, Context, Result};
use std::path::{Path, PathBuf};

use crate::store;

/// File payload magic: `FORXYV1\n`.
pub const FILE_MAGIC: &[u8] = b"FORXYV1\n";
/// Key file magic (Windows only; plain key elsewhere would defeat the point).
#[cfg(target_os = "windows")]
const KEY_MAGIC: &[u8] = b"FORXYVLT1";
const KEY_REL: &str = "vault.key";

fn key_path() -> Result<PathBuf> {
    Ok(store::config_root()?.join(KEY_REL))
}

// ---- Windows: DPAPI + AES-256-GCM (same primitives as cookie OSCrypt) ----
#[cfg(target_os = "windows")]
mod win {
    use aes_gcm::{aead::{Aead, KeyInit}, Aes256Gcm, Key, Nonce};
    use anyhow::{anyhow, Result};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB,
    };

    fn rand_bytes<const N: usize>() -> [u8; N] {
        let mut b = [0u8; N];
        getrandom::getrandom(&mut b).expect("getrandom");
        b
    }

    pub fn gcm_encrypt(key: &[u8], plaintext: &[u8]) -> Vec<u8> {
        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
        let nonce = rand_bytes::<12>();
        let ct = cipher
            .encrypt(Nonce::from_slice(&nonce), plaintext)
            .expect("gcm encrypt");
        let mut out = Vec::with_capacity(12 + ct.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ct);
        out
    }

    pub fn gcm_decrypt(key: &[u8], body: &[u8]) -> Option<Vec<u8>> {
        if key.len() != 32 || body.len() < 12 + 16 {
            return None;
        }
        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
        let (nonce, ct) = body.split_at(12);
        cipher.decrypt(Nonce::from_slice(nonce), ct).ok()
    }

    pub unsafe fn dpapi(input: &[u8], protect: bool) -> Result<Vec<u8>> {
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: input.len() as u32,
            pbData: input.as_ptr() as *mut u8,
        };
        let mut out_blob = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        let ok = if protect {
            CryptProtectData(
                &in_blob, std::ptr::null(), std::ptr::null(), std::ptr::null(),
                std::ptr::null(), 0, &mut out_blob,
            )
        } else {
            CryptUnprotectData(
                &in_blob, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(),
                std::ptr::null(), 0, &mut out_blob,
            )
        };
        if ok == 0 {
            return Err(anyhow!("DPAPI {} failed", if protect { "protect" } else { "unprotect" }));
        }
        let out = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec();
        LocalFree(out_blob.pbData as _);
        Ok(out)
    }
}

/// Load or mint the master key. Cached after the first successful call.
/// Minting is serialized behind a one-shot mutex: two threads racing on a
/// missing vault.key would each mint a different key and every file sealed
/// by the loser becomes permanently undecryptable after restart.
pub fn master_key() -> Result<Vec<u8>> {
    static CACHE: std::sync::OnceLock<std::sync::RwLock<Option<Vec<u8>>>> =
        std::sync::OnceLock::new();
    let cell = CACHE.get_or_init(|| std::sync::RwLock::new(None));
    if let Ok(g) = cell.read() {
        if let Some(k) = g.as_ref() {
            return Ok(k.clone());
        }
    }
    static INIT: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = INIT.lock().unwrap_or_else(|p| p.into_inner());
    // Re-check the cache: a concurrent caller may have minted while we waited.
    if let Ok(g) = cell.read() {
        if let Some(k) = g.as_ref() {
            return Ok(k.clone());
        }
    }
    let key = load_or_mint_key()?;
    if let Ok(mut g) = cell.write() {
        *g = Some(key.clone());
    }
    Ok(key)
}

#[cfg(target_os = "windows")]
fn load_or_mint_key() -> Result<Vec<u8>> {
    let path = key_path()?;
    if path.exists() {
        let blob = std::fs::read(&path)
            .with_context(|| format!("read {}", path.display()))?;
        if blob.len() <= KEY_MAGIC.len() || &blob[..KEY_MAGIC.len()] != KEY_MAGIC {
            anyhow::bail!("vault.key has an unknown format — refusing to overwrite it");
        }
        return unsafe { win::dpapi(&blob[KEY_MAGIC.len()..], false) };
    }
    let mut key = [0u8; 32];
    getrandom::getrandom(&mut key).map_err(|e| anyhow::anyhow!("getrandom: {e}"))?;
    let wrapped = unsafe { win::dpapi(&key, true)? };
    let mut blob = KEY_MAGIC.to_vec();
    blob.extend_from_slice(&wrapped);
    store::atomic_write(&path, &blob)
        .with_context(|| format!("write {}", path.display()))?;
    Ok(key.to_vec())
}

#[cfg(not(target_os = "windows"))]
fn load_or_mint_key() -> Result<Vec<u8>> {
    // Non-Windows builds have no DPAPI/AES-GCM; the vault degrades to a
    // pass-through so the code still compiles and runs.
    Ok(Vec::new())
}

/// Encode plaintext as a v1 vault blob (magic + nonce + ciphertext+tag).
/// Non-Windows: identity pass-through.
pub fn seal(key: &[u8], plaintext: &[u8]) -> Vec<u8> {
    #[cfg(target_os = "windows")]
    {
        let mut out = FILE_MAGIC.to_vec();
        out.extend_from_slice(&win::gcm_encrypt(key, plaintext));
        out
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = key;
        plaintext.to_vec()
    }
}

/// `Some(plaintext)` when the body is a v1 vault blob; `None` for legacy
/// plaintext bytes (caller parses them as before).
pub fn try_open(key: &[u8], body: &[u8]) -> Result<Option<Vec<u8>>> {
    #[cfg(target_os = "windows")]
    {
        if body.len() >= FILE_MAGIC.len() && &body[..FILE_MAGIC.len()] == FILE_MAGIC {
            let payload = &body[FILE_MAGIC.len()..];
            let pt = win::gcm_decrypt(key, payload)
                .ok_or_else(|| anyhow!("vault payload failed to decrypt (wrong key/user?)"))?;
            return Ok(Some(pt));
        }
        Ok(None)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (key, body);
        Ok(Some(body.to_vec()))
    }
}

/// True when the file already carries the vault magic (encrypted or corrupt).
pub fn is_sealed(path: &Path) -> bool {
    let Ok(bytes) = std::fs::read(path) else { return false };
    bytes.starts_with(FILE_MAGIC)
}

/// Read a sensitive file, transparently decrypting v1 vault blobs.
pub fn read_path(path: &Path) -> Result<Vec<u8>> {
    let body = std::fs::read(path)
        .with_context(|| format!("read {}", path.display()))?;
    match try_open(&master_key()?, &body)? {
        Some(pt) => Ok(pt),
        None => Ok(body),
    }
}

/// Read a sensitive text file (JSON), decrypting when vault-sealed.
pub fn read_text(path: &Path) -> Result<String> {
    let body = read_path(path)?;
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// Seal and write a sensitive text file (JSON), atomically.
pub fn write_text(path: &Path, text: &str) -> Result<()> {
    let key = master_key()?;
    store::atomic_write(path, &seal(&key, text.as_bytes()))
}

/// Upgrade one legacy plaintext file to the sealed format. No-op when the
/// file is missing, empty, or already sealed.
pub fn migrate_file(path: &Path) -> Result<bool> {
    if !path.exists() || is_sealed(path) {
        return Ok(false);
    }
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("read {}", path.display()))?;
    if text.trim().is_empty() {
        return Ok(false);
    }
    write_text(path, &text)?;
    Ok(true)
}

/// Upgrade every sensitive launcher file found on disk: the two config JSONs
/// plus every profile's account-cookie snapshot. Returns how many changed.
pub fn migrate_all() -> usize {
    let mut n = 0usize;
    for path in sensitive_files() {
        if migrate_file(&path).unwrap_or(false) {
            n += 1;
        }
    }
    n
}

/// The known sensitive files: settings, proxies, and per-profile
/// `account_cookies.json` snapshots under the (possibly moved) data root.
///
/// The RPA / mailbox / subscription stores are here because a backup restore
/// writes them as plaintext (see `backup::restore_all`) and expects this pass
/// to seal them afterwards. Without them a restored install would keep mailbox
/// passwords and API tokens in the clear forever — the modules seal on write,
/// so a file that is only ever restored never reaches a write.
fn sensitive_files() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for p in [
        store::settings_path(),
        store::proxies_path(),
        crate::mail::path(),
        crate::proxy_sub::path(),
        crate::proxy_health::path(),
    ]
    .into_iter()
    .flatten()
    {
        out.push(p);
    }
    // Workflows hold variables an author can mark secret, so they are sealed
    // too. Run history is not: it is scrubbed before it is written, and it can
    // be large enough that re-encrypting it on every start would be felt.
    if let Ok(p) = crate::workflow::path() {
        out.push(p);
    }
    if let Ok(Some(dir)) = account_cookies_dir() {
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let ap = e.path().join("account_cookies.json");
                if ap.exists() {
                    out.push(ap);
                }
            }
        }
    }
    out
}

/// user-data root, returning None when it can't be resolved (never fatal for
/// migration).
fn account_cookies_dir() -> Result<Option<PathBuf>> {
    match store::user_data_root() {
        Ok(p) => Ok(Some(p)),
        Err(_) => Ok(None),
    }
}

