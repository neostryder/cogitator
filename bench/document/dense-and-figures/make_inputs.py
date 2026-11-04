"""Rebuild the inputs and expected text of the dense-and-figures suite.

Four typeset letter pages at 150 dpi, seeded so the files are the same on every run:
  1  a 36-row, 6-column parts table in small print (about 7 point)
  2  a 28-row, 9-column price grid in very small print (about 6 point) with narrow numeric cells
  3  a page of text with a bar chart: axis labels, tick labels, value labels, and a caption
  4  a page that is mostly figures: a line chart with a legend and a pie chart with labeled slices, each with a caption
It also writes figures/*.png (the chart crops) and rubric.json, the words a good description of each figure contains,
for check_descriptions.py.
Run: python make_inputs.py   (needs Pillow)
"""

import json
import pathlib
import random

from PIL import Image, ImageDraw, ImageFont

here = pathlib.Path(__file__).parent
(here / "inputs").mkdir(exist_ok=True)
(here / "expected").mkdir(exist_ok=True)
(here / "figures").mkdir(exist_ok=True)
W, H = 1275, 1650
FONTS = "C:/Windows/Fonts/"


def font(name, size):
    return ImageFont.truetype(FONTS + name, size)


def page():
    img = Image.new("L", (W, H), 255)
    return img, ImageDraw.Draw(img)


def text(d, xy, s, f, fill=0):
    d.text(xy, s, font=f, fill=fill)


def table(d, x, y, header, rows, widths, f, fb, row_h):
    """Draws a ruled table and returns the markdown-ish expected lines (cells joined by ' | ')."""
    total = sum(widths)
    d.rectangle([x, y, x + total, y + row_h * (len(rows) + 1)], outline=0, width=1)
    cx = x
    for h, w in zip(header, widths):
        text(d, (cx + 6, y + 4), h, fb)
        cx += w
    d.line([x, y + row_h, x + total, y + row_h], fill=0, width=2)
    for r, row in enumerate(rows):
        ry = y + row_h * (r + 1)
        if r:
            d.line([x, ry, x + total, ry], fill=170, width=1)
        cx = x
        for cell, w in zip(row, widths):
            text(d, (cx + 6, ry + 3), cell, f)
            cx += w
    cx = x
    for w in widths[:-1]:
        cx += w
        d.line([cx, y, cx, y + row_h * (len(rows) + 1)], fill=170, width=1)
    return [" | ".join(header)] + [" | ".join(r) for r in rows]


def parts_page(rng):
    img, d = page()
    f, fb, ft = font("arial.ttf", 15), font("arialbd.ttf", 15), font("arialbd.ttf", 30)
    text(d, (90, 80), "Appendix B: Spare parts register", ft)
    text(d, (90, 130), "Quantities are on hand at the main depot. Prices are in US dollars.", font("arial.ttf", 20))
    names = ["Gasket", "Bearing", "Sprocket", "Valve", "Spindle", "Coupling", "Bracket", "Seal"]
    units = ["each", "pair", "box", "kit"]
    notes = ["backorder", "stocked", "reorder", "special order", "stocked", "discontinued"]
    rows = []
    for i in range(36):
        rows.append([f"LT-{4100 + i * 7}", rng.choice(names), str(rng.randint(2, 480)), rng.choice(units), f"{rng.uniform(0.4, 380):.2f}", rng.choice(notes)])
    lines = table(d, 90, 200, ["Lot", "Part", "Qty", "Unit", "Price", "Notes"], rows, [150, 250, 120, 150, 170, 340], f, fb, 34)
    text(d, (W // 2 - 20, H - 90), "Page 7", font("arial.ttf", 22))
    return img, ["Appendix B: Spare parts register", "Quantities are on hand at the main depot. Prices are in US dollars."] + lines + ["Page 7"]


def grid_page(rng):
    img, d = page()
    f, fb, ft = font("arial.ttf", 13), font("arialbd.ttf", 13), font("arialbd.ttf", 28)
    text(d, (80, 70), "Table 12: Monthly rate card by region", ft)
    header = ["Region", "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug"]
    regions = ["North", "South", "East", "West", "Central", "Coastal", "Highland", "Delta"]
    rows = []
    for i in range(28):
        rows.append([f"{regions[i % 8]} {i // 8 + 1}"] + [f"{rng.uniform(10, 999):.1f}" for _ in range(8)])
    lines = table(d, 80, 140, header, rows, [160] + [128] * 8, f, fb, 30)
    text(d, (80, 140 + 30 * 29 + 20), "Rates are per thousand units and exclude tax.", font("arial.ttf", 18))
    text(d, (W // 2 - 20, H - 90), "Page 8", font("arial.ttf", 22))
    return img, ["Table 12: Monthly rate card by region"] + lines + ["Rates are per thousand units and exclude tax.", "Page 8"]


def bar_chart(w, h):
    img = Image.new("L", (w, h), 255)
    d = ImageDraw.Draw(img)
    f, fb = font("arial.ttf", 18), font("arialbd.ttf", 20)
    left, top, right, bottom = 110, 50, w - 40, h - 80
    d.line([left, top, left, bottom], fill=0, width=2)
    d.line([left, bottom, right, bottom], fill=0, width=2)
    data = [("Q1", 42), ("Q2", 58), ("Q3", 71), ("Q4", 64)]
    top_value = 80
    for t in range(0, top_value + 1, 20):
        y = bottom - (bottom - top) * t / top_value
        d.line([left - 6, y, left, y], fill=0, width=2)
        text(d, (left - 50, y - 10), str(t), f)
        if t:
            d.line([left, y, right, y], fill=210, width=1)
    bw = (right - left) / (len(data) * 2)
    for i, (name, v) in enumerate(data):
        x0 = left + bw * (2 * i + 0.5)
        y0 = bottom - (bottom - top) * v / top_value
        d.rectangle([x0, y0, x0 + bw, bottom], fill=90, outline=0)
        text(d, (x0 + bw / 2 - 12, y0 - 26), str(v), fb)
        text(d, (x0 + bw / 2 - 12, bottom + 8), name, f)
    text(d, (w // 2 - 70, h - 40), "Quarter of 2026", f)
    lab = Image.new("L", (260, 28), 255)
    text(ImageDraw.Draw(lab), (0, 0), "Sales (thousand gp)", f)
    img.paste(lab.rotate(90, expand=True), (6, h // 2 - 130))
    return img


def line_chart(w, h):
    img = Image.new("L", (w, h), 255)
    d = ImageDraw.Draw(img)
    f = font("arial.ttf", 17)
    left, top, right, bottom = 100, 40, w - 40, h - 130
    d.line([left, top, left, bottom], fill=0, width=2)
    d.line([left, bottom, right, bottom], fill=0, width=2)
    for t in range(0, 101, 25):
        y = bottom - (bottom - top) * t / 100
        d.line([left - 6, y, left, y], fill=0, width=2)
        text(d, (left - 44, y - 10), str(t), f)
        if t:
            d.line([left, y, right, y], fill=215, width=1)
    years = ["2022", "2023", "2024", "2025", "2026"]
    series = {"Guild": ([20, 35, 52, 61, 78], 0, None), "Rivals": ([30, 33, 31, 40, 38], 120, (6, 4))}
    for k, name in enumerate(years):
        x = left + (right - left) * k / 4
        d.line([x, bottom, x, bottom + 6], fill=0, width=2)
        text(d, (x - 20, bottom + 10), name, f)
    for name, (vals, shade, dash) in series.items():
        pts = [(left + (right - left) * k / 4, bottom - (bottom - top) * v / 100) for k, v in enumerate(vals)]
        d.line(pts, fill=shade, width=3)
        for x, y in pts:
            d.ellipse([x - 5, y - 5, x + 5, y + 5], fill=shade)
    d.rectangle([left + 20, bottom + 50, left + 330, bottom + 100], outline=0)
    d.line([left + 30, bottom + 65, left + 70, bottom + 65], fill=0, width=3)
    text(d, (left + 80, bottom + 55), "Guild members (hundreds)", f)
    d.line([left + 30, bottom + 88, left + 70, bottom + 88], fill=120, width=3)
    text(d, (left + 80, bottom + 77), "Rival guilds (hundreds)", f)
    return img


def pie_chart(w, h):
    img = Image.new("L", (w, h), 255)
    d = ImageDraw.Draw(img)
    f = font("arial.ttf", 18)
    box = [w // 2 - 150, 30, w // 2 + 150, 330]
    parts = [("Trade", 40, 60), ("Crafts", 25, 130), ("Farming", 20, 190), ("Other", 15, 235)]
    start = -90
    import math

    for name, pct, shade in parts:
        end = start + 360 * pct / 100
        d.pieslice(box, start, end, fill=shade, outline=255, width=2)
        mid = math.radians((start + end) / 2)
        cx, cy = w // 2 + 190 * math.cos(mid), 180 + 190 * math.sin(mid)
        label = f"{name} {pct}%"
        text(d, (cx - 40 if math.cos(mid) < 0 else cx - 10, cy - 10), label, f)
        start = end
    return img


def chart_page(rng):
    img, d = page()
    bar = bar_chart(900, 520)
    f, ft, fc = font("arial.ttf", 22), font("arialbd.ttf", 30), font("arial.ttf", 20)
    text(d, (90, 80), "3. Results for the year", ft)
    para = ["Sales grew in every quarter but the last. The peak came in the third quarter,", "when new guild charters opened in the eastern towns."]
    for i, line in enumerate(para):
        text(d, (90, 140 + 34 * i), line, f)
    img.paste(bar, (180, 260))
    caption = "Figure 1: Quarterly sales in thousands of gold pieces."
    text(d, (180, 800), caption, fc)
    after = ["The fourth quarter fell back as winter closed the mountain roads."]
    text(d, (90, 880), after[0], f)
    text(d, (W // 2 - 20, H - 90), "Page 9", font("arial.ttf", 22))
    bar.save(here / "figures" / "bar-chart.png")
    expected = ["3. Results for the year"] + para + ["Sales (thousand gp)", "80", "60", "40", "20", "0", "42", "58", "71", "64", "Q1 Q2 Q3 Q4", "Quarter of 2026", caption] + after + ["Page 9"]
    return img, expected


def figures_page(rng):
    img, d = page()
    line, pie = line_chart(1000, 560), pie_chart(700, 380)
    ft, fc = font("arialbd.ttf", 30), font("arial.ttf", 20)
    text(d, (90, 70), "4. Membership and trade", ft)
    img.paste(line, (140, 150))
    c1 = "Figure 2: Guild and rival membership, 2022 to 2026."
    text(d, (140, 725), c1, fc)
    img.paste(pie, (280, 820))
    c2 = "Figure 3: Share of guild income by trade."
    text(d, (280, 1215), c2, fc)
    text(d, (W // 2 - 20, H - 90), "Page 10", font("arial.ttf", 22))
    line.save(here / "figures" / "line-chart.png")
    pie.save(here / "figures" / "pie-chart.png")
    expected = ["4. Membership and trade", "100", "75", "50", "25", "0", "2022 2023 2024 2025 2026", "Guild members (hundreds)", "Rival guilds (hundreds)", c1, "Trade 40%", "Crafts 25%", "Farming 20%", "Other 15%", c2, "Page 10"]
    return img, expected


rubric = {
    "bar-chart.png": {"context": "Figure 1: Quarterly sales in thousands of gold pieces.", "any_of": [["bar"], ["quarter", "q1"], ["sales"], ["71", "third", "q3", "peak"]]},
    "line-chart.png": {"context": "Figure 2: Guild and rival membership, 2022 to 2026.", "any_of": [["line"], ["guild"], ["rival"], ["2026", "2022", "2025"]]},
    "pie-chart.png": {"context": "Figure 3: Share of guild income by trade.", "any_of": [["pie", "slice", "share", "proportion"], ["trade"], ["craft"], ["40"]]},
}

rng = random.Random(4100)
for n, make in enumerate((parts_page, grid_page, chart_page, figures_page), 1):
    img, lines = make(rng)
    img.save(here / "inputs" / f"page_{n}.png")
    (here / "expected" / f"page_{n}.txt").write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
(here / "rubric.json").write_text(json.dumps(rubric, indent=2) + "\n", encoding="utf-8", newline="\n")
