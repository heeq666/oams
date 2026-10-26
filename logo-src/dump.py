import sys, json, fitz
path = sys.argv[1]; pno = int(sys.argv[2]); out = sys.argv[3]
doc = fitz.open(path); page = doc[pno]
dr = page.get_drawings()
rows = []
for i, d in enumerate(dr):
    r = d["rect"]
    rows.append({
        "i": i,
        "rect": [round(r.x0,2), round(r.y0,2), round(r.x1,2), round(r.y1,2)],
        "type": d.get("type"),
        "fill": [round(c,3) for c in d["fill"]] if d.get("fill") else None,
        "color": [round(c,3) for c in d["color"]] if d.get("color") else None,
        "width": round(d["width"], 2) if d.get("width") is not None else None,
        "dashes": d.get("dashes"),
        "closePath": d.get("closePath"),
        "even_odd": d.get("even_odd"),
        "fill_opacity": d.get("fill_opacity"),
        "stroke_opacity": d.get("stroke_opacity"),
        "layer": d.get("layer"),
        "seqno": d.get("seqno"),
        "nitems": len(d["items"]),
        "items": [it[0] for it in d["items"]][:12],
    })
json.dump(rows, open(out, "w"), indent=0)
print("wrote", out, len(rows))
# summary by (fill,color,width,dashes)
import collections
c = collections.Counter((str(r["fill"]), str(r["color"]), r["width"], str(r["dashes"])) for r in rows)
for k, v in c.most_common(20): print(v, k)
