"""Cover the AI watermark in the bottom-right corner by mirroring the clean
bottom-left corner (identical rounded-tile geometry, no glyph nearby)."""
from PIL import Image

SRC = r"E:\forxybrowser\build-assets\Remove_the_small_watermark_tex_2026-09-11T10-55-14.png"
DST = r"E:\forxybrowser\build-assets\forxybrowser-icon.png"

img = Image.open(SRC).convert("RGB")
w, h = img.size  # 1024x1024
P = 200  # patch size covers watermark (x>860, y>940) with margin
patch = img.crop((0, h - P, P, h)).transpose(Image.FLIP_LEFT_RIGHT)
img.paste(patch, (w - P, h - P))
img.save(DST)
print("saved", DST, img.size)
