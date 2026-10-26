#!/usr/bin/env python3
"""make_assets.py — turn 2026nicebad新logo.ai into a clean, project-ready logo package."""
import fitz, json, os, shutil

SRC = os.path.join(os.path.dirname(os.path.abspath(__file__)),
                    "..", "assets", "brand", "nicebad-2026", "_source", "2026nicebad新logo.ai")
OUT = "out"
INK = "#231F20"
BLACK = "#000000"
WHITE = "#FFFFFF"

doc = fitz.open(SRC)
P = [doc[0].get_drawings(), doc[1].get_drawings()]

def fmt(v):
    s = f"{v:.2f}".rstrip("0").rstrip(".")
    return "0" if s in ("-0", "") else s

def cubic_pts(a, b, c, d, n=20):
    for i in range(n + 1):
        t = i / n; m = 1 - t
        yield (m**3*a.x + 3*m*m*t*b.x + 3*m*t*t*c.x + t**3*d.x,
               m**3*a.y + 3*m*m*t*b.y + 3*m*t*t*c.y + t**3*d.y)

def item_points(it):
    if it[0] == "l": return [it[1], it[2]]
    if it[0] == "c": return [fitz.Point(x, y) for x, y in cubic_pts(*it[1:5])]
    if it[0] == "re": return [fitz.Point(it[1].x0, it[1].y0), fitz.Point(it[1].x1, it[1].y1)]
    if it[0] == "qu":
        q = it[1]; return [q.ul, q.ur, q.lr, q.ll]
    return []

def rule_rect(d):
    a, b = d["items"][0][1], d["items"][0][2]
    w = d.get("width") or 0
    if abs(a.x - b.x) < 1e-6:
        r = fitz.Rect(a.x-w/2, min(a.y, b.y)-w/2, a.x+w/2, max(a.y, b.y)+w/2)
    else:
        r = fitz.Rect(min(a.x, b.x)-w/2, a.y-w/2, max(a.x, b.x)+w/2, a.y+w/2)
    return {"items": [("re", r, 1)], "fill": d.get("color"), "rect": r}

def group(page, ids):
    out = []
    for i in ids:
        d = P[page][i]
        if d.get("color") and d.get("width") and (d.get("fill") is None or
           (d["rect"].width < 1 or d["rect"].height < 1)):
            d = rule_rect(d)
        out.append(d)
    return out

def bbox(draws):
    x0 = y0 = float("inf"); x1 = y1 = float("-inf")
    for d in draws:
        for it in d["items"]:
            for p in item_points(it):
                x0 = min(x0, p.x); x1 = max(x1, p.x)
                y0 = min(y0, p.y); y1 = max(y1, p.y)
    return x0, y0, x1, y1

def path_d(d, tx, ty, s=1.0):
    out = []
    cx = cy = None
    for it in d["items"]:
        k = it[0]
        if k in ("l", "c"):
            a = it[1]
            ax, ay = a.x*s+tx, a.y*s+ty
            if cx is None or abs(ax-cx) > 1e-6 or abs(ay-cy) > 1e-6:
                out.append(f"M{fmt(ax)} {fmt(ay)}")
            if k == "l":
                b = it[2]
                out.append(f"L{fmt(b.x*s+tx)} {fmt(b.y*s+ty)}")
                cx, cy = b.x*s+tx, b.y*s+ty
            else:
                b, c, e = it[2], it[3], it[4]
                out.append(f"C{fmt(b.x*s+tx)} {fmt(b.y*s+ty)} {fmt(c.x*s+tx)} {fmt(c.y*s+ty)} "
                           f"{fmt(e.x*s+tx)} {fmt(e.y*s+ty)}")
                cx, cy = e.x*s+tx, e.y*s+ty
        elif k == "re":
            r2 = it[1]
            x0, y0, x1, y1 = r2.x0*s+tx, r2.y0*s+ty, r2.x1*s+tx, r2.y1*s+ty
            out.append(f"M{fmt(x0)} {fmt(y0)}L{fmt(x1)} {fmt(y0)}L{fmt(x1)} {fmt(y1)}L{fmt(x0)} {fmt(y1)}Z")
            cx = cy = None
        elif k == "qu":
            q = it[1]
            out.append("M" + "L".join(f"{fmt(p.x*s+tx)} {fmt(p.y*s+ty)}"
                                      for p in (q.ul, q.ur, q.lr, q.ll)) + "Z")
            cx = cy = None
    return "".join(out)

def is_white(f): return bool(f) and min(f) > 0.98

def svg_doc(draws, ink, white, title, label, note=""):
    x0, y0, x1, y1 = bbox(draws)
    W, H = x1 - x0, y1 - y0
    base, knock = [], []
    for d in draws:
        dd = path_d(d, -x0, -y0)
        rule = "evenodd" if d.get("even_odd") else "nonzero"
        (knock if is_white(d.get("fill")) else base).append((dd, rule))
    L = [f'<!-- {note} -->' if note else None,
         f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {fmt(W)} {fmt(H)}" '
         f'width="{fmt(W)}" height="{fmt(H)}" role="img" aria-label="{label}">',
         f'  <title>{title}</title>']
    L = [x for x in L if x]
    if base:
        body = "\n".join(f'    <path d="{d}" fill-rule="{r}"/>' for d, r in base)
        L.append(f'  <g id="ink" fill="{ink}">\n{body}\n  </g>')
    if knock:
        body = "\n".join(f'    <path d="{d}" fill-rule="{r}"/>' for d, r in knock)
        L.append(f'  <g id="knockout" fill="{white}">\n{body}\n  </g>')
    L[-1] += "\n</svg>"
    return "\n".join(L) + "\n"

def place(draws, dx, dy, sx=1.0, sy=None):
    """Return a renderer-independent path string for a group placed on a canvas."""
    sy = sx if sy is None else sy
    x0, y0, _, _ = bbox(draws)
    out = []
    for d in draws:
        out.append((path_d(d, dx - x0*sx, dy - y0*sy, sx), 
                    "evenodd" if d.get("even_odd") else "nonzero", is_white(d.get("fill"))))
    return out

def compose(items, W, H, ink, white, title, label, note=""):
    L = [f'<!-- {note} -->' if note else None,
         f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {fmt(W)} {fmt(H)}" '
         f'width="{fmt(W)}" height="{fmt(H)}" role="img" aria-label="{label}">',
         f'  <title>{title}</title>']
    L = [x for x in L if x]
    for paths, gid in items:
        if not paths: continue
        L.append(f'  <g id="{gid}" fill="{WHITE if gid=="knockout" else ink}">')
        for d, r, wht in paths:
            L.append(f'    <path d="{d}" fill="{ink if not wht else WHITE}" fill-rule="{r}"/>')
        L.append("  </g>")
    L[-1] += "\n</svg>"
    return "\n".join(L) + "\n"

def save(rel, content):
    p = os.path.join(OUT, rel)
    os.makedirs(os.path.dirname(p) or ".", exist_ok=True)
    with open(p, "w") as f:
        f.write(content)
    return rel

# ------------------------------------------------------------------ pieces
MARK = group(1, [2, 3])
WORD_MASTER = group(0, list(range(194, 202)))
LOCKUP_H = group(1, [24, 23, 22] + list(range(14, 22)))
LOCKUP_ALT = group(1, [13, 12] + list(range(4, 12)))
FLOURISH = group(1, [13])
BADGE = group(1, list(range(25, 35)))
ALPHABET = [d for d in P[0] if d.get("fill") and d["rect"].y1 < 460 and not d.get("color")]

NOTE = ("NICEBAD 2026 logo. Source: 2026nicebad新logo.ai. "
        "Brand ink #231F20 = CMYK 0/0/0/100. Paths only, no strokes, no live text.")

specs = {}
def emit(name, draws, ink, white, title, label):
    specs[name] = {"file": name, "title": title}
    save(name, svg_doc(draws, ink, white, title, label, NOTE))

for palette, ink in (("", INK), ("mono/black/", BLACK), ("mono/white/", WHITE)):
    w = WHITE
    emit(f"{palette}nicebad-mark.svg", MARK, ink, w, "NICEBAD 图形标", "NICEBAD nb 图形标")
    emit(f"{palette}nicebad-wordmark.svg", WORD_MASTER, ink, w, "NICEBAD 文字标", "NICEBAD 文字标")
    emit(f"{palette}nicebad-lockup-horizontal.svg", LOCKUP_H, ink, w, "NICEBAD 横版组合", "NICEBAD 横版组合标")
    emit(f"{palette}specimen/nicebad-alphabet.svg", ALPHABET, ink, w, "NICEBAD 字母表", "NICEBAD 品牌字体字母表")

# ------------------------------------------------------- composed: stacked
mx0, my0, mx1, my1 = bbox(MARK)
wx0, wy0, wx1, wy1 = bbox(WORD_MASTER)
mw, mh = mx1-mx0, my1-my0
ww, wh = wx1-wx0, wy1-wy0
target_w = 0.44 * ww                 # mark width relative to the wordmark
s = target_w / mw
mark_h = mh * s
gap = 0.24 * wh
W = ww
H = mark_h + gap + wh
mx = (W - target_w) / 2
my = 0
wx = 0
wy = mark_h + gap
items = [ (place(MARK, mx, my, s), "mark"), (place(WORD_MASTER, wx, wy, 1.0), "wordmark") ]
save("nicebad-lockup-vertical.svg", compose(items, W, H, INK, WHITE,
     "NICEBAD 竖版组合", "NICEBAD 竖版组合标", NOTE + " 竖版由图形标与文字标组装成，源文件未提供。"))
for pal, ink in (("mono/black/", BLACK), ("mono/white/", WHITE)):
    save(f"{pal}nicebad-lockup-vertical.svg", compose(items, W, H, ink, WHITE,
         "NICEBAD 竖版组合", "NICEBAD 竖版组合标", NOTE + " 组装稿。"))

# ------------------------------------------------------------------ sprite
def symbol(sid, draws, vb_w=None, vb_h=None, viewbox=None):
    x0, y0, x1, y1 = bbox(draws)
    vb = viewbox or f"0 0 {fmt(x1-x0)} {fmt(y1-y0)}"
    body = "\n".join(f'    <path d="{path_d(d, -x0, -y0)}" fill-rule="{"evenodd" if d.get("even_odd") else "nonzero"}"/>'
                     for d in draws)
    return (f'  <symbol id="{sid}" viewBox="{vb}">\n    <g fill="currentColor">\n{body}\n    </g>\n  </symbol>')

sp = ['<svg xmlns="http://www.w3.org/2000/svg" style="display:none" aria-hidden="true" focusable="false">',
      symbol("nb-mark", MARK), symbol("nb-wordmark", WORD_MASTER),
      symbol("nb-lockup-horizontal", LOCKUP_H), "</svg>"]
save("sprite/nicebad-sprite.svg", "\n".join(sp) + "\n")

print(json.dumps({"generated": len(specs), "files": sorted(specs)}, indent=1, ensure_ascii=False))
print("mark", fmt(mw), fmt(mh), "| word", fmt(ww), fmt(wh), "| vertical", fmt(W), fmt(H))
