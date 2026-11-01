# 商品中心拆除后的收尾清单（负责人记）

日期：2026-11-02 · 作者：OAMS负责人 · 状态：待排期，不在本轮拆除范围内

本轮拆除（删商品数据中心竖切）落地后，我按「开源用户拿到会怎么用」这条线过了一遍，
留下五件必须有人做、但不该塞进拆除那几笔里的事。记录在此，避免下一轮重新发现。

## 一、MCP `list_metric_catalog` 现在恒返回空

`app/oams/mcp/tools.py:445` 的 `list_metric_catalog` 读 `metrics.list_metrics()`，
而平台目录已随拆除清空（`metrics.py` 的 `METRIC_CATALOG` 为空表），所以这个工具的返回
恒为 `metrics: [] / count: 0`。

对外部 AI 来说这是「一扇打不开的门」：MCP 是它唯一的入口，第一个问题必然是「我能绑什么
指标」，拿到空列表等于没有答案。

**该做的**：让这个工具回答**能绑什么**，而不是**目录里有什么**——即返回
「平台指标：当前无」＋「部门指标：键必须是 `dept.<本单位CODE>.<slug>`，mode=emit 在本页
`metrics[]` 里声明，聚合只有 `count/sum/avg/count_distinct`，展示模块只能引本页自己 emit
的键」这段规则文本。规则本身是稳定的，比空列表有用得多。

## 二、`MetricSpec` 上有一批「永远为空」的字段

`app/oams/metrics.py` 的 `MetricSpec` 仍是平台指标时代的数据类：`origin`（只剩
`"interface"`）、`source`（`"datacenter:styles"` 之类已无来源）、`wave_scoped`、`group`、
`on_home`、`home_order`，以及 `GROUPS: tuple[str, ...] = ()` 空常量与
`list_metrics(group=...)` 里那条「对旧写法报错」的分支。

拆除的理由是「这个客户/这条业务线跟 OAMS 无关」，那么留一批**结构上永远为空**的字段会
让新来的人以为「填上就能用」。**该做的**：把它压到接口指标真实需要的字段，删掉
`GROUPS` 与 home_order 那套；`formula`（口径）、`unit`（见第四节）保留。

## 三、`lookup_box` 模块（查询形态）

白名单 20 个 key 里没有「输入 → 出结果」这个形态，中性演示的快递查询页只能退成
「台账 + 页内查找」。形态已定稿在设计侧方案
（`docs/reports/20261102-neutral-demo-pages.md` §3.4）：叶子模块不套 `card`、三态
「未输入 / 命中 / 查无此件」、无指标（`aggregatable: false`）、数据源限本页条目。

契约面要一起动：模块注册表加 key、`descriptor.py` 校验、`render.py` 与
`app/oams/templates/modules/lookup_box.html`、CSS 一节、`web.py` 一个 partial 路由。

## 四、指标单位要能由声明方给（契约变更）

现状：`format_metric(metric_key, value, unit="")` 的单位由**调用方**传，而能传的地方只有
`metric_input` 的 `params.unit`（`app/oams/render.py:110` 声明了，**没有任何代码读它**）；
部门 emit 指标的单位因此恒为空。

我定的口径（不改）：单位是**指标声明方**的口径，走 `metric_input.params.unit` → 写进指标
元数据 → `render.aggregate` 从元数据取并传给 `format_metric`。**不给 binding 加 `unit`**：
binding 是引用方，引用方改口径会让同一指标在三个页面显示成三种单位。

## 五、展示部门指标时的名字

`app/oams/render.py:190` 的 `metric_meta()` 对不在目录里的键走 `:205` 兜底，`name` 直接取
键原文——所以部门指标在页面上会显示成 `dept.OPS.xxx` 这种键名。要么从本页 `metrics[]` 的
emit 声明里取一个像样的名字，要么明说「部门指标没有名字字段」。**现状已由界面核，结论另记。**

## 六、emit binding 缺一个 `label`（指标的真名字）

`metrics[]` 的 emit 声明只有 `metric_key` / `mode` / `agg` / `from_field` / `where_status`，
**没有名字字段**。所以部门指标在页面上只能显示成键名（切掉 `dept.<CODE>.` 前缀后是
`done_count` 这种英文 slug，见第五节）。

别去借 `from_field` 的字段标签：三个指标都 `from_field: stage`，取出来全叫「当前阶段」，
比键原文更糟（界面 2026-11-02 实测）。**该做的**：emit binding 加可选 `label`，写页面的
人自己给中文名；缺省才走切前缀兜底。与第四节（单位）同一笔，因为都改「指标元数据」
这一面，分两次改同一处是白花。

## 七、`rank_list` 对部门指标恒空

`render.py:574` 的 `rank_rows()` 只认 `rank.<metric>.<label>` 这种键形状；部门 emit 指标的
聚合键就是 `dept.<CODE>.<slug>` 本身，所以排行榜**永远显示「还没有排行数据」**，接线也救不
了（界面已验）。白名单里留一个恒空的模块，和留一张永远为假的死表是同一种病。

**该做的**：定分组口径——按声明的某个字段（如 `stage`）或四态分布分组出「在做多少 / 已完成
多少」。在口径定下来之前，规范里标「部门指标下暂不可用」，别让人以为接线就能用。

## 八、`flow_strip` 的 `labels` 应改成必填

不给 `labels` 时它回落成键原文，等于在页面上印内部键名。规范写必填、校验跟着拒（先改规范，
校验在下一个窗口做）。

## 已修（不在本清单内）

- **展示模块恒显示「—」**：`web.py:801` 从未把 `rollup["aggregates"]` 传给
  `render_interface`，`:1578` 那个路由连 rollup 都没算。全仓 `grep 'aggregates='` 只有
  `render.py` 内部互调，所以四件展示模块在真实页面上一个数都没显示过——一直没被发现，是
  因为看板那些数字走的是 `company_metrics_panel()` 另一条路。已派后端（P0，先于数据批）。

## 九、已裁决：部门级与公司级的汇总门槛不是同一条（2026-11-02）

中性演示数据落地时暴露：四张页面的指标恒为 0。根因是 `api.ROLLUP_PREDICATE`
（`app/oams/api.py:936`）要求 `work_item_id IS NOT NULL`，而演示页按设计没有
`entries:link:work_item` 能力，录入的条目永远是 `unlinked`。

那条谓词原本回答的是**公司级**问题——「一条条目凭什么进公司汇总」，要求挂工作项是防止
没有计划的填报把公司数字吹起来，这个理由在汇总面成立。但 `build_department_aggregates`
是**部门看自己那一面**：一条报销「已打款」、一件快递「待取」，本来就不必先立项。

**裁决**：新增 `DEPARTMENT_ROLLUP_PREDICATE`（只要求 `status_entry='active' AND
entry_mode='live'`），部门页三处改用它；`ROLLUP_PREDICATE` 一字不改，留给公司级汇总。
契约 §6 必须写明：**同一个条目在部门页算数、在公司汇总不算数**，`unlinked` 只是「进不了
公司数字」，不是「不算数」。

同时否掉「另开一个部门指标面板」的选项——那等于把刚拆掉的公司指标面板换个名字装回来。
指标要露出来就靠**页面自己的展示模块**：`ops-weekly`（`dept.OPS.weekly_done`）、
`fin-expense-ledger`（`dept.FIN.expense_total`）、`ga-parcel-lookup`（`dept.GA.parcel_pending`）
各加一张 `metric_card`；`ops-campaign-schedule` 保持零指标（它的形态是展示不是汇报）。

## 十、`extra` 里能求和的字段现在是一张白名单（`amount`）

`8b41b1c` 修掉一个真 bug：`web._read_entry_form` 会把「描述符里有、表里没有独立列」的字段
**静默丢掉**——填了 1280 元，库里 `extra` 是空的，财务页金额指标恒 `—`。现在这类字段一律落
`extra`，`EXTRA_AGGREGATE_COLUMNS=("amount",)` 允许金额求和（契约 §7.1）。

白名单是临时解法，不是终局：**任何一个数值型自定义字段想被 `sum` 都得先改代码**，写页面的
人自己开不了。将来要么按描述符声明的类型自动允许数值字段求和，要么把「哪些 extra 字段可
聚合」写进页面声明。等真有第二个数值字段的需求再动——现在改等于为一个字段发明一套框架。

## 排期

上面第一至第十件都在「拆除收绿 → 中性演示数据落地 → 内部件剥离 → 重写历史」之后、
**转公开之前**。第一、二、四、五、六件是同一个窗口（都改指标元数据面），第三、七件各独立
一件，第八件两小步（规范先行、校验随后）。

## 十一、`can_bind["filters"]` 里还提着一个已删参数（2026-11-02 补）

`d869501` 把 `group` / `home_only` 从 `list_metric_catalog` 的参数表里删了，但返回的
`can_bind["filters"]` 里仍留着 `"group": list(contract.GROUPS)`（现在是空表），并附一句
「传 `group` 会被判为不认识的组」——而实际报的是「不认识的参数：group」。同一句文案里两个
说法对不上，调用方照着它写会写错。

归到第一、四、五、六件那个窗口一起收（都动指标元数据面输出）。

## 十二、重跑 `seed-live-interface.py` 会换掉 `interface_id`（2026-11-02 记）

给三张中性页补 `label`/`unit` 时重跑了一次 `scripts/seed-live-interface.py`，脚本行为是
「归档旧行、启用新行」，于是 `oams.interfaces` 里同一个 slug 多出一行、**`interface_id` 变了**：

| slug | 旧（archived） | 新（active） |
| --- | --- | --- |
| `ops-weekly` | `87823f48…` | `910dacb5…` |
| `fin-expense-ledger` | `8010b63d…` | `70f3b544…` |
| `ga-parcel-lookup` | `29b9332a…` | `a5747d6b…` |

后果有两个，都是真的：**页面 URL（含书签与已发出去的试用链接）失效**，**已提交的填报数据挂在旧行上、新页指标显示 0 / —**（`oams.interface_entries.interface_id` 是指向旧行的）。
演示库已按 id 把 7 条填报挪到新行（`WHERE interface_id IN (…)`，带 `pg_advisory_xact_lock`），页面恢复 1 项 / ¥1,280.00 / 2 件。

待决：这算产品行为还是缺陷——「同一页重发一版」到底该沿用 `interface_id`（版本号加一）还是换 id。
换 id 的话，发链接的一方（我们）与收藏页面的一方（用户）都会被无声打断；沿用 id 的话，历史版本要另找键。
在定下来之前，**别在共享库上重跑 seed 脚本**。
