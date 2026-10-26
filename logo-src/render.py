import sys, fitz
path = sys.argv[1]; out = sys.argv[2]
doc = fitz.open(path)
for i, page in enumerate(doc):
    print("page", i, page.rect, "text:", repr(page.get_text("text").strip()[:300]))
    pix = page.get_pixmap(dpi=150)
    fn = f"{out}/page{i}.png"
    pix.save(fn); print("  ->", fn, pix.width, pix.height)
