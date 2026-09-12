//! Per-profile window icon for SDK-launched browsers.
//!
//! Mirrors `src-tauri/src/profile_icon.rs` in the launcher: same cache key
//! (FNV-1a 64 of `{name}\x1f{color}`), same geometry (white rounded badge with
//! a 30% accent band), so a profile looks the same whether it was started from
//! the desktop app, the HTTP API, or an SDK. Drawn with a tiny hand-rolled PNG
//! writer (flate2 + CRC32); the engine downscales to titlebar/taskbar size.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

const SIZE: usize = 512;
const MARGIN: f64 = 0.045;
const RADIUS: f64 = 0.115;
const BAND: f64 = 0.30; // fraction of the badge height covered by the accent band

/// FNV-1a 64-bit hash — identical to the launcher's `fnv1a64`.
pub fn fnv1a64(key: &str) -> u64 {
    let mut h: u64 = 1469598103934665603;
    for b in key.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    h
}

fn hsv_to_rgb(h: f64, s: f64, v: f64) -> (u8, u8, u8) {
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h as u32) / 60 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (
        ((r + m) * 255.0) as u8,
        ((g + m) * 255.0) as u8,
        ((b + m) * 255.0) as u8,
    )
}

/// Name-derived accent, exactly like the launcher's `accent()`.
fn accent(name: &str) -> (u8, u8, u8) {
    hsv_to_rgb((fnv1a64(name) % 360) as f64, 0.70, 0.86)
}

/// `#rgb` / `#rrggbb`, as the desktop colour picker writes it.
fn parse_hex(raw: &str) -> Option<(u8, u8, u8)> {
    let h = raw.trim().trim_start_matches('#');
    match h.len() {
        3 => {
            let v = |i: usize| {
                let s = format!("{}{}", &h[i..i + 1], &h[i..i + 1]);
                u8::from_str_radix(&s, 16).ok()
            };
            Some((v(0)?, v(1)?, v(2)?))
        }
        6 => {
            let d = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
            Some((d(0)?, d(2)?, d(4)?))
        }
        _ => None,
    }
}

fn in_rounded_rect(x: f64, y: f64, l: f64, t: f64, r: f64, b: f64, rad: f64) -> bool {
    if x < l || x > r || y < t || y > b {
        return false;
    }
    let cx = x.min(l + rad).max(r - rad);
    let cy = y.min(t + rad).max(b - rad);
    let (dx, dy) = (x - cx, y - cy);
    dx * dx + dy * dy <= rad * rad
}

/// Render the badge into a SIZE*SIZE RGBA buffer. 2x2 supersampled so the
/// rounded corners stay smooth when the engine downscales to 16/32 px.
fn render(name: &str, color: Option<&str>) -> Vec<u8> {
    let mut buf = vec![0u8; SIZE * SIZE * 4];
    let l = MARGIN * SIZE as f64;
    let t = MARGIN * SIZE as f64;
    let r = SIZE as f64 - l;
    let b = SIZE as f64 - t;
    let rad = RADIUS * SIZE as f64;
    let band_bottom = t + (b - t) * BAND;
    let (ar, ag, ab) = parse_hex(color.unwrap_or("")).unwrap_or_else(|| accent(name));
    for y in 0..SIZE {
        let row = y * SIZE * 4;
        for x in 0..SIZE {
            let mut cov = 0u32;
            let (mut cr, mut cg, mut cb) = (0u8, 0u8, 0u8);
            for (sy, sx) in [(0.25, 0.25), (0.25, 0.75), (0.75, 0.25), (0.75, 0.75)] {
                let (px, py) = (x as f64 + sx, y as f64 + sy);
                if !in_rounded_rect(px, py, l, t, r, b, rad) {
                    continue;
                }
                cov += 1;
                if py <= band_bottom {
                    (cr, cg, cb) = (ar, ag, ab);
                } else {
                    (cr, cg, cb) = (255, 255, 255);
                }
            }
            if cov == 0 {
                continue;
            }
            let i = row + x * 4;
            buf[i] = cr;
            buf[i + 1] = cg;
            buf[i + 2] = cb;
            buf[i + 3] = (cov * 255 / 4) as u8;
        }
    }
    buf
}

// ---- minimal PNG writer ------------------------------------------------

fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (n, t) in table.iter_mut().enumerate() {
        let mut c = n as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xedb88320 ^ (c >> 1) } else { c >> 1 };
        }
        *t = c;
    }
    let mut c = 0xffffffffu32;
    for &byte in data {
        c = table[((c ^ byte as u32) & 0xff) as usize] ^ (c >> 8);
    }
    c ^ 0xffffffff
}

fn chunk(typ: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut crc_in = Vec::with_capacity(4 + data.len());
    crc_in.extend_from_slice(typ);
    crc_in.extend_from_slice(data);
    let mut out = Vec::with_capacity(12 + data.len());
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(typ);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_in).to_be_bytes());
    out
}

fn write_png(path: &Path, buf: &[u8]) -> Result<()> {
    let mut raw = Vec::with_capacity(SIZE * (1 + SIZE * 4));
    for y in 0..SIZE {
        raw.push(0); // filter type: None
        raw.extend_from_slice(&buf[y * SIZE * 4..(y + 1) * SIZE * 4]);
    }
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(&raw).context("deflate icon")?;
    let idat = enc.finish().context("finish deflate")?;

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(SIZE as u32).to_be_bytes());
    ihdr.extend_from_slice(&(SIZE as u32).to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(6); // colour type RGBA
    ihdr.extend_from_slice(&[0, 0, 0]);

    let mut png = Vec::with_capacity(8 + ihdr.len() + 12 + idat.len() + 12);
    png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
    png.extend_from_slice(&chunk(b"IHDR", &ihdr));
    png.extend_from_slice(&chunk(b"IDAT", &idat));
    png.extend_from_slice(&chunk(b"IEND", &[]));
    fs::write(path, png).with_context(|| format!("write icon {path:?}"))
}

/// Compose the icon for `name` in `color` (None = derived from the name) and
/// return the PNG path, reusing the cached file when neither changed.
/// Cache key matches the launcher's, so desktop and SDK share the same file
/// when pointed at the same cache dir.
pub fn ensure_icon(cache_dir: &Path, name: &str, color: Option<&str>) -> Result<PathBuf> {
    let key = format!("{name}\u{1}{}", color.unwrap_or(""));
    let dir = cache_dir.join("profile-icons");
    fs::create_dir_all(&dir).ok();
    let out = dir.join(format!("{:016x}.png", fnv1a64(&key)));
    if out.exists() {
        return Ok(out);
    }
    let buf = render(name, color);
    write_png(&out, &buf)?;
    Ok(out)
}
