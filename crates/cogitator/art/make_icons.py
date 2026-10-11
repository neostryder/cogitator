"""Builds the sized app icons in ui/icons from art/app-icon-master.png (an AI-generated image; see art/README.md).

Run from the crate folder: python art/make_icons.py
The 'any' icons get rounded corners with transparency; the maskable and Apple icons stay full-bleed so the platform can crop them.
"""
from PIL import Image, ImageDraw
import os

MASTER = os.path.join(os.path.dirname(__file__), 'app-icon-master.png')
OUT = os.path.join(os.path.dirname(__file__), '..', 'ui', 'icons')
os.makedirs(OUT, exist_ok=True)
master = Image.open(MASTER).convert('RGB')
side = min(master.size)
left, top = (master.width - side) // 2, (master.height - side) // 2
square = master.crop((left, top, left + side, top + side))


def sized(px):
    return square.resize((px, px), Image.LANCZOS)


def rounded(px, ratio=0.22):
    img = sized(px).convert('RGBA')
    mask = Image.new('L', (px * 4, px * 4), 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, px * 4 - 1, px * 4 - 1), radius=int(px * 4 * ratio), fill=255)
    img.putalpha(mask.resize((px, px), Image.LANCZOS))
    return img


rounded(192).save(os.path.join(OUT, 'icon-192.png'), optimize=True)
rounded(512).save(os.path.join(OUT, 'icon-512.png'), optimize=True)
sized(512).save(os.path.join(OUT, 'icon-maskable-512.png'), optimize=True)
sized(180).save(os.path.join(OUT, 'apple-touch-icon.png'), optimize=True)
# The page carries this one inline as a data URI: a phone fetches linked home-screen icons without the sign-in cookie.
sized(180).convert('RGB').save(os.path.join(OUT, 'apple-touch-icon.jpg'), quality=88, optimize=True)
rounded(256).save(os.path.join(OUT, 'app.ico'), sizes=[(16, 16), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
