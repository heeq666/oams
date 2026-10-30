# 手册对账：三份 runbook 实跑漂移清单（2026-10-31）

> 谁要的：Workhub负责人（派活口径：按三份手册实操一遍，查命令能否照抄、端口参数、界面文案，以及「手册写了系统没有 / 系统有手册没提」）。
> 对应 commit：`c860930` 对账、`4e93e5d` 首版清单，本版含三份手册的修改（只改 `docs/`，不含代码改动）。
> 结论：主干流程能照抄跑通（建库 → 迁移 → 建管理员 → 导部门 → 起服务 → 四个页面全 200）。**一条功能级漂移已定性**：填写页要 `workforce.reports/read` 这个要求本身是对的（填写页要读汇总数据，才知道自己填的进了哪个口径），错在**种子数据的岗位权限没配全**——所以不是改路由，是补种子数据。**这条差异必须写进手册**：用 `/setup` 引导页建号会自动带 `reports/read`，按第 1 章（种子数据）建的普通设计师只有 `reports/submit`，读者照第 1 章建号会撞墙。其余 12 条口径漂移已按拍板改完，4 条「系统有手册没写」留作待办。

## 怎么跑的（可复现）

- 环境：Docker 容器 `workhub-live`（Up 8 天，`postgres:16-alpine`，`55460→5432`）；项目 `.venv`。
- 服务：用已在跑的 8000 实例（PID 37063，带 `WORKHUB_DEV_AUTOLOGIN`），**没有另起服务抢端口**。
- 「免登录关掉之后」的三条断言另起 8001 实例（`WORKHUB_DEV_AUTOLOGIN=0`）验证，验完即停。
- 身份切换用 `workhub_dev_worker` cookie（`curl -b workhub_dev_worker=STAFF001`），与界面右下角角标走同一条代码路径。
- 实跑过的命令：`workhub migrate`、`workhub bootstrap-admin`、`load_department_data.py`（dry run）、`seed-live-interface.py`、`workhub issue-token`、`workhub plugin check`。
- 副作用披露：实跑 `seed-live-interface.py` 改了试用库——`design-sampling` 由 v2（`c054da3e…`）归档、启用 v3（`43003e56…`）。跑之前确认过没有 pytest 在跑。

---

## 一、功能级：普通设计师打不开任何填写页

| 手册 | 手册怎么说 | 实际 |
|---|---|---|
| `local-trial.md:140` | 部门界面 `/interfaces` —— 部门成员打开本部门界面填写 | `STAFF001`（设计师岗）打开 → **303 送回 `/progress`** |
| `local-trial.md:141` | 填写页 `/interfaces/<id>` —— 按描述渲染出的表单 | 同上，303 送回 `/progress` |
| `department-page-lifecycle.md:21` | 打开「进度中心」，左侧选中自己的部门 | `/departments/<设计部>` 同样 303 送回 `/progress` |

**根因**：这三处路由都要 `workforce.reports/read`（`app/workhub/web.py:1177` 的 `/interfaces`、`:600` 的 `/departments/{id}`、`:1252` 的 `/interfaces/{id}`），而种子数据里 `DESIGNER` 岗位只有 `workforce.reports/submit` + `workforce.interfaces/read`（`data/live-design-department.json` 的 grants 段，`load_department_data.py` dry-run 输出可核）。缺 `reports/read` 就被 `_denied` 接管，303 到第一个能看的页面（`web.py:200-217`），不留提示条。

**拍板（2026-10-31）**：`reports/read` 这个要求是对的，**不动路由**，补种子数据的岗位权限。

**为什么两条路不一样**：`/setup` 引导页建成员时固定授予 `PILOT_REPORTING_GRANTS`（`app/workhub/web.py:1642-1648`，含 `reports/read`），所以手册第 2 章建的号能填；种子数据建的号不能填。**这条差异已写进 `local-trial.md`「四个页面」一节。**

**仍在核实**：负责人反馈管理员身份也打不开，可能还有第二个原因，已交后端查。本清单不据此改代码。

---

## 二、`docs/runbooks/local-trial.md`

| # | 原行 | 手册原来怎么说 | 实际行为 | 状态 |
|---|---|---|---|---|
| 1 | `:11-13` | `docker run … -p 55460:5432` | 绑到 **0.0.0.0**（`docker ps` 显示 `0.0.0.0:55460->5432/tcp, [::]:55460->5432/tcp`），与「数据库只监听本机端口」自相矛盾 | **已改**：`-p 127.0.0.1:55460:5432` |
| 2 | `:19-20` `:23` | `bootstrap-admin`「只做一次」，记下打印的 `member_id` | 重复执行直接拒绝并退出：`An all-scope administrator grant already exists; refusing to bootstrap another administrator.`，此时没有 `member_id` 可记 | **已改**：补了拒绝后的取号办法 |
| 3 | `:34` `:158` | 描述是旧版就重跑 `seed-live-interface.py` | 重跑会归档旧版并新建一行，`interface_id` 变了（v2 `c054da3e…` → archived，v3 `43003e56…` → active），旧地址变 303 | **已改**：两处都写明「地址会变」 |
| 4 | `:31` | 只给 `… --apply` | 不带 `--apply` 是 dry run（`scripts/load_department_data.py:321-322`），实测输出 `0 new, 30 already present, session revoked` | **已改**：补了先预演 |
| 5 | `:35` | 默认 127.0.0.1:8126、`WORKHUB_LOADER_PORT`、两个环境变量缺一即退出 | ✅ 与代码一致（`scripts/load_department_data.py:55`、`:326-329`） | 不用改 |
| 6 | `:43` `:57` | uvicorn 直启 / `start-local-trial.sh` | 8000 被占时手册没说怎么办（对账时就被占着）；换端口后下文所有地址都得跟着换 | **已改**：补了「被占就换端口，下文地址一起换」 |
| 7 | `:50` `:60` | 退出登录会明确告诉你退不掉；工号不存在或已离职停在登录页并提示 | ✅ 一致（`web.py:447`、`web.py:421`） | 不用改 |
| 8 | `:64` `:66` | 切换存 cookie 12 小时；关掉免登录后 `POST /dev/identity` 返回 404 | ✅ 一致（`web.py:480`；8001 实例实测 404 / GET 405） | 不用改 |
| 9 | `:74-78` | 授权写 `workforce.grants:manage`、`*:manage`、`workforce.interfaces:review`（冒号） | 同一系统两种写法：代码 `security.py:102` 冒号，loader 输出与界面拒绝文案斜杠 | **已改**：三行统一成 `workforce.<资源>/<动作>` |
| 10 | `:107` | 页面叫「汇报汇总」 | 顶部导航是「汇报中心」，页面标题是「部门汇报汇总」 | **已改**：表格改成「汇报中心」 |
| 11 | `:117` | 有效期 8 小时（默认） | 8 小时 ✅（`config.py:11`、`security.py:28`），但 `issue-token` 没有 TTL 参数，只能设 `SESSION_TTL_HOURS` | **已改**：注明环境变量 |
| 12 | `:156` | 数据库只监听本机端口 | 见第 1 条 | **已改**（随第 1 条生效） |
| 13 | 新增 | —— | 读者不知道填写页要 `reports/read`，也不知道两条建号路径权限集不同 | **已补**：「四个页面」一节加了整段说明 |

---

## 三、`docs/runbooks/mvp-pilot-guide.md`

| # | 原行 | 手册原来怎么说 | 实际行为 | 状态 |
|---|---|---|---|---|
| 14 | `:21` vs `:68` | 同一页两个叫法：「设置 → 试用与开关」、「「试用设置」页」 | `/settings` 左栏确有「试用与开关」指向 `/setup` ✅；`/setup` 页面标题是「试用设置 · Workhub」 | **已改**：统一叫「试用与开关」并括注 `/setup` |
| 15 | `:23-25` | 三步建部门/岗位/成员，同时授予汇报权限并生成一次性登录链接 | ✅ `/setup` 就是这三步，按钮「建立成员并生成登录链接」，自动授予 `PILOT_REPORTING_GRANTS` | 不用改 |
| 16 | `:26` | 「工作项」页面 | 页面标题「工作项」，左栏入口叫「工作项管理」（`/admin/work-items`） | **已改**：括注路径与入口名 |
| 17 | `:30` | `suspended`/`departed` 都让会话当场作废 | ✅ 存在（`api.py:388`），`token_version+1` 并撤销全部 session（`api.py:404`）。但只有 `departed` 会同时结束岗位任职与授权（`api.py:406-415`） | **已改**：补了两者差别 |
| 18 | `:36` | 部门负责人进入「部门汇报」 | `/reports` 标题是「部门汇报」✅，`DESIGN001` 有 `reports/read` 能进 | 不用改 |
| 19 | `:40` | 公司管理者进入「进度中心」 | ✅ `/progress` | 不用改 |
| 20 | `:50` | 打开别的部门直接链接，被带到能看的页面，不弹 403、不留提示条 | ✅ 与 `_denied` 一致（`web.py:200-217`） | 不用改 |
| 21 | `:72` | 为所选岗位授予「本部门汇报所需的固定权限」 | 固定五条 ✅（`web.py:1642-1648`），但授权范围是 `scope_type="all"`（`web.py:1767`），不是「本部门」 | **已改**：写明五条与「全公司范围」 |

---

## 四、`docs/runbooks/department-page-lifecycle.md`

| # | 原行 | 手册原来怎么说 | 实际行为 | 状态 |
|---|---|---|---|---|
| 22 | `:14` `:24` | 新页面带「待提交审核」标记 | 分页栏徽标实际是「**待提交**」（`department_workbench.html:12`）；「待提交审核」只出现在进页后的 flash（`:19`，映射 `web.py:790`） | **已改**：两处改成「待提交」+ 说明 |
| 23 | `:22` | 点分页栏最右的「＋ 新页面」 | ✅ 在 tab 循环之后（`department_workbench.html:16`） | 不用改 |
| 24 | `:28` | 被退回时页面顶部显示公司写的退回原因 | ✅ 两行：`退回原因类型：…`（`:69-70`）+ `公司审核意见：…`（`:72-73`，取 `interfaces.review_note`） | 不用改 |
| 25 | `:32` | 打开「页面审核」看到所有待审核页面 | ✅ `/reviews`，当前待审 0 条，空态「没有待审核的页面。」 | 不用改 |
| 26 | `:37` `:39` `:41` | 审核要 `workforce.interfaces/review`；已授予三个岗位 | ✅ 与 loader dry-run 输出一致，写法本来就是斜杠 | 不用改 |
| 27 | `:43` | 审核人与页面是否同部门，服务端不校验 | ✅（`web.py:1086-1135` 只校验权限） | 不用改 |
| 28 | `:47` `:48` `:53` `:56` | `entry_mode` 隔离、归档旧版、试填保持 draft、撤回只在未给意见时可用 | ✅ 四条都对（`web.py:789`、`web.py:1086-1135`、`department_workbench.html:77`） | 不用改 |

---

## 五、系统有、手册没写（已按 2026-10-31 拍板补进手册）

| # | 东西 | 在哪 | 为什么值得写进手册 | 状态 |
|---|---|---|---|---|
| 29 | `workhub serve` | `app/workhub/cli.py:99`，读 `bind_host` / `bind_port`（默认 `127.0.0.1:8000`，`config.py:12-13`） | `AGENTS.md`「运行」提了，三份手册都只教 `uvicorn` 直启 | **已改**：`local-trial.md`「启动服务」改成推荐 `workhub serve`，`uvicorn` 直启降为备选；实测 `WORKHUB_BIND_PORT=8011 … cli serve` 起在 8011 |
| 30 | `workhub plugin check / preview / upgrade` | `app/workhub/plugin_cli.py`，**全离线**（不连库、不联网） | `/setup/interfaces` 之外另一条制作路径，可在提交前自检 | **已改**：`department-page-lifecycle.md` 新增「提交前自检（离线，不连库）」一节 + 第 3 步前一句提醒。实测 `check` 输出「OK 通过…」退出码 0，`preview --out` 写出 5218 字节 HTML |
| 31 | `/setup` 引导页 | `app/workhub/web.py:1659` 起 | `local-trial.md` 一次没提它，但它是本机试用里建部门/岗位/成员最快的路径 | **已改**：`local-trial.md` 新增「建部门、岗位、成员：用 `/setup` 引导页（最快）」一节，「准备一个部门」处加了指引 |
| 32 | `SESSION_TTL_HOURS` | `app/workhub/config.py:11` | 已在 `local-trial.md:155` 括注，但没单独说明这个变量的作用域（见第 11 条） | **已改**：`local-trial.md`「注意」第一条补一句——管登录会话过期（链接与 cookie 一起失效），不管请求超时与任务时限 |

---

## 六、照抄就能过的部分（省得后面再核一遍）

- 环境变量块（`WORKHUB_DATABASE_URL` + `WORKHUB_MIGRATOR_URL`）：照抄可用，`migrate` 幂等（已应用的迁移逐条打印 `Already applied`）。
- 容器参数（除端口绑定外）：镜像 `postgres:16-alpine`、库名、密码与在跑的容器一致。
- 登录地址形式 `http://127.0.0.1:8000/login?token=…&next=/interfaces`：`issue-token` 返回的 `access_token` 可直接用，`expires_at` 实测 8 小时后。
- 四个页面地址全部 200：`/interfaces`、`/interfaces/<id>`、`/setup/interfaces`、`/interfaces/board`。
- 审核闭环：`/reviews` 的「通过并启用」「退回部门」、退回必填原因类型 + 说明、通过后归档旧版，都与实现一致。

---

## 还剩下的

1. 第一节「管理员也打不开」的第二原因，等后端核实结论；核实后我按结论改手册那一段。
2. 种子数据补 `reports/read` 是后端的活（`data/` 不在我的写区），补完我复跑一遍确认设计师能进。
3. `workhub plugin preview` 的判断标准已补进 `department-page-lifecycle.md`「preview 的产物怎么算「对」」（四条：模块齐、控件 disabled、字段有假数据、空汇总显示「—」），并写明产物是无 `<style>` 的 HTML 片段（清单 G16 下轮补）。
