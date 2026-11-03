"""Rebuild the inputs of the scanned-pages suite from the clean pages of table-pages.

Each page gets a different, seeded kind of damage, so the files are the same on every run:
page 1 is a light flatbed scan, page 2 a heavy photocopy, page 3 a phone photo under uneven light.
Run: python make_inputs.py   (needs Pillow and numpy)
"""

import io
import pathlib

import numpy as np
from PIL import Image, ImageFilter

here = pathlib.Path(__file__).parent
clean = here.parent / "table-pages" / "inputs"
out = here / "inputs"
out.mkdir(exist_ok=True)


def jpeg(img, quality):
    buf = io.BytesIO()
    img.save(buf, "JPEG", quality=quality)
    return Image.open(buf).convert("L")


def noise(img, rng, sigma):
    a = np.asarray(img, dtype=np.float32) + rng.normal(0, sigma, (img.height, img.width))
    return Image.fromarray(np.clip(a, 0, 255).astype(np.uint8))


def contrast(img, low, high):
    a = np.asarray(img, dtype=np.float32) / 255
    return Image.fromarray((np.clip(low + a * (high - low), 0, 1) * 255).astype(np.uint8))


def light(img, rng):
    img = img.rotate(0.8, resample=Image.BICUBIC, expand=True, fillcolor=255)
    return jpeg(noise(img, rng, 4), 70)


def heavy(img, rng):
    img = img.rotate(-1.6, resample=Image.BICUBIC, expand=True, fillcolor=255)
    img = img.filter(ImageFilter.GaussianBlur(1.1))
    img = contrast(noise(img, rng, 14), 0.22, 0.86)
    a = np.asarray(img).copy()
    for _ in range(900):  # speckle
        y, x = rng.integers(0, a.shape[0]), rng.integers(0, a.shape[1])
        a[y : y + 2, x : x + 2] = rng.choice([30, 235])
    return jpeg(Image.fromarray(a), 45)


def photo(img, rng):
    img = img.rotate(2.4, resample=Image.BICUBIC, expand=True, fillcolor=255)
    w, h = img.size
    a = np.asarray(img, dtype=np.float32)
    gx = np.linspace(0.62, 1.0, w)[None, :]  # one side of the page sits in shadow
    gy = np.linspace(0.85, 1.0, h)[:, None]
    img = Image.fromarray(np.clip(a * gx * gy, 0, 255).astype(np.uint8))
    img = img.resize((int(w * 0.62), int(h * 0.62)), Image.BILINEAR).filter(ImageFilter.GaussianBlur(0.8))
    return jpeg(noise(img, rng, 7), 55)


for n, fn in ((1, light), (2, heavy), (3, photo)):
    rng = np.random.default_rng(1000 + n)
    src = Image.open(clean / f"page_{n}.png").convert("L")
    fn(src, rng).save(out / f"page_{n}.jpg", quality=85)
