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

## 排期

这五件都在「拆除收绿 → 中性演示数据落地 → 内部件剥离 → 重写历史」之后、**转公开之前**。
第一、二、五件是同一个窗口（都改指标元数据面），第三件独立一件，第四件与第一件一起做最省。
