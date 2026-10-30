# B1 容器批 · 代码侧回执（2026-10-30）

## 改了什么

| 文件 | 改动 |
|---|---|
| `app/workhub/templates/modules/status_chart.html:5-17` | 空态与轨道互斥：`{% if not total %}` … `{% else %}` … `{% for %}` … `{% endif %}` |
| `app/workhub/templates/modules/evidence_gallery.html:1-9` | 删掉永远到不了的 `{% else %}` 死分支（连同「没有提供证据。」），顶部注释写明只读整块剔除 |
| `app/workhub/templates/modules/table.html:18` | 单元格 `input_for_key(key, labelled=False)`，列头不再重复成三行表头 |
| `app/workhub/render.py:403-500` | `_input_html(..., labelled=True)`：`labelled=False` 时不渲染字段标签、改挂 `aria-label`；`input_for` / `input_for_key` 透传 |
| `app/workhub/render.py:892` | `render_preview` docstring 改实话（样例数据 + 控件在场但 disabled，汇总出口在 `preview_descriptor` → `aggregates_preview`） |
| `app/workhub/static/workhub-modules.css:175-235` | `.wh-tabs` 由 grid 改 flex：grid 的 `grid-column: 1/-1` 面板会把 auto-fit 列数压成 1，芯片被拉成通栏胶囊；现在芯片 `order:1` 按内容宽、面板 `order:2 / flex-basis:100%` 另起一行 |
| `app/workhub/static/workhub-modules.css:83-119` | `.wh-metric-grid` 并入 `.wh-columns/.wh-grid` 的排版组（原来它只带 `wh-columns-N` 却没有 grid 模板，三列塌成一列） |

## 验证

- `pytest tests/test_render_modules.py tests/test_render_interface.py` → 226 passed
- 三档（ego）：`scrollWidth === clientWidth`，1440 / 1024 / 768 全部相等；芯片宽 50（内容宽，非通栏）
- 全量 `pytest`（live 库，`WORKHUB_DATABASE_URL` 指向 workhub-live）→ **723 passed / 0 skipped / 0 failed**

## 截图

`assets/screenshots/b1/1440.png` / `1024.png` / `768.png`，样张页 `assets/screenshots/b1/modules-sample.html`（三视图各一段，20 个模块全量）。
