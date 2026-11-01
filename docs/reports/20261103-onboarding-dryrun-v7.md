# 公开仓 README 首次上手实录（干净库 · v7）

目标：只照公开仓 `README.md` 与 `docs/runbooks/` 走，不改文档、不改代码，把「一条命令跑起来 + 建第一页 + 过一审」走完，记录卡点。

- 时间：2026-11-01 19:0x–19:3x（本机时间）
- 来源：`git clone git@github.com:heeq666/oams.git` → `/tmp/oams-onboarding-v7`
- 基线：`41c3a46`（369 提交 / 214 跟踪文件）
- 环境：本机 macOS（arm64）；`python3` = **3.9.6**（所以走 README 给的 uv 路线，`.venv` 是 3.12.13）
- 数据库：**全新一次性容器** `oams-onboard-v7`，`postgres:16-alpine`，端口 **55464**，库名 `oams`，账号 `oamsv7`；与 55433/55460 无关，跑完即删
- 应用：`oams serve` 起在 **8002**（8000 被本机演示站占着）；另起 8003 验 `OAMS_DEV_AUTOLOGIN=1` 那条路

## 1. 走通的步骤（按 README 逐条）

| 步骤 | 出自 | 结果 |
| --- | --- | --- |
| `docker run … -p 127.0.0.1:<端口>:5432 postgres:16-alpine` | README「0. 先有一个库」 | OK（arm64 上有 `platform (linux/amd64) does not match` 警告，容器照跑） |
| `uv venv --python 3.12 .venv` + `uv pip install -e .` | README 段首 uv 提示 | OK，装出 `oams` 可执行 |
| `cp .env.example .env` | README | OK（`.env` 已被 gitignore，`git status` 干净） |
| `export OAMS_DATABASE_URL=…` | README | OK |
| `oams db init` | README | 输出「建表完成：schema.sql（幂等，可重复执行）」 |
| `oams bootstrap-admin --name … --employee-code ADMIN001 --org-code COMPANY --org-name 公司` | README | 打印 `member_id` / `position_id` / `org_unit_id` |
| `oams serve` | README | 起在 8000；改 `OAMS_BIND_PORT=8002` 生效 |
| 打开 `/` | README「会先停在登录页」 | 302 → `/board`（未登录被挡），符合 |
| `oams issue-token --member-id …` → `/login?token=…` | README「真实会话」 | 302 → `/board`，登录成功；未带 cookie 直接访问 `/board` 是 200（autologin 关掉时这行其实 302，见下） |
| `OAMS_DEV_AUTOLOGIN=1`（8003 实例） | README「本机试用」 | 无 cookie 直接 200，页面标「开发模式 · 免登录 · 系统管理员」 |
| `/setup` 建部门 → 岗位 → 成员（勾「部门负责人」） | `first-page-trial.md` 第 1 章 | 全部成功：部门 `设计部（DESIGN）`，岗位 `设计师（DESIGNER）`、`设计负责人（DESIGN_LEAD）`，成员 `李设计/DESIGN001`、`王负责/LEAD001`（后者勾了负责人） |
| 进「设计部」→「＋ 新页面」→ 贴 JSON →「保存并预览」 | `first-page-trial.md` 第 2–4 章 | 成功，落到 `/departments/<org>/<interface_id>?saved=1`，状态「待提交」，正文写「已保存到测试区——页面还没正式使用，这条不计入公司汇总」 |
| 页面里点「提交审核」 | 第 5 章 | 成功，负责人 `/reviews` 出现「设计部 · 设计部本周进度」卡片，带「初审通过 / 退回部门」与「最近决定」 |
| 负责人点「初审通过」 | 第 5 章 | `302 /reviews?saved=approved`；负责人队列变「没有轮到你审的页面。」；作者页面立刻可用（出现「提交汇报」表单，页面标题无「待提交」标记） |

数据库落地（`docker exec oams-onboard-v7 psql -U oamsv7 -d oams`）：

- `oams.interfaces`：`status=active`、`review_stage=department`、`reviewed_by=王负责的 member_id`、`version_no=1`
- `descriptor.meta.review` 被系统写入：`{"stage": "department", "status": "approved", "version_no": 1, "reviewed_at": "2026-11-01T11:24:35Z", "reviewed_by": "LEAD001"}` —— 与 `docs/architecture/p0-interface-contract.md` §4「批准由启用节点记录」一致
- `oams.permission_grants`：`workforce.interfaces|review` 共 2 条（`/setup` 勾负责人自动写入，无需手工授权）、`review_company` 1 条；`workforce.reports|read` 3 条
- `oams.approval_records`：**0 行**（审核决定的落地是 `interfaces.*` 与 `descriptor.meta.review`，不是这张表——记一笔防误读）

## 2. 卡点与文档不一致

### A. 公开仓 README 的口令那一行与主仓不同（会让人犹豫）

公开仓 `README.md:20`：

```
  -e POSTGRES_USER='<账号>' -e POSTGRES_PASSWORD=change-me -e POSTGRES_DB='<库名>' \
```

主仓（`/Volumes/工作/aiworkspace/company-workhub`，`35f80c6`）同一行是 `-e POSTGRES_PASSWORD='<你的口令>'`。这是两份 README 的唯一差异（`diff README.md` 只报这一行）。

影响：照抄公开仓会建出一个口令就是 `change-me` 的库，而下一行连接串写的是 `postgresql://<账号>:<口令>@…`——同一屏两处口径不一，读者不确定要不要改。能跑通（把 `<口令>` 填成 `change-me` 即可），但读起来像遗漏。

成因线索：公开仓里这一串是 `1d45866`（「补上手三步」那一笔）引入的，主仓同一笔是 `7145971`、内容是 `'<你的口令>'`；也就是说两边同主题的提交树不同，究竟是谁在推之前改的、还是重写/脱敏过程替换的，要负责人确认。顺手核过：公开仓 README 与主仓 README `diff` **只有这一行**不同。

### B. uv 路线只在段首提了一句，代码块里还是 venv + pip

README 段首写了「uv 建的虚拟环境没有 pip，装依赖那步要换成 `uv pip install -e .`」，但下面的代码块仍是 `python -m venv .venv` + `. .venv/bin/activate` + `pip install -e .`。本机 `python3` 是 3.9.6，不满足 3.11+，只能走 uv——这时必须**自己把块里两行换掉**（我换了，成功）。建议直接在块里加一行注释，别让读者在段首文字和代码块之间来回推。

### C. 「换负责人登录」没有登录方式（唯一真的会让人停一下的地方）

`first-page-trial.md` 第 5 章说「换负责人登录」，但全篇没说负责人怎么登录：

- `/setup` 建成员时生成的一次性登录链接**只显示一次**（`setup.html:9`「离开本页后不再显示」），建完人再回来看不到；
- README 讲了 `oams issue-token` 是「真实会话」那条路，但没说「每个成员各签一张」、也没提 `/logout` 可用于换人。

本次我是回服务器用 `oams issue-token --member-id <负责人 member_id>` 签了一张令牌才切过去（成功）。建议手册在第 5 章补一句兜底：链接丢了就在服务器上重签一张。

### D. 提示级（不影响走通）

- `postgres:16-alpine` 在本机 arm64 上告警 `requested image's platform (linux/amd64) does not match…`，容器照跑；README 没提 `--platform`，macOS 读者会看到这行告警。
- README 说 autologin 的角标在「右下角」，核对属实：`base.html:749` `.dev-switch { position: fixed; right: 16px; bottom: 16px }`，登录后因协作室入口让到 `right: 84px; bottom: 34px`（`:752`）。

## 3. 结论

- 公开仓 README + `first-page-trial.md` **能独立走通**：干净库 → 起站 → 建部门/岗位/两人 → 建页 → 提交 → 一审通过 → 页面启用，全程约 25 分钟，除上面 C 外没有需要猜的地方。
- 需要改文档的两处：A（公开仓 `change-me` 与 `<口令>` 口径统一）、B（uv 写法进代码块）。C 建议补一句兜底，属「读者自救路径」。
- 本次没有修改任何文档与代码；容器 `oams-onboard-v7`（55464）与 `/tmp/oams-onboarding-v7` 用完即删，令牌与口令落在 `/tmp` 临时文件，跑完全部清理。
