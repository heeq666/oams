# NICEBAD 品牌标识资产 · 2026

从设计文件 `2026nicebad新logo.ai` 整理导出的矢量标识包。原来的 .ai 里混着演示用的字体页、构图辅助线、两套不同的黑（CMYK K100 与四色黑），还有重复绘制的图形标，直接拿去用会带一堆垃圾。这里把能交付的标识本体单独拆出来、统一成一套墨色，转成与 Illustrator 无关的纯 SVG。

同一份文件里还有圆形徽章和花体标，但**不属于这一系列，已剔除**。

打开 `preview.html` 可在浏览器里看完整说明与对比；`png/brand-sheet.png` 是同一份内容的图片版，方便直接发人。

---

## 目录

```
assets/brand/nicebad-2026/
├── preview.html                      品牌说明页（浏览器打开）
├── svg/                              主资产：品牌墨色 #231F20
│   ├── nicebad-mark.svg              图形标 nb
│   ├── nicebad-wordmark.svg          文字标 nicebad
│   ├── nicebad-lockup-horizontal.svg 横版组合（图形标 + 竖线 + 文字标）
│   ├── nicebad-lockup-vertical.svg   竖版组合（组装稿，源文件未提供）
│   ├── nicebad-alphabet.svg          品牌字母表（原文件字体页，仅供参照）
│   └── mono/
│       ├── black/                    纯黑 #000000（单色印刷、雕刻、丝印）
│       └── white/                    纯白 #FFFFFF（深色底反白专用）
├── sprite/nicebad-sprite.svg         图标雪碧图，currentColor 跟随文字色
├── png/                              透明背景位图（尺寸见文件名）
└── _source/                          原始 .ai 与生成脚本
```

## 文件清单

| 资产 | 文件 | 尺寸 (pt) | 用途 |
| --- | --- | --- | --- |
| 图形标 nb | `svg/nicebad-mark.svg` | 216.5 × 137.7 | 头像、图标、辅助角落 |
| 文字标 nicebad | `svg/nicebad-wordmark.svg` | 395.2 × 75.2 | 单独出现的横向排版 |
| 横版组合 | `svg/nicebad-lockup-horizontal.svg` | 205.8 × 42.0 | 默认主用 |
| 竖版组合 | `svg/nicebad-lockup-vertical.svg` | 395.2 × 203.8 | 方形/居中版面 |
| 字母表 | `svg/nicebad-alphabet.svg` | 566.0 × 279.5 | 参照用，非标识 |

每个资产在 `svg/mono/black` 与 `svg/mono/white` 下都有对应单色版本。

## 颜色

| 用途 | 值 | 印刷 |
| --- | --- | --- |
| 品牌墨色 | `#231F20` | C0 M0 Y0 K100 |
| 单色黑 | `#000000` | K100 |
| 反白 | `#FFFFFF` | 纸白 / 叠印白 |

原文件里大小尺寸的标识用了两种黑（大图 CMYK K100、小图四色黑），屏显折算出来一个偏暖一个偏冷，属于导出残留，已统一成 `#231F20`。本标识是单色体系，没有辅助色。

## 用法

**1. img 引入（最省事）**

```html
<img src="/assets/brand/nicebad-2026/svg/nicebad-lockup-horizontal.svg" alt="NICEBAD" width="206">
```

**2. 内联，跟随文字颜色**

雪碧图里的 symbol 用 `currentColor` 填充，继承 CSS `color`：

```html
<svg width="216" height="138" aria-label="NICEBAD"><use href="/assets/brand/nicebad-2026/sprite/nicebad-sprite.svg#nb-mark"></use></svg>
```

可用 id：`nb-mark`、`nb-wordmark`、`nb-lockup-horizontal`。

**3. 作为遮罩（单色场景）**

```css
.mask {
  -webkit-mask: url(nicebad-mark.svg) center / contain no-repeat;
  mask: url(nicebad-mark.svg) center / contain no-repeat;
  background: currentColor;
}
```

**4. 头像 / 图标**

`png/mark-32.png` ~ `mark-2048.png` 已按常见尺寸出好；网页 favicon 建议直接用 SVG。

## 使用规则

- **最小尺寸**：图形标 ≥ 24 px / 8 mm；文字标 ≥ 80 px / 28 mm；横版组合 ≥ 120 px / 42 mm；竖版组合 ≥ 200 px / 70 mm。
- **安全边距**：标识四周至少留出「图形标高度 ¼」的空白，不放任何文字、线条、图片。
- **不要**拉伸压扁、不要改字距、不要描边加投影、不要在花哨底图上直接压深色标识。
- **深色底**一律换 `mono/white`，不要把墨色标识调亮充当反白。
- **横版组合里的竖线**是 0.5 pt 发丝线，导成 SVG 后是填充矩形；用在极小尺寸（< 120 px）时会糊，此时改用图形标或竖版组合。

## 源文件处理记录

| 原文件内容 | 处理 |
| --- | --- |
| 两页 595×842 pt，Illustrator 25.4 | 逐条解析页面矢量，按图形分组重建 |
| 图形标画了两遍（K100 / 四色黑） | 只取一份 |
| 横版组合（图形标 + 竖线 + 文字标） | 保留为 `lockup-horizontal` |
| 圆形徽章、花体标及其组合 | **不属于本系列，已剔除** |
| 构图辅助线、点阵网格、4 个定位方块 | 丢弃 |
| 标题「视觉系统」为活动文字 | 丢弃（不属标识） |
| 字母表 52 字符 | 保留为 `nicebad-alphabet.svg`，仅参照 |
| 混用的两种黑 | 统一 `#231F20` |
| 描边（仅竖线 0.5 pt） | 转为填充矩形 |

全部路径已转曲，无文字、无描边、无位图，可在任意尺寸与印刷分辨率下无损使用。

## 重新生成

```bash
cd logo-src
./.venv/bin/python make_assets.py   # 解析 .ai → out/*.svg
./.venv/bin/python package.py       # 打包到 assets/brand/nicebad-2026（并清理多余文件）
./.venv/bin/python sheet.py         # 生成 png/brand-sheet.png
```

脚本依赖 PyMuPDF（解析 PDF 兼容格式的 .ai、栅格化 SVG）与 Pillow（排品牌说明页）。源 .ai 与脚本都留在 `_source/` 里，改尺寸、加版本可直接改脚本重跑。
