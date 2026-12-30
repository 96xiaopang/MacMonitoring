# AppIcon master: a full-bleed square artwork → the macOS 1024 canvas
# (824 px tile, soft drop shadow, faint top rim light). Needs Pillow.
#   python3 scripts/icon/compose.py <art.png> <mask.png> assets/AppIcon.png [preview-dir]
#   (the preview dir, when given, gets the icon on light/dark at 512…32 px)
import os
import sys
from PIL import Image, ImageFilter, ImageChops

args = sys.argv[1:]
if len(args) < 3:
    sys.exit("usage: compose.py <art.png> <mask.png> <out.png> [preview-dir]")
src, mask_path, out = args[:3]
prev = args[3] if len(args) > 3 else None
if prev:
    os.makedirs(prev, exist_ok=True)
S, BODY, INSET = 1024, 824, 100

art = Image.open(src).convert("RGB").resize((BODY, BODY), Image.Resampling.LANCZOS)
mask = Image.open(mask_path).convert("L").resize((S, S), Image.Resampling.BOX)

body = art.convert("RGBA")
body.putalpha(mask.crop((INSET, INSET, INSET + BODY, INSET + BODY)))

# drop shadow: the blurred silhouette, shifted down, at ~22 %
sh = mask.filter(ImageFilter.GaussianBlur(12)).point(lambda v: int(v * 0.22))
shadow = Image.new("L", (S, S), 0)
shadow.paste(sh, (0, 12))
black = Image.new("RGBA", (S, S), (0, 0, 0, 255))
black.putalpha(shadow)
canvas = Image.alpha_composite(Image.new("RGBA", (S, S), (0, 0, 0, 0)), black)
canvas.alpha_composite(body, dest=(INSET, INSET))

# rim light along the top edge (2 px band fading out by mid-height)
rim = ImageChops.subtract(mask, mask.filter(ImageFilter.MinFilter(5)))
grad = Image.new("L", (S, S), 0)
grad.putdata([int(255 * max(0.0, 1 - (y - INSET) / (BODY * 0.5))) for y in range(S) for _ in range(S)])
rim = ImageChops.multiply(rim, grad).point(lambda v: int(v * 0.16))
white = Image.new("RGBA", (S, S), (255, 255, 255, 255))
white.putalpha(rim)
canvas = Image.alpha_composite(canvas, white)

canvas.save(out, optimize=True)
print("saved", out, os.path.getsize(out), "bytes")

# previews: as Finder would draw it at several sizes, on light and dark
for name, bg in (("light", (236, 236, 236)), ("dark", (27, 27, 29))) if prev else ():
    sizes = [512, 256, 128, 64, 32]
    sheet = Image.new("RGB", (sum(s + 24 for s in sizes), 512 + 24), bg)
    x = 24
    for s in sizes:
        ic = canvas.resize((s, s), Image.Resampling.LANCZOS)
        sheet.paste(ic, (x, 12), ic)
        x += s + 24
    sheet.save(f"{prev}/preview-{name}.png")
if prev:
    print("previews ->", prev)
