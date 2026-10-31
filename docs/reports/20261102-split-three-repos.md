# 三仓拆分：谁搬哪儿（执行清单，未执行）

> 状态：**只出清单，一个文件都没动**（没有 `git mv`、没有 `git rm`、没有任何 git 操作）。执行要 OAMS负责人 / 老大点头。
> 勘定时间：2026-11-01 06:10 前后 · 基线 `HEAD = e9731ec` · 工作区另有人在改 `app/`、`tests/`，本清单不以他们未提交的改动为准。
> 口径：**开源用户拿到它有用吗？** 有用 → `oams`（公开）；只有我们有用 → `oams-internal`（私有）；只有这个客户有用 → `oams-client-nicebad`（私有，**只放差异、不放代码副本**）。

## 0. 一句话

仓库现在 34 份决策记录、15 张已搬出的评审图、5 份界面规范、6 份示例数据、11 份手册、12 个脚本要分家；**没有一处需要在主仓里 `git mv`**——`docs/reports/` 与内部件靠发布时 `git filter-repo --invert-paths` 剥离，路径原地不动，历史才连得上（理由见 §6）。

---

## 1. 三个仓各自装什么

| 仓 | 装什么 | 判定标准 |
|---|---|---|
| `oams`（公开，AGPL-3.0） | 让外人能把 OAMS 跑起来、写页面、接自己数据库的一切：`app/`、`tests/`、`app/oams/schema.sql`、五份许可文件、`README.md`、`AGENTS.md`、四份界面规范、`docs/runbooks/` 里给使用者的手册、`examples/`、`skills/` | 一个陌生人 clone 下来能不能跑通并写第一页 |
| `oams-internal`（私有） | 只有我们有用：决策记录、内部试行手册、发布工具链、内部画布备份、客户痕迹、验收脚本 | 只对维护者/发布者有意义 |
| `oams-client-nicebad`（私有） | 只有客户用：品牌源、客户专属 descriptor 与数据、部署差异说明。**不放代码副本** | 只在那家客户的交付语境里有意义 |

---

## 2. 逐项去向

### 2.1 `docs/reports/` —— 34 份决策记录（416 KB）

| 路径 | 规模 | 去向 | 迁移命令 | 风险 / 理由 |
|---|---|---|---|---|
| `docs/reports/`（整目录，含 `README.md`） | 34 个文件 / 416 KB | **`oams-internal`**（原地不动，发布时剥离） | 发布时：`git filter-repo --invert-paths --path docs/reports` | 被 **22 处 / 8 个文件**引用（见下表），在主仓里 mv 目录会把这些引用全部打空，且 `scripts/opensource-check.sh:40` 的 `HISTORY_PREFIX='docs/reports/'` 分组逻辑失效 |

这 22 处引用（要动目录就得一起改，这是「不 mv」的第一个理由）：

| 文件:行 | 引用什么 |
|---|---|
| `AGENTS.md:67`、`:68`、`:84`、`:95` | 「报告不回头改」「验收排除报告目录」「长内容落盘」「细节走 P=」四条规矩都以这个路径为前提 |
| `README.md:56` | 「开发档案」里的「决策与验收记录」链接 |
| `docs/design/design-system-v1.md:106` | 间距对齐的取证报告 |
| `scripts/opensource-check.sh:13`、`:40`、`:109`、`:132`、`:134`、`:141`、`:286` | 现行 / 历史两组的判定与计数全绑在这个前缀上 |
| `scripts/opensource-rewrite.sh:137` | 注释里指向资产审计报告 |
| `docs/runbooks/opensource-publish.md:127`、`:150`、`:151`、`:153`、`:298` | 发布手册的自检期望值与分组口径 |

判定理由：34 份全是当时的决策与验收证据，开源用户读了没有可执行价值，反而暴露内部讨论与客户痕迹（现查：历史组口令 4 处、内网 1 处、客户名 83 处）。公开仓不背这些。

### 2.2 内部评审页与画布件

| 路径 | 规模 | 去向 | 迁移命令 | 风险 / 理由 |
|---|---|---|---|---|
| `assets/review/`（15 张） | 仓里 **0 个跟踪文件**（已删）；本机 `.local-backups/internal-figma/assets-review/` 下 **15 个文件**（`2026-10-29-figma-reorg/` 8 个、`2026-10-29-modules/` 7 个，逐个数过） | **不搬**（本机备份即够）；要留证据就 `git add` 进 `oams-internal/assets/review/` | `cp -R .local-backups/internal-figma/assets-review <oams-internal>/assets/` | 第 4 项自检对 `assets/review/` 无规则；它证明的是内部画布的评审过程，公开仓没有读者 |
| `.local-backups/internal-figma/figma-workspace-rules.md`、`figma-spacing-scale-2026-10-31.md` | 2 份，本机 | **`oams-internal`**（放在 `docs/design/legacy/`） | `cp <上面两个文件> <oams-internal>/docs/design/legacy/` | 已被 `316cf3a` 从本仓删除、`AGENTS.md:9` 已改成「画布规则问界面」；放回公开仓会把刚清掉的指针又带回来 |
| `.local-backups/brand-source-20261101/` | 本机，品牌源 | **`oams-client-nicebad`**（或只留本机） | `cp -R .local-backups/brand-source-20261101 <客户仓>/brand/` | `assets/brand/` 与 `logo-src/` 已在重写脚本的移出清单里（`opensource-rewrite.sh:148` 邻近段），别再进任何公开历史 |

### 2.3 `docs/design/` —— 5 份现行规范（144 KB）

| 路径 | 规模 | 去向 | 迁移命令 | 风险 / 理由 |
|---|---|---|---|---|
| `docs/design/design-system-v1.md` | 界面唯一口径 | **留 `oams`** | 无 | 开源用户写页面必读；`AGENTS.md:7` 指着它 |
| `docs/design/tokens.json` | 85 项令牌 | **留 `oams`** | 无 | `AGENTS.md:8` 指着它，机器可读镜像 |
| `docs/design/layout-grid.md` | 12 栅格 | **留 `oams`** | 无 | 排多列的硬约束，`AGENTS.md:17` 指着它 |
| `docs/design/module-refinement-checklist.md` | 模块逐条清单 | **留 `oams`** | 无 | 模块白名单与状态口径，写页面要用 |
| `docs/design/brand-assets.md` | 85 行 | **搬 `oams-internal`**（开源仓留一句「标志在 `app/oams/static/`」） | `git mv docs/design/brand-assets.md <oams-internal>/docs/design/` 并改 `AGENTS.md:10` 那一行为中性标说明 | 现文有「怎么换回内部版」整节、9 张截图逐条对照、内部品牌源路径——公开仓读者用不上；但它是 `AGENTS.md:10` 的必读第 4 条，**搬的同时必须改 AGENTS**，否则指向空文件 |

### 2.4 `assets/screenshots/` 与 `docs/prototypes/`

| 路径 | 规模 | 去向 | 迁移命令 | 风险 / 理由 |
|---|---|---|---|---|
| `assets/screenshots/2026-10-26-tokens/`（5 张） | 1.5 MB 里的大头 | **删**（历史已由重写脚本移出） | `git rm --cached -r assets/screenshots/2026-10-26-tokens` | 已在 `opensource-rewrite.sh:148` 的移出清单第 1 条；`.gitignore:17` 本来就把 `assets/screenshots/` 全忽略了，这些是「忽略生效前就跟踪」的遗留 |
| `assets/screenshots/brand-neutral/`（9 张） | 约 620 KB | **搬 `oams-internal`**（随 `brand-assets.md` 一起） | `git mv assets/screenshots/brand-neutral <oams-internal>/assets/screenshots/` | 被 `docs/design/brand-assets.md` 逐条引用（`:25`–`:33`）；该文搬走，图必须跟着走，否则悬空 |
| `assets/screenshots/trial-onepager/`（3 张） | 未跟踪（本机有） | **待定**：入 `oams` 或改文字 | 若入：`git add -f assets/screenshots/trial-onepager/*.png` 并在 `.gitignore` 加一条例外 | `docs/runbooks/first-page-trial.md:11`、`:53`、`:68` 三处 `![]()` 引用的是**没入库的文件**（`.gitignore:17` 忽略整目录），开源仓里这三张图**今天就是 404**。要么破例入库三张（约 200 KB），要么把那三行改成文字说明 |
| `docs/prototypes/glass-board.html`、`glass-board.png` | 2 个文件 / 1.1 MB | **搬 `oams-internal`**（png 已在历史移出清单 `opensource-rewrite.sh:149`） | `git mv docs/prototypes <oams-internal>/docs/` | 早期玻璃态原型，已被现行规范取代；公开仓留着只是 1.1 MB 包袱。`docs/prototypes/` 被 13 处 / 8 个文件引用（多数在 `docs/reports/` 里，随之一起走） |

### 2.5 `data/` —— 6 个跟踪文件 + 2 个本机文件

| 路径 | 规模 | 去向 | 迁移命令 | 风险 / 理由 |
|---|---|---|---|---|
| `data/mvp-demo.json` | 1.9 KB，`_note: fictional MVP demo`（人事部） | **留 `oams`** | 无 | 虚构、部门中性，正好当「跑通一遍」的样本 |
| `data/mvp-demo-sales.json` | 1.0 KB，虚构业务部 | **留 `oams`** | 无 | 同上，第二个部门用来演示多部门 |
| `data/example-department.json` | 0.7 KB，人事部 | **留 `oams`** | 无 | 被 `scripts/load_department_data.py` 的文档注释当示例用 |
| `data/seed-hr-department.json` | 7.3 KB，文首写明「FICTIONAL DATA… replace it, do not extend it」 | **留 `oams`**（但要复查一遍岗位/证据路径里有没有客户痕迹） | 无 | 目前自检第 5 项对它是 PASS；**换中性三部门那批落地后重判** |
| `data/design-style-development.json` | 6.8 KB，设计部「款式开发打样进度」 | **待定** | 暂不动 | 等后端把演示数据换成中性三部门（`09ab94d`/`e9731ec` 的方案）后一起判；现在搬走会让 `local-trial.md:59` 的示例断掉 |
| `data/design-weekly-test.json` | 1.9 KB，设计部周测试页 | **待定** | 暂不动 | 同上；`scripts/seed-live-interface.py` 默认拿它当示例 |
| `data/live-design-department.json`、`live-design-interface.json` | 各约 2.6 KB，**未跟踪**（`.gitignore:23` `data/live-design-*.json`） | **不进任何仓**（留本机） | 无 | 文件名就说明是「线上真数据导出」；`local-trial.md:59` 拿它当输入，开源读者手上没有这个文件 |

### 2.6 `docs/runbooks/` —— 11 份手册（84 KB）

| 路径 | 去向 | 迁移命令 | 理由 / 风险 |
|---|---|---|---|
| `README.md`（索引） | **留 `oams`** | 无（要删 `:15`、`:16` 两行 product-hub 条目） | 手册入口；删两行后与 §3 清单一致 |
| `local-trial.md` | **留 `oams`** | 无 | 唯一教人把系统跑起来的手册。**风险**：`:24` 起的「改名已落地」段、`:26` 仓库目录沿用旧名、`scripts/start-local-trial.sh:16` 依赖本机 `tmp/demo-db-url`（`tmp/` 已 gitignore），开源读者没有这个文件——要在手册里补「先 export OAMS_DATABASE_URL」这一路 |
| `first-page-trial.md` | **留 `oams`** | 无 | 一页纸首次试用，正是开源用户第一步。**风险**：三处截图 404（见 §2.4） |
| `department-page-lifecycle.md` | **留 `oams`** | 无 | descriptor 制作→试填→审核→启用，核心用法 |
| `department-interface-guide.md` | **留 `oams`** | 无 | 部门界面使用说明，面向最终用户 |
| `account-center-integration.md` | **待定** | 暂不动 | 标题自带「（待定）」、正文首行「尚未实现账号中心适配器」——未实现的内部方向，开源仓可留可搬；建议随「未实现」清单一起在公开仓保留一句说明，避免读者以为能用 |
| `mvp-pilot-guide.md` | **搬 `oams-internal`** | `git mv docs/runbooks/mvp-pilot-guide.md <oams-internal>/docs/runbooks/` 并从索引删一行 | 「给项目负责人使用」的小范围真实试用手册，含招聘试点背景；开源读者的首次试用由 `first-page-trial.md` 覆盖 |
| `opensource-publish.md` | **搬 `oams-internal`** | 同上路径搬，并从索引删一行 | 发布工具链手册：`.venv/bin/git-filter-repo`、本机绝对路径、私有词表放在 `tmp/`——全是维护者视角 |
| `windows-server-deployment.md` | **搬 `oams-internal`** | 同上 | 我们那台 Windows 工作站的部署手册（`D:\oams\app`、pgcrypto 预装），开源用户的环境不是它 |
| `product-hub-data-access.md` | **搬 `oams-internal`**（或随商品中心一起删） | 同上 | 商品中心拆除后这份手册整体作废，见 §3 |
| `product-hub-mcp-setup-journey.md` | **搬 `oams-internal`**（或随商品中心一起删） | 同上 | 同上；这份是「踩坑记录」，只有我们知道踩过 |

### 2.7 `scripts/` —— 12 个脚本

| 路径 | 去向 | 迁移命令 | 理由 / 风险 |
|---|---|---|---|
| `start-local-trial.sh` | **留 `oams`** | 无（改 `:16` 的 `tmp/demo-db-url` 兜底逻辑，改成只认环境变量 + 一句提示） | 本机试用入口，`AGENTS.md:33` 指着它 |
| `test-all.sh` | **留 `oams`** | 无 | 跑全套检查的入口 |
| `load_department_data.py` | **留 `oams`** | 无（`:20` 附近 docstring 里还写着 `oams_runtime` 这个已删角色，顺手改） | 通用「把一份部门数据经 API 灌进去」的工具，开源读者搭自己的部门要用；幂等、走正常授权路径，是设计上的亮点 |
| `seed-live-interface.py` | **留 `oams`**（默认值从设计部换成 `data/example-department.json`） | 无 | 通用「把 descriptor 启用成 live」，但默认参数指向设计部 |
| `seed-work-items.py` | **搬 `oams-internal`** | `git mv scripts/seed-work-items.py <oams-internal>/scripts/` | docstring 第一句就是「Create the design department's open work items」——它是给演示库补数据的，开源仓没有那个库 |
| `ego-grid-check.mjs`、`ego-collab-failure-check.mjs`、`ego-measure.mjs` | **搬 `oams-internal`** | `git mv scripts/ego-*.mjs <oams-internal>/scripts/` 并改 `AGENTS.md:45` | 三个都硬编码 `const ROOT = "/Volumes/工作/aiworkspace/company-workhub"`（`ego-grid-check.mjs:20`、`ego-collab-failure-check.mjs:19`），是**本机**验收工具（`scripts/test-all.sh` 里没有调用它们，不用连带改） |
| `opensource-check.sh`、`opensource-rewrite.sh`、`opensource-redact.txt`、`opensource-mailmap.txt` | **搬 `oams-internal`** | 4 个文件一起 `git mv` 到 `<oams-internal>/scripts/` | 发布工具链，`redact.txt` 是私有词表伴生的脱敏规则、`mailmap.txt` 是身份并线表；公开仓放这些等于把「我们怎么洗历史」摊开。**注意**：`AGENTS.md:70` 那句「`scripts/opensource-check.sh` 会把字面量判红」是文档纪律的依据，搬走后要改成「发布工具在内部仓」 |

### 2.8 `skills/`、`examples/`、`db/`、`integrations/`

| 路径 | 去向 | 迁移命令 | 理由 / 风险 |
|---|---|---|---|
| `skills/workhub-department-interface/SKILL.md` | **留 `oams`**（目录名本批不改，`AGENTS.md:53` 已写明） | 无 | 给外部 AI 写 descriptor 的 skill，开源读者直接用 |
| `skills/workhub-design-system/SKILL.md` | **留 `oams`** | 无 | 同属「怎么写页面」的对外能力 |
| `examples/production-dept.yaml` | **留 `oams`** | 无（`:93` 的 `label: 商品中心款号` 要在 §3 那轮改成中性字段名） | 唯一能过校验的 descriptor 样本，`department-page-lifecycle.md:58` 拿它当示例 |
| `db/deploy/`（3 个 SQL） | **搬 `oams-internal`** 或**删** | `git mv db/deploy <oams-internal>/db/` | 双角色时期的建库脚本遗留，`AGENTS.md:52` 已标「已废弃，别照它建角色」；还在仓里就是给读者挖坑 |
| `db/verify/`（2 个 SQL） | **搬 `oams-internal`** | `git mv db/verify <oams-internal>/db/` | 0002/0004 的历史约束校验件，现行 schema 已由 `app/oams/schema.sql` 覆盖 |
| `integrations/dsh-product-hub-mcp/`（3 个文件） | **搬 `oams-internal`** | `git mv integrations/dsh-product-hub-mcp <oams-internal>/integrations/` | 商品中心 MCP 的 DSH 集成补丁，随商品中心一起退出公开仓 |

### 2.9 顶层与代码本体（结论性，不逐行）

- **留 `oams`**：`app/`、`tests/`、`app/oams/schema.sql`、`pyproject.toml`、`uv.lock`、`LICENSE`、`LICENSING.md`、`CLA.md`、`THIRD-PARTY-LICENSES.md`、`README.md`、`AGENTS.md`、`.gitignore`。
- **不进任何仓**：`tmp/`（已 gitignore，里面有 `demo-db-url` 这类本机口令文件）、`.local-backups/`、`.venv/`。
- `logo-src/`：本机目录里只有一个 `.venv`，**没有跟踪文件**；品牌源在 `.local-backups/brand-source-20261101/`，按 §2.2 进客户仓。

---

## 3. 商品中心拆除后要改的现行文档（一行一处；`docs/reports/` 里的旧报告**不列**）

现状：`app/` 侧已在拆（`3be11e9` 删了商品中心竖切用例与夹具），文档侧**一处都没动**。以下 17 行是现行文档里全部命中（`git grep -niE 'product-hub|product_hub|商品中心|商品数据中心'`，排除 `docs/reports/`）。

| 文件:行 | 现在写的 | 改成 |
|---|---|---|
| `README.md:52` | 「商品中心只读数据接入」链接到 `product-hub-data-access.md` | 整行删（该手册进 `oams-internal`） |
| `README.md:53` | 「商品中心 MCP 接入经过」 | 整行删 |
| `docs/runbooks/README.md:15` | 索引行：product-hub-data-access | 删行 |
| `docs/runbooks/README.md:16` | 索引行：product-hub-mcp-setup-journey | 删行 |
| `docs/architecture/p0-interface-contract.md:236` | §5 标题「标准字段词汇表（冻结，来自商品数据中心）」 | 改成「标准字段词汇表（冻结）」，正文去掉来源依赖；字段名本身可留（`title`/`status`/`evidence` 与商品无关） |
| `docs/architecture/plugin-host-concept.md:42` | 「标准字段集：直接复用商品数据中心的词汇表（实测 3176 款…）」 | 改成中性：「字段词汇表见契约 §5」；那句实测数据属客户语境，删 |
| `docs/architecture/plugin-host-concept.md:82` | 「部门填的款号和商品中心的款号是同一个东西…」 | 改成「部门填的业务编号和公司主干数据的编号可以对齐」，去掉具体系统 |
| `docs/architecture/plugin-host-concept.md:386` | MCP 工具表里「`list_canonical_fields`（源自商品数据中心）」 | 去「源自商品数据中心」 |
| `docs/architecture/plugin-host-concept.md:390` | 「`query_data_center`：只读查商品数据中心（款号/波次/打样状态/订单）」 | 这一行随 MCP 工具一起判：工具若拆掉就删行，留工具就改成「只读查外部业务系统」 |
| `docs/architecture/plugin-host-concept.md:470` | 「标准字段集不自己造，以商品数据中心词汇表为准」 | 改成「以契约 §5 为准」 |
| `docs/architecture/ai-native-workboard-proposal.md:71` | 表里举例「API、数据库（如商品中心只读 API）」 | 举例换中性：「API、数据库（如 ERP 只读接口）」 |
| `docs/architecture/ai-native-workboard-proposal.md:153` | 「是否需要接商品中心等系统事实源（可选）」 | 「是否需要接外部业务系统作为 L1 补充（可选）」 |
| `docs/architecture/frappe-erpnext-adaptation-assessment.md:56` | 「商品中心只读适配仍需编写并验证」 | 去这一分句（该评估本身可与商品中心解耦） |
| `docs/architecture/frappe-erpnext-adaptation-assessment.md:78` | 收尾清单里「商品中心只读 API」 | 换成「外部业务系统只读适配」或删该项 |
| `docs/architecture/workforce-identity-position-permission-implementation.md:53` | 「或商品中心 API 客户端……仍通过独立只读 API 接入」 | 删这一句；该节讲的是身份底座不包含什么 |
| `docs/architecture/workforce-identity-position-permission-plan.md:71` | 「本地商品数据中心的 API 主要使用单一 `PREVIEW_ACCESS_KEY`」 | 删这一句（客户语境，且与我们不接企业登录的结论无关） |
| `docs/architecture/product-positioning-review.md:116` | 「建议先做 L1（接商品中心等已有可信源…）」 | 换成中性「接已有可信源」，或整节随定位复核归档 |

同批一起处理的（不在上面 17 行计数里）：

- `examples/production-dept.yaml:93` —— `label: 商品中心款号` → 改成中性字段名（如「业务编号」），改完跑 `oams plugin check` 保证仍 PASS。
- `scripts/opensource-redact.txt:4`、`:5` —— 两条把内网地址换成 `product-hub.example.com` 的规则，**不要删**：它们洗的是历史里的真地址；只是「product-hub」这个名字会留在内部仓的规则文件里，不进公开仓。
- `app/` 侧 4 处（`descriptor.py:1` 行、`metric_format.py:1`、`metrics.py:3`、`review.py:1` 命中商品中心/数据中心词）——**不是我写区**，列在这里给 OAMS负责人 派活时一起看。

---

## 4. 执行顺序与回退（三刀，按顺序，不许并行）

### 第一刀：内部件出仓（今天就能做，但要负责人点头）

1. 建 `oams-internal` 私有仓（空仓 + 一份 `README` 说明两个仓的关系）。
2. 照 §2 的「搬 `oams-internal`」逐条 `git mv`（或 `cp` 到内部仓后在主仓 `git rm`）。建议**一次搬一个分组、一组一笔提交**，出问题只退一笔。
3. 改引用：`AGENTS.md`（`:10` 品牌标志、`:45` 验收脚本、`:52`–`:53` 目录段、`:70` 自检脚本）、`README.md:52`–`:56`、`docs/runbooks/README.md:15`–`:16`、以及 §2.1 那 22 处里凡是指向被搬文件的。
4. **验收**：`bash scripts/opensource-check.sh` 现行组 0 处（§2.7 搬走后脚本本身不在了，这一步在搬之前跑、留底一份输出）；`bash scripts/test-all.sh` 或 `.venv/bin/pytest -q` 全绿且 **0 skipped**；`git grep -n 'assets/review\|figma-workspace-rules\|docs/prototypes'` 无残留指向。
5. **回退点**：每笔提交单独 revert 即可——因为都是 `git mv`，路径与内容一一对应，撤回无损。**目录改名之前的任何一步都可以回退。**

### 第二刀：客户仓（等真有交付再建，现在不做）

- 建 `oams-client-nicebad`，只放：品牌源、客户 descriptor、客户数据、部署差异说明（一页）。
- **不放代码副本**：跑法写「用公开仓 + `pip install -e .`，配置走环境变量」。
- 验收：客户仓里 `grep -rn 'def \|class '` 不应有业务代码；`git grep -c 'import oams'` 为 0。
- 回退点：客户仓独立，删了不影响公开仓。

### 第三刀：仓库目录改名 `company-workhub` → `oams`（**最后一刀，必须没人正在跑服务**）

硬指着旧目录名的地方（一个个改完再改名，别反过来）：

| 位置 | 现在 | 风险 |
|---|---|---|
| `.venv/bin/*` 的 shebang | `#!/Volumes/工作/aiworkspace/company-workhub/.venv/bin/python` | **改名即全部失效**——所有 `.venv/bin/oams`、`.venv/bin/pytest` 会 `bad interpreter`。改名的同一分钟必须 `python -m venv .venv && pip install -e .` 重建 |
| `.venv/pyvenv.cfg:1` | `home = /…/uv/python/cpython-3.14…`（与目录名无关，但重建时别丢 uv 路径） | 重建后确认 `uv` 路径仍是原来那个 |
| `scripts/ego-grid-check.mjs:20`、`ego-collab-failure-check.mjs:19` | `const ROOT = "/Volumes/工作/aiworkspace/company-workhub"` | 这两个若已搬进 `oams-internal`（§2.7），在那边改；没搬就先改再搬 |
| `docs/runbooks/opensource-publish.md:3`、`:37` | 本机绝对路径 `export REPO=…` | 该手册进内部仓后改 |
| `docs/runbooks/opensource-publish.md:253`–`:256`、`:281` | `mv company-workhub company-workhub-old-20261101`、`cp -R ../company-workhub-old-*` | 那是「换主仓」流程，与本刀不是一回事；改名后这些示例路径要一起更新，否则照抄会指到不存在的目录 |
| `docs/runbooks/local-trial.md:26` | 「仓库目录 `company-workhub` …沿用原样」 | 改名后这句话过期，改成新目录名并注明旧名 |
| 四个 Bot 的工作目录 | 各自配置里写死 `…/company-workhub` | 改名后 4 个 Bot 全部要重设 `work_dir`，否则它们 `cd` 不到 |
| docker 容器 | `docker inspect` 显示 `oams-pg`/`oams-live` 用的是**命名卷**，没有任何 bind mount | ✅ 目录改名**不影响**数据库，这是好消息 |

**验收**：`.venv/bin/python -c "import oams"` 通过；`.venv/bin/oams db init --help` 能跑；`scripts/start-local-trial.sh` 起得来、`127.0.0.1:8000` 可访问；`git status` 干净（改名只动磁盘目录名，git 仓库内容不变）。
**回退点**：把目录名 `mv` 回去、`git status` 应无变化（内容没动过），再重建 venv 即可。**这是唯一一处「目录名」和「仓库内容」纠缠的地方**，所以放最后。

---

## 5. 内部件要不要保留 git 历史：建议保留，但**不在主仓里 `git mv`**

判断：**保留同一段历史，靠发布时过滤，而不是在主仓里把内部件挪到 `internal/` 子目录。**

依据（四条，按分量排）：

1. **引用密度太高**：`docs/reports/` 一处就 22 处 / 8 文件引用，含 `scripts/opensource-check.sh` 的 `HISTORY_PREFIX`、`AGENTS.md` 四条纪律、`README.md` 的开发档案链接。挪目录＝同步改 22 处，且自检脚本的「现行 / 历史」分组逻辑要重写——为一个还没发生的分仓，先动整套验收机制，代价不对等。
2. **发布流程已经支持**：`opensource-rewrite.sh` 的 `--invert-paths` 已有 7 个路径（`assets/brand/`、`logo-src/`、`assets/screenshots/2026-10-26-tokens`、`docs/prototypes/glass-board.png` 等，见 `:148` 附近），`docs/reports` 与 §2 的内部件加进这份清单即可，**改动量就是清单里加几行**。这条路已在 `docs/runbooks/opensource-publish.md` 跑过干跑（218 → 218 提交、自检 exit=0）。
3. **历史连续的价值**：两个仓共享 `2026-10-09` 起的同一段前缀历史，日后内部修的 bug 能 `cherry-pick` 到公开侧；若用 `git mv` 到 `internal/`，公开仓和内部仓从那一刻起路径分叉，之后每次同步都要解冲突。
4. **相反的风险**：`git mv` 进同仓子目录 = 内部件**仍在公开仓的历史里**，发布时还得过滤一次——多了一步，却没省掉过滤。既然都要过滤，就不该先付挪目录的代价。

代价与前提（必须承认）：主仓工作区里暂时还是「内部件与公开件混在根目录」，谁在这段时间误推会带出去。**前提是发布一律走 `opensource-rewrite.sh`，不许 `git push origin main` 直推公开远程**——这条要写进 `AGENTS.md` 的硬规矩。

若负责人仍要 `git mv` 到 `internal/`：那 §2.1 的 22 处、§2.4–§2.8 的引用要在同一刀里全改完，`scripts/opensource-check.sh` 的分组前缀改成 `internal/docs/reports/`，**一天之内做不完，建议等公开仓建好之后再做**（那时主仓就是内部仓，挪不挪都无所谓）。

---

## 6. 风险与待定项（一句话一条）

1. **`assets/screenshots/trial-onepager/` 三张图今天就是 404**（`first-page-trial.md:11`/`:53`/`:68` 引用未入库文件）——开源前必须二选一：入库三张，或改文字。
2. **`brand-assets.md` 搬不搬取决于 `AGENTS.md:10` 是否同步改**，这俩必须同一笔提交，否则必读清单第 4 条指向空文件。
3. **`scripts/opensource-check.sh` 搬走后**，`AGENTS.md:70`「文档里举例不写真名」这条纪律就失去了可执行的检查手段；要么在公开仓留一个只读的轻量版，要么改纪律的措辞。
4. **`local-trial.md` 与 `start-local-trial.sh` 依赖本机 `tmp/demo-db-url`**，开源读者没有 → 手册要把「export OAMS_DATABASE_URL」写成默认路径，`tmp/` 那条降为本地便利。
5. **`account-center-integration.md` 是「待定 / 未实现」**，公开仓要留就顶部写清「未实现、待决定」，别让人以为能用。
6. **`data/design-*.json` 两份待定**：等中性三部门演示数据落地再判，现在搬走会让 `local-trial.md:59`、`seed-live-interface.py` 的示例断链。
7. **`app/` 侧 4 处商品中心词**不在我写区，需后端与 §3 同批处理，否则文档改完代码还留着旧词。
8. 本清单所有路径与行号取自 `HEAD = e9731ec`；执行前请重新核一遍——`app/`、`tests/` 正在被别人改，行号会漂。

---

## 附：本清单的取证命令（照抄可复核）

```sh
cd /Volumes/工作/aiworkspace/company-workhub

git log --oneline -3                                   # 基线
git ls-files -- docs/reports | wc -l                    # 34
git ls-files -z -- docs/reports | xargs -0 du -ch | tail -1   # 416K
git grep -c 'docs/reports' -- . ':!docs/reports'        # 22 处 / 8 文件
git grep -niE 'product-hub|product_hub|商品中心|商品数据中心' -- README.md docs ':!docs/reports'   # §3 的 17 行
git grep -n 'company-workhub' -- . ':!docs/reports'     # §4 第三刀的硬编码清单
git ls-files -- assets                                  # 14 个跟踪文件（.gitignore:17 已忽略整目录）
find .local-backups/internal-figma/assets-review -type f | wc -l    # 15
head -1 .venv/bin/oams                                  # venv shebang 里写死了旧目录名
docker inspect -f '{{.Name}} {{json .Mounts}}' oams-pg oams-live    # 命名卷，无 bind mount
```
