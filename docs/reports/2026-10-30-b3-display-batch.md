# B3 展示七件 · 交付记录（2026-10-30）

范围：`status_chart` / `rank_list` / `activity_feed` / `metric_card` / `metric_grid` / `flow_strip` / `note_block`。
口径：模块清单 10 条拍板（`docs/design/module-refinement-checklist.md` §5）——失败态不下放、空态一句实话、`metric_card` 只留常态、`rows` 上限 5。

## 一、改动

| 文件 | 改动 |
| --- | --- |
| `app/workhub/templates/modules/table.html` | 行数算一次（`row_count`），`row_count >= 5` 时表尾出 `.wh-table-hint`「行数已到上限 5，超过请拆成多个表。」 |
| `app/workhub/static/workhub-modules.css` | 新增 `.wh-table-hint`（12 号、muted、上距 12）；`.wh-status-label` 定宽列截断；`.wh-rank-label` `min-width:0` + 截断；`.wh-rank-value` / `.wh-metric-value` / `.wh-stage-value` `tabular-nums`；`.wh-feed-when` 定宽 96 截断、`.wh-feed-who` 不折行 |
| `docs/design/design-system-v1.md:194` | Metric card `3:169` 改为「单变体=常态；警告 / 告警 于 2026-10-30 删除」 |
| `docs/design/module-refinement-checklist.md` | `metric_card` 条目改已定结论；`evidence_gallery` 的 Figma 口径改为两变体（不建「无链接」）；§5 附带两个小拍板标为已定 |

Figma（页面 `02 · 组件`）：`3:169 Metric card` 删掉 `变体=警告`（`3:163`）与 `变体=告警`（`3:166`），只留 `变体=常态`，规整为 158×80，组件集当前 448×80。

## 二、空态（已全部对齐拍板文案）

- `status_chart`「还没有状态数据。」——`total` 为 0 时不画空轨道
- `rank_list`「还没有排行数据。」
- `activity_feed`「还没有动态。」
- `metric_grid`「还没有绑定指标。」
- `flow_strip`「还没有绑定流程指标。」
- `note_block` 空 text → 整块不渲染
- `table` 无列时「还没有明细。」／编辑态「缺列配置：这个表还没声明列。」

「加第一行 / 加第一个节点」这类按钮**不做**（拍板：模块是渲染器不是编辑器），入口留给页面级。

## 三、验证

- `pytest tests/test_render_modules.py tests/test_render_interface.py` → 226 passed
- 全量 `pytest`（`WORKHUB_DATABASE_URL` 指向 workhub-live）→ 见提交说明（0 skipped 为准）
- 三档（ego，`assets/screenshots/b3/`）：1440 / 1024 / 768 三档 `scrollWidth === clientWidth`，逐块 `scrollWidth <= clientWidth`，无横向滚动；`wh-table-hint` 三档各 3 处（edit / preview / readonly 各一）
- 样张：`/tmp/wh-selfcheck/modules.html`（20 模块 × 三视图 + 展示七件空态块）

## 四、没做 / 待定

- `table` 的 `rows` 不在模块注册表 `app/workhub/modules.py` 的声明参数里，只能走 `params` 嵌套传值；flat 写法会被忽略（样例里踩过）。要不要把 `rows` 声明进注册表归后端。
- 指标值超长仍靠 `tabular-nums` 与容器宽自然截断，没做字号降档（`24` 不在 12 档字阶里，G12 仍开）。
