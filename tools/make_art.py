"""Render n4air's launcher banner (320x180) and icon (192x192) into n4air/res/drawable."""
import sys
from PIL import Image, ImageDraw, ImageFont
font = sys.argv[1] if len(sys.argv) > 1 else "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf"
out = sys.argv[2] if len(sys.argv) > 2 else "n4air/res/drawable"

def bg(w, h):
    im = Image.new("RGB", (w, h))
    px = im.load()
    for y in range(h):
        for x in range(w):
            t = (x / w + y / h) / 2
            px[x, y] = (int(28 + 60 * t), int(18 + 20 * t), int(60 + 120 * t))
    return im

def screen(d, cx, cy, s, col=(255, 255, 255)):
    w, h = 1.6 * s, 1.0 * s
    d.rounded_rectangle([cx - w / 2, cy - h / 2, cx + w / 2, cy + h / 2 - s * 0.15], radius=s * 0.12, outline=col, width=max(2, int(s * 0.1)))
    d.polygon([(cx, cy + h * 0.12), (cx - s * 0.38, cy + h / 2 + s * 0.12), (cx + s * 0.38, cy + h / 2 + s * 0.12)], fill=col)

b = bg(320, 180); d = ImageDraw.Draw(b)
screen(d, 78, 86, 62)
d.text((140, 90), "n4air", font=ImageFont.truetype(font, 54), fill="white", anchor="lm")
b.save(f"{out}/banner.png")
i = bg(192, 192); d = ImageDraw.Draw(i)
screen(d, 96, 92, 84)
i.save(f"{out}/icon.png")
