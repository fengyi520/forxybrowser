"""Per-profile window icon for SDK-launched browsers.

Mirrors src-tauri/src/profile_icon.rs in the launcher: the same cache key
(FNV-1a 64 of `{name}\x1f{color}`), the same geometry (white rounded badge
with a 30% accent band), so a profile looks the same whether it was started
from the desktop app, the HTTP API, or an SDK. Drawn with zero dependencies
(zlib + struct); the engine downscales to titlebar/taskbar size.
"""
from __future__ import annotations

import struct
import zlib
from pathlib import Path
from typing import Optional

SIZE = 512
MARGIN = 0.045
RADIUS = 0.115
BAND = 0.30  # fraction of the badge height covered by the accent band


def _fnv1a64(key: str) -> int:
    h = 1469598103934665603
    for b in key.encode("utf-8"):
        h ^= b
        h = (h * 1099511628211) & 0xFFFFFFFFFFFFFFFF
    return h


def _hsv_to_rgb(h: float, s: float, v: float) -> tuple[int, int, int]:
    c = v * s
    x = c * (1.0 - abs((h / 60.0) % 2.0 - 1.0))
    m = v - c
    if h < 60:
        r, g, b = c, x, 0.0
    elif h < 120:
        r, g, b = x, c, 0.0
    elif h < 180:
        r, g, b = 0.0, c, x
    elif h < 240:
        r, g, b = 0.0, x, c
    elif h < 300:
        r, g, b = x, 0.0, c
    else:
        r, g, b = c, 0.0, x
    return int((r + m) * 255.0), int((g + m) * 255.0), int((b + m) * 255.0)


def _accent(name: str) -> tuple[int, int, int]:
    """Name-derived accent, exactly like the launcher's `accent()`."""
    return _hsv_to_rgb(_fnv1a64(name) % 360, 0.70, 0.86)


def _parse_hex(raw: Optional[str]) -> Optional[tuple[int, int, int]]:
    """`#rgb` / `#rrggbb`, as the desktop colour picker writes it."""
    if not raw:
        return None
    h = raw.strip().lstrip("#")
    if len(h) == 3:
        try:
            return tuple(int(h[i] * 2, 16) for i in range(3))
        except ValueError:
            return None
    if len(h) == 6:
        try:
            return tuple(int(h[i : i + 2], 16) for i in (0, 2, 4))
        except ValueError:
            return None
    return None


def _in_rounded_rect(x: float, y: float, l: float, t: float, r: float, b: float, rad: float) -> bool:
    if x < l or x > r or y < t or y > b:
        return False
    cx = min(max(x, l + rad), r - rad)
    cy = min(max(y, t + rad), b - rad)
    dx, dy = x - cx, y - cy
    return dx * dx + dy * dy <= rad * rad


def _render_accent(name: str, color: Optional[str]) -> tuple[int, int, int]:
    parsed = _parse_hex(color)
    if parsed is not None:
        return parsed
    return _accent(name)


def _render(buf: bytearray, name: str, color: Optional[str]) -> None:
    """Fill `buf` (RGBA, SIZE*SIZE) with the badge. 2x2 supersampled so the
    rounded corners stay smooth when the engine downscales to 16/32 px."""
    l = MARGIN * SIZE
    t = MARGIN * SIZE
    r = SIZE - l
    b = SIZE - t
    rad = RADIUS * SIZE
    band_bottom = t + (b - t) * BAND
    accent = _render_accent(name, color)

    for y in range(SIZE):
        row = y * SIZE * 4
        for x in range(SIZE):
            cov, cr, cg, cb = 0, 0, 0, 0
            for sy, sx in ((0.25, 0.25), (0.25, 0.75), (0.75, 0.25), (0.75, 0.75)):
                px, py = x + sx, y + sy
                if not _in_rounded_rect(px, py, l, t, r, b, rad):
                    continue
                cov += 1
                if py <= band_bottom:
                    cr, cg, cb = accent
                else:
                    cr, cg, cb = 255, 255, 255
            if cov == 0:
                continue
            alpha = cov * 255 // 4
            # Straight-alpha RGBA over a transparent background.
            buf[row + x * 4] = cr
            buf[row + x * 4 + 1] = cg
            buf[row + x * 4 + 2] = cb
            buf[row + x * 4 + 3] = alpha


def _write_png(path: Path, buf: bytes, w: int, h: int) -> None:
    def chunk(typ: bytes, data: bytes) -> bytes:
        return (
            struct.pack(">I", len(data))
            + typ
            + data
            + struct.pack(">I", zlib.crc32(typ + data) & 0xFFFFFFFF)
        )

    stride = w * 4
    raw = bytearray()
    for y in range(h):
        raw.append(0)  # filter type: None
        raw += buf[y * stride : (y + 1) * stride]
    ihdr = struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)  # 8-bit RGBA
    png = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(bytes(raw), 9))
        + chunk(b"IEND", b"")
    )
    path.write_bytes(png)


def ensure_icon(cache_dir: Path, name: str, color: Optional[str] = None) -> Path:
    """Compose the icon for `name` in `color` (None = derived from the name)
    and return the PNG path, reusing the cached file when neither changed.
    Cache key matches the launcher's, so desktop and SDK share the same file
    when pointed at the same cache dir."""
    key = f"{name}\u0001{color or ''}"
    out = Path(cache_dir) / "profile-icons" / f"{_fnv1a64(key):016x}.png"
    if out.exists():
        return out
    out.parent.mkdir(parents=True, exist_ok=True)
    buf = bytearray(SIZE * SIZE * 4)
    _render(buf, name, color)
    _write_png(out, bytes(buf), SIZE, SIZE)
    return out
