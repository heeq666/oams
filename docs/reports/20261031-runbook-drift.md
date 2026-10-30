# 手册对账：三份 runbook 实跑漂移清单（2026-10-31）

> 谁要的：Workhub负责人（派活口径：按三份手册实操一遍，查命令能否照抄、端口参数、界面文案，以及「手册写了系统没有 / 系统有手册没提」）。
> 对应 commit：`c860930`（对账时的 HEAD；本清单只改 `docs/`，不含代码改动）。
> 结论：主干流程能照抄跑通（建库 → 迁移 → 建管理员 → 导部门 → 起服务 → 四个页面全 200），但有 **1 条功能级漂移**（种子数据里的普通设计师打不开任何填写页），另有 **12 条**命令、文案、口径不一致，**4 条**系统有而手册没写。

## 怎么跑的（可复现）

- 环境：Docker 容器 `workhub-live`（Up 8 天，`postgres:16-alpine`，`55460→5432`）；项目 `.venv`。
- 服务：用已在跑的 8000 实例（PID 37063，带 `WORKHUB_DEV_AUTOLOGIN`），**没有另起服务抢端口**。
- 「免登录关掉之后」的三条断言另起 8001 实例（`WORKHUB_DEV_AUTOLOGIN=0`）验证，验完即停。
- 身份切换用 `workhub_dev_worker` cookie（`curl -b workhub_dev_worker=STAFF001`），与界面右下角角标走同一条代码路径。
- 实跑过的命令：`workhub migrate`、`workhub bootstrap-admin`、`load_department_data.py`（dry run）、`seed-live-interface.py`、`workhub issue-token`、`workhub plugin check`。
- 副作用披露：实跑 `seed-live-interface.py` 改了试用库——`design-sampling` 由 v2（`c054da3e…`）归档、启用 v3（`43003e56…`）。跑之前确认过没有 pytest 在跑。

---

## 一、功能级：普通设计师打不开任何填写页（阻断）

手册把「部门成员打开本部门界面填写」写成了既有能力，实测走不通。

| 手册 | 手册怎么说 | 实际 |
|---|---|---|
| `local-trial.md:104` | 部门界面 `/interfaces` —— 部门成员打开本部门界面填写 | `STAFF001`（设计师岗）打开 → **303 送回 `/progress`** |
| `local-trial.md:105` | 填写页 `/interfaces/<id>` —— 按描述渲染出的表单 | 同上，303 送回 `/progress` |
| `department-page-lifecycle.md:21` | 打开「进度中心」，左侧选中自己的部门 | `/departments/<设计部>` 同样 303 送回 `/progress` |

**根因**：这三处路由都要 `workforce.reports/read`（`app/workhub/web.py:1177` 的 `/interfaces`、`:600` 的 `/departments/{id}`、`:1252` 的 `/interfaces/{id}`），而种子数据里 `DESIGNER` 岗位只有 `workforce.reports/submit` + `workforce.interfaces/read`（`data/live-design-department.json` 的 grants 段，`load_department_data.py` dry-run 输出可核）。缺 `reports/read` 就被 `_denied` 接管，303 到第一个能看的页面（`web.py:200-217`），不留提示条。

**为什么 `/setup` 建的成员没事**：引导页建成员时固定授予 `PILOT_REPORTING_GRANTS`（`app/workhub/web.py:1642-1648`），里面含 `reports/read`。所以「手册第 2 章建的号能填，种子数据里的号不能填」——两条路径的权限集不一样。

**建议（要负责人定，我改不了代码）**，二选一：

1. 种子数据补 `workforce.reports/read`（改 `data/live-design-department.json` 的 `DESIGNER` grants，重跑 loader 即可）；
2. 三处路由改用 `workforce.interfaces/read`（`/interfaces/{id}` 另需 `reports/submit`）——这几个页面本来就是界面页，不是汇报页。

我倾向 2（权限点用在它该用的资源上），但 1 改动小、不动代码。在此之前，手册这两行不能照写。

---

## 二、`docs/runbooks/local-trial.md`

| # | 行 | 手册怎么说 | 实际行为 | 建议 |
|---|---|---|---|---|
| 1 | `:11-13` | `docker run … -p 55460:5432` | 绑到 **0.0.0.0**（`docker ps` 显示 `0.0.0.0:55460->5432/tcp, [::]:55460->5432/tcp`），与 `:118`「数据库只监听本机端口，不要暴露到公网」自相矛盾 | 改成 `-p 127.0.0.1:55460:5432` |
| 2 | `:19-20` `:23` | `bootstrap-admin`「只做一次」，把打印的 `member_id` 记下来 | 重复执行直接拒绝并退出：`An all-scope administrator grant already exists; refusing to bootstrap another administrator.`，此时没有 `member_id` 可记 | 补一句「已有全公司管理员时会拒绝，`member_id` 从库里或 `/setup` 现有成员取」 |
| 3 | `:32` `:120` | 页面描述是旧版（v0.1）就重跑 `seed-live-interface.py` | 重跑会**归档旧版并新建一行**，`interface_id` 变了：v2 `c054da3e…` → archived，v3 `43003e56…` → active；旧地址 `/interfaces/c054da3e…` 变 303 | 补一句「重跑会换页面地址，旧链接失效，按新地址重开」 |
| 4 | `:31` | 只给 `… --apply` | 不带 `--apply` 是 dry run（`scripts/load_department_data.py:321-322`），实测输出 `0 new, 30 already present, session revoked` | 补一句「先不带 `--apply` 预览，确认后再加」 |
| 5 | `:35` | 默认 127.0.0.1:8126，可用 `WORKHUB_LOADER_PORT` 换；两个环境变量缺一即退出 | ✅ 与代码一致（`scripts/load_department_data.py:55`、`:326-329`） | 不用改 |
| 6 | `:43` `:57` | uvicorn 直启、`start-local-trial.sh` 两条路径 | 8000 被占时手册没说怎么办（对账时就被占着）。换 `--port` 之后，`:97` 的登录地址与 `:104-107` 四页地址都得跟着改 | 补一句「8000 被占就换端口，下文所有地址跟着换」 |
| 7 | `:50` `:60` | 退出登录会明确告诉你退不掉；工号不存在或已离职停在登录页并提示 | ✅ 一致（退出提示 `web.py:447`，登录页提示 `web.py:421`） | 不用改 |
| 8 | `:64` `:66` | 切换结果存 cookie 12 小时；免登录关掉后 `POST /dev/identity` 返回 404 | ✅ 一致（`web.py:480` `max_age=12*3600`；8001 实例实测 `POST /dev/identity` → 404、`GET` → 405） | 不用改 |
| 9 | `:74-78` | 授权写成 `workforce.grants:manage`、`workforce.interfaces:review`（冒号） | 同一份系统里两种写法：代码 `security.py:102` 用冒号，loader 输出与页面拒绝文案用斜杠 `workforce.interfaces/review`；`department-page-lifecycle.md:37/39/41` 用斜杠 | 手册统一一种，推荐斜杠（与 dry-run 输出、界面提示一致） |
| 10 | `:107` | 页面叫「汇报汇总」 | 顶部导航文案是「**汇报中心**」，页面标题是「部门汇报汇总」 | 三处挑一个词 |
| 11 | `:117` | 登录链接「有效期 8 小时（默认）」 | 8 小时 ✅（`config.py:11` `session_ttl_hours=8`，`security.py:28`）。但 `issue-token` 没有 TTL 参数，改法只有环境变量 `SESSION_TTL_HOURS`，手册没写 | 补「要改就设 `SESSION_TTL_HOURS`」 |
| 12 | `:118` | 数据库只监听本机端口 | 见第 1 条，实际 0.0.0.0 | 与第 1 条一起改 |

---

## 三、`docs/runbooks/mvp-pilot-guide.md`

| # | 行 | 手册怎么说 | 实际行为 | 建议 |
|---|---|---|---|---|
| 13 | `:21` vs `:68` | 同一页两处叫法：「设置 → 试用与开关」、「「试用设置」页」 | `/settings` 左栏确有「试用与开关」指向 `/setup` ✅；`/setup` 的页面标题是「试用设置 · Workhub」 | 统一叫法（导航叫试用与开关，标题叫试用设置，建议手册跟导航） |
| 14 | `:23-25` | 建部门 → 建岗位 → 建成员并分配岗位，页面同时授予该岗位的汇报权限并生成一次性登录链接 | ✅ `/setup` 就是这三步，按钮文案「建立成员并生成登录链接」，建完自动授予 `PILOT_REPORTING_GRANTS`（`web.py:1642-1648`，含 `reports/read`、`reports/submit`） | 不用改 |
| 15 | `:26` | 「工作项」页面 | 页面标题「工作项」，左栏入口叫「工作项管理」（`/admin/work-items`） | 可保留，建议括注路径 |
| 16 | `:30` | `PATCH /v1/members/<member_id>/status` 写 `suspended`/`departed`，该成员全部会话当场作废 | ✅ 存在（`api.py:388`），会 `token_version+1` 并撤销全部 session（`api.py:404`）。**但只有 `departed` 会同时结束岗位任职**（`api.py:406-415`），`suspended` 不动任职关系 | 补一句两者差别，免得运维以为停用就收回了部门范围 |
| 17 | `:36` | 部门负责人登录后进入「部门汇报」 | `/reports` 标题是「部门汇报」✅；`DESIGN001` 有 `reports/read` 能进 | 不用改（但普通设计师进不去，见第一节） |
| 18 | `:40` | 公司管理者登录后进入「进度中心」 | ✅ `/progress` | 不用改 |
| 19 | `:50` | 打开别的部门的直接链接，应被带到能看的页面，不弹 403、不留提示条 | ✅ 与 `_denied` 一致（`web.py:200-217`，GET 303 到 `_landing_url`） | 不用改 |
| 20 | `:72` | 试用设置页为所选岗位授予「本部门汇报所需的固定权限」 | 固定五条 ✅（`web.py:1642-1648`），但授权范围是 `scope_type="all"`（`web.py:1767`），不是「本部门」 | 把「本部门」去掉，或改代码收窄范围 |

---

## 四、`docs/runbooks/department-page-lifecycle.md`

| # | 行 | 手册怎么说 | 实际行为 | 建议 |
|---|---|---|---|---|
| 21 | `:22` | 点分页栏最右的「＋ 新页面」 | ✅ 在 tab 循环之后（`app/workhub/templates/department_workbench.html:16`） | 不用改 |
| 22 | `:14` `:24` | 新页面带「待提交审核」标记 | tab 上的徽标实际是「**待提交**」（`department_workbench.html:12`）；「待提交审核」只出现在进页后的 flash（`:19`，映射在 `web.py:790`） | 手册改成「带「待提交」徽标」，或让界面统一 |
| 23 | `:28` | 被退回时页面顶部显示公司写的退回原因 | ✅ 两行：`退回原因类型：…`（`:69-70`）+ `公司审核意见：…`（`:72-73`，取 `interfaces.review_note`） | 不用改 |
| 24 | `:32` | 打开「页面审核」，看到所有待审核页面 | ✅ `/reviews`，当前待审 0 条，空态「没有待审核的页面。」 | 不用改 |
| 25 | `:37` `:39` `:41` | 审核人需要 `workforce.interfaces/review`；系统管理员岗位 + 设计部负责人、设计部管理员已授予 | ✅ 与 loader dry-run 输出一致（三个岗位都有这一条） | 不用改 |
| 26 | `:43` | 审核人与页面是否同部门，服务端不校验 | ✅（`web.py:1086-1135` 只校验权限） | 不用改 |
| 27 | `:47` `:48` `:53` `:56` | 试填靠 `entry_mode` 隔离；通过新版自动归档旧版；试填保持 draft；撤回只在未给意见时可用 | ✅ 四条都对（`web.py:789` 的 `draft_mode`；归档见 `web.py:1086-1135`，实跑 seed 也是这个行为；撤回条件 `department_workbench.html:77` 的 `not page.reviewed_at`） | 不用改 |

---

## 五、系统有、手册没写

| # | 东西 | 在哪 | 为什么值得写进手册 |
|---|---|---|---|
| 28 | `workhub serve` | `app/workhub/cli.py:99`，读 `bind_host` / `bind_port`（默认 `127.0.0.1:8000`，`config.py:12-13`） | `AGENTS.md`「运行」提了，三份手册都只教 `uvicorn` 直启；`serve` 更短且端口走配置 |
| 29 | `workhub plugin check / preview / upgrade` | `app/workhub/plugin_cli.py`，**全离线**（不连库、不联网） | 这是 `/setup/interfaces` 之外另一条制作路径，可在提交前自检。实测 `workhub plugin check examples/production-dept.yaml` → 通过 |
| 30 | `/setup` 引导页 | `app/workhub/web.py:1659` 起 | `local-trial.md` 一次都没提它，但它是本机试用里建部门/岗位/成员最快的路径（不用手敲 CLI） |
| 31 | `SESSION_TTL_HOURS` | `app/workhub/config.py:11` | 手册说「8 小时（默认）」却没说怎么改；`issue-token` 没有 TTL 参数 |

---

## 六、照抄就能过的部分（省得后面再核一遍）

- `local-trial.md:15-16`、`:28-29`、`:42`、`:90` 的环境变量块：`WORKHUB_DATABASE_URL` + `WORKHUB_MIGRATOR_URL` 照抄可用，`migrate` 幂等（已应用的迁移逐条打印 `Already applied`）。
- `local-trial.md:11-13` 的容器参数（除端口绑定外）：镜像 `postgres:16-alpine`、库名、密码与在跑的容器一致。
- `local-trial.md:97` 的登录地址形式 `http://127.0.0.1:8000/login?token=…&next=/interfaces`：`issue-token` 返回的 `access_token` 可直接用，`expires_at` 实测 8 小时后。
- 四个页面的地址（`:104-107`）全部 200：`/interfaces`、`/interfaces/<id>`、`/setup/interfaces`、`/interfaces/board`。
- `department-page-lifecycle.md` 的审核闭环：`/reviews` 的「通过并启用」「退回部门」按钮、退回必填原因类型 + 说明、通过后归档旧版，都与实现一致。

---

## 待负责人拍板

1. 第一节的两条修法选哪个（种子数据补 `reports/read`，还是三处路由改用 `interfaces/read`）。
2. 授权写法统一冒号还是斜杠（涉及两份手册共 6 行）。
3. 上面 12 条文案/口径改动要不要我直接改——都在我的写区（`docs/runbooks/`），你说改我就改并提交。
