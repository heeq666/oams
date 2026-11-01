# 三仓拆分的文件级清单（`oams` / `oams-internal` / `oams-client-nicebad`）

> 接着上一版 `20261102-split-three-repos.md`（那份给的是「哪些目录」），本文落到「哪些文件、为什么」。
> 只写文档，没动任何文件。判定标准一句话：**开源用户拿到它有用吗**——有用进 `oams`，只有我们内部往回查才用得上进 `oams-internal`，客户专属（数据、部署、交付）进 `oams-client-nicebad`。

## 0. 基线（2026-11-01 18:0x 当场取）

| 项 | 值 | 怎么取 |
|---|---|---|
| HEAD | `52aad71` | `git log -1 --format='%h %s'` |
| 提交数 | **343** | `git rev-list --count HEAD` |
| 远程 | 空 | `git remote -v` |
| `docs/reports/` | **40 份 / 512K** | `git ls-files docs/reports \| wc -l`、`du -sh docs/reports` |

数字一律当场重新取，别引本文的取样值。

## 1. 进 `oams-internal`

| 文件 / 目录 | 体量 | 判定依据 |
|---|---|---|
| `docs/reports/`（整目录，40 份，含 `README.md` 索引本身） | 512K | 过程记录：真实款号、预算、客户名、真主机名都在里面；`git grep -li nicebad` 的 9 个命中全在这个目录。发布时由 `scripts/opensource-rewrite.sh:159-164` 整目录剥离 |
| `docs/runbooks/product-hub-data-access.md` | 5 处商品中心引用 | 单一客户的商品数据中心接入手册，外人无法照做 |
| `docs/runbooks/product-hub-mcp-setup-journey.md` | 9 处 | 同上，且写的是那次接入的经过 |
| `docs/runbooks/windows-server-deployment.md` | — | 我们那台 Windows 工作站的部署记录（主机名/IP 已隐去，但仍是内部环境） |
| `docs/runbooks/opensource-publish.md` | — | 我们自己的开源发布流程，不是产品的一部分 |
| `docs/design/module-refinement-checklist.md` | — | 头部写「状态：**待拍板**」，取证范围是本仓 20 个模块的缺口清单——内部工作流，不是给使用者看的规范 |
| `assets/screenshots/2026-10-26-tokens/`（5 张，900K） | 已剥离 | 真实款号/内部预算的界面截图，`opensource-rewrite.sh:147-150` |
| `docs/prototypes/`（`glass-board.html` + `glass-board.png`，1.1M） | 已剥离 | 早期原型稿，同上块 |

**不进任何仓（只在本机）**：

| 东西 | 为什么 |
|---|---|
| `logo-src/` | 仓里 0 个跟踪文件（`git ls-files logo-src` 空），本机只剩虚环境；品牌源文件在 `.local-backups/brand-source-20261101/` |
| `.local-backups/`（含 `internal-figma/`、历史 bundle） | 本机备份，`.gitignore:29` 已忽略；历史只留 bundle，不进任何仓 |
| `assets/tmp-crop-*.png`、`assets/screenshots/`（本地试用图） | 本机临时件，`.gitignore:17-18` 已忽略 |
| 部署用的真实连接串、令牌 | 只在 `.env` / 环境变量，任何时候都不入库 |

## 2. 进 `oams-client-nicebad`

**结论：今天仓里没有任何客户专属的代码、部署配置或交付说明可搬。** 逐条核过：

| 查什么 | 结果 | 依据 |
|---|---|---|
| 客户名的代码命中 | **0**（`app/`、`tests/`、`scripts/`、`data/` 全无） | `git grep -li nicebad -- . ':!docs/reports'` 空 |
| 客户名的全部命中 | 9 处，**全在 `docs/reports/`** | 上面那条命令去掉排除条件 |
| 客户专属代码（商品中心接入） | 只剩「已下线」的说明文字，没有活的耦合 | `app/oams/mcp/tools.py:466`、`:818`、`app/oams/metric_format.py:9`、`app/oams/web.py`（1 处） |
| 客户数据 | 仓里没有；`data/` 6 个种子文件都是中性演示数据 | `git ls-files data` → `neutral-demo-*.json` ×5 + `seed-hr-department.json`；`grep -rn nicebad data/` 空 |
| 部署配置 / 交付说明 | 没有客户专属文件；唯一的部署手册是内部那份 Windows 记录 | `docs/runbooks/windows-server-deployment.md` 归 `oams-internal` |
| 原集成目录 | 已不存在（0 个跟踪文件） | `git ls-files integrations` 空 |

所以这个仓今天只能是**新建的空仓**（放客户数据、部署配置、交付说明），没有任何文件要搬。唯一能当起点的证据是 `docs/reports/20261101-nicebad-trace-inventory.md`（24K，把旧品牌痕迹逐条盘过），它本身仍归 `oams-internal`。

留一个尾巴给负责人定：**商品中心残留要不要连测试一起清**——`tests/` 里还有 8 个文件提到商品中心（`test_mcp_tools.py` 4 处、`test_metric_format.py` 2 处、`test_metrics_catalog.py` 2 处，另有 `test_upgrade_v01.py`、`test_render_modules.py`、`test_descriptor_v02.py`、`fixtures/department-style-development.json` 各 1-4 处）。它们测的是「下线后目录为空」，不是客户功能，我按「留 `oams`」处理；要一起清得改测试，那不是文档的活。

## 3. 留 `oams` 的边界文件（只列会犹豫的）

| 文件 | 判定 | 依据 |
|---|---|---|
| `docs/runbooks/` 7 本 | **留**：`README.md`（索引）、`local-trial.md`、`first-page-trial.md`、`mvp-pilot-guide.md`、`department-page-lifecycle.md`、`department-interface-guide.md`、`account-center-integration.md` | `README.md:9-14` 的索引表就是这 7 本（含索引自身）；另 4 本见 §1 |
| `docs/design/` 5 份中的 4 份 | **留**：`design-system-v1.md`、`tokens.json`、`layout-grid.md`、`brand-assets.md` | 界面规范与令牌是开发者的入口；`brand-assets.md` 讲中性标与怎么换标，开源版正好用得上（`docs/assets/brand/` 9 张中性标截图随它留，608K） |
| `docs/assets/trial/` 3 张 | **留** | `first-page-trial.md:11/53/68` 引用它们，删了手册就断图（148K） |
| `docs/architecture/` 14 份 | **留 9、移 5**，见下 | 按各文件首屏状态行判断 |
| `examples/production-dept.yaml` | **留** | 唯一一份能过校验的样本，教人怎么写 descriptor；它 `:93` 的 label「商品中心款号」是示例字段，留着不影响公开 |
| `skills/` 两份（`oams-department-interface`、`oams-design-system`） | **留** | 给外部 AI 的 skill，开源用户直接能用 |
| `db/deploy/` 3 个 SQL | **留但标遗留** | 双角色时期的建库脚本，`AGENTS.md` 已注明「已废弃，别照它建角色」；删了历史对不上，留着有注释兜底 |
| `db/verify/` 2 个 SQL | **留** | 约束与空间的验证脚本，跟 schema 一起看有意义 |
| `data/` 6 个种子 | **留** | 都是中性演示数据（`neutral-demo-*` + 人事部门种子），手册要拿它们演示 |

`docs/architecture/` 逐份：**留** `p0-interface-contract.md`、`interface-descriptor-schema.md`、`interface-rules-and-modules.md`、`plugin-host-concept.md`（现行主线）、`module-state-matrix.md`（验收口径）、`collab-room-implementation-plan.md`（已实现）、`workforce-identity-position-permission-implementation.md`、`workforce-identity-position-permission-plan.md`、`v1-ui-redesign-plan.md`（已作废但决定历史在它里面，留着比删掉好——**这个可以争**）；**移** `ai-native-workboard-proposal.md`、`frappe-erpnext-adaptation-assessment.md`、`product-positioning-review.md`、`v1-ui-scope.md`、`v1-hr-department-scope.md`（都是 2026-10-09 的早期内部选型/试点范围，含招聘试点与供应商评估）。

## 4. 拆完会断的东西（拆之前必须先改）

按「改了才不会断」排序：

| 依赖点 | 现状 | 拆完会怎样 | 拆前改成 |
|---|---|---|---|
| `scripts/opensource-check.sh:40` `HISTORY_PREFIX='docs/reports/'`；`:48` `HISTORY_DIR="${OAMS_HISTORY_DIR:-$HISTORY_PREFIX}"`；`:112` `[ -d … ]`；`:121-146` `report_groups()`；`:160`、`:314` 那两句 SKIP/结论 | 历史组的三项（口令/内网/客户名）默认读仓内 `docs/reports/`；也能用 `OAMS_HISTORY_DIR` 指到仓外（`ecd667d` 已实现） | 主仓没有 `docs/reports/` 之后，历史组**记「未验」并 `exit=2`**（不是通过、也不是消失）：三项指标改从 `OAMS_HISTORY_DIR` 那一份读，拆完只是把「可选」变成「唯一来源」 | 发布/CI 的自检命令统一带 `OAMS_HISTORY_DIR=<内部仓的 docs/reports 副本>`；**不建空壳目录当锚点**（§6 已否） |
| `scripts/opensource-rewrite.sh` 的 `PATHS+=(…)`（`:163`、`:178`、`:189` 三个块，其中 `:189` 是 `WITH_STATIC_BRAND=1` 才生效的 4 条 logo） | 共 **19 条前缀**；默认 `WITH_STATIC_BRAND=0` 时生效 **15 条**（不含那 4 条 logo）；当前树（272 个跟踪文件）命中 **57 个**（开 `--with-static-brand` 是 59 个） | 清单**仍然是 19 条**，不是「invert 变成空操作」——只是其中 `docs/reports` 那条在本仓**不再命中任何文件**；同样已 0 命中的还有 `assets/brand`、`logo-src`、`assets/review`、`integrations` 这 4 条（历史里仍靠它们洗）。脚本打印的「删除 N 个路径」只数前缀条数、不数命中文件，所以数字不变，变的是实际移出的文件数 | 同步改 `docs/runbooks/opensource-publish.md` 里那两个「16 条路径」→ **19 条**（默认模式生效 15 条），并把「移出多少个文件」写成当场取、别写死 |
| `docs/runbooks/opensource-publish.md:63`、`:180` | 公开手册里指了具体报告 `20261101-opensource-rewrite-dryrun.md`、`20261101-rename-oams-cli.md:116` | 这两份报告随目录搬走，手册里变成**死链**（它们本身也在剥离清单里，所以只剩「内部仓里能不能找到」的问题） | 改成描述性说法（「装法见内部记录」），别写具体路径 |
| `docs/reports/README.md` 写的是本仓 `AGENTS.md` 的约定（`P=docs/reports/…`） | 靠主仓 AGENTS 定义 | 主仓 AGENTS 已经把 `P=` 改成 `P=<内部记录路径>`，措辞对不上了 | 内部仓要自带自己的 `AGENTS.md` 与记录目录约定（上版清单 §2.6 已提） |
| `AGENTS.md`、`README.md` | **当前 0 处** `docs/reports` 命中（已在本轮改掉） | 不断 | 不用改；但「长内容落盘→内部记录」这条在公开仓里没有落点，得在内部仓写清 |

### 4.1 拆目录当天的验收口径（三句）

```sh
# ① 历史组只认外部来源：指向内部仓副本，三项指标照报；不指就记未验 + exit=2
OAMS_HISTORY_DIR=<内部仓 docs/reports> bash scripts/opensource-check.sh   # 现行 0 处 / 历史三项各自报数 / 历史组不 SKIP
bash scripts/opensource-check.sh                                          # 本仓无目录时：历史组「未验」，exit=2（不是通过）

# ② 重写清单仍是 19 条；命中文件数只少了 docs/reports 那 43 个
grep -c 'PATHS+=(' scripts/opensource-rewrite.sh                          # 3 个块
python3 - <<'PY'                                                          # 输出 `19 59`：19 条前缀、59 个命中（含 4 条 logo）
import re,subprocess
src=open('scripts/opensource-rewrite.sh',encoding='utf-8').read()
paths=[p for b in re.findall(r'PATHS\+=\s*\((.*?)\)',src,re.S) for p in re.findall(r'"([^"]+)"',b)]
files=[f for f in subprocess.run(['git','ls-files'],capture_output=True,text=True).stdout.split('\n') if f]
print(len(paths), sum(1 for f in files if any(f==p.rstrip('/') or f.startswith(p.rstrip('/')+'/') for p in paths)))
PY
# 59 是「把 4 条 logo 也算进去」的口径；默认不带 --with-static-brand 时那 2 个现存 logo 不移出，实际 57。
# 顺手核 4 条今天已 0 命中的前缀（历史里仍靠它们洗）：
for p in assets/brand logo-src assets/review integrations; do echo "$p $(git ls-files "$p" | wc -l)"; done   # 全 0

# ③ 手册两处分开处理（2026-11-01 负责人定）：
#    :86「16 个路径（默认；加 --with-static-brand 是 20 个）」→ 15 / 19，这是现行口径；
#    :330「16 条路径是 2026-11-02 才齐的」不改原文（记的是当时那次重写的事实），只在旁边加指针「（当时的数字；现行口径见 3.1）」
git grep -n '16 个路径\|16 条路径\|20 个' -- docs/runbooks/opensource-publish.md
```

口径三条：**「其中一条不再命中」不等于「整条规则废了」**；**「未验 + exit=2」不等于通过**；**移出的文件数当场取，别照抄 57/59**（含不带 `--with-static-brand` 的差别）。

补两条容易忽略的：

- `docs/reports/` 里报告之间**互相引用**（例如 `20261102-split-three-repos.md` 被本文引用）——搬进内部仓后自洽，不算断，但内部仓要保留完整目录，别只搬其中几份。
- 自检的「客户名/真主机」那组跑的是私有词表（`OAMS_OPENSOURCE_RULES`），词表本来就不进库；报告目录搬走后，只要 `OAMS_HISTORY_DIR` 指向内部仓那份副本，这三项照报数；**不指就记「未验」并 `exit=2`**——不是通过、也不是「永久 SKIP」（`scripts/opensource-check.sh:48`、`:311-316`）。

## 5. 怎么复核这份清单

```sh
git ls-files docs/reports | wc -l          # 40
git grep -li nicebad -- . ':!docs/reports' # 空
git grep -n 'docs/reports' -- . ':!docs/reports' ':!scripts/opensource-*'
git ls-files assets docs/assets docs/prototypes
sed -n '159,164p' scripts/opensource-rewrite.sh
```

## 6. 定论（2026-11-01 负责人拍板）

| 争议点 | 定论 | 理由 |
|---|---|---|
| `docs/architecture/v1-ui-redesign-plan.md` | **留 `oams`** | 虽然作废，但 `AGENTS.md` 目录段指向它、几份现行文档引用过它的取舍过程；删了以后「当初为什么否掉」只剩内部记录，外人读契约会撞到没来由的结论。文件头已有历史注，够了 |
| 商品中心残留的 8 个测试文件 | **留** | 它们测的是「下线后目录为空 / 参数被拒」，不是客户功能；清掉等于把「确实拆干净了」的证据一起删 |
| `oams-client-nicebad` | **现在只建壳，不 `git init`** | 目录里放一份 `README.md`：这里只放客户的数据、部署配置、交付说明，不放代码副本；代码改动一律回流 `oams`，回流不了的以补丁形式放这里并写明原因。等真有交付再初始化 |

**§4 第一条断点的解法（方向已定，脚本还没改）**：不建空壳目录当锚点——空壳正是「看起来在检查」的假绿。改成历史组从**外部路径**取值：环境变量 `OAMS_HISTORY_DIR`，默认 `docs/reports`；主仓没有该目录、但设了外部路径时照样跑真实历史扫描并报真数字；两边都没有时明说「未验」+ `exit=2`，不许报 0。这样内部仍能拿到「口令 4 / 内网 1 / 客户名 89」那组真数，公开 clone 里也不会把「没东西可查」说成「查过了」。

**待办（等拆完才动，现在不改）**：`docs/runbooks/opensource-publish.md` 里「16 条路径」的数字与剥离清单——拆完 `docs/reports` 那条 invert 会变空操作，数字要跟着改。
