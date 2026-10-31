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
