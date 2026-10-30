# B4 图标批 · 交付记录（2026-10-30）

范围：只补四枚 Lucide 图标 `plus` / `trash-2` / `external-link` / `arrow-right`，24 网格、描边 2、`text/muted`、显示 16、与 13 号正文基线对齐。多一枚都算超范围，没补。

## 一、Figma（页面 `02 · 组件 Components`）

组件库 `图标 · Lucide（ISC）` `224:14183` 由 11 枚增至 15 枚，帧从 607×56 长到 751×56，网格间距 12 未动：

| 图标 | 节点 | 用在哪 |
| --- | --- | --- |
| `plus` | `256:15531` | 页面级「新增」动作，暂未落模板 |
| `trash-2` | `256:15538` | 页面级删除动作，暂未落模板 |
| `external-link` | `256:15543` | `evidence_gallery` 证据链接行尾 |
| `arrow-right` | `256:15547` | `flow_strip` 段间（替掉字符 `→`） |

四枚均为 24×24 COMPONENT、vector 描边 2、`strokeAlign: CENTER`、描边绑 `text/muted` 变量（`VariableID:3:19`），与库里既有 11 枚几何同源（path 取自上游 Lucide）。

`plus` / `trash-2` 暂时只在库里：模块层是渲染器不是编辑器，空态与表尾不放按钮（拍板第 3 条 + 「空态不加按钮」），落点留给页面级「编辑页面」入口。

## 二、代码

| 文件 | 改动 |
| --- | --- |
| `app/workhub/templates/modules/flow_strip.html:7` | 段间 `&rarr;` 换成内联 `<svg class="wh-icon wh-icon-arrow">`（`arrow-right` path，16 见方，`stroke="currentColor"`） |
| `app/workhub/templates/modules/evidence_gallery.html:12` | 证据链接改 `inline-flex`，文字后跟 `<svg class="wh-icon wh-icon-external">`（`external-link`） |
| `app/workhub/static/workhub-modules.css` | `.wh-link` 改 `inline-flex` + `align-items:center` + `gap:6`；新增 `.wh-icon`（16×16、`vertical-align:-0.2em` 对 13 号正文、`color:var(--wh-muted)`）、`.wh-icon-external`（回退为 `--wh-muted`，四枚一律 muted：图标是辅助标记不是状态，语义色留给状态提示）；`.wh-arrow` 改成 `.wh-flow-strip .wh-icon-arrow` 的颜色规则 |

## 三、验证

- `pytest tests/test_render_modules.py tests/test_render_interface.py` → 226 passed
- 全量 `pytest`（`WORKHUB_DATABASE_URL` → workhub-live）→ **723 passed / 0 skipped**
- 三档（ego，`assets/screenshots/b4/`）：1440 / 1024 / 768 三档 `scrollWidth === clientWidth`，逐块无溢出
- DOM 断言：`.wh-flow-strip svg` 与 `.wh-evidence-gallery svg` 均为 16×16 且带 `wh-icon` 类

## 四、没做

- 图标近景截图没拍成（`page.screenshot({clip})` 在滚动后取框，两次都取到空白区），改用 DOM 尺寸断言 + 整页三档截图。
- 模块层没有 `plus` / `trash-2` 落点，等页面级编辑入口那批再落。
