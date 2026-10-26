#!/usr/bin/env python3
"""Inspect an Illustrator file: pages, artboards, ink bboxes, colour usage, clusters."""
import sys, json, collections
import fitz

path = sys.argv[1]
doc = fitz.open(path)
print("pages:", doc.page_count, "| metadata:", json.dumps(doc.metadata, ensure_ascii=False))
for pno in range(doc.page_count):
    page = doc[pno]
    dr = page.get_drawings()
    print("\n=== page", pno, "rect", page.rect)
    print("drawings", len(dr), "images", len(page.get_images(full=True)), "fonts", [f[3] for f in page.get_fonts(full=True)])
    txt = page.get_text("text").strip()
    print("text:", repr(txt[:400]))
    fills = collections.Counter(); strokes = collections.Counter(); widths = collections.Counter()
    for d in dr:
        f = d.get("fill"); s = d.get("color")
        if f: fills[tuple(round(c, 3) for c in f)] += 1
        if s: strokes[tuple(round(c, 3) for c in s)] += 1
        widths[round(d.get("width") or 0, 2)] += 1
    print("fills:", fills.most_common(10))
    print("strokes:", strokes.most_common(6), "widths:", widths.most_common(5))
    rects = [d["rect"] for d in dr if d.get("rect") and d["rect"].width > .2 and d["rect"].height > .2]
    if rects:
        u = fitz.Rect(rects[0])
        for r in rects[1:]: u |= r
        print("ink bbox", u, "| count", len(rects))
        print("rect widths histo:", collections.Counter(round(r.width, 1) for r in rects).most_common(8))
    # simple clustering by proximity
    groups = []
    for r in rects:
        placed = False
        for g in groups:
            if g["rect"] + (-max(4, g["rect"].width * .04)) & 0:  # noop guard
                pass
        for g in groups:
            if fitz.Rect(g["rect"]).intersects(r + (-6, -6, 6, 6)):
                g["rect"] |= r; g["n"] += 1; placed = True; break
        if not placed:
            groups.append({"rect": fitz.Rect(r), "n": 1})
    # merge transitively
    changed = True
    while changed:
        changed = False
        for i in range(len(groups)):
            for j in range(i + 1, len(groups)):
                if fitz.Rect(groups[i]["rect"]).intersects(fitz.Rect(groups[j]["rect"]) + (-6, -6, 6, 6)):
                    groups[i]["rect"] |= groups[j]["rect"]; groups[i]["n"] += groups[j]["n"]
                    groups.pop(j); changed = True; break
            if changed: break
    groups.sort(key=lambda g: -g["rect"].get_area())
    print("clusters:", len(groups))
    for g in groups[:12]:
        print("   ", g["n"], g["rect"])
