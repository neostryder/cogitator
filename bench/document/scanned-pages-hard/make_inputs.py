"""Rebuild the inputs of the scanned-pages-hard suite from the clean pages of table-pages.

Six seeded, much harsher kinds of damage than scanned-pages, spread over the three clean pages, so the
files are the same on every run:
  1  phone photo at a steep angle (keystone), one side in deep shadow, low resolution
  2  severe skew (6.5 degrees), washed out, heavy noise
  3  fold crease through the table plus a glare patch
  4  tiny low-resolution capture with motion blur
  5  photo on a dark desk: borders, perspective, vignette, noise
  6  heavy photocopy with bleed-through of the back side and gray scan-edge bands
Run: python make_inputs.py   (needs Pillow and numpy)
"""

import io
import pathlib
import shutil

import numpy as np
from PIL import Image, ImageFilter

here = pathlib.Path(__file__).parent
clean = here.parent / "table-pages"
out = here / "inputs"
exp = here / "expected"
out.mkdir(exist_ok=True)
exp.mkdir(exist_ok=True)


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


def perspective(img, corners, size, fill=255):
    """Map the image's four corners onto `corners` (x, y pairs: tl, tr, br, bl) in a canvas of `size`."""
    w, h = img.size
    src = [(0, 0), (w, 0), (w, h), (0, h)]
    rows, rhs = [], []
    for (x, y), (u, v) in zip(corners, src):  # solve for the inverse map: output (x, y) -> source (u, v)
        rows.append([x, y, 1, 0, 0, 0, -u * x, -u * y])
        rows.append([0, 0, 0, x, y, 1, -v * x, -v * y])
        rhs += [u, v]
    coeffs = np.linalg.solve(np.array(rows, dtype=np.float64), np.array(rhs, dtype=np.float64))
    return img.transform(size, Image.PERSPECTIVE, tuple(coeffs), Image.BICUBIC, fillcolor=fill)


def steep_photo(img, rng):
    w, h = img.size
    img = perspective(img, [(70, 40), (w - 20, 0), (w - 160, h + 10), (10, h - 70)], (w, h + 20), fill=235)
    a = np.asarray(img, dtype=np.float32)
    gx = np.linspace(0.35, 1.0, a.shape[1])[None, :]
    img = Image.fromarray(np.clip(a * gx, 0, 255).astype(np.uint8))
    img = img.resize((int(img.width * 0.5), int(img.height * 0.5)), Image.BILINEAR).filter(ImageFilter.GaussianBlur(0.9))
    return jpeg(noise(img, rng, 9), 45)


def washed_skew(img, rng):
    img = img.rotate(6.5, resample=Image.BICUBIC, expand=True, fillcolor=250)
    img = img.filter(ImageFilter.GaussianBlur(1.0))
    return jpeg(contrast(noise(img, rng, 22), 0.38, 0.80), 40)


def crease_glare(img, rng):
    a = np.asarray(img, dtype=np.float32).copy()
    h, w = a.shape
    cy = int(h * 0.46)
    for dy in range(-14, 15):  # horizontal fold: a dark line with a light band beside it
        a[cy + dy] *= 0.55 + 0.45 * (abs(dy) / 14)
    a[cy + 15 : cy + 40] = np.minimum(a[cy + 15 : cy + 40] + 55, 255)
    yy, xx = np.mgrid[0:h, 0:w]
    glare = np.exp(-(((xx - w * 0.72) / (w * 0.14)) ** 2 + ((yy - h * 0.25) / (h * 0.09)) ** 2))
    a = a + glare * 190
    img = Image.fromarray(np.clip(a, 0, 255).astype(np.uint8)).rotate(-1.2, resample=Image.BICUBIC, expand=True, fillcolor=255)
    return jpeg(noise(img, rng, 6), 55)


def tiny_blur(img, rng):
    w, h = img.size
    img = img.resize((int(w * 0.5), int(h * 0.5)), Image.BILINEAR)
    a = np.asarray(img, dtype=np.float32)
    k = 5  # horizontal motion blur
    blurred = sum(np.roll(a, s, axis=1) for s in range(-(k // 2), k // 2 + 1)) / k
    return jpeg(noise(Image.fromarray(blurred.astype(np.uint8)), rng, 5), 40)


def desk_photo(img, rng):
    w, h = img.size
    cw, ch = int(w * 1.25), int(h * 1.18)
    page = perspective(img, [(150, 120), (cw - 90, 60), (cw - 140, ch - 40), (90, ch - 110)], (cw, ch), fill=48)
    a = np.asarray(page, dtype=np.float32)
    yy, xx = np.mgrid[0:ch, 0:cw]
    vignette = 1 - 0.55 * (((xx - cw / 2) / (cw / 2)) ** 2 + ((yy - ch / 2) / (ch / 2)) ** 2) / 2
    page = Image.fromarray(np.clip(a * vignette, 0, 255).astype(np.uint8))
    page = page.resize((int(cw * 0.55), int(ch * 0.55)), Image.BILINEAR).filter(ImageFilter.GaussianBlur(0.7))
    return jpeg(noise(page, rng, 8), 50)


def bleed_copy(img, rng):
    front = np.asarray(img, dtype=np.float32)
    back = np.asarray(img.transpose(Image.FLIP_LEFT_RIGHT).rotate(0.7, resample=Image.BICUBIC, fillcolor=255), dtype=np.float32)
    a = np.minimum(front, 255 - (255 - back) * 0.32)  # the back side shows through faintly
    a[:, :60] = np.minimum(a[:, :60], 110)  # gray scan-edge bands
    a[:, -45:] = np.minimum(a[:, -45:], 140)
    img = Image.fromarray(np.clip(a, 0, 255).astype(np.uint8)).filter(ImageFilter.GaussianBlur(0.9))
    img = contrast(noise(img, rng, 16), 0.18, 0.84)
    return jpeg(img, 42)


JOBS = ((1, 1, steep_photo), (2, 2, washed_skew), (3, 3, crease_glare), (4, 1, tiny_blur), (5, 2, desk_photo), (6, 3, bleed_copy))

for n, page, fn in JOBS:
    rng = np.random.default_rng(2000 + n)
    src = Image.open(clean / "inputs" / f"page_{page}.png").convert("L")
    fn(src, rng).save(out / f"page_{n}.jpg", quality=85)
    shutil.copyfile(clean / "expected" / f"page_{page}.txt", exp / f"page_{n}.txt")
