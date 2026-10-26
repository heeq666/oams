#!/usr/bin/env python3
"""Rasterise every generated SVG (for preview + visual QA)."""
import fitz, os, sys, glob, math

OUT = "out"
PREV = os.path.join(OUT, "_preview")
os.makedirs(PREV, exist_ok=True)

files = sorted(f for f in glob.glob(os.path.join(OUT, "**", "*.svg"), recursive=True) if "sprite" not in f)
cells = []
for f in files:
    d = fitz.open(f)
    pg = d[0]
    r = pg.rect
    dpi = 200
    pix = pg.get_pixmap(dpi=dpi)
    name = os.path.relpath(f, OUT).replace("/", "__").replace(".svg", ".png")
    path = os.path.join(PREV, name)
    pix.save(path)
    cells.append((os.path.relpath(f, OUT), path, pix.width, pix.height, r.width, r.height))

print("rendered", len(cells))
for c in cells:
    print(f"  {c[0]:55s} {c[4]:7.1f}x{c[5]:6.1f}pt -> {c[2]}x{c[3]}px")

# contact sheet
cols = 3
thumb_w = 620
pad = 26
rows = math.ceil(len(cells) / cols)
heights = []
for i in range(rows):
    h = 0
    for j in range(cols):
        k = i*cols + j
        if k < len(cells):
            w, hh = cells[k][2], cells[k][3]
            h = max(h, thumb_w * hh / w)
    heights.append(h)
W = cols * thumb_w + pad * (cols + 1)
H = sum(heights) + pad * (rows + 1) + 0
sheet = fitz.open(); page = sheet.new_page(width=W, height=H)
page.draw_rect(page.rect, color=None, fill=(0.93, 0.93, 0.93))
y = pad
for i in range(rows):
    x = pad
    for j in range(cols):
        k = i*cols + j
        if k >= len(cells): break
        label, path, pw, ph, wpt, hpt = cells[k]
        th = heights[i]
        tw = th * pw / ph
        pg2 = sheet.new_page(width=tw, height=th)
        pg2.draw_rect(pg2.rect, color=None, fill=(1, 1, 1))
        pg2.insert_image(pg2.rect, filename=path)
        pix = pg2.get_pixmap(dpi=100)
        # draw onto sheet via pixmap? use show
        page.insert_image(fitz.Rect(x, y, x + tw, y + th), filename=path)
        page.insert_text(fitz.Point(x + 4, y + 12), label, fontsize=9, color=(0.2, 0.2, 0.2))
        x += thumb_w + pad
    y += heights[i] + pad
sheet.delete_page(0)
print("pages", sheet.page_count)
# merge pages into one png
pix = sheet[0].get_pixmap(dpi=110)
pix.save(os.path.join(PREV, "_sheet.png"))
print("sheet", pix.width, pix.height)
