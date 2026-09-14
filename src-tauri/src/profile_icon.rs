//! Per-profile window icon: one of the five Forxy brand logos, picked
//! deterministically from the profile name so repeated launches of the same
//! profile always get the same logo and different profiles tend to differ.
//! Selected and cached here; the browser only loads the file.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// The five brand logo variants (red / blue / teal / green / purple), 512x512
/// transparent PNGs — the full app-icon artwork as supplied.
const LOGOS: &[&[u8]] = &[
    include_bytes!("../assets/runtime-logos/logo-1.png"),
    include_bytes!("../assets/runtime-logos/logo-2.png"),
    include_bytes!("../assets/runtime-logos/logo-3.png"),
    include_bytes!("../assets/runtime-logos/logo-4.png"),
    include_bytes!("../assets/runtime-logos/logo-5.png"),
];

/// Same FNV-1a the accent derivation used, so a profile keeps its variant
/// across restarts and cache cleanups.
fn variant_for(name: &str) -> usize {
    let mut h: u64 = 1469598103934665603;
    for b in name.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    (h % LOGOS.len() as u64) as usize
}

/// Returns the cached icon path for `name`, extracting the variant PNG on
/// first use. `color` (the profile accent) no longer influences the icon; it
/// stays in the signature because the launcher owns the profile metadata and
/// still uses it for the omnibox pill.
pub fn ensure_icon(cache_dir: &Path, name: &str, _color: Option<&str>) -> Result<PathBuf> {
    // Filename carries the variant and a scheme version, so badges cached by
    // older builds (hex-hash composed files) are never reused.
    let variant = variant_for(name);
    let dir = cache_dir.join("profile-icons");
    std::fs::create_dir_all(&dir).ok();
    let out = dir.join(format!("forxy-logo-v2-{variant}.png"));
    if out.exists() {
        return Ok(out);
    }
    std::fs::write(&out, LOGOS[variant]).context("write icon png")?;
    Ok(out)
}
