# 项目改名 OAMS（含「发布前还欠什么」）

- **谁要的**：Workhub负责人（m01437 派活改名；m01508 定版权署名口径）
- **对应 commit**：本文件所在的那次提交（`git log -1 -- docs/reports/20261101-rename-oams.md`），18 个文件
- **结论**：写区内**对外文本**里的项目名已全部换成 OAMS（Organizational App Management System，中文「组织应用中台」）。剩下的 `Workhub` / `workhub` 命中逐条判过，全部是**代码标识**（包名 `app/workhub`、CLI `workhub`、`WORKHUB_*` 环境变量、DB 名、脚本路径）或**历史证据**（旧报告里的 Bot 名与界面标题截图记录），不属于改名范围。

## 一、改了什么

| 文件 | 改动 |
| --- | --- |
| `README.md` | 标题 `# OAMS`；首段按新定位重写（组织内 AI 应用的宿主 + 应用商店，**不是工作汇报系统**）；「这是什么」重写（放得开 / 管得住 → 宿主 + 应用商店）；架构草图 `Company Workhub` → `OAMS`；`项目边界` 加一句「以下说的是当前这块应用的边界」；`许可与署名` 加项目主页 `oams.dev`（尚未上线） |
| `AGENTS.md` | 标题 `# AGENTS.md — OAMS 协作约定`；首段改成 OAMS 定位一句话 + 技术栈（技术栈描述未动） |
| `docs/architecture/plugin-host-concept.md` | 标题；`:379` 「连上 OAMS 的 MCP 服务」 |
| `docs/architecture/interface-rules-and-modules.md` | `:7` 「OAMS 不是一套固定表单」 |
| `docs/architecture/product-positioning-review.md` | 标题；`:104` 「**OAMS = 公司组织语义的 MCP 服务**」 |
| `docs/architecture/workforce-identity-position-permission-plan.md` | 4 处（校验、建立会话、撤销会话、会话失效延迟） |
| `docs/architecture/workforce-identity-position-permission-implementation.md` | 2 处（专用库、专用 schema） |
| `docs/architecture/frappe-erpnext-adaptation-assessment.md` | 3 处（FastAPI 底座、核心差异层、自有 PostgreSQL 实现） |
| `docs/architecture/ai-native-workboard-proposal.md` | 2 处 |
| `docs/prototypes/glass-board.html` | `<title>` 与 `aria-label`（原型页面上会显示的名字） |
| `docs/runbooks/mvp-pilot-guide.md` | 标题 `# OAMS 小范围真实试用操作说明` |
| `docs/runbooks/account-center-integration.md` | 6 处 |
| `docs/runbooks/product-hub-data-access.md` | 2 处 |
| `docs/runbooks/windows-server-deployment.md` | 1 处（`Keep the OAMS database separate…`） |

## 二、剩下每条命中的判定

### 大写 `Workhub`

| 位置 | 内容 | 判定 | 理由 |
| --- | --- | --- | --- |
| `docs/design/design-system-v1.md:1` | `# Workhub 设计规范 v1` | **未改** | `docs/design/` 是界面写区，不归我 |
| `docs/runbooks/windows-server-deployment.md:33` | `D:\CompanyWorkhub\app` | **已改** `D:\oams\app` | 负责人 2026-11-01 定：这是文档口径不是运维决策——开源版照抄能跑通又不带旧名；目录名本身随意，已补一句「下文按 `D:\oams` 写」 |
| `docs/runbooks/windows-server-deployment.md:87` | `D:\CompanyWorkhub\app\app\workhub\__init__.py` | **已改** `D:\oams\…` | 同一口径，验证输出里的路径一起换 |
| `docs/reports/*.md`（10 个文件 12 处） | `Workhub负责人` / `Workhub测试` / `Workhub后端` | **保留** | Bot 的名字，不是项目名 |
| `docs/reports/20261031-runbook-drift.md:60` | 「试用设置 · Workhub」 | **保留** | 引用当时页面标题的证据，改了就不是当时的证据了 |
| `docs/reports/20261031-review-approval-stamp.md:92` | 「章检查·部门页 · Workhub」 | **保留** | 同上 |
| `docs/reports/20261101-brand-neutral.md:12` | `app/workhub/templates/` | **保留** | 代码路径 |

### 小写 `workhub`（约 320 处，全是代码标识）

| 类别 | 例子 | 判定 |
| --- | --- | --- |
| Python 包目录 | `app/workhub/…`、`db/migrations/0001_workforce_identity_position_permission.sql` | 保留 |
| CLI 命令 | `oams migrate`（主名）/ `workhub`（兼容别名，`pyproject.toml:27-29`） | README 与 AGENTS.md 已改用 `oams`；runbook 里仍是 `workhub`，别名等价、照抄能跑 |
| 环境变量 | `WORKHUB_DATABASE_URL`、`WORKHUB_DEV_AUTOLOGIN`、`WORKHUB_BIND_PORT` | 保留 |
| 数据库名 / schema | `…:5432/workhub`、`workhub.interfaces` | 保留 |
| 脚本 / skill / CSS | `scripts/start-local-trial.sh`、`skills/workhub-department-interface/`、`workhub-modules.css`、`--wh-*` 令牌前缀 | 保留 |

判据：这些字符串**照抄要能跑**。发布面（发行名 `oams`、命令入口 `oams` + 别名 `workhub`）已由后端在 `fcc17b3` 改完；包目录、迁移里的 schema 名、`WORKHUB_*` 环境变量按 `pyproject.toml:2-3` 的约定**一律不动**。

## 三、版权署名（m01508）

版权署名 = **GitHub 账号 `heeq666`**（`login=heeq666`；负责人先报过 `heeq`，后更正——`heeq` 是另一个老号，不是老大的）。这是**故意保留、不在脱敏范围内**的，等自检脚本与脱敏规则那边加白名单（负责人另派人）。

- `LICENSE:1`：`Copyright (C) 2026 heeq` → `Copyright (c) 2026 heeq666`（无 AGPL 前缀句，正文未动，`tail -n +3 LICENSE | diff` 仍与官方原文一致）。
- `CLA.md:5`：权利人写成 `heeq666（Copyright (c) 2026 heeq666）`。
- `LICENSING.md:7`：新增「版权署名 heeq666 为作者的 GitHub 账号（https://github.com/heeq666）。」
- `README.md:3` / `:114`：作者改成 `@heeq666` 并链到 `https://github.com/heeq666`。

改完后自检**现行文件组已全部归零**（口令 0 / 内网 0 / 客户名 0）。剩下 3 项 FAIL 全是**预期残留**，口径一致（现行组允许存在、重写后必须为 0）：跟踪的大文件 3 个（由重写脚本移出历史，定案见 `docs/reports/20261101-opensource-rewrite-dryrun.md:107`）、`docs/reports/` 历史口令 7 处、历史客户名 72 处。

## 四、发布前还欠什么

| 不补不能发 | 发布前应该补 | 发布后跟进 |
| --- | --- | --- |
| 仓库历史里的内网地址与口令（`docs/reports/` 历史组：口令 7 处 + 客户名/主机 72 处），要按 `scripts/opensource-rewrite.sh` 重写历史才能清；**公开仓库前必须先重写** | `docs/design/design-system-v1.md:1` 标题仍是旧名（界面写区）；`oams.dev` 还没有站点 | `scripts/opensource-check.sh` 脱敏规则加白 `heeq666`（负责人派人）；`tests/layout_browser.py:4` 过期注释（测试写区）；`app/workhub/static/workhub-modules.css:363` 过期注释（界面写区） |
| ——（部署目录已改 `D:\oams\app`；仓库历史里的内网地址与口令仍需重写才能清） | `docs/design/design-system-v1.md:1` 旧标题（界面在改）、`oams.dev` 还没站点 | `scripts/opensource-check.sh` 与脱敏规则加白 `heeq666`（负责人派人）；`tests/layout_browser.py:4`、`app/workhub/static/workhub-modules.css:363` 过期注释（别人写区） |

## 五、界面侧（`app/workhub/templates/` + `docs/design/`，界面提供、本文代提交）

### 5.1 模板：提交 `705f34a`（18 个文件 23 处）

改了用户看得见的产品名，共 23 处：

- **17 个页面的 `<title>` 后缀**：`登录 · OAMS`、`看板 · OAMS`、`进度中心 · OAMS`、`页面审核 · OAMS`、`设置 · OAMS`、`部门汇报 · OAMS`、`部门界面 · OAMS`、`界面制作 · OAMS`、`岗位 · OAMS`、`工作项 · OAMS`、`审计 · OAMS`、`试用设置 · OAMS`、`无权限 · OAMS`、`这一页现在打不开 · OAMS`、`部门汇报汇总 · OAMS`、`{{ unit.name }} · OAMS`、`{{ interface.name }} · OAMS`
- **`base.html:6` 的默认 `<title>`**、**`:821` 品牌链接 `aria-label="OAMS 首页"`**、**`:823` 顶栏 wordmark（`OAMS`）**
- **登录页**：`:10` 品牌链接 `aria-label`、`:11` logo `alt`、`:26` 页脚「OAMS · 内部系统，仅限公司网络访问」

**没动**的（都是代码标识，不是显示名）：`wh-*` 类名、`workhub-modules.css` / `workhub-collab.css` 文件名、`WORKHUB_DATABASE_URL` 等环境变量、Python 包目录 `app/workhub/`。全部换名会让 diff 淹没整仓，且与后端「主名 oams、workhub 作兼容别名」的口径一致。

验收：三档 1440 / 1024 / 768 × 登录、看板、进度中心、设置 = 12 页次，`overflowX=0`、`offenders=[]`，`document.title` 与顶栏 wordmark 实测都是 `OAMS`；截图 `assets/screenshots/rename-oams/`（12 张，自检用、不入库）；全量 `pytest` 792 passed / 0 skipped。

### 5.2 `docs/design/`

| 位置 | 改前 | 改后 | 判据 |
|---|---|---|---|
| `design-system-v1.md:1` | `# Workhub 设计规范 v1（界面口径 / 供人 + AI 共用）` | `# OAMS 设计规范 v1（…）` | 首行标题，产品名 |
| `design-system-v1.md:441` | 「之后说『按 workhub 设计规范做这个页面』即可」 | 「按 OAMS 设计规范做这个页面」 | 正文里的产品名（同句 `skills/workhub-design-system/` 是 skill 目录名，保留） |
| `module-refinement-checklist.md:35` | `` `workhub plugin preview` `` | `` `oams plugin preview` `` | 命令行主名已换（`pyproject.toml:28` 主名 `oams`、`:29` 兼容别名 `workhub`），文档跟主名 |

### 5.3 `grep -rniE "workhub" docs/design/` 剩下的逐条判：全部是代码标识，**一条都不用改**

改完后 `docs/design/` 里大写 `Workhub` **0 处**；小写命中 56 个 token，分布 6 个文件，分类如下：

| 类别 | 数量 | 例子 | 为什么不改 |
|---|---|---|---|
| CSS 文件名 | 40 | `workhub-modules.css`、`workhub-collab.css` | 文件名/路径，改名要连带改 `<link>`、`static_url()`、测试断言，与「只改显示名」的范围不符 |
| 仓库内路径 | 12 | `app/workhub/static/…`、`app/workhub/templates/base.html:223` | 代码目录，同上 |
| skill 目录名 | 2 | `skills/workhub-design-system/SKILL.md`、`~/.dsh/skills/workhub-design-system/` | 已发布的 skill 目录名，改了两边路径要同步迁移 |
| 仓库目录名 | 1 | `# Figma 文件规约（company-workhub）` | 指仓库所在的本地目录名，不是产品显示名 |
| 表单用途串 | 1 | `COLLAB_FORM_PURPOSE = "workhub:collab-form:v1"` | 协作室 CSRF 的 purpose 串，改它会让在途发言表单直接 403 |

结论：`docs/design/` 的改名只有 2 处正文 + 1 处命令名，其余留作代码标识。

