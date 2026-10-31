# OAMS 中性演示页：三个部门、四张页面、四种形态

> 只出方案，不动代码、不碰 `data/`。派活：2026-11-02（界面）。
> 依据：`docs/architecture/p0-interface-contract.md`（§1 模块注册表、§3 descriptor v0.2、§5 标准字段）、`app/oams/modules.py`（20 个白名单 key，逐个核过）、`app/oams/descriptor.py`（校验真规则）、`docs/design/design-system-v1.md`（§6 模块层）。
> 数据来源一句话：**全是脚本灌进去的种子数据**，没有一条来自真实系统对接（商品数据中心那套正在拆，本轮演示页一条都不依赖它）。

---

## 0. 一页纸

| 页面 slug | 部门 | 形态 | 谁一眼看懂 | 模块（白名单） | 页面上有几样东西 |
| --- | --- | --- | --- | --- | --- |
| `ops-weekly` | 运维 `OPS` | **汇报** | 运维负责人 10 秒看出本周剩几件没做完、卡在谁那 | `rows` `divider` `progress_row` `columns` `status_chart` `blocker_list` `evidence_gallery` | 事项进度行 + 四态分布 + 卡点清单 + 依据 |
| `ops-campaign-schedule` | 运维 `OPS` | **展示** | 任何人（含外部门）一眼看出今天谁值班、找谁 | `rows` `card` `table` `divider` `note_block` | 5 行排期表 + 交接约定；**无任何指标** |
| `fin-expense-ledger` | 财务 `FIN` | **工具（录入）** | 财务经办一眼看出本月报了多少、还差哪张凭证 | `rows` `table` `metric_input` `status_chart` `divider` `note_block` | 5 行报销明细 + 本月合计数值 + 状态分布 |
| `ga-parcel-lookup` | 行政 `GA` | **工具（查询）** | 收件人一眼看到自己那单到没到、去哪取 | `rows` `table` `status_chart` `note_block` | 5 行快递台账 + 待取/已取分布 + 取件指引 |

四张页面的差别不在配色，在**读者进来要干什么**：汇报页是「看进度」、展示页是「查今天谁在」、录入页是「填一条」、查询页是「找一单」。

**可见性**：除 `ops-campaign-schedule` 是 `public`（因此要走一次真实公司终审），其余三张都是 `department`（本部门可见）。

---

## 1. 三条先决判断（决定了后面所有选型）

**① 展示类模块只剩三件能用，另外四件随商品中心一起作废。**
`metric_card` / `metric_grid` / `rank_list` / `flow_strip` 的参数是 `metric_key` / `metric_keys`，而契约 §2 与 `descriptor.py:410` 明确「display 模块只能引用 **platform** 指标」。后端拆 `metrics._PLATFORM`（11 条平台指标）之后，这几个 key 全部落到 `METRIC_UNDEFINED`，页面上就是一格「指标暂不可用」。**所以本轮四张页面一个展示类指标模块都不用**，能在画面上看到的数字只来自两种合法来路：接口侧 `dept.<CODE>.*`（部门 emit 指标，`metric_input` 产出）和四态聚合（`status_chart`）。

**② 每张页面都能被汇总，因为 title / status / evidence 三个字段都映射了。**
`descriptor.py:647` 的 `_check_aggregate` 只要求这三个 map_to 出现（映射到或由模块产出即可），这是「管理员能读懂一行」的最低线。四张页面都满足，**证据列一律映射 `evidence`**（单号、凭证号、交接单号本身就是证据）。

**③ 「一条命令灌进去」= 复用现成的两个幂等脚本，不写迁移、不改表。**
`scripts/load_department_data.py`（走 API 建部门/岗位/员工/授权，`--apply` 才写）与 `scripts/seed-live-interface.py`（校验 descriptor → 归档旧版 → 启用新版，幂等）。页面本身是 `oams.interfaces` 里的一行 descriptor JSON，**没有任何 DDL**。

---

## 2. 三个部门与三个岗位

| 部门 | `org_code` | 岗位 | `position_code` | 负责人账号（种子） |
| --- | --- | --- | --- | --- |
| 运维部 | `OPS` | 运维负责人 | `OPS_LEAD` | `OPS001` 王运维（示例名，非真人） |
| 财务部 | `FIN` | 财务负责人 | `FIN_LEAD` | `FIN001` 李财务 |
| 行政部 | `GA` | 行政负责人 | `GA_LEAD` | `GA001` 张行政 |

- 三个部门挂在已 bootstrap 的公司节点下（`parent_code` 用公司那个 `org_code`，灌数据时从库里查，不写死）。
- 每个部门只要一个岗位、一个人。**演示页的作者就是这个人**（`meta.author_position_code`），不是 ADMIN001 —— 否则「部门负责人通过就上线」那条链路演示不出来。
- 员工姓名用「王运维 / 李财务 / 张行政」这种一眼假的名字（前人踩过：截图里出现张伟/李娜就会被当成真人数据）。

---

## 3. 四张页面

统一约定（下面每张不再重复）：

- `schema_version: "0.2"`；`capabilities: ["entries:write", "entries:read:dept", "aggregate:read:dept"]`，**不带 `aggregate:read:company`**（带它就要走公司终审，演示页没必要把审批链路卡在自己身上）。
- `meta.visibility: "department"`，`meta.review.status: "draft"`（启用时由系统写批准副本，作者不手写）。
- 容器参数只写在 `params` 里，叶子可平铺；**容器嵌套最多两层**（`CONTAINER_DEPTH_LIMIT = 2`，叶子不计层）。
- `rules.evidence_required`：汇报页与录入页 `true`，展示页与查询页 `false`（值班表、快递台账不能逼人填证据）。
- 三档断点（模块层，`oams-modules.css:136-156`）：**>1100 按声明列数；900–1100 最多 2 列；<900 单列**。页面外壳内容宽：1440 → 1249、1024 → 833、768 → 609；模块板 1440 时 736（内容 704）。

### 3.1 `ops-weekly` —— 运维周报（汇报）

**形态**：一周一张，进来先看「还剩几件没做完」，再看「卡在谁那」。读者是部门负责人和公司层看进度的人。

**字段**

| key | 标签 | 类型 | `map_to` | 必填 | 示例 |
| --- | --- | --- | --- | --- | --- |
| `title` | 本周事项 | text | `title` | ✔ | 机房机柜巡检 |
| `state_word` | 状态 | enum | `status` | ✔ | 进行中 |
| `progress` | 完成度 | number | `progress_value` | | 60 |
| `note_text` | 这次做了什么 | text | `note` | ✔ | 完成 3 台交换机固件升级 |
| `evidence_ref` | 依据（单号/文件名） | text | `evidence` | ✔ | 巡检记录 OPS-2411 |
| `blocked_reason` | 卡在哪、在等谁 | text | `blocked_reason` | | 等机房审批，IT 承诺周三 |

`status_map`: 计划中 → `planned`；进行中 → `in_progress`；被卡住 → `blocked`；已完成 → `done`。

**模块树**（缩进即嵌套）

```yaml
- rows                                   # 1 层容器
  - divider  {label: 本周在推的事}
  - progress_row  source_fields: [title, state_word, progress, note_text, evidence_ref]
  - columns  {columns: 2}                # 2 层容器
    - status_chart    source_fields: [state_word]  params: {dimension: status}
    - blocker_list    source_fields: [title, blocked_reason]
  - divider  {label: 依据}
  - evidence_gallery  source_fields: [title, evidence_ref, note_text]
```

**指标**：`dept.OPS.weekly_done`（`mode: emit`、`agg: count`、`from_field: state_word`、`where_status: done`）——只在部门汇总里露脸，不进公司汇总。

**三档**：1440 内容 1249、模块板 736/704，`columns 2` = 状态分布与卡点清单并排（各约 345）；1024（833）仍在 2 列；768（609）塌成单列，顺序不变（进度行 → 分布 → 卡点 → 依据）。`status_chart` 在 768 下四态条各约 130，不横向滚动。

**数据从哪来**：种子给 5 条事项（3 条已完成、1 条进行中、1 条被卡住），`evidence_ref` 全是「OPS-24xx」这种月流水号；`load_department_data.py` 的 `reports` 段给本周两条填报。

### 3.2 `ops-campaign-schedule` —— 本周排期 / 值班表（展示）

**形态**：**纯信息呈现，一个指标都没有**。谁今天值班、几点、找谁，进来看表就行；数据由运维负责人一次录 5 行放那儿。

**这张是四张里唯一 `visibility: "public"` 的**（2026-11-02 拍板）：它的价值就是「外部门也看得见今天谁值班」。因为公开，启用那一刻会触发公司终审（判据 ①），所以它不走 `seed-live-interface.py`，走一遍真实审批流程（步骤见 §4）。

**字段**

| key | 标签 | 类型 | `map_to` | 必填 | 示例 |
| --- | --- | --- | --- | --- | --- |
| `day` | 日期 | text | `planned_at` | ✔ | 周一 11-03 |
| `owner` | 值班人 | text | `display_only` | ✔ | 王运维 |
| `title` | 事项 | text | `title` | ✔ | 早班巡检 + 告警值守 |
| `state_word` | 状态 | enum | `status` | ✔ | 已交接 |
| `handover_ref` | 交接单号 | text | `evidence` | | HO-1103-A |

`status_map`: 待值班 → `planned`；值班中 → `in_progress`；已交接 → `done`。

**模块树**

```yaml
- rows
  - card  {title: 本周排期}
    - table  {columns: [day, owner, title, state_word, handover_ref], rows: 5}
                                # card 是第 1 层，table 是叶子
  - divider  {label: 交接与顶班}
  - note_block  {text: 交接在 18:00 前完成；顶班请提前在群里换，并把交接单号补到上一行。}
```

注意 `table` 是**录入模块**（`layer: input`），行数上限 5（`rows` 参数 1–5，满 5 行模板会自己提示「超过请拆成多个表」）。展示页的「纯展示」指的是**读者只看不填**，数据仍由负责人从这 5 行录进去 —— 这是契约里唯一的多行排版件，没有只读表。

**指标**：无。刻意不挂 emit，因为「排期」不是可汇总的度量。

**三档**：1440 五列表头（日期 130 / 值班人 110 / 事项 260 / 状态 90 / 单号 110）合计 700，正好落在 704 内；1024（减内距约 788）五列等比压缩、事项列优先让宽；**768 五列挤**，处理办法是表头缩字（「日期 / 人 / 事项 / 状态 / 单号」）+ 单号列允许换行，不做横向滚动、也不藏列（藏了读者就以为没这栏）。

**数据从哪来**：种子 5 行（周一到周五），交接单号 `HO-1103-A` 这种编造号。**不是排班系统对接**。

### 3.3 `fin-expense-ledger` —— 报销明细台账（工具 · 录入 + 汇总）

**形态**：财务经办进来填一条报销、顺眼看到本月报了多少；负责人看的是「还差哪张凭证」。

**字段**

| key | 标签 | 类型 | `map_to` | 必填 | 示例 |
| --- | --- | --- | --- | --- | --- |
| `date` | 发生日期 | text | `completed_at` | ✔ | 2026-11-02 |
| `title` | 科目 | text | `title` | ✔ | 差旅 · 高铁票 |
| `amount` | 金额（元） | number | `amount` | ✔ | 553.00 |
| `voucher` | 凭证号 | text | `evidence` | ✔ | FP-20261102-014 |
| `state_word` | 状态 | enum | `status` | ✔ | 待打款 |
| `note_text` | 备注 | text | `note` | | 月底统一寄回原件 |

`status_map`: 待审 → `planned`；待打款 → `in_progress`；已打款 → `done`。

**模块树**

```yaml
- rows
  - table  {columns: [date, title, amount, voucher, state_word], rows: 5}
  - metric_input  {unit: 元}  source_fields: [title, amount]   # 「本月合计」一个数
  - columns  {columns: 2}
    - status_chart  source_fields: [state_word]  params: {dimension: status}
    - note_block    {text: 单笔 ≥ 5000 元要附部门负责人签批；原件月底寄回，扫描件先传凭证号。}
```

`metric_input` 是**唯一能把部门数字变成指标**的合法入口（`produces: metric_value`、可汇总）：「本月合计」填进去，部门汇总里就有 `dept.FIN.expense_total`。

**指标**：`dept.FIN.expense_total`（`mode: emit`、`agg: sum`、`from_field: amount`）。不进公司汇总。

**三档**：1440 五列表（日期 120 / 科目 210 / 金额 110 右对齐 / 凭证 150 / 状态 100 ≈ 690）；768 下金额列右对齐保留、凭证列收窄到 110、科目列换行，`metric_input` 与 `status_chart` 单列堆叠。

**数据从哪来**：种子 5 条（1 条已打款、2 条待打款、2 条待审），金额与凭证号全编造；**不是财务系统对接**，也没有任何真实发票号。

### 3.4 `ga-parcel-lookup` —— 快递代收台账（工具 · 查询）

**形态**：老大原话是「一个输入框查单号出结果」。**这一条得如实说：20 个白名单模块里没有查询/搜索件**，`MODULE_REGISTRY` 的 20 个 key 是 7 容器 + 6 录入 + 7 展示，没有任何一个能「输入关键词 → 返回一行」。所以拆成 A / B 两条路，A 是今天能灌的，B 要批。

**A（本轮做这个）**：快递代收台账 —— 5 行表格，按单号用浏览器页内查找找自己那单。

| key | 标签 | 类型 | `map_to` | 必填 | 示例 |
| --- | --- | --- | --- | --- | --- |
| `title` | 收件人 | text | `title` | ✔ | 3F-12 工位 |
| `parcel_no` | 单号 | text | `evidence` | ✔ | SF1234567890 |
| `state_word` | 状态 | enum | `status` | ✔ | 待取 |
| `arrived` | 到件日 | text | `completed_at` | ✔ | 11-02 |
| `note_text` | 备注 | text | `note` | | 前台 A 柜 |

`status_map`: 待取 → `planned`；已取 → `done`；退回 → `blocked`。

**这里有一处必须说清**：最初我把「单号」当行标题、收件人映射 `display_only`，`validate_descriptor` 直接报 `[FIELD_UNMAPPED] aggregate: no field maps to 'evidence'`。不是写法问题，是契约要求每页都有证据字段。所以定成 **「收件人是这一行的标题、单号是这一行的证据」** —— 对台账来说也确实是这个语义（一行一条「谁的快递」，单号是凭证）。

```yaml
- rows
  - table  {columns: [title, parcel_no, state_word, arrived, note_text], rows: 5}
  - columns  {columns: 2}
    - status_chart  source_fields: [state_word]  params: {dimension: status}
    - note_block    {text: 前台取件 09:00–18:30（午休 12:00–13:30 不办）；超过 7 天未取退回寄件人。}
```

**指标**：`dept.GA.parcel_pending`（`mode: emit`、`agg: count`、`from_field: state_word`、`where_status: planned`）——「还有几件没人取」，这是行政最想看的一个数。

**三档**：1440 五列（收件人 130 / 单号 210 / 状态 90 / 到件日 100 / 备注 140 ≈ 670）；768 单号列等宽字体、收件人列只留工位、备注收窄，不横滚。

**数据从哪来**：种子 5 条编造单号（`SF1234567890`、`YT9876543210` 这种一眼假的），收件人用「3F-12 工位 / 2F-08 工位」这种不带人名的写法（截图要公开，就别给真人名留位置）。

**B（已立项为「下一件功能」，本轮不写代码）**：2026-11-02 负责人拍板——老大举的例子就是「快递查询小工具」，只有台账没有查询框，演示不到位，所以 `lookup_box` 单独立一笔。这里先把形态定下来（半页，够开工即可）。

- **一处输入**：单号全号或后 6 位，placeholder「输入单号后 6 位，回车查」；回车即查，不设「查询」二级菜单。
- **一个结果区，三态**（都在同一个模块里，不靠外层容器拼）：

  | 态 | 画面 | 文案 |
  | --- | --- | --- |
  | 未输入 | 输入行 + 一行灰字 | 输入单号后 6 位即可查这单到没到。 |
  | 命中 | 一张只读小卡：单号 / 状态 / 到件日 / 取件点，状态用四态徽章 | —— |
  | 查无此件 | 一句话 + 一条去处 | 这台里没有这个单号。它可能还在路上，或者已经退回寄件人。 |

  还要区分「查无此件」与「本页还没有任何条目」：前者是查了没有，后者是空态（「台账还没登记任何快递」），两句话不能混。
- **容器选型：一个叶子模块，外面不再套 `card`**。理由：模块自带输入行 + 结果区，套上 `card` 就是「框里的框」，卡片那圈 18 圆角会把焦点吃掉；外层只用 `rows` → [`lookup_box` , `note_block`（取件指引）]，容器 1 层 + 叶子，符合 `CONTAINER_DEPTH_LIMIT = 2`。
- **无指标**：`aggregatable: false`，不产出任何 `dept.*` 指标，不进汇总——查询不是度量。
- **内部几何**（照设计规范，不新造档）：输入 30 高 / 内距 0·12 / 圆角 18，按钮 30 高 / 999 胶囊；输入↔按钮 8（行内），输入行↔结果区 16（块），结果卡内距 16、圆角 18，空态只有一行字走 8。
- **交互**：站内已有 htmx，`GET /interfaces/{id}/lookup?q=` 返回 partial，结果区 `aria-live="polite"`；**不加前端构建链**。
- **数据源**：只查**本页**已上报的条目（`oams.entries` 里属于这页的行），不跨页、不跨部门。所以它与台账共存而不是替代：台账一眼看全部，查询框只看一单。
- **要动的契约面**（要后端一起，本轮只登记）：`MODULE_REGISTRY` 加一个 key（layer 我倾向 `input`——它是「读者输入」不是「部门上报」，所以必须显式写 `aggregatable: false`）；`descriptor.py` 参数校验；`render.py` 分支 + 新模板 `modules/lookup_box.html`；`static/oams-modules.css` 一节；`web.py` 加一个 partial 路由（不在我写区）。
- **三档**：1440 输入行长 420 + 按钮 96，结果卡与输入行同宽左对齐；1024 输入 380；768 输入满宽、按钮跟在同一行右侧，结果卡单列不横滚。

---

## 4. 一条命令灌进去（不写迁移、不动表）

```sh
set -a; . ./.env; set +a          # 取 OAMS_DATABASE_URL（55433 开发库）

# 1) 三个部门 + 三个岗位 + 三个负责人 + 授权（幂等，先 --apply 前可空跑）
.venv/bin/python scripts/load_department_data.py data/neutral-demo-departments.json --apply

# 2) 三张「仅本部门可见」的页面直接灌（幂等：重跑会归档旧版、启用新版）
for d in ops-weekly fin-expense-ledger ga-parcel-lookup; do
  .venv/bin/python scripts/seed-live-interface.py "data/neutral-demo-$d.json"
done

# 3) ops-campaign-schedule 不进这个循环：它要 public，必须走一遍真实审核
#    OPS001 建页并提交 → 部门初审通过 → 公司终审通过 → 启用（详见下一段）
```

- 建议再包一层 `scripts/seed-neutral-demo.sh` 把 1) 与 2) 收成**一条命令**（`scripts/` 不是我的写区，归后端/负责实施的人）；3) 那一步是人工走审核，脚本**故意不代劳**。
- `data/neutral-demo-*.json` 五个文件（1 个部门档 + 4 个 descriptor）**由后端下一批落盘**，本文只给内容规格；我不先改 `data/`。
- 全程无 DDL：部门/岗位/员工走 API，页面是 `oams.interfaces` 的一行；`seed-live-interface.py` 自己调 `validate_descriptor`，不合规直接 `SystemExit`，不会灌进半截数据。
- **可见性分两路（2026-11-02 拍板）**：`seed-live-interface.py` 的 INSERT 写死 `visibility = 'department'`，所以**三张走 seed**（`ops-weekly`、`fin-expense-ledger`、`ga-parcel-lookup`），进页面时就是「仅本部门可见」。
- **`ops-campaign-schedule` 不走 seed，走真实审批链路**（要 public 就不能绕）：OPS001 在 `/departments/{OPS}/new` 新建这张页并提交 → 部门初审通过 → 因为 `meta.visibility: "public"` 触发公司终审（`review.needs_company_review()` 的第 ① 条）→ 公司层通过 → 启用。执行时逐条核 **slug**，**不按屏幕文字点**；点完立刻查库确认改的是 `ops-campaign-schedule` 那一行（前人按卡片外层文字定位，误批过别的页）。
- 顺带说明：`meta.visibility` 只是意向，批准与提升是启用那一刻系统写的（`_activate_page`）；所以草稿与待审期间它对外仍是 `department`。

---

## 5. 四条结论（2026-11-02 负责人拍板）

1. **快递页走 A，`lookup_box` 立为下一件功能**。—— 理由：别为演示卡住数据；但只有台账没有查询框，演示不到位（形态已写成 §3.4 那半页，本轮不写代码）。
2. **`ops-campaign-schedule` 走 `public`，走真实公司终审；其余三张留 `department`**。—— 理由：这页的价值就是外部门也看得见今天谁值班，审批链路本身也是要给人看的东西。**不许改 seed 脚本来绕审批**，改成灌完切身份真点一次（步骤见 §4）。
3. **展示页接受「负责人录、别人看」**，不新增只读表模块。—— 理由：只读表已在 V2 待办里，等真有数据再议。
4. **四张都不带 `aggregate:read:company`**。—— 理由：公司汇总那面刚随商品中心一起拆掉，不要马上编一个假的回来。

---

## 6. 灌完的验收清单

- **四个 descriptor 草稿已经在本地跑过 `validate_descriptor`**（不落库、不写 `data/`）：四张全部返回 `[]`；`ga-parcel-lookup` 第一版就是被它拦下来的（证据字段未映射），按 §3.4 改过之后才过。真灌时把 `known_org_unit_codes` / `known_position_codes` 换成库里的实际值。
- 四张页面各提交一条，成功后 `/progress` 里能看到 `dept.OPS.weekly_done` / `dept.FIN.expense_total` / `dept.GA.parcel_pending`（`ops-campaign-schedule` 无指标，属预期）。
- **公开那张要验到链路**：`ops-campaign-schedule` 走完「部门初审 → 公司终审 → 启用」之后，① 库里这一行 `visibility = 'public'`、`review_stage` 已回到终态；② 换一个**外部门**账号能打开它，三张 `department` 的页打不开（该页不存在或不可见，不是 500）；③ 审核页的通过提示只说明「这一页现在正式使用」，不承诺进汇总。
- 三档 1440 / 1024 / 768 × 四页：`document.documentElement.scrollWidth === clientWidth`、越界元素 0；模块板白底、内容 704（1440）、行距 12/块距 16 不变；`table` 在 768 不横滚。
- 每页跑一次 `validate_descriptor`（`seed-live-interface.py` 自带），问题必须为空。
- `git grep -ni 'nicebad\|商品数据中心\|数据中心' -- data/ docs/`（排除本报告与历史报告）：新加的种子文件里不许出现客户名与「数据中心」字样。
- 截图进 `assets/screenshots/neutral-demo/`（不进库，按「截图是自检不是产物」）。
