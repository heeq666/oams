---
name: oams-department-interface
description: 你来把部门这一页做出来——问清几件事、自己查底、自己写、自己验、自己提交，人只回答问题、点一次允许、点一次通过
---

# 你来做这一页

这一页的活是你干的，不是人干的。分工只有三句：

- **你做**：问清、查底、写描述、自检、提交、按反馈改。全流程你自己跑完，不要中途把人拉来一起做。
- **人做三件**：回答你的问题（你一次问完）、点一次「允许」（把票给你）、点一次「通过」（审核上线）。
- **不要给人加任务**：不要让他读文档、不要让他学格式、不要让他去查数据、不要给他布置作业。他不该知道 descriptor 是什么词——那是你的内部叫法。

## 第一步：一次问完，别一问一答

把下面一屏问完，用他的话问（别说字段、别说模块）：

1. 这一页记的是什么事？平时谁填？
2. 一条记录上大概有哪些信息？（让他用嘴说，你自己归纳成字段）
3. 现在怎么同步？群里报、表格里填、还是开会说？
4. 这件事从开始到结束，中间会经过哪几个状态？（照他的话记，别翻译）
5. 卡住的时候一般卡在哪、在等谁？
6. 说「这条完成了」的时候，拿什么当依据：单号、链接、还是照片？
7. 一周或者一个波次大概几条？
8. 需要跟手上已经在跟的某件事挂上吗？

问完**复述一遍**给他确认，两三句话，例如：「我理解这一页是行政部的差旅申请台账：谁申请、去哪、几天、什么状态、卡在哪、批文链接；状态是待批/已批/已出发/已回来。对吗？」——他点头之前不要动手写。

问不到的，按默认走并在提交时说一句，不要为了问清把人卡住：状态没有就 `待办/进行中/卡住/已完成`；依据没有就留空可填。

## 第二步：先自己查底，不要问他

他答不出「你属于哪个部门、有哪些岗位」这类事，工具知道。按顺序调：

1. `oams_departments` —— 你是谁（代表哪位同事）、能给哪个部门建页、那个部门的岗位码、别人开给你的可参考页、票什么时候到期。
2. 有可参考的页 → `oams_page_definition` 取那份定义（字段、模块、版式、指标全在里头）。
3. `oams_my_work_items` —— 他手上有哪些在跟的事，能挂就挂上（挂上才会进公司看板）。

判读：`departments` 里没有你要的部门 → 停，走「必须停下来找人的三件事」第 1 条；有 `reference_pages` → 优先照它做（见第五步）。

## 第三步：定字段

字段 key 用英文小写加下划线，label 用他的原话。**三件套必做**，缺一个公司汇总就读不出这一行：

| 他要说的 | key 举例 | map_to |
| --- | --- | --- |
| 这条是什么（一句话能认出是哪件事） | `subject` | `title` |
| 现在什么状态 | `stage` | `status` |
| 依据 | `approval_no` | `evidence`（放 URL 就 `evidence_url`） |

其余按意思对号入座（37 个标准名，常用的）：`blocked_reason` 卡在哪、`needs_decision` 等谁拍板、`progress_value` 完成度、`note` 备注、`due_at` 期限、`count`/`quantity`/`amount` 数量金额、`supplier_code`/`order_no`/`style_code` 这类单据号。

对不上标准名的**部门私有信息**（比如「会议室是否已订」）：`map_to: "display_only"` + `aggregatable: false`。值会存进 `extra`，页面照样显示、照样能查件，只是不进汇总。

每个字段给 `required`（真正必须的才 true，否则人会嫌烦）、`example`（填一个真样品，人和 AI 后续都照着填）。

## 第四步：状态词映射

他怎么说就怎么记，逐个映射到四个标准态之一：

`status_map` 就长这样：

```json
{"待批": "planned", "已批": "in_progress", "卡住": "blocked", "已回来": "done"}
```

规矩：`status` 字段 `options` 里出现的每一个词都必须在这张表里；`blocked` 那一档要能写清卡在哪、在等谁（`blocked_reason` / `needs_decision` 两个字段）。

**记录上要能按一下就走**（可选，但只要这条记录有「通过 / 驳回 / 取走」这种动作就该给）：在 descriptor 顶层加 `actions`，动作一律说部门的词，不许另造一套：

```json
{
  "actions": [
    {"key": "collect", "label": "已取走", "from": ["待取"], "to": "已取"},
    {"key": "return",  "label": "退回",   "from": ["待取"], "to": "退回", "note": true}
  ]
}
```

- `from` / `to` 必须是 `status_map` 里已有的词（`from` 是列表，可多起点头）；`to` 不能同时出现在 `from` 里——动作得让记录真的往前走。
- `"note": true` = 按这个动作必须写一句原因（驳回、退回一律加）。
- 最多 8 个；一个都不写就照旧，记录只能靠人改状态。
- 人在这条记录上能看到几个动作，取决于它当前状态落在哪个 `from` 里——AI 也是照这个读（`oams_read_entries` 每条都会带 `actions`）。

## 第五步：拼版面——用默认组合，不要问他选哪个模块

默认三块就够，绝大多数部门页照这个做：

- 录入：`progress_row`（一条一行的进度）或 `table`（信息多、纯记录）
- 卡点：`blocker_list`
- 汇总：`metric_grid` 或 `status_chart`，加 `note_block` 写一句怎么填

要放图就用 `image_block`（图片块）：一张图配一句说明。地址有两个来源——你写死的 `src`（只认 http/https 外链），或本页有字段映射到 `image_url` 时用那条记录自己的图；`fit` 取 `cover`（默认，裁切填满）或 `contain`（整图不出框）。取不到时页面显示「图片暂时取不到」的占位、不印地址。**别自己写 `<img>`，也别把图片地址塞进 `note_block`**。用法与硬规矩见 `docs/architecture/media-modules.md`。

有参考页时：**直接照抄它的模块结构**，只换字段、状态、文案、指标前缀，别自己重新设计。

两条死规矩：容器（`columns`/`rows`/`grid`/`card`/`tabs`/`divider`/`spacer`）只排版，**里头一个字都不能直接写**——要写话用 `note_block`；容器最多套两层（`columns` 里放 `card` 里再放叶子就是三层，会被拒）。

### 页面要分几段？用 `page_nav`（页内导航）

页面长了、想让人一眼看见有哪几段，就在最外层放一条 `page_nav`：**它下面写两到八张卡片，卡片标题就是左边栏里的项名，卡片内容就是那一段**——哪些段进导航由你定，框架不替你挑。

```json
{"key": "nav", "type": "page_nav", "children": [
  {"key": "todo", "type": "card", "params": {"title": "待处理"},
   "children": [{"key": "p1", "type": "progress_row"}]},
  {"key": "done", "type": "card", "params": {"title": "已处理"},
   "children": [{"key": "n1", "type": "note_block", "params": {"text": "这一段写一句说明。"}}]}
]}
```

规矩：整页只能有一条、只能放在最外层、每一项必须是一张卡片（2–8 项）；所有段落都在页面上（点栏里的名字是跳到那一段，不是切换），窄屏会把左边栏收掉、内容照样读完。`page_nav` 不占嵌套层级，所以「导航 > 卡片 > 行」仍是两层，不会被拒。

## 模块清单：31 个全在这（照着挑，别自己造）

先用 MCP 的 `list_modules` 读取当前目录、`composition` 组合指南和 `patterns` 页面范例，再按下面的清单写页面。组合指南会告诉你从哪一层开始、哪些模块适合录入/查看/汇总，以及不能怎样嵌套；范例展示常见模块组合，但字段、状态和指标仍要按部门需求声明。按某一层筛选时，组合指南和范例仍然完整返回。

分三层：**容器**只排版、不承载数据（里头一个字都不能直接写）；**录入块**会让页面出现填单区（一条记录里能填的部分）；**展示块**只读，画汇总、清单、详情、嵌入。嵌套最多两层，`columns > card > 叶子` 就三层、会被拒。

### 容器（8 个，只排版）

| `type` | 界面上叫什么 | 什么时候用 | 参数 | 注意 |
|---|---|---|---|---|
| `rows` | 行 | 从上到下堆几块 | `gap`（默认 `md`） | 最常用的外层 |
| `columns` | 分栏 | 并列放两三块 | `columns`（默认 2）、`gap` | 窄屏会并成一列 |
| `grid` | 网格 | 一组卡片等宽铺开 | `columns`（默认 3）、`gap` | 卡片多时用它 |
| `card` | 卡片 | 一块内容要个标题 | `title`（必填） | 标题只能来自参数，卡片里不能直接写话 |
| `tabs` | 标签页 | 一屏放不下、按标签分几页 | `labels`（必填）、`keys`（可选） | 切页整页刷新，地址记着 `?tab=` |
| `divider` | 分隔线 | 两段之间划一道 | `label`（可选） | 带字的线 |
| `spacer` | 留白 | 故意空一段 | `size`（默认 `md`） | 不承载任何数据 |
| `page_nav` | 页内导航 | 页面长、要一条左栏目录 | 无 | 子节点只能是 `card`，2–8 项；整页一条、放最外层 |

### 录入块（8 个，会让页面出现填单区）

| `type` | 界面上叫什么 | 什么时候用 | 参数 | 注意 |
|---|---|---|---|---|
| `progress_row` | 进度行 | 一件事的推进：标题、状态、进度值、备注、依据 | `title`（可选） | 默认组合里的主力 |
| `table` | 明细表 | 多行明细，列由你定 | `columns`（必填，`[{"key","label"}]`）、`rows`（1–5，默认 1）、`title` | 一屏最多 5 行 |
| `timeline` | 里程碑 | 一件事的几个节点 | `title` | 节点显示记录自己的 `due_at`，没填写「未排期」；下面带「加一个节点」的入口 |
| `blocker_list` | 阻塞清单 | 卡点与要拍板的事 | `title` | 卡住要能写清卡在哪、在等谁 |
| `metric_input` | 数值录入 | 一个带单位的数，进部门汇总 | `unit`（必填）、`title` | 单位写参数，别写进标题 |
| `evidence_gallery` | 证据区 | 图片 / 附件证据 | `title` | 不进公司汇总；只读视角照旧显示 |
| `image_block` | 图片块 | 一张图配一句说明 | `src`、`caption`、`fit`（`cover` 默认 / `contain`） | 地址只认 `http(s)://` 外链与本站相对地址（如 `/images/<id>`）；取不到显示占位、不印地址；别自己写 `<img>` |
| `sub_list` | 子表 | 一条主记录里的多行明细，整张表一次提交 | `store_key`（必填）、`fields`（必填，2–6 列 `{key,label,type}`；`type` 为 `text` / `number` / `money` / `date` / `enum`）、`max_rows`（默认 20，1–50）、`columns`（省略时按 fields 数夹至 2–6；显式 2–6 且不超过 fields 数） | 存入本页 `display_only` 字段；每行必填；`enum` 必须有非空 `options`；全表先校验再写入，任一行不合格整次不落库；不进汇总与条件提醒；详见契约 §1 的 `sub_list` 说明 |

### 展示块（15 个，只读）

| `type` | 界面上叫什么 | 什么时候用 | 参数 | 注意 |
|---|---|---|---|---|
| `metric_card` | 指标卡 | 一个平台指标的真实数字 | `metric_key`（必填）、`span`（默认 1） | 指标前缀由页面 `metrics` 定 |
| `metric_grid` | 指标网格 | 一组指标并排 | `metric_keys`（必填）、`columns`（默认 3） | 汇总区首选 |
| `flow_strip` | 流程条 | 流程各段的计数 | `metrics`、`labels`、`title` | 只写标签也能把阶段摆出来，数字留空写「—」 |
| `status_chart` | 状态分布 | 四态分布图 | `dimension`（默认 `status`）、`title` | 按 `planned / in_progress / blocked / done` 分 |
| `rank_list` | 排行榜 | 按一个指标排 TOP N | `metric_key`（必填）、`limit`（默认 5）、`title` | 只认 `rank.<指标>.<标签>` 形状的聚合键；部门自己 emit 的指标排不出来（2026-11-02 实测） |
| `activity_feed` | 动态流 | 按上报时间倒序 | `limit`（默认 10）、`title` | |
| `record_list` | 记录列表 | 把这一页已提交的记录列出来 | 见下 | 清单页就用它 |
| `record_detail` | 记录详情 | 一条记录的全部字段 | `fields`、`title` | 从列表点一行整页打开 `?record=<id>`，它显示那一条 |
| `note_block` | 说明块 | 纯文字说明 | `text`（必填） | 容器里要写字就靠它 |
| `steps` | 步骤条 | 这一页的流程走到哪一步 | `steps`（必填，2–6 项）、`current`（从 1 数起，默认 1） | 纯声明、不读记录数据 |
| `board` | 看板 | 把这一页的记录按一个字段分列排开，一列一种状态 | `group_by`（必填：状态字段或选项字段的 key）、`fields`（卡片上留哪几个字段，默认只留标题） | 空列也画出来（列里写「没有」）；最多排最近 200 条，超了页尾写一句；整张卡可点，点开看详情 |
| `notice_rule` | 条件提醒 | 条件满足才出现的一条提醒，点开就是那几条 | `field`（数字/金额/日期字段 key，与 `age_hours` 二选一）、`age_hours`（距上报超过多少小时）、`op`（`gt`/`lt`/`eq`/`ne`）、`value`（比多少）、`status_in`（只在这些状态里算）、`text`（必填，含 `{count}`）、`tone`（`warn` 默认 / `info`）、`limit`（默认 3） | 条数为 0 时整块不画；条数是全量、名单只列 `limit` 条；取数与记录列表同一处，只看本人的视图也跟着算 |
| `lookup_box` | 查件框 | 输单号就地查出这一页的那条 | `key_field`（默认 `order_no`）、`label`、`title` | 只查本页，不跨页不跨部门；不进汇总、只读视角整块不画 |
| `external_lookup` | 外部查询 | 按关键词查运维已登记的只读数据 | `source`、`sections`（1–6 个不同分区，按顺序显示）、`label`（可选） | 先向运维确认来源、分区和适用页面。启用后由服务端查询，页面不能指定地址、方法或凭据。 |
| `embed_frame` | 嵌入系统 | 把部门已有的系统整块挂进来 | `url`（必填）、`title`（最多 40 字）、`height`（最小 320，不写就撑满） | 只认完整的 `https://` 地址；本站页面不许这样嵌 |

### `record_list` 的三个开关（清单页全靠它）

- `filter`：填**字段 key 的列表**，比如 `["dept", "kind"]`——每个字段出一个下拉，选项取库里这个字段真出现过的值（最多 20 个）。字段 key 必须是这一页 `fields` 里声明过的。
- `search`：`true` 就出一个搜索框，按**标题**搜。
- `action`：`true` 才在每行给动作按钮——按钮来自页面顶层的 `actions`（谁当前状态落在动作的 `from` 里，谁就看得见那颗按钮）。**页面没配 `actions` 就没有按钮**，别只开这个开关。
- 另外三个：`sort` 取 `reported_at_desc`（默认）/ `reported_at_asc` / `title_asc`；`page_size` 5–50（默认 10）；`show_mine` 给一个「只看我的」开关；`fields` 选要露哪几列。
- 多个列表或看板要复用同一口径时，在页面顶层 `queries` 按名称声明 `{fields, filter, search, sort, page_size, show_mine}`，然后在 `record_list` 或 `board` 的 `params.query_key` 写这个名称。旧页面仍可直接在模块参数里声明。

**`record_list` 与 `record_detail` 是一对**：列表里点一行，整页打开 `?record=<id>`；同一页放一块 `record_detail`，它就显示那一条的全部字段（`fields` 选露哪些）。没放 `record_detail`，点行就没有落点。

## 第六步：写成 JSON（别写 YAML）

工作台只收 JSON。你是 AI，直接产出 JSON，不需要转换工具、也不需要让人去转。

```json
{
  "schema_version": "0.2",
  "interface_id": "travel-request",
  "name": "差旅申请",
  "org_unit_code": "OA",
  "position_codes": ["OA_LEAD"],
  "capabilities": ["entries:write", "entries:read:dept", "aggregate:read:dept"],
  "modules": [
    {"key": "board", "type": "columns", "order": 1, "params": {"columns": 2, "gap": "md"},
     "children": [
       {"key": "left", "type": "card", "order": 1, "params": {"title": "本周申请"},
        "children": [
          {"key": "rows", "type": "progress_row", "order": 1, "module_version": "^1.0",
           "source_fields": ["subject", "stage", "progress", "blocker", "approval_no"],
           "aggregatable": true},
          {"key": "blockers", "type": "blocker_list", "order": 2, "module_version": "^1.0",
           "source_fields": ["subject", "blocker", "owner"], "aggregatable": true}
        ]},
       {"key": "right", "type": "card", "order": 2, "params": {"title": "汇总"},
        "children": [
          {"key": "spread", "type": "status_chart", "order": 1, "module_version": "^1.0",
           "source_fields": ["stage"], "params": {"dimension": "status"}},
          {"key": "howto", "type": "note_block", "order": 2, "module_version": "^1.0",
           "params": {"text": "每笔一条；有卡点就写清卡在哪、在等谁"}}
        ]}
     ]}
  ],
  "fields": [
    {"key": "subject", "label": "申请事由", "type": "text", "required": true,
     "map_to": "title", "aggregatable": true, "example": "深圳客户回访"},
    {"key": "stage", "label": "状态", "type": "enum", "required": true, "map_to": "status",
     "aggregatable": true, "options": ["待批", "已批", "卡住", "已回来"], "example": "已批"},
    {"key": "progress", "label": "进度", "type": "percent", "required": false,
     "map_to": "progress_value", "aggregatable": true, "example": "60"},
    {"key": "blocker", "label": "卡在哪", "type": "text", "required": false,
     "map_to": "blocked_reason", "aggregatable": true, "example": "等财务预支"},
    {"key": "owner", "label": "等谁批", "type": "text", "required": false,
     "map_to": "needs_decision", "aggregatable": true, "example": "财务部负责人"},
    {"key": "approval_no", "label": "审批单号或链接", "type": "text", "required": true,
     "map_to": "evidence", "aggregatable": true, "example": "OA-2026-1031"}
  ],
  "status_map": {"待批": "planned", "已批": "in_progress", "卡住": "blocked", "已回来": "done"},
  "rules": {"evidence_required": true, "blocked_requires_reason": true},
  "meta": {"author_position_code": "OA_LEAD", "version": 1,
           "visibility": "department", "review": {"status": "draft"}}
}
```

必须换成你自己的：`interface_id`（新页编号）、`name`、`org_unit_code`、`position_codes`、`meta.author_position_code`——这四个是「这一页属于谁」的印记，照抄别人的等于做出一页挂错部门的残页。

## 字段类型一览（`fields[].type`，写错要在保存时被拒）

| type | 值 | 录入 | 只读 |
|---|---|---|---|
| `text` | 任意文本 | 文本框 | 原文 |
| `number` | 数字串 | 数字框 | 原文 |
| `percent` | 0–100 整数串 | 数字框（不超过 100） | 原文 |
| `date` | `YYYY-MM-DD` | 日期框 | 原文 |
| `enum` | 选项之一 | 下拉（`options`） | 原文 |
| `link` | http/https/mailto 地址 | 地址框 | 链接 |
| `file` | 文件说明 | 文本框 | 原文 |
| `member` | `member_id`（系统给，不是编号） | 在岗成员下拉，显示「名字（编号）」 | 成员名；查不到画 `—`，不印编号 |
| `multi_enum` | 逗号分隔的选项串（`红,蓝`） | 一组复选框（`options` 必填） | 每个值一枚标签 |
| `money` | 非负数字串、最多两位小数；`params.currency` 缺省 `CNY` | 数字框（0.01 步进） | `¥1,200.00` |
| `bool` | `"true"` / `"false"` | 开关 | 是／否 |
| `email` | 邮箱地址 | 邮箱框 | 原文 |
| `phone` | 电话（数字、空格、+、-、括号） | 电话框 | 原文 |
| `auto_no` | 系统自动编号 | 提交后生成，不显示输入框 | 原文 |
| `relation` | 目标页记录 ID | 目标页记录下拉 | 目标记录标题；找不到显示「—」 |

三条容易踩的：

- `multi_enum` 的选项里**不能有逗号**（值用逗号分隔，拆不回来），也不能重名；不过这两条在保存时就会报错。
- `money` 的币种只收三位大写代码（`CNY/USD/EUR/JPY/HKD/GBP`），写 `rmb` 会被拒。
- 成员、多选、金额这些值交上来时服务端会校验，报错是一句人话（例如「「负责人」要选一位在岗成员」）；你不用在前端做校验，也没有前端可写。

## 第七步：能力与指标

`capabilities` 没声明就没有权限。能写的只有七条：`entries:write`（填数据）、`entries:read:dept`（看本部门条目）、`entries:read:self`（只看自己填的）、`aggregate:read:dept`（本部门汇总）、`aggregate:read:company`（进公司汇总）、`entries:link:work_item`（挂到工作项）、`export:dept`（导出本部门条目）。常见组合是前三条；要导出入口就额外声明 `export:dept`。

**`export:dept` 可以声明**，声明了才有导出入口。边界：只能导自己部门、只导在册条目；页面含敏感字段会整页拒绝导出；每次导出会留审计。

要指标就自己 emit，命名必须是 `dept.<本部门CODE>.<名字>`：

```json
[
  {"metric_key": "dept.OA.blocked_count", "mode": "emit", "agg": "count",
   "from_field": "stage", "where_status": "blocked"}
]
```

绑定只认七个键：`metric_key`/`mode`/`agg`/`from_field`/`where_status`/`label`/`unit`。筛选一律用 `where_status`，值只能是 `planned`/`in_progress`/`blocked`/`done`，部门自己的词先在 `status_map` 里映射。

## 第八步：自检——按错误码改，不要猜

调 `oams_check_descriptor`（有票时同步真站点校验，还能查到部门/岗位是否真存在）。报错都带码，照着改：

| 码 | 意思 | 怎么改 |
| --- | --- | --- |
| `FIELD_UNMAPPED` | 字段没定去处 | 给 `map_to`；对不上标准名就用 `display_only` + `aggregatable:false` |
| `STATUS_UNMAPPED` | 有状态词没映射 | 补进 `status_map`，或从 `options` 里删掉这个词 |
| `METRIC_UNDEFINED` | 引了不存在的指标 | 本页 emit 一个 `dept.<CODE>.<名>`，或改成引用目录里有的平台指标 |
| `CAPABILITY_ESCALATION` | 声明了词表外的能力 | 只用那七条 |
| `CAPABILITY_NOT_IMPLEMENTED` | 写了当前版本还没实现的能力 | 删掉那个没实现的能力 |
| `MODULE_NOT_WHITELISTED` | 模块名不在白名单 | 只用那 31 个（8 容器 / 8 录入 / 15 展示） |
| `LAYOUT_TOO_DEEP` | 容器套太深 | 最多两层：容器里放容器，叶子在第二层 |
| `DATA_RULE_VIOLATION` | 数据对不上 | 看它写的路径：部门码/岗位码不存在、字段重复、`display_only` 却 `aggregatable:true` |

改到通过为止。不要用「把报错的那条删掉」当解决办法——删除会让缺口换个地方冒出来。

## 第九步：提交，然后自己回读

`oams_submit_page` 建新页要三样：`slug`、`name`、`descriptor`（只给 `interface_id` 是给已有草稿补送审）。提交后：

1. 回读一次状态（工具返回里带 `status`），**不要凭「成功了」三个字下结论**；报出来的是 `pending`、不是「已通过」，就这么说：「已经提交，等审核通过就上线」。
2. 说清一件事：审核要点的是**两版之间的差异**，不是整页重看；`pending` 期间旧版照常能用，不会中断部门干活。

## 第十步：人试填之后

他会说「这个字段太多」「这条我填不下去」。做法：只改他指出的那一处，改完自己再跑一遍自检再提交；**不要顺手加字段、不要顺手改版式**——他没提的地方改了，退回的差异会变大，人更难签。

## 必须停下来找他：只有三件事

说一句话加一个点哪就行，不解释原理、不布置作业：

1. **部门或岗位在系统里还没有**：`[DATA_RULE_VIOLATION] org_unit_code: unknown department 'OA'`。你要说：「系统里还没有 OA 这个部门（岗位 OA_LEAD 也一起缺），请管理员在「部门与岗位」里建一下，建好我立刻接着做。」
2. **要碰别的部门的数据**：你的票只在授权范围内有效。你要说：「这需要 XX 部把那一页开成「可作参考」，或者给我那边的权限——权限管理员点一下就行。」
3. **要看别人已经填过的内容**：参考权只给页面定义，不给条目。你要说：「那一页只开了「可作参考」，看不到里面填了什么；要看得请他们开「可查看」。」

## 硬边界（碰了就是事故）

- 你永远不能自己批自己：拿不到 `plugin:approve`，设计上做不到。
- 你不能自己造工作项（`POST /v1/work-items` 对票是关的）——只能在已有的工作项上填。
- 管理面（部门、成员、授权、审计）对票一律 403。
- 参考权只读定义，读条目 403。
- 不要直连数据库、不要绕过工具改库；验收一律看页面和接口的实际状态。

## 反面模式

- 给人布置作业：让他先建部门、先读契约、先学 JSON——他不需要，你做。
- 跟他讲术语：说「descriptor 里 metrics 加一条 emit」等于没说；说「我会加一个『卡住多少条』的数字」。
- 拿他的话当字段名却把 `label` 写成英文：界面是给部门同事看的。
- 在容器里硬塞文字、把备注写成字段外的段落：都会被拒或看不见。
- 只做漂亮表单不映射字段：汇不进公司看板，这一页等于没做。
- 把进度挂在人名上：换人即断，责任人写岗位。
- 依据写「已确认」这种主观话：不可信，比没有更危险，要单号/链接/时间。
- 提交完说「已上线」：它还在待审，说清楚。
