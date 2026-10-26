#!/usr/bin/env python3
"""package.py - assemble assets/brand/nicebad-2026 from logo-src/out"""
import fitz, os, json, shutil

ROOT = "/Volumes/工作/aiworkspace/company-workhub"
OUT  = os.path.join(ROOT, "logo-src", "out")
DEST = os.path.join(ROOT, "assets", "brand", "nicebad-2026")
SRC  = os.path.join(DEST, "_source", "2026nicebad新logo.ai")

SHIPPED = [
    ("nicebad-mark.svg",              "svg/nicebad-mark.svg"),
    ("nicebad-wordmark.svg",          "svg/nicebad-wordmark.svg"),
    ("nicebad-lockup-horizontal.svg", "svg/nicebad-lockup-horizontal.svg"),
    ("nicebad-lockup-vertical.svg",   "svg/nicebad-lockup-vertical.svg"),
    ("specimen/nicebad-alphabet.svg", "svg/nicebad-alphabet.svg"),
    ("sprite/nicebad-sprite.svg",     "sprite/nicebad-sprite.svg"),
]
for pal in ("black", "white"):
    for stem in ("nicebad-mark", "nicebad-wordmark",
                 "nicebad-lockup-horizontal", "nicebad-lockup-vertical"):
        SHIPPED.append((f"mono/{pal}/{stem}.svg", f"svg/mono/{pal}/{stem}.svg"))

PNG_JOBS = [
    ("svg/nicebad-mark.svg",                         "mark",              [32, 64, 128, 256, 512, 1024, 2048]),
    ("svg/nicebad-wordmark.svg",                     "wordmark",          [600, 1200, 2400]),
    ("svg/nicebad-lockup-horizontal.svg",            "lockup-horizontal", [800, 1600, 3200]),
    ("svg/nicebad-lockup-vertical.svg",              "lockup-vertical",   [800, 1600]),
    ("svg/mono/white/nicebad-mark.svg",              "white/mark",        [256, 512, 1024]),
    ("svg/mono/white/nicebad-wordmark.svg",          "white/wordmark",    [1200]),
    ("svg/mono/white/nicebad-lockup-horizontal.svg", "white/lockup-horizontal", [1600]),
]

def ensure(p): os.makedirs(p, exist_ok=True)

kept = set()
for s, d in SHIPPED:
    sp, dp = os.path.join(OUT, s), os.path.join(DEST, d)
    ensure(os.path.dirname(dp)); shutil.copyfile(sp, dp)
    kept.add(os.path.relpath(dp, DEST))

for f in ("make_assets.py", "package.py", "sheet.py"):
    p = os.path.join(ROOT, "logo-src", f)
    if os.path.exists(p): shutil.copyfile(p, os.path.join(DEST, "_source", f))

count, manifest = 0, []
for rel, stem, widths in PNG_JOBS:
    sp = os.path.join(DEST, rel)
    w0 = fitz.open(sp)[0].rect.width
    for W in widths:
        pg = fitz.open(sp)[0]
        pm = pg.get_pixmap(matrix=fitz.Matrix(W / w0, W / w0), alpha=True)
        d = os.path.join(DEST, "png", f"{stem}-{W}.png")
        ensure(os.path.dirname(d)); pm.save(d)
        count += 1
        kept.add(os.path.relpath(d, DEST))
        manifest.append({"file": os.path.relpath(d, DEST), "w": pm.width, "h": pm.height})

for root in ("svg", "png", "sprite"):
    for dirpath, _, files in os.walk(os.path.join(DEST, root)):
        for f in files:
            rel = os.path.relpath(os.path.join(dirpath, f), DEST)
            if rel not in kept and f != "brand-sheet.png":
                os.remove(os.path.join(DEST, rel))
                print("pruned", rel)

open(os.path.join(DEST, "_source", "manifest.json"), "w").write(json.dumps(manifest, indent=1))
print(json.dumps({"svg": len(SHIPPED), "png": count}, ensure_ascii=False))
