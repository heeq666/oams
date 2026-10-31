# 商品中心拆除 —— `tests/` 侧清点（2026-11-02）

> 只清点、不改代码。口径对齐方案 `docs/reports/20261101-remove-product-hub-plan.md` §六，
> 但按负责人 11-02 的补充裁了一条：**`format_metric` 保留**（迁到 `metric_format.py`，
> `api.py` 的 emit 路径还在用），所以那 6 条断言不能跟着 `test_funnel.py` 一起删。

## 0. 四个数字

| | 数 |
| --- | --- |
| **删**（用例 + 夹具） | **74 条用例 + 1 个夹具**（`tests/fixtures/datacenter_26d.json`） |
| **改**（换指标键 / 换断言方向） | **22 条** |
| **保留 / 迁移** | **16 条**（6 条 `format_metric` 迁文件 + 10 条绑定校验类原样留） |
| **涉及文件** | **10 个**（+ 1 个夹具），共 **217 处**命中 |

分项：`test_funnel.py` 99 处、`test_home_metrics.py` 55 处、`tests/fixtures/datacenter_26d.json` 12 处、
`test_metrics_catalog.py` 26 处、`test_render_modules.py` 12 处、`test_descriptor_v02.py` 4 处、
`test_mcp_tools.py` 3 处、`test_render_interface.py` 2 处、`test_entry_rollup.py` 2 处、`test_upgrade_v01.py` 2 处。

复现：

```sh
git grep -cE 'funnel\.|format_metric|datacenter|DataCenter|metrics/home\.json|company_metrics_panel' -- tests/
```

## 1. ① `datacenter`（`FixtureDataCenter` / `OAMS_DATACENTER_*`）——2 个文件

| 位置 | 判断 | 理由 |
| --- | --- | --- |
| `tests/test_funnel.py:19-28,44,49,52-53,314,344,494-556` | **删** | 整个文件都是商品数据中心这层竖切：`DataCenter` 协议、`DataCenterHTTP` 分页、`FixtureDataCenter`、`build_datacenter` 的 `OAMS_DATACENTER_URL`/`OAMS_DATACENTER_FIXTURE` 分支。后端 `datacenter.py` 整份删除后这些类不存在。 |
| `tests/test_home_metrics.py:30,32,36-37,117,211-213,218,222,226-447` | **删** | 同上，`fixture_dc()` 夹具与所有 `monkeypatch.setattr(web, "build_datacenter", …)` 降级用例（超时上限、未配置、DNS 失败、拒绝连接）都是这条竖切的错误处理，`web._page_datacenter()` 删除后无理可依。 |
| `tests/fixtures/datacenter_26d.json`（1456 行） | **删** | 只被上面两个文件引用（`git grep -l datacenter_26d` 只有这俩 + 两份报告）；是客户商品数据中心的录制快照，本身就带 nicebad 业务数字。 |

**没有第二个使用者**：`tests/conftest.py` 里 0 命中，别的测试文件也不 import `datacenter`。

## 2. ② `funnel` / `compute_funnel` / `format_metric`——11 个文件

### 2.1 `tests/test_funnel.py`（56 条用例，删 50 / 迁 6）

| 用例区段 | 判断 | 理由 |
| --- | --- | --- |
| `:90-171` 打样词表（done/wip/pending 判定、词表不重叠）14 条 | **删** | 服装出样语义（`sampled`/`in production`/`not_ordered`），随 `funnel.py` 的 `derive_statuses` 一起走。 |
| `:179-349` 11 个契约数（`compute_funnel`、分区、ROI、波次过滤）22 条 | **删** | 断言的是「设计/打样/核价/下单/GMV」这套服装漏斗数字，契约原文（`plugin-host-concept.md` 契约三）也在清理范围内。 |
| `:399-492` `normalize_products` / `normalize_development` / `normalize_marketing` / `unwrap_tool_result` 11 条 | **删** | 都是把商品中心 MCP 回包转成内部记录的函数，随 `datacenter.py` / `funnel.py` 删除。 |
| `:494-571` HTTP 客户端、`build_datacenter`、fixture 出处 7 条 | **删** | 见 §1。 |
| **`:357,364,369,374,384,390` 6 条 `format_metric` / ROI 半进位** | **迁移（不是删）** | 负责人 11-02 裁定：`format_metric` 迁到 `metric_format.py`，`api.py` 的 emit 路径仍在用。三条关键断言必须留住：`17458734` → `17,458,734`、`None` → `—`、ROI 半进位不吃二进制浮点误差（`test_roi_rounding_is_half_up_at_an_exact_half`、`test_roi_rounding_does_not_inherit_binary_float_error`）。落地方式：新建 `tests/test_metric_format.py`，把这 6 条逐字搬过去，只改 import。 |

> `test_fixture_declares_its_provenance` / `test_fixture_expected_values_match_what_the_code_computes`
> 是「夹具自证」型用例，删夹具时一并删；别把它们当成普通断言留在库里。

### 2.2 `tests/test_home_metrics.py`（24 条，全删）

| 用例区段 | 判断 | 理由 |
| --- | --- | --- |
| `:146-198` 看板卡（fixture 可用、标签单位来自目录、契约数、单一 formatter、波次优先级）5 条 | **删** | `web.company_metrics_panel()` 删除；且它渲染的就是 11 个平台指标。 |
| `:207-260` 数据中心降级（超时上限、显式实例、未配置、报错、意外异常）5 条 | **删** | 见 §1。 |
| `:270-305` 部门链（五段、同一 payload、不超款式总数、降级）4 条 | **删** | `web.department_funnel_chain()` 随 `_sample_aggregates` 删除。 |
| `:322-372` `/metrics/home.json`（六个指标、是 JSON 不是 HTML、数据中心挂掉也不 500、要会话、要权限）5 条 | **删** | 端点 `web.py` 整段删除。权限/会话两条**看似**通用，但它验的就是这个端点，端点没了无法保留。 |
| `:382-443` 看板渲染面板 / 看板体片段 / 部门页漏斗链 + 各自降级 4 条 | **删** | 模板区块一起删；降级分支没有对象可测。 |

### 2.3 其它文件的 `funnel.*` 指标键

| 位置 | 判断 | 理由 |
| --- | --- | --- |
| `tests/test_metrics_catalog.py` 见 §4 | 改/删 | 目录本身瘦身。 |
| `tests/test_render_modules.py:76-81,118-126,364-369,692` | **改** | `AGGREGATES`（`:76`）里的 11 个 `funnel.*` 与 `rank.funnel.qty.抖音/天猫/拼多多`（`:81`）换成接口指标（`dept.*` emit 出来的）；`test_metric_money_and_roi_use_the_canonical_formatting`（`¥1,745.87 万`）属于 `metric_format` 的金额档，**跟着 6 条迁移一起进 `tests/test_metric_format.py`**，渲染侧改用一个接口指标证明「格式化入口还通着」。 |
| `tests/test_descriptor_v02.py:87,297,303,314,323` | **改** | 样本里的 `{"metric_key": "funnel.sample_done", "mode": "display"}` 换 `dept.*` emit；`test_display_metric_must_be_platform` / `test_display_module_param_must_reference_a_platform_metric` 的方向要反过来：平台目录空了之后，「display 只能指平台指标」这条规则若还留着，就得改成「display 指向不存在的指标才报错」。 |
| `tests/test_mcp_tools.py:88,334-336,408-414` | **改** | `list_metric_catalog` 工具本身保留（它是 MCP 契约的一部分），断言从「恰好 11 条」改成「空目录也返回 ok + count 0」；`:408-414` 的插件预览样本换 `dept.*`。 |
| `tests/test_render_interface.py:214-215` | **改** | `aggregates={"funnel.sample_done": 59}` 换接口指标键。 |
| `tests/test_entry_rollup.py:68,374` | **改** | 造态用的 display 绑定换 `dept.*`；`:374` 那条「接口指标的 key 不出现在汇总里」保留语义，换个键名即可。 |
| `tests/test_upgrade_v01.py:29,141-151` | **改** | fixture 文件名与 `source_fields: ["sample_done"]` 是 0.1 描述符的字段名，与平台指标无关的部分**不动**；只是 `upgrade.py` 文案里若提到 `funnel.sample_done`，跟着改。 |
| `tests/conftest.py` | **保留** | 只有 1 处噪音命中（`_SCHEMA_MARKER` 那段注释），**与本轮无关，明确不动**（负责人点名）。 |

> 方案 §六说 `test_descriptor_validation.py` 有 1 处，实测 **0 处**（`git grep -c 'funnel\.'` 该文件无输出）。可能是方案写的时候还在、后来被别的改动带走了，不影响结论。

## 3. ③ `/metrics/home.json` 与 `company_metrics_panel`——只有 1 个文件

13 处全在 `tests/test_home_metrics.py`（`:147,157,169,180,194,232,246,260,323,338,350,363,372`），
对应 §2.2 的 10 条用例：**全部删**。仓库里没有第二处引用（模板、脚本、文档都不调它）。

## 4. ④ 平台指标（`_PLATFORM` 11 条 / `platform` origin / `design·sample·order·money` 分组）

### 4.1 `tests/test_metrics_catalog.py`（18 条：删/改 8、保留 10）

| 用例 | 判断 | 理由 |
| --- | --- | --- |
| `:51` `test_catalogue_holds_exactly_the_eleven_platform_metrics` | **删** | 断言就是「恰好 11 条平台指标」。 |
| `:58` `test_metric_groups_and_agg_modes_are_frozen` | **改** | `GROUPS == ("design","sample","order","money")` → 目录空了之后 `GROUPS` 应为空元组；`AGG_MODES`/`BINDING_MODES` 那两行保留。 |
| `:66` `test_every_metric_carries_a_formula_and_a_source` | **删** | 空的 `METRIC_CATALOG` 上循环 0 次，等于空跑；留着是假绿。 |
| `:74` `test_home_default_is_the_frozen_six_in_display_order` | **删** | `HOME_DEFAULT` 连同首页六格一起消失。 |
| `:88` `test_off_home_metrics_have_no_home_order` | **删** | 同上，对象没了。 |
| `:97` `test_to_dict_is_json_serialisable_and_side_effect_free` | **改** | ⚠️ **会炸**：它取 `list_metrics()[0]`，目录空了直接 `IndexError`。改成用一个接口指标（或先 `INSERT` 一条 `dept.*`）验序列化，语义仍是「返回的是拷贝、改不动内部」。 |
| `:109` `test_get_metric` | **改** | `get_metric("funnel.gmv")` 换成接口指标键；`get_metric("nope") is None`、`get_metric(None) is None` 两条保留。 |
| `:116` `test_list_metrics_filters` | **改** | `len(list_metrics()) == 11`、`home_only == 6`、`group="sample"/"money"` 三块删；保留 `origin="interface"` 方向与 `group="nope"` 抛 `ValueError` 那条。 |
| `:137-150` `test_department_prefix` | **保留** | 部门命名空间规则，与平台指标无关。 |
| `:151-232` 9 条绑定校验（display 接受平台指标 / 拒绝未知 / 不得带聚合；emit 命名空间 / 不得影子平台指标 / 要有字段 / 状态过滤 / 模式形状） | **保留** | ★ 但 `test_display_binding_accepts_a_platform_metric` 与 `test_emit_binding_cannot_shadow_a_platform_metric` 依赖目录里**真有**平台指标；目录清空后这两条会变成空跑。落地时必须各补一条「拿一条真实接口指标当影子目标」的等价断言，否则就是「该红没红」。 |

### 4.2 其它文件里的平台指标引用

见 §2.3 表（`test_render_modules.py`、`test_mcp_tools.py`、`test_descriptor_v02.py`、`test_render_interface.py`、`test_entry_rollup.py`）。

## 5. 施工顺序与依赖（等后端第一笔落地后再动）

1. 后端删 `datacenter.py` / `funnel.py`（保留 `format_metric` 迁 `metric_format.py`）→ 我**先迁 6 条 `format_metric` 用例**（新建 `tests/test_metric_format.py`），保证「先有绿再拆」。
2. 删 `tests/test_funnel.py`、`tests/test_home_metrics.py`、`tests/fixtures/datacenter_26d.json`（74 条 + 夹具）。
3. 改 22 条（§2.3 + §4.1）。
4. `tests/test_metrics_catalog.py` 的绑定类补「影子目标换成接口指标」两条等价断言（§4.1 ★）。
5. 收尾：`git grep -cE 'funnel\.|datacenter|company_metrics_panel|metrics/home\.json' -- tests/` 必须 **0**（`format_metric` 除外），全量真库 0 failed / **0 skipped**，自检现行组 0。

## 6. 两个容易踩的坑（写在这里免得落地时重想）

1. **`list_metrics()[0]` 会 `IndexError`**（§4.1 `:97`），不只是「断言数字不对」那么简单。
2. **空目录上的循环断言等于空跑**：`test_every_metric_carries_a_formula_and_a_source`、`test_off_home_metrics_have_no_home_order`、`test_display_binding_accepts_a_platform_metric`、`test_emit_binding_cannot_shadow_a_platform_metric` 四条，目录清空后**都会绿**，但一条都没验。要么删，要么补等价断言——不能留着当装饰。
