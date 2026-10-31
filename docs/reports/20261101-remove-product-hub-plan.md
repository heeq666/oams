# 拆掉商品数据中心接入（含设计部演示数据）——实施方案

日期：2026-11-01　提出：Workhub负责人（转老大决定）　写方案：Workhub后端
状态：**只出方案，代码未动**（主仓冻结中）。路径已按改名后的实际目录写：`app/oams/`。

## 一、结论先给

1. **拆得掉，而且是减负**。商品数据中心这条线在代码里是「一个外部 HTTP 取数层 + 一套服装行业漏斗指标 + 两块展示面板」，与 OAMS 自己的定位（组织应用宿主 / 应用商店）**没有结构依赖**：删掉之后 12 个 MCP 工具、审核流、协作室、部门界面渲染都不受影响。
2. **`funnel.py` 不能整文件删**——`api.py:1136-1137` 借它的 `format_metric` 给部门 emit 指标做数字格式化。做法：留一个小的格式化模块，删掉取数侧（`compute_funnel` / `derive_style_sample_state` / `METRIC_UNITS` 里的服装单位）。
3. **`.channel-scorecard` 不要动**（见 §八 第 1 条）：它不是商品渠道计分卡，是「部门最新申报渠道 agent vs 人工」的内部数据。
4. 需要新写一个空态吗？**不需要新造空态**，因为这两块是整块消失，不是“暂时取不到数”；但工作台正文要顺带补一句上下文（见 §三）。

## 二、改动面

### 2.1 后端：整份删除

| 文件 | 行数 | 动作 | 说明 |
|---|---|---|---|
| `app/oams/datacenter.py` | 561 | **整文件删** | `DataCenterError:64`、`DataCenterNotConfigured:68`、`DataCenter` Protocol`:73`、归一化 `:89-268`、`FixtureDataCenter:292`、`DataCenterHTTP:368`、`build_datacenter:554`、`DATACENTER_URL_ENV:36`、`DATACENTER_FIXTURE_ENV:37` 全部随之消失 |

### 2.2 后端：`app/oams/funnel.py`（255 行）拆一半

| 位置 | 动作 |
|---|---|
| `derive_style_sample_state:123`、`_as_int:142`、`compute_funnel:148`、`METRIC_UNITS:105` | **删**（只有商品漏斗用） |
| `_round_half_up:215`、`format_metric:227` | **留**，把模块重命名成 `app/oams/metric_format.py`（约 45 行），调用方 `api.py:1136-1137` 改导入路径 |

### 2.3 后端：`app/oams/web.py`（2754 行）

| 位置 | 动作 |
|---|---|
| `:44` `from oams import … funnel, metrics …` | 改（去掉 `funnel`，`metrics` 是否留看 §2.4） |
| `:46` `from oams.datacenter import …` | **删** |
| `:352-471` 整块（`METRICS_UNAVAILABLE_PREFIX:362`、`METRICS_HTTP_TIMEOUT:368`、`_metric_reason:371`、`_page_datacenter:379`、`_report_wave:394`、`_metric_rows:409`、`company_metrics_panel:427`、`department_funnel_chain:438`） | **删**（约 120 行） |
| `:713`、`:939` 传给工作台模板的 `"funnel_chain": department_funnel_chain()` | **删**（两处） |
| `:2018`（`/board`）、`:2062`（`/board/body`）的 `panel = company_metrics_panel()` | **删**，连带模板参数 `company_metrics` / `metrics_unavailable_prefix` |
| `:2078-2096` `@router.get("/metrics/home.json")` 整条路由 | **删**（删后全仓没有其它入口引用它） |

### 2.4 后端：`app/oams/metrics.py`（307 行）

| 位置 | 动作 |
|---|---|
| `_PLATFORM:109-160` 11 条平台指标（`funnel.designed/sample_done/sample_wip/sample_pending/sample_open/priced/ordered/not_ordered/qty/gmv/roi`） | **删** |
| `HOME_DEFAULT:179` | **删** |
| `ORIGINS:26` 里的 `"platform"`、`GROUPS:29`（`design/sample/order/money` 是服装分组） | **删**（`ORIGINS` 只留 `("interface",)`） |
| `MetricSpec:47`、`METRIC_CATALOG`、`get_metric`、`list_metrics` | **留**（目录变空，机制还在：部门指标是 `dept.<CODE>.<slug>` 动态命名，不靠目录） |
| `validate_metric_binding:227` | **留**，但口径要写清：`mode="display"` 引用的都是平台指标，目录空了以后**所有 display 绑定都会被拒**（`METRIC_UNDEFINED`，可读拒绝，不崩）；`mode="emit"` 不受影响 |
| `DEPARTMENT_METRIC_PREFIX:43`、`department_metric_prefix` | 留 |

### 2.5 后端：`app/oams/render.py`（980 行）

| 位置 | 动作 |
|---|---|
| `_METRIC_MIRROR:177-189`（11 个平台指标的中文名与单位） | **删** |
| `:196-199` `try: from oams.funnel import format_metric as _real_format_metric` | 改导入到 `metric_format` |
| `:216` 用 `_METRIC_MIRROR` 取名字/单位的分支 | 改（名字退化成键名） |
| `:960-978` `_sample_aggregates`（含 `("抖音", 820) ("天猫", 640) ("拼多多", 310)` 三行**伪数据**） | **删**：这是为了演示「外部数据回流」编的数字，客户数据拿掉之后它没有任何依据 |

### 2.6 后端：`app/oams/api.py`（1544 行）

| 位置 | 动作 |
|---|---|
| `:1136-1137` `from oams import funnel as funnel_module` / `funnel_module.format_metric(...)` | 改导入 `metric_format`，逻辑不变 |

### 2.7 模板

| 文件:行 | 动作 |
|---|---|
| `templates/board_body.html:47-69` 「公司指标」整块（含 `:61-67` 空态与 `/metrics/home.json` 链接） | **删** |
| `templates/department_workbench.html:29-51` 「公司产品漏斗」整块（含空态 `:24-28`） | **删** |
| `templates/board.html:11` 只 `include "board_body.html"` | 不动 |
| `templates/base.html:99-109`、`:420-421`、`:570`、`:614`、`:653` `.channel-scorecard` 样式 | **不动**（部门申报渠道用，见 §八） |

## 三、拆掉之后的看板

**公司看板 `/board`**（`board_body.html`）剩下：部门六指标（未完成工作项 / 阻塞 / 待决策 / 未汇报 / 超过 N 天未更新 / 岗位空缺，`:71-83`）、最新申报渠道分条（`:90+`）、下面按部门/岗位的工作项卡片列表。**首屏少了一整块「公司指标」，视觉上更干净**：原来那块是六张小卡片 + 一行波次标签，现在首行直接是部门数字，没有断裂感，不需要补空态。

**部门工作台**（`department_workbench.html`）剩下：页面标签条、试填提示、指标/字段渲染、审核状态。漏斗条消失后，正文第一块就是页面本身——建议顺手在页面标题下补一句「本页数据来自本部门填报」之类的上下文（一行文案，界面写区），否则「怎么没有数字了」会被当成 bug。

**审核队列 `/reviews`**：不涉及，一条都没动。

## 四、能力损失（直说）

- **11 个平台指标**（有设计图 / 已出样 / 打样在制 / 打样未开始 / 打样未完成 / 核价完成 / 已下单 / 未下单 / 下单件数 / 下单金额 / 推广 ROI）是**针织服装行业**的漏斗，跟「组织应用宿主 / 应用商店」不是一件事。留在产品里，等于每次演示都要解释「这些数字来自客户的商品系统」——**是负担，不是能力**。
- **真正被砍掉的能力**是三样，得承认：①「接一个外部系统、把它归一化成内部指标」的**样板**（`DataCenterHTTP` + `normalize_products/development/marketing` 约 180 行，是全仓唯一的外部取数示例）；②「指标目录 + 绑定校验」里 `display` 那一半（引平台指标的展示型绑定）；③「看板顶部有一排公司级数字」这个**视觉锚点**。
- 建议（本轮不做）：把 ① 泛化成插件层的一个「外部数据源」能力（`plugin-host-concept.md` 里本来就是 MCP 工具位），由部门自己带接入；这样样板不丢，客户数据不进仓库。要不要立这条，等这批拆完再说。

## 五、附带清理

| 目标 | 动作 | 归属 |
|---|---|---|
| `integrations/dsh-product-hub-mcp/`（`cordis.patch.yml` 13 行、`package.json` 15 行、`locale/zh.json` 4 行） | 整目录删 | 我（插件宿主层） |
| `docs/runbooks/product-hub-data-access.md`、`docs/runbooks/product-hub-mcp-setup-journey.md` | 删 | 文档 |
| `docs/runbooks/README.md:15-16` 两行目录项、`README.md:52-53` 两行链接 | 删 | 文档 |
| `.env.example:10-21`（`OAMS_DATACENTER_URL`、`OAMS_DATACENTER_FIXTURE`、`OAMS_DEFAULT_WAVE` 三段注释与示例） | 删 | 我 |
| `examples/production-dept.yaml:62-63/:70-72/:157`（`funnel.sample_done/sample_open/ordered` 三条 display 绑定） | 改成 `dept.<CODE>.*` 的 emit，或直接删掉这三条 | 我 |
| `scripts/opensource-redact.txt:4-5`（`192.168.*:8791` → `product-hub.example.com` 两条规则） | 删（重写规则里不再需要它；**测试的写区**） | 测试 |
| `data/design-style-development.json`、`data/design-weekly-test.json`、`data/live-design-department.json`、`data/live-design-interface.json` | 删或换成中性示例（设计部演示数据是客户现场的镜像） | 需你拍：换还是删 |
| 文案残留：`app/oams/descriptor.py`（`oams plugin` 说明里提到商品数据中心）、`app/oams/review.py:58` 注释、`app/oams/upgrade.py` 的 note | 改一行文案 | 我 |

## 六、测试影响

**删（3 个文件、2491 行）**：`tests/test_funnel.py`（579 行，91 处引用）、`tests/test_home_metrics.py`（456 行，43 处）、`tests/fixtures/datacenter_26d.json`（1456 行录制数据）。

**改**：

| 文件 | 处数 | 改什么 |
|---|---|---|
| `tests/test_metrics_catalog.py`（237 行） | 31 | `len(list_metrics()) == 11` → `== 0`；`len(list_metrics(home_only=True)) == 6` → 删；`HOME_DEFAULT` 相关全删；`ORIGINS == ("platform","interface")` → `("interface",)`；保留 emit 绑定校验那些用例 |
| `tests/test_render_modules.py` | 12 | 指标镜像与假数断言（`_METRIC_MIRROR`、`_sample_aggregates` 的抖音/天猫/拼多多）删或改成「不渲染」 |
| `tests/test_mcp_tools.py` | 5 | `list_metrics` 类的工具返回空列表仍要能通过；断言平台指标名的地方改成断言为空 |
| `tests/test_descriptor_v02.py` / `test_descriptor_validation.py` | 4 / 1 | 用了 `funnel.*` display 绑定的样本改成 `dept.*` emit |
| `tests/test_upgrade_v01.py` | 2 | `upgrade.py` 文案提到 `funnel.sample_done`，跟着改 |
| `tests/test_render_interface.py` / `test_entry_rollup.py` | 2 / 2 | 同上，指标名替换 |
| `tests/conftest.py` | 1 | 若引用 datacenter fixture/env 则删 |

**要不要新造数据**：不需要。部门六指标靠部门自己填报，本来就是现成的种子（`data/seed-hr-department.json` 等）；平台指标的假数据一律**不造**——那正是这次要清掉的东西。

## 七、施工顺序（等你说动手）

1. 第一笔：删 `datacenter.py` + `funnel.py` 拆成 `metric_format.py` + 改 `api.py`/`render.py` 导入（先把「取数」断干净，页面暂时显示空块）。
2. 第二笔：`web.py` 删 120 行 + `/metrics/home.json` 路由 + `metrics.py` 删平台目录（页面块消失）。
3. 第三笔：模板两块删 + `examples/production-dept.yaml` 改绑定 + `.env.example` 清三段。
4. 第四笔：`integrations/`、`data/` 与文案清理 + 测试删改（测试同步删）。

每笔跑 `pytest`（真库 0 failed / 0 skipped）与 `bash scripts/opensource-check.sh` 现行组 0 处，各报哈希。

## 八、与派活口径的三处偏差

1. **`.channel-scorecard` 不是商品渠道计分卡**：它是「部门最新申报渠道（AI 代笔 vs 人工）」的分条（`board_body.html:90+`，样式 `base.html:99-109`），数据来自 `board.summary.latest_report_by_channel`，与商品中心无关。**建议保留**，删了会丢掉「AI 使用率」这个内部视角。
2. **`funnel.py` 不能整文件删**：`api.py:1136-1137` 用它的 `format_metric` 给部门指标格式化，整删会连带打断 emit 指标。按 §2.2 拆。
3. **路径**：派活里写的是 `app/workhub/`，11-01 已整体改名成 `app/oams/`，本方案按新路径写；`db/migrations` 的说法同样作废（现在是单文件 `app/oams/schema.sql` + `oams db init`）。

---

## 九、附带要做的三件小的（负责人 11-01 补派）

写区 `db/` 与 CLI；前两件**已经做完并提交**，第三件是核验结论。注意口径变化：11-01 整体改名把 `app/workhub` 改成 `app/oams`（`2246121`），随后又把增量迁移收成单文件建库脚本（`f9fae3d`），所以「`migrate` 命令」今天已经不存在了——下面的结果按现状写，并标出与派活原文的差异。

| # | 派活要求 | 结果 |
|---|---|---|
| 1 | 删 `db/migrations/` 整个目录（十个符号链接指回实体迁移目录） | **已删并提交 `1672c84`**（`chore(db): 删除 db/migrations 下十个符号链接…`）。实测该目录早就是**陈旧副本**：只有 `0001`–`0010`，实体目录当时已有 `0011_collab_threads`、`0012_interface_review_stage`，留着确实会让人以为有两份。现在 `db/` 只剩 `deploy/`、`verify/`。 |
| 2 | 改 `cli.py:124` 那句 `apply the initial migration…` 的帮助文案，命令名不动 | **已改，但命令名也一起变了**：`migrate` 在 `f9fae3d` 里被 `oams db init` 取代（负责人 11-01 的另一条派活，见 §二 口径），现在的帮助是「建表：按 `app/oams/schema.sql` 建出全套对象（首次建库与重复执行都安全）」，`oams db init --help` 正常输出。**`oams migrate` 现在会报 `invalid choice: 'migrate'`**——这是预期，不是回归；文档与脚本里凡是还写 `migrate` 的都要跟着改成 `oams db init`。 |
| 3 | 全新空库跑得通、第二遍幂等 | **本轮实测（当前 HEAD）**：新建空库 `oams_fresh_probe` → `OAMS_DATABASE_URL=<空库> oams db init` 第一遍 exit 0，建出 **19 张表 + 1 个视图**（比旧库少 `schema_migrations`，新机制不再记台账）；第二遍同样 exit 0、输出「建表完成」，不重复建也不报错。探针库随后已 `DROP`，两个共享库一个字节没动。 |

删符号链接那笔的连带验证（当时做的）：`python -c "import workhub.cli"` 正常、`oams migrate --help` 正常；改名之后同样的两跳换成 `import oams.cli` 与 `oams db init --help`，今天复跑仍正常。
