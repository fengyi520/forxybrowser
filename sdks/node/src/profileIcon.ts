// Per-profile window icon for SDK-launched browsers.
//
// Mirrors src-tauri/src/profile_icon.rs in the launcher: same cache key
// (FNV-1a 64 of `{name}\x1f{color}`), same geometry (white rounded badge with
// a 30% accent band), so a profile looks the same whether it was started from
// the desktop app, the HTTP API, or an SDK. Drawn with zero dependencies
// (node:zlib + a hand-rolled CRC32); the engine downscales to titlebar size.
import { deflateSync } from "node:zlib";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const SIZE = 512;
const MARGIN = 0.045;
const RADIUS = 0.115;
const BAND = 0.30; // fraction of the badge height covered by the accent band

/** FNV-1a 64-bit hash — identical to the launcher's rust fnv1a64. */
export function fnv1a64(key: string): bigint {
  let h = 1469598103934665603n;
  const bytes = Buffer.from(key, "utf8");
  for (const b of bytes) {
    h ^= BigInt(b);
    h = BigInt.asUintN(64, h * 1099511628211n);
  }
  return h;
}

function hsvToRgb(h: number, s: number, v: number): [number, number, number] {
  const c = v * s;
  const x = c * (1 - Math.abs(((h / 60) % 2) - 1));
  const m = v - c;
  let r = 0, g = 0, b = 0;
  if (h < 60)      { r = c; g = x; }
  else if (h < 120) { r = x; g = c; }
  else if (h < 180) { g = c; b = x; }
  else if (h < 240) { g = x; b = c; }
  else if (h < 300) { r = x; b = c; }
  else               { r = c; b = x; }
  return [Math.round((r + m) * 255), Math.round((g + m) * 255), Math.round((b + m) * 255)];
}

/** Name-derived accent, exactly like the launcher's `accent()`. */
function accent(name: string): [number, number, number] {
  return hsvToRgb(Number(fnv1a64(name) % 360n), 0.7, 0.86);
}

/** `#rgb` / `#rrggbb`, as the desktop colour picker writes it. */
function parseHex(raw: string | undefined | null): [number, number, number] | null {
  if (!raw) return null;
  const h = raw.trim().replace(/^#/, "");
  if (h.length === 3) {
    const v = (i: number) => parseInt(h[i] + h[i], 16);
    return [v(0), v(1), v(2)];
  }
  if (h.length === 6) {
    const v = (i: number) => parseInt(h.slice(i, i + 2), 16);
    return [v(0), v(2), v(4)];
  }
  return null;
}

function inRoundedRect(x: number, y: number, l: number, t: number, r: number, b: number, rad: number): boolean {
  if (x < l || x > r || y < t || y > b) return false;
  const cx = Math.min(Math.max(x, l + rad), r - rad);
  const cy = Math.min(Math.max(y, t + rad), b - rad);
  const dx = x - cx, dy = y - cy;
  return dx * dx + dy * dy <= rad * rad;
}

export function renderIcon(name: string, color: string | undefined | null): Uint8Array {
  const buf = new Uint8Array(SIZE * SIZE * 4);
  const l = MARGIN * SIZE, t = MARGIN * SIZE;
  const r = SIZE - l, b = SIZE - t;
  const rad = RADIUS * SIZE;
  const bandBottom = t + (b - t) * BAND;
  const parsed = parseHex(color);
  const [ar, ag, ab] = parsed ?? accent(name);
  const samples = [[0.25, 0.25], [0.25, 0.75], [0.75, 0.25], [0.75, 0.75]];
  for (let y = 0; y < SIZE; y++) {
    const row = y * SIZE * 4;
    for (let x = 0; x < SIZE; x++) {
      let cov = 0, cr = 0, cg = 0, cb = 0;
      for (const [sy, sx] of samples) {
        const px = x + sx, py = y + sy;
        if (!inRoundedRect(px, py, l, t, r, b, rad)) continue;
        cov++;
        if (py <= bandBottom) { cr = ar; cg = ag; cb = ab; }
        else { cr = 255; cg = 255; cb = 255; }
      }
      if (cov === 0) continue;
      const alpha = (cov * 255) / 4 | 0;
      const i = row + x * 4;
      buf[i] = cr; buf[i + 1] = cg; buf[i + 2] = cb; buf[i + 3] = alpha;
    }
  }
  return buf;
}

// ---- minimal PNG writer ------------------------------------------------

let crcTable: Uint32Array | null = null;
function crc32(buf: Uint8Array): number {
  if (!crcTable) {
    crcTable = new Uint32Array(256);
    for (let n = 0; n < 256; n++) {
      let c = n;
      for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
      crcTable[n] = c >>> 0;
    }
  }
  let c = 0xffffffff;
  for (const byte of buf) c = crcTable[(c ^ byte) & 0xff]! ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

function pngChunk(type: string, data: Uint8Array): Buffer {
  const typeBuf = Buffer.from(type, "ascii");
  const out = Buffer.alloc(12 + data.length);
  out.writeUInt32BE(data.length, 0);
  out.set(typeBuf, 4);
  out.set(data, 8);
  out.writeUInt32BE(crc32(Buffer.concat([typeBuf, data])), 8 + data.length);
  return out;
}

export function encodePng(buf: Uint8Array, w: number, h: number): Buffer {
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0);
  ihdr.writeUInt32BE(h, 4);
  ihdr[8] = 8;  // bit depth
  ihdr[9] = 6;  // colour type RGBA
  // filter bytes: one 0 per scanline
  const raw = Buffer.alloc(h * (1 + w * 4));
  for (let y = 0; y < h; y++) {
    const dst = y * (1 + w * 4) + 1;
    raw.set(buf.subarray(y * w * 4, (y + 1) * w * 4), dst);
  }
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    pngChunk("IHDR", ihdr),
    pngChunk("IDAT", deflateSync(raw, { level: 9 })),
    pngChunk("IEND", Buffer.alloc(0)),
  ]);
}

/** Compose the icon for `name` in `color` (None = derived from the name) and
 *  return the PNG path, reusing the cached file when neither changed.
 *  Cache key matches the launcher's, so desktop and SDK share the same file
 *  when pointed at the same cache dir. */
export function ensureIcon(cacheDir: string, name: string, color?: string | null): string {
  const key = `${name}\u0001${color ?? ""}`;
  const dir = join(cacheDir, "profile-icons");
  const out = join(dir, `${fnv1a64(key).toString(16).padStart(16, "0")}.png`);
  if (existsSync(out)) return out;
  mkdirSync(dir, { recursive: true });
  writeFileSync(out, encodePng(renderIcon(name, color), SIZE, SIZE));
  return out;
}
