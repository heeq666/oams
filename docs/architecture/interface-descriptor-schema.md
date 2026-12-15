# 界面描述格式（JSON Schema 草案 v0.1）

状态：**草案，随界面规则同步演进。** 这是 AI 与底座之间的契约：AI 产出这份描述，底座校验通过后渲染，底座不执行任何来自描述的逻辑。

## 设计原则

1. **描述而非代码。** 描述「用什么模块、什么字段、怎么映射、怎么校验」，不含脚本、不含查询、不含凭证。
2. **可校验。** 任何一份描述都能被底座静态检查，不通过就拒绝渲染并给出具体原因。
3. **可汇总。** 描述必须能让底座知道每条数据落在哪个标准字段上。
4. **可进化。** 自定义字段与自定义模块都带来源与统计信息，供每日扫描。

## 顶层结构

```json
{
  "schema_version": "0.1",
  "interface_id": "dept-design-sampling-v3",
  "name": "设计部打样进度",
  "org_unit_code": "DESIGN",
  "position_codes": ["DESIGN_LEAD"],
  "based_on": "public-weekly-basic-v1",
  "modules": [],
  "fields": [],
  "status_map": {},
  "rules": {},
  "meta": {}
}
```

| 键 | 必填 | 说明 |
|---|---|---|
| `schema_version` | 是 | 描述格式版本，底座据此校验 |
| `queries` | 否（v0.2） | 可复用的记录查询声明；列表与看板用模块参数 `query_key` 引用 |
| `interface_id` | 是 | 界面唯一标识，部门内可用 slug |
| `name` | 是 | 界面名称，给人看 |
| `org_unit_code` | 是 | 所属部门代码 |
| `position_codes` | 否（v0.2） | 可填写此界面的岗位代码列表；空数组或省略都表示该部门没有专门岗位，页面照建 |
| `based_on` | 否 | fork 自哪个模板，便于回溯与升级 |
| `modules` | 是 | 模块数组，决定界面结构 |
| `fields` | 是 | 字段数组，每个字段必须给映射 |
| `status_map` | 是 | 部门状态词 → 标准状态 |
| `rules` | 是 | 校验规则 |
| `meta` | 是 | 作者、版本、审核状态 |
| `display` | 否（v0.2） | 页面级区块的显示开关：`views`（保存视图）、`summary`（部门记录汇总）、`metrics`（页面指标）、`recent`（最近记录）；不写默认全部显示，写 `false` 才收掉 |

### 页面级区块的显示开关（schema v0.2）

页面模板固定会在正文之后摆三段统计（部门记录汇总、页面指标、最近记录），正文之前摆保存视图。要不要显示，由作者在描述里决定：

```json
"display": {"views": false, "summary": false, "metrics": true, "recent": false}
```

四项都是布尔，省略即为 `true`，旧页面行为不变。只写了 `metrics` 的页面照旧显示指标，其余三项照旧显示；四项都写 `false` 就只剩正文。铺满页（正文只有一块嵌入系统）四项一律不画，不需要作者再写。

### 可复用查询（schema v0.2）

`queries` 是只描述筛选和排序的声明，不包含 SQL、脚本或可执行表达式。每个名称对应 `{fields, filter, search, sort, page_size, show_mine}`，字段 key 必须来自本页 `fields`，`sort` 只能是 `reported_at_desc`、`reported_at_asc` 或 `title_asc`，`page_size` 为 5–50。`record_list` 和 `board` 用 `params.query_key` 引用；未写 `queries` 的旧页面继续使用模块自身参数。AI也可用通用 `oams_execute_declared_query` 调用启用页中的 `record_list`，按模块key传查询词、声明筛选和分页；服务端仍按页面查看权、应用票范围与模块声明过滤并投影，不提供SQL或任意字段读取。`board` 当前不作为该工具入口，以免把看板分组规则误当普通列表。

## modules[]

```json
{
  "key": "sampling_progress",
  "type": "progress_bar",
  "title": "打样进度",
  "order": 2,
  "source_fields": ["sample_done", "sample_total"],
  "aggregatable": true
}
```

| 键 | 说明 |
|---|---|
| `type` | 默认模块库中的一个，或 `custom` |
| `title` | 界面上显示的标题 |
| `order` | 展示顺序 |
| `source_fields` | 引用的字段 key |
| `aggregatable` | 是否参与公司汇总；false 表示仅本部门可见 |

**type = custom 时额外必填：**

```json
{
  "custom": {
    "purpose": "把款号清单与打样状态放一起看",
    "composed_of": ["list_block", "progress_bar"],
    "display": "table",
    "declares_logic": false
  }
}
```

`declares_logic` 必须为 false。若为 true 或出现脚本、查询、URL 调用字段，底座直接拒绝渲染。

## fields[]

```json
{
  "key": "sample_done",
  "label": "已完成打样数",
  "type": "number",
  "required": true,
  "map_to": "progress_value",
  "aggregatable": true,
  "example": "12"
}
```

| 键 | 必填 | 说明 |
|---|---|---|
| `key` | 是 | 字段标识 |
| `label` | 是 | 显示名，用部门术语素材 |
| `type` | 是 | text / number / percent / date / enum / link / file / member / multi_enum / money / bool / email / phone / auto_no / relation |
| `required` | 是 | 是否必填 |
| `map_to` | 是 | 标准字段名，或 `display_only` |
| `aggregatable` | 是 | 是否参与汇总；map_to 为 display_only 时必须 false |
| `example` | 是 | 示例值，供试填与校验演示 |

`enum` 与 `multi_enum` 都必须声明非空 `options`，选项必须是互不重复的非空字符串；`multi_enum` 的选项还不能包含逗号。`relation` 还需在 `params.target` 指定本部门已上线页面的 slug；`auto_no` 需在 `params.prefix` 声明编号前缀，可选 `seq_width` 为 1–10（默认 4）。

**标准字段可选值：** work_item_id、title、org_unit_id、position_id、status、blocked_reason、needs_decision、progress_value、note、evidence、display_only。

## 记录修改与跨部门指标（v0.2）

- `entry_edit.fields` 可选，列出允许行内修改的字段 key。**省略时默认开放所有可写字段**（状态、`display_only`、文件类字段除外），保存必须填修改原因，写审计并把记录版本号 +1；显式写了就以清单为准。
- `record_table` 模块把「填报」和「展示」合成一块：表格列出已有记录，最后一列可展开修改，表格下方「＋ 新增一条」直接补记录。页面若另有 `table`、`progress_row` 等填报模块，新增控件会并入外层表单，不会表单套表单。
- `metrics` 的 `emit` 取部门前缀键，例如财务部页面声明 `dept.FIN.count`；别的页面用 `{"mode":"display","metric_key":"dept.FIN.count"}` 引用，渲染时按调用方权限从来源页实时计算，无权看时显示「—」；有指标但没有记录时显示「暂无记录」。

## status_map

```json
{
  "待打样": "planned",
  "打样中": "in_progress",
  "等面料": "blocked",
  "已完成": "done"
}
```

值只能是：planned / in_progress / blocked / done。未列出的部门词视为未映射，拒绝渲染。

## rules

```json
{
  "evidence_required": true,
  "blocked_reason_required_when_blocked": true,
  "max_note_length": 4000,
  "max_evidence_length": 4000,
  "progress_range": [0, 100],
  "review_required_for_public": true
}
```

## meta

```json
{
  "author_position_code": "DESIGN_LEAD",
  "version": 3,
  "visibility": "department",
  "review": {"status": "draft", "reviewed_by": null, "reviewed_at": null}
}
```

`visibility` 为 department 时仅本部门可见。写 `public` 只是**声明意向**：行上可见性一直是 department，只有页面经审核启用时才由系统提升为 public，并把批准记录写进 `meta.review`（`status` / `reviewed_by` / `reviewed_at` / `stage` / `version_no`）。作者**不写** `review`，写了也不作数。口径见 `p0-interface-contract.md` §4.1。

## 底座校验清单（渲染前必须全部通过）

1. schema_version 受支持。
2. 必填顶层键齐全，org_unit_code 存在；position_codes 可省略，写了才核对岗位代码。
3. 每个 field 都有 map_to；map_to = display_only 时 aggregatable 必须为 false。
4. status_map 的值全部是标准状态。
5. 每个 module 的 source_fields 都在 fields 里存在。
6. type = custom 时必须带 custom 声明且 declares_logic 为 false。
7. 不含 script、query、url_fetch、credential 等被禁止的键。
8. visibility = public 时**不要求**文档自带批准；只有「无审核过程」的入口（`/setup/interfaces` 直建上线页、CLI 自检）才要求 `meta.review` 已有系统写入的批准记录（`validate_descriptor(..., require_recorded_approval=True)`）。
9. 界面必须能产出全部标准字段：事项、部门、岗位、状态、依据、时间、提交人。

任一项不通过，返回**具体失败原因**，不做模糊报错、不降级渲染。

## 每日进化输入

底座每晚扫描所有界面描述，统计：

- field.map_to = display_only 且实际有值的字段，按使用的部门数统计。
- module.type = custom 的模块，按使用的部门数统计。

**≥2 个部门使用即生成候选提案**（跨部门共识），进入公司审核队列；通过则升级为标准字段或默认模块，写入素材库。
