# 2026-11-01 · nicebad 业务痕迹清点（只清点，不动代码）

> 冻结期报告（基线 `HEAD f5f4e0b`）：本文只清点，未改任何代码、未删任何文件。
> 清点命令口径：`git ls-files` 的**跟踪文件**（未跟踪目录另见第七节），一行命中多个词只算 1 行。

## 一、口径

**四类**（照派活定义）：

| 类 | 含义 | 这么判的理由 |
|---|---|---|
| ① | 商品中心接入（该删） | 只有这家客户的商品业务成立，通用产品里没有它 |
| ② | nicebad 业务语义的演示数据（换成中性展示数据） | 「设计部/打样」是这家客户的部门与业务，演示数据要体现「应用商店」而不是替客户做 BI |
| ③ | 测试夹具内部用名（改不改都不影响读者，标出来即可） | 测试里的 `DESIGN001`、`设计部` 只是夹具里的一个名字，不对外可见 |
| ④ | 真实产品能力（保留） | 与客户业务无关 |

**两个判断口径**：

1. **跨类文件按行拆开**。例如 `app/workhub/render.py` 里 178-188 行是 funnel 标签表（①），973-975 行是演示动态里的「设计部」（②）；表里写成 `①21 ②3`。
2. **`渠道` 是多义词**，16 处里 12 处是普通词义（「提交渠道」「任何渠道」「招聘渠道复盘」「商务部的渠道」），**只有 4 处**（`board_body.html` 的渠道计分卡、`layout-grid.md` 两处、`design-system-v1.md` 一处）是商品业务的渠道。④ 那 6 行全部来自这里。

## 二、四个数字

```
① 商品中心接入（该删）        519 行
② 演示数据（换中性）          106 行
③ 测试内部用名/历史报告       378 行
④ 真实产品能力（保留）          6 行
合计 1009 行 / 100 个文件
```

**一句话结论**：真正和这家客户绑死的是 ① 的 519 行，其中约 40% 是给商品中心写的测试；② 的 106 行是演示数据；③ 的 378 行是测试夹具内部用名与历史报告，**产品本身不依赖它**；④ 只有 6 行且全是「渠道」的普通词义。也就是说——**没有一处真实产品能力依赖 nicebad**，去掉它是一次「切掉一条竖切 + 换一套演示数据」，不是重写产品。

## 三、各类怎么处置

**①（519 行）删三块**

1. **商品中心接入**：`app/workhub/datacenter.py`（12）、`app/workhub/funnel.py`（42）、`app/workhub/metrics.py` 的 `_PLATFORM` 那 11 个指标（25）、`app/workhub/web.py` 的 `/board` `/board/body` `/metrics/home.json` 与 `department_funnel_chain()`（23）、`app/workhub/render.py` 的 funnel 标签表与回退导入（21）、`board_body.html`、`flow_strip.html`、`department_workbench.html` 的漏斗区块、`api.py` / `upgrade.py` / `descriptor.py` / `review.py` 里那 5 处提示语。
2. **示例与集成包**：`integrations/dsh-product-hub-mcp/`（4 文件）、`.env.example:13,16,17`、`examples/production-dept.yaml` 的 funnel/商品中心行、`scripts/test-all.sh:5`。
3. **写死的演示数**：`app/workhub/render.py:963-968,977`（`funnel.qty` 63289、`funnel.gmv` 17458734.0、`funnel.roi` 5.1751）。
4. **连带测试（约 214 行整删 + 1 个混合文件半删）**：

| 文件 | 行数 | 处置 |
|---|---|---|
| `tests/test_funnel.py` | 92 | 随 `funnel.py` 一起删；**但 `format_metric` 那 6 条要先平移**（见风险 4） |
| `tests/fixtures/datacenter_26d.json` | 80 | 删（客户商品数据中心 payload 快照） |
| `tests/test_home_metrics.py` | 42 | 删（面板/看板/home.json 全是平台漏斗） |
| `tests/test_metrics_catalog.py` | 29 | **半删**：删「11 个平台指标」那 9 条（`test_catalogue_holds_exactly_the_eleven_platform_metrics`、`test_home_default_is_the_frozen_six_in_display_order`、`test_off_home_metrics_have_no_home_order` 等），**保留** `display_binding_*` / `emit_binding_*` 那 10 条绑定规则——那是真实能力 |

**②（106 行）换中性数据**：6 份 JSON（`data/design-style-development.json`、`data/design-weekly-test.json`、`tests/fixtures/live-design-interface.json`、`tests/fixtures/descriptor_v01_design_sampling.json`）+ 4 处模板 placeholder + 2 个种子脚本 + 4 份 runbook 举例 + 1 份 schema 文档举例。

**③（378 行）不改，但它挂在 ② 上**：② 一换，`tests/` 里 20 个文件的断言跟着改（`DESIGN001`、`DESIGN_LEAD`、`design-sampling`、`设计部审核流程测试页` 之类）。**改名字不改逻辑**，这是本次唯一有量的活。`docs/reports/` 那 90 行按「历史报告不回头改」不动。

**④（6 行）不动**。

## 四、替换建议（可直接拍）

### 4.1 部门与岗位代号

| 旧 | 新 | 说明 |
|---|---|---|
| `DESIGN` 设计部 | `OPS` 运营部 | 各部门都有、不指向某个行业 |
| `DESIGN_LEAD` 设计部负责人 | `OPS_LEAD` 运营部负责人 | 有审核权 |
| `DESIGN_MANAGER` 部门管理员 | `OPS_MANAGER` 部门管理员 | 管成员与页面 |
| `DESIGNER` 设计师 | `OPS_STAFF` 运营专员 | 能建页、能提交、无审核权 |
| `PRODUCTION` 生产部 | `FIN` 财务部 | 第二个部门，验跨部门 |
| `PRODUCTION_LEAD` 生产负责人 | `FIN_LEAD` 财务负责人 | |
| `HR`/`HR_MANAGER`（已有，保留） | 不动 | 已经是中性虚构数据 |
| — | `GA` 行政部 | 第三个部门，放工具类页面 |

### 4.2 展示页（要体现「应用商店」，不是一个看板）

| 部门 | 页面名 | slug | 类型 | 承载的模块 | 为什么选它 |
|---|---|---|---|---|---|
| 运营部 | 运营部周报 | `ops-weekly` | 汇报类 | `form` + `list` + `progress` | 三件套 `title/status/evidence` 的最小完整样本，人人看得懂 |
| 运营部 | 活动排期 | `ops-campaign-schedule` | 数据展示类 | `table` + `metric_card` | 演示 `chart/table` 类模块与状态映射（待启动/进行中/已结束/已取消） |
| 财务部 | 费用台账 | `fin-expense-ledger` | 工具类 | `table` + `filter`/`form` | 演示「部门自己写的小工具」，有增删改查感 |
| 行政部 | 快递查询 | `ga-parcel-lookup` | 工具类 | `input` + `result_card` | 你举的例子：一眼看出「这是员工自己做的应用」，不是 BI |

字段与状态映射一律用中性词：`进行中 / 阻塞 / 已完成 / 计划中`（对应 `in_progress / blocked / done / planned`），把「打样状态」换成「进展状态」。

### 4.3 首页与看板的指标从哪来

删掉 `funnel.*` 的 11 个指标后，`/board`、`/progress`、`/metrics/home.json` 不能留空：

- **现有可用**：`origin="interface"` 的指标目录（部门页面自己声明的字段计数）——这正是产品能力，`metric_card` / `metric_grid` 模块不用改。
- **建议补三个通用指标**（都由接口指标派生，不接外部系统）：`interfaces.active`（启用页数）、`entries.submitted`（本周填报条数）、`review.pending`（待审页数）。
- 公司页 / 部门页的「漏斗」区块换成「推进分布」（计划中/进行中/阻塞/已完成 四档计数）——口径与 `status_map` 一致，通用。

## 五、逐文件表（100 个文件）

复现方式：按第一节口径 `git grep -n -E '设计部|DESIGN|design-sampling|design-weekly|DESIGN_LEAD|打样|商品中心|product-hub|datacenter|funnel|渠道|推广' -- $(git ls-files)`，逐行按第三节归类。跨类文件在「类别」列拆开写。

| 类别 | 行数 | 文件 | 首处命中 |
|---|---|---|---|
| ①92 | 92 | `tests/test_funnel.py` | :1 """Tests for workhub.funnel and workhub.datacenter ( |
| ①80 | 80 | `tests/fixtures/datacenter_26d.json` | :3 "purpose": "funnel.compute_funnel 的测试 fixture（合成数据，非 |
| ①42 | 42 | `app/workhub/funnel.py` | :5 workhub.datacenter) and never touches the database,  |
| ①42 | 42 | `tests/test_home_metrics.py` | :3 The numbers come from workhub.funnel over a FixtureD |
| ①36 | 36 | `docs/architecture/plugin-host-concept.md` | :36 部门可以起任意字段名（「坑位定稿」「打样中」），但每个字段必须显式声明： |
| ①29 | 29 | `tests/test_metrics_catalog.py` | :32 "funnel.designed", |
| ①25 | 25 | `app/workhub/metrics.py` | :28 #: Home page trays (funnel stages). |
| ①21 ②3 | 24 | `app/workhub/render.py` | :178 "funnel.designed": ("有设计图", "款"), |
| ①23 | 23 | `app/workhub/web.py` | :44 from workhub import admin_labels, api, collab, funne |
| ①1 ③21 | 22 | `tests/conftest.py` | :7 (descriptor / render / modules / metrics / funnel /  |
| ①12 ③10 | 22 | `tests/test_render_modules.py` | :50 "required": True, "options": ["待打样", "打样中", "等面料", " |
| ①18 | 18 | `docs/architecture/p0-interface-contract.md` | :15 / 指标计算 / `app/workhub/funnel.py`、`app/workhub/datace |
| ①2 ③15 | 17 | `tests/test_render_interface.py` | :39 "name": "设计部打样进度", |
| ①9 ②7 | 16 | `examples/production-dept.yaml` | :12 name: 生产部打样进度 |
| ①12 | 12 | `app/workhub/datacenter.py` | :3 Everything the company home page shows as a funnel.* |
| ①4 ③7 | 11 | `tests/test_descriptor_v02.py` | :53 "name": "生产部打样进度", |
| ①10 | 10 | `docs/runbooks/product-hub-mcp-setup-journey.md` | :1 # 商品中心 MCP 接入 DSH 的经过（含踩坑记录） |
| ①2 ③7 | 9 | `tests/test_upgrade_v01.py` | :55 # 真实 fixture：库里的那份 design-sampling |
| ①8 | 8 | `docs/runbooks/product-hub-data-access.md` | :1 # 商品中心只读数据接入（DSH 会话） |
| ①6 ②1 | 7 | `app/workhub/templates/department_workbench.html` | :29 {# The funnel this department feeds, same five stage |
| ①2 ③5 | 7 | `tests/test_entry_rollup.py` | :42 {"key": "state_word", "label": "打样状态", "type": "enum |
| ①3 ③4 | 7 | `tests/test_mcp_tools.py` | :84 "name": "生产打样看板", |
| ①4 | 4 | `app/workhub/templates/board_body.html` | :47 {# Company metrics: the product funnel, not this dep |
| ①2 ②2 | 4 | `docs/design/design-system-v1.md` | :242 - **三类会话**：管理群（部门管理员之间，谈「这页该不该长这样」）、汇报群（填这页的岗位 + 部门管 |
| ①4 | 4 | `integrations/dsh-product-hub-mcp/cordis.patch.yml` | :5 - id: product-hub-mcp |
| ①3 | 3 | `.env.example` | :13 # WORKHUB_DATACENTER_URL=http://product-hub.example. |
| ①2 | 2 | `README.md` | :52 - [商品中心只读数据接入](docs/runbooks/product-hub-data-access |
| ①2 | 2 | `app/workhub/api.py` | :1136 from workhub import funnel as funnel_module |
| ①2 | 2 | `docs/architecture/ai-native-workboard-proposal.md` | :71 / **系统事实** / API、数据库（如商品中心只读 API） / 系统 / 可直接采信 / |
| ①2 | 2 | `docs/architecture/frappe-erpnext-adaptation-assessment.md` | :56 / REST API / Frappe 自动提供 DocType REST API 与自定义 RPC / |
| ①2 | 2 | `docs/design/layout-grid.md` | :130 / `templates/board_body.html` / 公司指标 `span-12`；部门六指标 |
| ①2 | 2 | `docs/runbooks/README.md` | :15 / [product-hub-data-access.md](product-hub-data-acce |
| ①2 | 2 | `integrations/dsh-product-hub-mcp/package.json` | :2 "name": "@local/dsh-product-hub-mcp", |
| ①1 | 1 | `app/workhub/descriptor.py` | :271 f"map_to {map_to!r} 是平台派生口径：款级打样与审批状态由商品数据中心" |
| ①1 | 1 | `app/workhub/review.py` | :73 "例如填报了平台派生字段（款级打样状态由商品数据中心的颜色级记录派生，部门不能自己填）。"), |
| ①1 | 1 | `app/workhub/templates/modules/flow_strip.html` | :1 {#- Display: the funnel as a left-to-right strip, on |
| ①1 | 1 | `app/workhub/upgrade.py` | :217 "params.metric_key 写上平台指标（如 funnel.sample_done）。" |
| ①1 | 1 | `docs/architecture/product-positioning-review.md` | :116 建议**先做 L1**（接商品中心等已有可信源，做一块真看板给管理层看），验证"管理层真的会看"之后再补 |
| ①1 | 1 | `docs/architecture/workforce-identity-position-permission-implementation.md` | :51 当前 DDL 建立身份与权限底座；CLI 可在专用数据库中引导第一个管理员，但不创建真实员工或账号中心应 |
| ①1 | 1 | `integrations/dsh-product-hub-mcp/locale/zh.json` | :3 "description": "通过局域网只读 MCP 服务查询商品、开发打样、库存、订单、推广、物料与 |
| ①1 | 1 | `scripts/test-all.sh` | :5 #   1. the pure-logic suites (descriptor / render /  |
| ②14 | 14 | `tests/fixtures/descriptor_v01_design_sampling.json` | :8 "author_position_code": "DESIGN_LEAD" |
| ②12 | 12 | `docs/runbooks/first-page-trial.md` | :5 下面用设计部举例，页面叫「设计部本周进度」。 |
| ②10 | 10 | `data/design-style-development.json` | :4 "name": "设计部款式开发打样进度", |
| ②10 | 10 | `docs/architecture/interface-descriptor-schema.md` | :17 "interface_id": "dept-design-sampling-v3", |
| ②9 | 9 | `tests/fixtures/live-design-interface.json` | :3 "interface_id": "design-sampling", |
| ②6 | 6 | `data/design-weekly-test.json` | :3 "interface_id": "design-weekly-test", |
| ②6 | 6 | `tests/test_demo_interfaces.py` | :3 Two of them ("设计部款式开发打样进度", "设计部周测试页") shipped as sc |
| ②3 ④2 | 5 | `docs/architecture/interface-rules-and-modules.md` | :34 / `reported_by` / `submitted_via` / 提交人、提交渠道（人工/AI 代 |
| ②5 | 5 | `docs/prototypes/glass-board.html` | :304 <span class="chip"><i></i>设计部 · 数据于 17:46 更新</span> |
| ②4 | 4 | `docs/runbooks/local-trial.md` | :66 第二个脚本会把[设计部打样进度界面](data/live-design-interface.json)启 |
| ②3 | 3 | `app/workhub/templates/setup_interfaces.html` | :21 <div class="field"><label for="slug">界面标识</label><in |
| ②3 | 3 | `scripts/seed-work-items.py` | :14 ("AW24 秋冬针织外套打样", "project", "in_progress", None), |
| ②2 | 2 | `app/workhub/templates/department_new_page.html` | :25 <input id="name" name="name" required maxlength="200 |
| ②2 | 2 | `docs/runbooks/department-page-lifecycle.md` | :72 当前授予情况：系统管理员岗位（迁移自动回填）+ 设计部负责人、设计部管理员岗位（种子数据后加）。要给别的 |
| ②2 | 2 | `scripts/seed-live-interface.py` | :6 .venv/bin/python scripts/seed-live-interface.py      |
| ②2 | 2 | `skills/workhub-design-system/SKILL.md` | :66 - 群头标题写成「设计部打样进度 · 汇报群」→ 类型由旁边那枚 Badge 说，标题里再写一遍是重复。 |
| ③31 | 31 | `tests/test_review_stages.py` | :32 DESIGN_REVIEWER = "DESIGN001"   # 设计部负责人：有 review，没有 |
| ③23 | 23 | `docs/reports/20261031-e2e-trial.md` | :3 演示站 `http://127.0.0.1:8000`（进程 37063，带 `WORKHUB_DEV_ |
| ③22 | 22 | `tests/test_collab_rules.py` | :30 DESIGN_LEAD = "DESIGN001"  # 设计负责人：只有 interfaces:rev |
| ③22 | 22 | `tests/test_cross_department_review.py` | :6 1. 设计部的人在自己的新建页上，能看见别的部门的公开页面，并把它选作基础； |
| ③21 | 21 | `tests/test_descriptor_validation.py` | :24 KNOWN = {"known_org_unit_codes": {"DESIGN"}, "known_ |
| ③20 | 20 | `tests/test_interface_persistence.py` | :42 "interface_id": "design-sampling", |
| ③18 | 18 | `tests/test_department_interface_e2e.py` | :45 "interface_id": "design-sampling", |
| ③15 | 15 | `docs/reports/20261031-review-stamp-browser-verify.md` | :11 待审那一条：design-weekly-pending-demo · department · 作者 S |
| ③12 | 12 | `tests/test_activation_stage.py` | :28 DESIGN_REVIEWER = "DESIGN001"   # 设计部负责人：部门初审 |
| ③12 | 12 | `tests/test_department_page_creation.py` | :30 "SELECT member_id FROM workhub.workforce_members WHE |
| ③11 | 11 | `tests/test_review_permission.py` | :40 "name": "设计部权限拆分测试页", |
| ③10 | 10 | `tests/test_render_failed.py` | :28 # 设计部里那个有 reports/read + submit 的人（见 tests/conftest. |
| ③8 | 8 | `docs/reports/20261031-review-approval-stamp.md` | :26 design-sampling-vnext / pending /          7 / publi |
| ③8 | 8 | `tests/test_page_review_flow.py` | :40 "name": "设计部审核流程测试页", |
| ③8 | 8 | `tests/test_withdraw_review.py` | :46 "name": "设计部撤回测试页", |
| ③7 | 7 | `tests/test_draft_page_trial.py` | :45 "name": "设计部试填隔离测试页", |
| ③6 | 6 | `tests/test_review_versions.py` | :121 new = _descriptor(status_map={"待打样": "planned", "打样中 |
| ③5 | 5 | `docs/reports/20261101-opensource-assets-audit.md` | :77 / `assets/review/2026-10-29-modules/07-table.png` /  |
| ③5 | 5 | `tests/test_app_shell.py` | :36 lead = conn.execute("SELECT member_id FROM workhub.w |
| ③5 | 5 | `tests/test_setup_signer_check.py` | :30 SIGNER = "DESIGN001"        # 设计部负责人：这一页的签字人，不是点按钮的人 |
| ③5 | 5 | `tests/test_spacing_sweep.py` | :111 "org_unit_code": "DESIGN", |
| ③4 | 4 | `docs/reports/20261031-runbook-drift.md` | :14 - 副作用披露：实跑 `seed-live-interface.py` 改了试用库——`design-s |
| ③4 | 4 | `docs/reports/20261101-opensource-current-group.md` | :33 / `docs/runbooks/product-hub-data-access.md:10` / `h |
| ③3 | 3 | `docs/reports/20261031-review-permission-plan.md` | :13 3. 权限的范围机件还没接通：`security.effective_grants`（`security |
| ③3 | 3 | `docs/reports/20261031-review-split-notes.md` | :9 平台管理员（ADMIN001）有 `workforce.interfaces/review`，但 `ac |
| ③3 | 3 | `tests/test_plugin_signer.py` | :41 problems = plugin_cli.check_file(path, known_employe |
| ③2 | 2 | `docs/reports/2026-10-31-r2-submit-and-copy.md` | :14 重复出现时只读第一个控件。于是「只填一条」的人即使绕过浏览器，也会被「打样状态 / |
| ③2 | 2 | `docs/reports/20261031-approval-hardening.md` | :75 design-sampling-vnext / pending / 7          / publi |
| ③2 | 2 | `docs/reports/20261101-opensource-history-audit.md` | :45 / 局域网地址 `192.168.x.x` / 2 / 6 / 6 / **真实内网服务地址**（pro |
| ③2 | 2 | `scripts/opensource-redact.txt` | :4 regex:http://192\.168\.\d+\.\d+:8791/mcp==>http://pr |
| ③1 | 1 | `docs/architecture/v1-ui-redesign-plan.md` | :120 Figma 五屏顶部都是 6 格指标（坑位定稿 / 定稿 / 打样中 / 待选品 / 待下单 / 已下单 |
| ③1 | 1 | `docs/reports/2026-10-31-grid-three-pages.md` | :17 / / 部门六指标 / 渠道计分卡 / `span-8` / `span-4`，同一行 / |
| ③1 | 1 | `docs/reports/2026-10-31-spacing-review.md` | :84 3. `test_a_review_card_with_changes_renders_its_chan |
| ③1 | 1 | `docs/reports/2026-10-31-spacing-sweep.md` | :17 八个页面（你点名的都在）：进度中心 `/progress`、汇报中心 `/board`、页面审核 `/r |
| ③1 | 1 | `docs/reports/20261031-review-deadlock-plan.md` | :41 design-sampling-vnext  pending  v7  meta.visibility= |
| ③1 | 1 | `docs/reports/20261031-review-state-fixtures.md` | :7 / 1 / `tests/conftest.py:471` / `active`（已启用）+ `revi |
| ③1 | 1 | `docs/reports/20261101-brand-neutral.md` | :31 `07-table.png`（真实款号 `NBBX26001`/`NBBX26014` + 渠道 + 预 |
| ③1 | 1 | `docs/reports/20261101-opensource-check-groups.md` | :26 / 内网地址/主机 / 6 / `.env.example:9`、`app/workhub/datace |
| ③1 | 1 | `docs/reports/20261101-opensource-rewrite-dryrun.md` | :40 / product-hub MCP / `regex:http://192\.168\.\d+\.\d+ |
| ③1 | 1 | `docs/reports/20261101-rename-oams.md` | :23 / `docs/runbooks/product-hub-data-access.md` / 2 处 / |
| ④2 | 2 | `tests/test_board_and_reports_e2e.py` | :228 "position_id": fixtures["positions"]["HRMGR"], "titl |
| ④1 | 1 | `CLA.md` | :5 本协议适用于你向本项目（下称「本项目」，权利人：heeq666（Copyright (c) 2026 h |
| ④1 | 1 | `data/seed-hr-department.json` | :113 "title": "校园招聘渠道评估", |

## 六、执行顺序与风险

**顺序**（每一步都能单独验收）：

1. **删 ① 的代码与测试**（app/workhub 7 个文件 + 3 处模板 + `.env.example` + `integrations/` + 4 个测试文件）。验收：`pytest` 不红、`/board` `/progress` 能开。
2. **补通用指标**（4.3），让看板有数。验收：首页/看板有数且不来自外部系统。
3. **换 ② 演示数据 + 改 ③ 断言**（tests/ 20 个文件改名）。验收：真库 `pytest` 0 failed / 0 skipped。
4. **重写文档**（README / architecture / runbooks），最后做，因为它要引用新 slug。
5. 本机演示种子（`data/live-design-*.json`，未跟踪）同步换掉，否则本机试用页还是设计部。

**四个风险点**：

- `app/workhub/metrics.py` 是**混合文件**：删 `_PLATFORM` 时别动 `origin="interface"` 的目录机制和 `metric_card` 模块（`modules.py` 0 命中，机制是干净的）。
- `render.py:963-977` 是**演示兜底数据**，删了要补新的，否则空态截图会难看。
- `/board` `/progress` 的指标来源从 funnel 换成 interface 指标，这是**功能改动**（不是删代码），要单独提交、单独验，别和删除混在一笔。
- **`funnel.format_metric` 是跨竖切复用的**：`render.py:196-197` 与 `api.py:1136` 都 import 它（千分位分组、ROI 半进位、None 渲成「—」），接口指标的数字格式也走它。删 `funnel.py` 之前先把它平移到中性模块（建议 `app/workhub/metrics.py`），否则接口指标的数字会从「17,458,734」退成「17458734」。这条容易被漏，因为它在 `funnel.py` 里，看着像客户业务。

## 七、未跟踪但要注意

- `data/live-design-interface.json`（设计部打样进度 · `DESIGN` · `design-sampling`）、`data/live-design-department.json`（设计部 org 种子）：**不进仓库**，但 `docs/runbooks/local-trial.md:56,66` 用它跑本机试用，换演示数据时要一起换。
- `.design-kit/`、`.figma/`、`.dsh-project-memory/` 里有命中，均未跟踪、不进仓库，不列入上面 1009 行。
