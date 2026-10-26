#!/usr/bin/env python3
"""sheet.py - compose a brand sheet PNG from the exported assets."""
import os
from PIL import Image, ImageDraw, ImageFont

DEST = "/Volumes/工作/aiworkspace/company-workhub/assets/brand/nicebad-2026"
S, W = 2, 1200
INK, MUTED, LINE, MID = (35, 31, 32), (139, 135, 131), (226, 224, 220), (87, 82, 78)
CJK = "/System/Library/Fonts/Hiragino Sans GB.ttc"
LAT = "/System/Library/Fonts/HelveticaNeue.ttc"

def font(size, latin=False):
    src = LAT if latin else CJK
    for idx in ([0, 1] if latin else [0, 2]):
        try:
            return ImageFont.truetype(src, size*S, index=idx)
        except Exception:
            continue
    return ImageFont.load_default()

f_eye, f_h1, f_body = font(10.5, True), font(31), font(13.5)
f_h2, f_note, f_cap, f_size, f_small = font(11, False), font(11.5), font(12.5), font(11), font(11)

canvas = Image.new("RGB", (W*S, 2600*S), "white")
d = ImageDraw.Draw(canvas)
img = lambda p: Image.open(os.path.join(DEST, p)).convert("RGBA")

def text(x, y, s, f, fill=INK, anchor="la"):
    d.text((x*S, y*S), s, font=f, fill=fill, anchor=anchor)

def hr(y, c=LINE):
    d.line([(56*S, y*S), ((W-56)*S, y*S)], fill=c, width=max(1, S//2))

def card(x, y, w, h):
    d.rectangle([x*S, y*S, (x+w)*S, (y+h)*S], outline=LINE, width=max(1, S//2))

def fit(path, cx, cy, max_w, max_h):
    im = img(path)
    w, h = im.size
    k = min(max_w*S/w, max_h*S/h)
    nw, nh = int(w*k), int(h*k)
    im = im.resize((nw, nh), Image.LANCZOS)
    canvas.paste(im, (int(cx*S - nw/2), int(cy*S - nh/2)), im)
    return nw/S, nh/S

y = 60
text(56, y, "BRAND ASSETS 2026", f_eye, MUTED); y += 24
text(56, y, "NICEBAD 品牌标识", f_h1); y += 48
for line in ["从 2026nicebad新logo.ai 整理导出的矢量资产：原文件混排了字体页、构图辅助线与两套黑色，",
             "这里只保留可交付的标识本体，统一为一套墨色，并拆分为可独立使用的文件。"]:
    text(56, y, line, f_body, MID); y += 22
y += 26; hr(y); y += 46

def head(title, note):
    text(56, y, title, f_h2)
    text(56 + 68, y + 1, note, f_note, MUTED)

# ---------------- 主组合
head("主组合", "竖版组合（图形标 + 文字标）")
y += 40
fit("png/lockup-vertical-800.png", W/2, y + 118, 290, 236)
y += 250; hr(y); y += 44

# ---------------- 基础单元
head("基础单元", "各自独立成文件，可单独排版")
y += 38
col = (W - 112 - 40) / 3
items = [("png/mark-1024.png", 150, 92, "图形标 nb", "216.5 × 137.7"),
         ("png/wordmark-1200.png", 292, 70, "文字标 nicebad", "395.2 × 75.2"),
         ("png/badge-512.png", 106, 96, "圆形徽章", "259.8 × 232.7")]
ch = 168
for i, (p, mw, mh, name, size) in enumerate(items):
    x = 56 + i*(col + 20)
    card(x, y, col, ch)
    fit(p, x + col/2, y + ch/2, mw, mh)
    text(x, y + ch + 14, name, f_cap)
    text(x + col, y + ch + 15, size, f_size, MUTED, anchor="ra")
y += ch + 48; hr(y); y += 44

# ---------------- 横向组合
head("横向组合", "默认横版；备选花体标用于形象与装饰场合")
y += 38
colw = (W - 112 - 20) / 2
items = [("png/lockup-horizontal-1600.png", "横版组合 · 主用", "205.8 × 42.0"),
         ("png/lockup-flourish-1600.png", "备选组合 · 花体标", "207.2 × 46.2")]
ch = 132
for i, (p, name, size) in enumerate(items):
    x = 56 + i*(colw + 20)
    card(x, y, colw, ch)
    fit(p, x + colw/2, y + ch/2, colw - 70, 66)
    text(x, y + ch + 14, name, f_cap)
    text(x + colw, y + ch + 15, size, f_size, MUTED, anchor="ra")
y += ch + 48; hr(y); y += 44

# ---------------- 反白
head("反白使用", "深色底请使用 mono/white 版本，勿直接反转颜色")
y += 34
bh = 168
d.rectangle([56*S, y*S, (W-56)*S, (y+bh)*S], fill=INK)
fit("png/white/mark-512.png", 56 + 118, y + bh/2, 100, 74)
fit("png/white/wordmark.png", 56 + 118 + 250, y + bh/2, 320, 56)
fit("png/white/badge.png", W - 56 - 100, y + bh/2, 92, 92)
y += bh + 24; hr(y); y += 44

# ---------------- 色彩
head("色彩", "单色体系，不引入第二品牌色")
y += 36
sw = (W - 112 - 40) / 3
for i, (name, hexv, desc, col) in enumerate([
        ("标识墨色 Ink", "#231F20", "CMYK 0/0/0/100", INK),
        ("单色黑", "#000000", "mono/black", (0, 0, 0)),
        ("反白", "#FFFFFF", "mono/white", (255, 255, 255))]):
    x = 56 + i*(sw + 20)
    d.rectangle([x*S, y*S, (x+sw)*S, (y+74)*S], fill=col, outline=LINE, width=max(1, S//2))
    text(x, y + 88, name, f_cap)
    text(x, y + 108, hexv, f_small, INK)
    text(x, y + 124, desc, f_small, MUTED)
y += 168; hr(y); y += 30
text(56, y, "源文件与生成脚本见 _source/　·　SVG 为母版，PNG 为透明背景位图　·　深色底请用 mono/white", f_small, MUTED)
y += 30

canvas = canvas.crop((0, 0, W*S, int(y*S)))
out = os.path.join(DEST, "png", "brand-sheet.png")
canvas.save(out, optimize=True)
print(out, canvas.size)
