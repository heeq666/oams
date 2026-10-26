#!/usr/bin/env python3
"""Extract clean, project-ready SVGs from the Illustrator file (PDF-compatible)."""
import fitz, json, os, sys, math

SRC = "2026nicebad新logo.ai"
OUT = "svg"
doc = fitz.open(SRC)

INK = "#231916"      # warm black used for the hero mark + master wordmark
PURE = "#000000"

def fmt(v):
    s = f"{v:.3f}".rstrip("0").rstrip(".")
    return s if s not in ("-0", "") else "0"

def cubic_extent(p0, p1, p2, p3, n=24):
    xs, ys = [], []
    for i in range(n + 1):
        t = i / n; mt = 1 - t
        x = mt**3*p0.x + 3*mt*mt*t*p1.x + 3*mt*t*t*p2.x + t**3*p3.x
        y = mt**3*p0.y + 3*mt*mt*t*p1.y + 3*mt*t*t*p2.y + t**3*p3.y
        xs.append(x); ys.append(y)
    return min(xs), min(ys), max(xs), max(ys)

def path_data(d, sx=1.0, sy=1.0, dx=0.0, dy=0.0):
    """Build an SVG path 'd' from a PyMuPDF drawing, translated/scaled."""
    def X(p): return fmt(p.x * sx + dx)
    def Y(p): return fmt(p.y * sy + dy)
    out = []
    for it in d["items"]:
        kind = it[0]
        if kind == "l":
            _, a, b = it
            out.append(f"M{X(a)} {Y(a)}L{X(b)} {Y(b)}")
        elif kind == "c":
            _, a, b, c, e = it
            out.append(f"M{X(a)} {Y(a)}C{X(b)} {Y(b)} {X(c)} {Y(c)} {X(e)} {Y(e)}")
        elif kind == "re":
            _, r, orient = it
            x0, y0, x1, y1 = r.x0*sx+dx, r.y0*sy+dy, r.x1*sx+dx, r.y1*sy+dy
            out.append(f"M{fmt(x0)} {fmt(y0)}L{fmt(x1)} {fmt(y0)}L{fmt(x1)} {fmt(y1)}L{fmt(x0)} {fmt(y1)}Z")
        elif kind == "qu":
            _, q = it
            out.append(f"M{X(q.ul)} {Y(q.ul)}L{X(q.ur)} {Y(q.ur)}L{X(q.lr)} {Y(q.lr)}L{X(q.ll)} {Y(q.ll)}Z")
    return "".join(out)

def bbox_of(drawings):
    x0 = y0 = float("inf"); x1 = y1 = float("-inf")
    for d in drawings:
        for it in d["items"]:
            kind = it[0]
            pts = []
            if kind == "l": pts = [it[1], it[2]]
            elif kind == "c":
                e = cubic_extent(*it[1:5]); pts = [fitz.Point(e[0], e[1]), fitz.Point(e[2], e[3])]
            elif kind == "re":
                r = it[1]; pts = [fitz.Point(r.x0, r.y0), fitz.Point(r.x1, r.y1)]
            elif kind == "qu":
                q = it[1]; pts = [q.ul, q.ur, q.lr, q.ll]
            for p in pts:
                x0 = min(x0, p.x); x1 = max(x1, p.x); y0 = min(y0, p.y); y1 = max(y1, p.y)
        w = d.get("width") or 0
        if d.get("color") and w:
            x0 -= w/2; y0 -= w/2; x1 += w/2; y1 += w/2
    return x0, y0, x1, y1

def rule_rect(d):
    """Convert a stroked line (the divider rule) into a filled rect drawing."""
    it = d["items"][0]
    a, b = it[1], it[2]
    w = d.get("width") or 0
    if abs(a.x - b.x) < 1e-6:   # vertical
        r = fitz.Rect(a.x - w/2, min(a.y, b.y) - w/2, a.x + w/2, max(a.y, b.y) + w/2)
    else:
        r = fitz.Rect(min(a.x, b.x) - w/2, a.y - w/2, max(a.x, b.x) + w/2, a.y + w/2)
    return {"items": [("re", r, 1)], "fill": d["color"], "rect": r}

def collect(page_no, ids, extra=None):
    page = doc[page_no]
    dr = page.get_drawings()
    out = []
    for i in ids:
        d = dr[i]
        if d.get("color") and d.get("width") and d.get("fill") is None:
            d = rule_rect(d)
        out.append(d)
    if extra:
        out.extend(extra)
    return out

def build_svg(drawings, fill="#231916", fill_rule="nonzero", groups=None, title="", label=""):
    x0, y0, x1, y1 = bbox_of(drawings)
    pad = 0.0
    w = x1 - x0 + 2*pad; h = y1 - y0 + 2*pad
    body = []
    for d in drawings:
        dd = path_data(d, 1, 1, -x0 + pad, -y0 + pad)
        body.append(f'<path d="{dd}" fill="{fill}" fill-rule="{fill_rule}"/>')
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {fmt(w)} {fmt(h)}" '
            f'width="{fmt(w)}" height="{fmt(h)}" role="img" aria-label="{label or title}">\n'
            f'<title>{title}</title>\n' + "\n".join(body) + "\n</svg>\n")

os.makedirs(OUT, exist_ok=True)
p1 = doc[1].get_drawings(); p0 = doc[0].get_drawings()

MARK = collect(1, [2, 3])                     # nb monogram
LOCK = collect(1, [24, 23, 22] + list(range(14, 22)))  # nb | nicebad
ALT  = collect(1, [13, 12] + list(range(4, 12)))       # flourish | nicebad
BADGE_A = collect(1, list(range(25, 27)) )    # black base + white circle
BADGE = collect(1, list(range(25, 35)))
WORD  = collect(0, list(range(194, 202)))     # master wordmark from specimen page

# fill rules of the badge need per-path even-odd handling
def build_paths(drawings, mapfill):
    x0, y0, x1, y1 = bbox_of(drawings)
    out = []
    for d in drawings:
        dd = path_data(d, 1, 1, -x0 + pad0, -y0 + pad0)
    return

print("mark bbox", [round(v,2) for v in bbox_of(MARK)])
print("lock bbox", [round(v,2) for v in bbox_of(LOCK)])
print("alt  bbox", [round(v,2) for v in bbox_of(ALT)])
print("badge bbox", [round(v,2) for v in bbox_of(BADGE)])
print("word bbox", [round(v,2) for v in bbox_of(WORD)])
