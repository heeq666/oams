#!/usr/bin/env python3
"""Build clean, project-ready SVG assets from 2026nicebad新logo.ai (PDF-compatible AI).

Source facts discovered:
  page 0: type specimen (A-Z a-z) + master 'nicebad' wordmark with construction grid
  page 1: nb monogram (x2 duplicates), two horizontal lockups, circular NICEBAD badge
  colours: CMYK 0/0/0/100 (hero) and a rich black CMYK 93/88/89/80 (small lockups)
           -> both normalised to brand ink #231F20 (print: C0 M0 Y0 K100)
"""
import fitz, json, os, math

SRC = "2026nicebad新logo.ai"
OUT = "out"
INK = "#231F20"          # brand ink = CMYK 0/0/0/100
WHITE = "#FFFFFF"

doc = fitz.open(SRC)
p0 = doc[0].get_drawings()
p1 = doc[1].get_drawings()

# ---------------------------------------------------------------- helpers
def fmt(v):
    s = f"{v:.2f}".rstrip("0").rstrip(".")
    return "0" if s in ("-0", "") else s

def cubic_pts(p0_, p1_, p2_, p3_, n=20):
    for i in range(n + 1):
        t = i / n; mt = 1 - t
        yield (mt**3*p0_.x + 3*mt*mt*t*p1_.x + 3*mt*t*t*p2_.x + t**3*p3_.x,
               mt**3*p0_.y + 3*mt*mt*t*p1_.y + 3*mt*t*t*p2_.y + t**3*p3_.y)

def item_points(it):
    if it[0] == "l": return [it[1], it[2]]
    if it[0] == "c": return [fitz.Point(x, y) for x, y in cubic_pts(*it[1:5])]
    if it[0] == "re": return [fitz.Point(it[1].x0, it[1].y0), fitz.Point(it[1].x1, it[1].y1)]
    if it[0] == "qu": q = it[1]; return [q.ul, q.ur, q.lr, q.ll]
    return []

def rule_rect(d):
    a, b = d["items"][0][1], d["items"][0][2]
    w = d.get("width") or 0
    if abs(a.x - b.x) < 1e-6:
        r = fitz.Rect(a.x - w/2, min(a.y, b.y) - w/2, a.x + w/2, max(a.y, b.y) + w/2)
    else:
        r = fitz.Rect(min(a.x, b.x) - w/2, a.y - w/2, max(a.x, b.x) + w/2, a.y + w/2)
    return {"items": [("re", r, 1)], "fill": d.get("color"), "rect": r}

def group(page_draws, ids):
    out = []
    for i in ids:
        d = page_draws[i]
        if d.get("color") and d.get("width") and d.get("fill") is None:
            d = rule_rect(d)
        out.append(d)
    return out

def bbox(draws):
    x0 = y0 = float("inf"); x1 = y1 = float("-inf")
    for d in draws:
        for it in d["items"]:
            for p in item_points(it):
                x0 = min(x0, p.x); x1 = max(x1, p.x); y0 = min(y0, p.y); y1 = max(y1, p.y)
    return x0, y0, x1, y1

def path_d(d, tx, ty, s=1.0):
    seg = []
    for it in d["items"]:
        k = it[0]
        if k == "l":
            a, b = it[1], it[2]
            seg.append(f"M{fmt(a.x*s+tx)} {fmt(a.y*s+ty)}L{fmt(b.x*s+tx)} {fmt(b.y*s+ty)}")
        elif k == "c":
            a, b, c, e = it[1:5]
            seg.append(f"M{fmt(a.x*s+tx)} {fmt(a.y*s+ty)}C{fmt(b.x*s+tx)} {fmt(b.y*s+ty)} "
                       f"{fmt(c.x*s+tx)} {fmt(c.y*s+ty)} {fmt(e.x*s+tx)} {fmt(e.y*s+ty)}")
        elif k == "re":
            r = it[1]
            seg.append(f"M{fmt(r.x0*s+tx)} {fmt(r.y0*s+ty)}L{fmt(r.x1*s+tx)} {fmt(r.y0*s+ty)}"
                       f"L{fmt(r.x1*s+tx)} {fmt(r.y1*s+ty)}L{fmt(r.x0*s+tx)} {fmt(r.y1*s+ty)}Z")
        elif k == "qu":
            q = it[1]
            pts = [q.ul, q.ur, q.lr, q.ll]
            seg.append("M" + "L".join(f"{fmt(p.x*s+tx)} {fmt(p.y*s+ty)}" for p in pts) + "Z")
    return "".join(seg)

def is_white(f):
    return f and min(f) > 0.98

def render(draws, ink=INK, white=WHITE, title="", label=None, pad=0.0):
    x0, y0, x1, y1 = bbox(draws)
    w = x1 - x0 + 2 * pad; h = y1 - y0 + 2 * pad
    paths_a, paths_b = [], []
    for d in draws:
        f = d.get("fill")
        col = white if is_white(f) else ink
        rule = 'evenodd' if d.get("even_odd") else 'nonzero'
        dd = path_d(d, -x0 + pad, -y0 + pad)
        (paths_a if is_white(f) else paths_b).append((dd, rule, col))
    def block(items, gid, fill):
        if not items: return ""
        body = "\n".join(f'    <path d="{dd}" fill-rule="{rule}"/>' for dd, rule, _ in items)
        return f'  <g id="{gid}" fill="{fill}">\n{body}\n  </g>\n'
    fill_main = ink if not paths_b else paths_b[0][2]
    svg = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {fmt(w)} {fmt(h)}" '
           f'width="{fmt(w)}" height="{fmt(h)}" role="img" aria-label="{label or title}">',
           f'  <title>{title}</title>']
    if paths_b:
        body = "\n".join(f'    <path d="{dd}" fill-rule="{rule}"/>' for dd, rule, _ in paths_b)
        svg.append(f'  <g id="ink" fill="{fill_main}">\n{body}\n  </g>')
    if paths_a:
        body = "\n".join(f'    <path d="{dd}" fill-rule="{rule}"/>' for dd, rule, _ in paths_a)
        svg.append(f'  <g id="knockout" fill="{white}">\n{body}\n  </g>')
    svg[-1] += "\n</svg>"
    return "\n".join(svg) + "\n"

def write(name, draws, ink=INK, white=WHITE, title="", label=None):
    path = os.path.join(OUT, name)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    open(path, "w").write(render(draws, ink, white, title, label))
    x0, y0, x1, y1 = bbox(draws)
    return {"file": name, "w": round(x1-x0, 2), "h": round(y1-y0, 2)}

# ---------------------------------------------------------------- groups
MARK  = group(p1, [2, 3])                          # nb monogram
WORD1 = group(p1, list(range(4, 12)))              # nicebad in flourish lockup
WORD2 = group(p1, list(range(14, 22)))             # nicebad in nb lockup
FLOURISH = group(p1, [13])                         # calligraphic alternate mark
RULE1, RULE2 = group(p1, [12]), group(p1, [22])
BADGE = group(p1, list(range(25, 35)))
WORD  = group(p0, list(range(194, 202)))           # master wordmark (specimen page)

# lockups are rebuilt from parts so spacing/kerning stays editable
def lockup(mark, rule, word, gap_mark=0.18, gap_word=0.14):
    """Compose [mark | rule | word] horizontally, vertically centred on the word's x-height."""
    mx0, my0, mx1, my1 = bbox(mark)
    wx0, wy0, wx1, wy1 = bbox(word)
    rx0, ry0, rx1, ry1 = bbox([rule])
    mw, mh = mx1-mx0, my1-my0
    ww, wh = wx1-wx0, wy1-wy0
    gapA = mh*gap_mark; gapB = wh*gap_word
    total = mw + gapA + (rx1-rx0) + gapB + ww
    H = max(mh, wh, ry1-ry0)
    # vertical centring: mark centred on word's cap-ish centre
    y_word = (H - wh)/2 + (mh - wh)/2 * 0.0
    return total, H

print(json.dumps({
    "mark": [round(v,2) for v in bbox(MARK)],
    "word_master": [round(v,2) for v in bbox(WORD)],
    "word_lock1": [round(v,2) for v in bbox(WORD1)],
    "word_lock2": [round(v,2) for v in bbox(WORD2)],
    "flourish": [round(v,2) for v in bbox(FLOURISH)],
    "badge": [round(v,2) for v in bbox(BADGE)],
}, indent=1))
