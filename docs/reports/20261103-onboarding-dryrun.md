# 外人从零上手实跑（2026-11-03）

一次「假扮外人」的完整走查：只照 `README.md` 与 `docs/runbooks/` 里的命令，把 clone → 建库 → 建管理员 → 跑起来 → 建第一页 → 过一审走完。

**结论一句话**：命令本身几乎都能跑通，卡人的不是代码，是**文档少了三步**——库从哪来、登录怎么进、部门负责人从哪来。其中第三条是硬死胡同：全新库里没有任何入口能给部门开「审页面」权限，README 说的「过一审」在全新安装上根本签不了。

## 一、怎么跑的（环境）

| 项 | 值 |
|---|---|
| 干净目录 | `/tmp/oams-onboard-probe`（`git clone git@github.com:heeq666/oams.git`，HEAD `6ac49b5`） |
| 临时库 | 新建容器 `oams-onboard-probe`，`127.0.0.1:55461`，库名 `oams`，用户 `postgres`。**没碰 55433 / 55460** |
| Python | 机器上没有 `python3.11`；`python3` 是 3.9.6；用 `uv` 拿的 3.12.13 |
| 端口 | `OAMS_BIND_PORT=8001`（8000 被本机演示站占着，这是文档允许的做法） |
| 不借用 | 没读主仓 `.env`、没用主仓 `.venv`、没连任何已有数据 |

跑完已 `docker rm -f oams-onboard-probe`（见文末）。

## 二、逐步骤：文档怎么写 vs 我实际跑什么

### 1. 代码

| 文档（`README.md`） | 实际执行 | 结果 |
|---|---|---|
| （README 没写 clone，只给了主页链接） | `git clone git@github.com:heeq666/oams.git oams-onboard-probe` | 成功，公开仓可直接读 |

### 2. 运行环境

| 文档（`README.md` 一条命令跑起来） | 实际执行 | 结果 |
|---|---|---|
| `python -m venv .venv` + `pip install -e .` | `python3 -V` → **3.9.6**（`pip install -e .` 会被 `requires-python = ">=3.11"` 拒；机器上也没有 `python3.11`）<br>改为 `uv venv --python 3.12 --seed .venv` 后 `.venv/bin/python -m pip install -e .` | 装成功（37 个包 + `oams-0.1.0`），耗时约 1 分钟，走 PyPI 无镜像 |

**文档没写**：3.11 从哪来。macOS 自带 `python3` 就是 3.9，`brew install python@3.11`、`uv`、`pyenv` 三种做法文档里一个都没提。

### 3. 库

| 文档 | 实际执行 | 结果 |
|---|---|---|
| `README`：`export OAMS_DATABASE_URL="postgresql://<账号>:<口令>@127.0.0.1:5432/<库名>"` | 先 `cp .env.example .env`（`README` 要求），再 `export OAMS_DATABASE_URL=postgresql://postgres:probe-pass@127.0.0.1:55461/oams` | — |
| （`README` 没有「建库」这一步） | 手工起容器：`docker run -d --name oams-onboard-probe -e POSTGRES_PASSWORD=probe-pass -e POSTGRES_DB=oams -p 127.0.0.1:55461:5432 postgres:16-alpine` | 起得来（本地镜像只有 amd64，走了 emulation，仍有警告） |
| `oams db init` | `.venv/bin/oams db init` | `建表完成：schema.sql（幂等，可重复执行）`；`information_schema.tables` 数出 **20 行**（19 表 + 1 视图 `work_item_current_state`） |
| `oams bootstrap-admin --name … --employee-code ADMIN001 --org-code COMPANY --org-name 公司` | 原样执行 | 打印 `member_id` / `position_id` / `org_unit_id`，一次成功 |
| （`README` 没有） | 查库：`org_units` 里只有 `COMPANY 公司` | 全新库确实只有公司，没有部门 |

**文档没写**：`oams db init` 只是建表，库必须先存在；`README` 里没有 `createdb` 也没有 `docker run`，只有 `local-trial.md` 里有一行 docker，而那行硬编码了作者的 `55460`/`oams-live`。

### 4. 启动

| 文档 | 实际执行 | 结果 |
|---|---|---|
| `oams serve`（默认 8000） | `OAMS_BIND_PORT=8001 .venv/bin/oams serve` | `Application startup complete`，8001 起得来 |
| 「起来后打开 <http://127.0.0.1:8000> 就能用」 | `GET /` → `302 /board` → `302 /login?next=/board` | **不能用**：停在登录页 |

### 5. 登录（README 没写这一段）

登录页只有一句「用管理员发给你的会话令牌登录」和一个「会话令牌」输入框。令牌要另开终端签：

```sh
.venv/bin/oams issue-token --member-id <bootstrap 打印的 member_id>
# 再打开 http://127.0.0.1:8001/login?token=<access_token>&next=/interfaces
```

这两行**只出现在 `local-trial.md:147`**（「拿到登录链接」），`README` 里一个字没有；`README` 只在一句脚注里提 `OAMS_DEV_AUTOLOGIN`。照 `README` 走，到这里就断了。

登录后探测（都带 cookie）：

| 地址 | 结果 |
|---|---|
| `/interfaces` | 200 |
| `/interfaces/board` | 200 |
| `/setup/interfaces` | 200 |
| `/board` | 200 |
| `/progress` | 200 |
| `/departments` | 302 → `/departments/<DESIGN 的 id>` |

### 6. 建部门 / 岗位 / 成员（`local-trial.md` 的 `/setup` 引导页）

`/setup` 上有三个表单：`/setup/org-units`、`/setup/positions`、`/setup/pilot`。

| 步骤 | 实际执行 | 结果 |
|---|---|---|
| 建部门 | `POST /setup/org-units` `org_code=DESIGN` `name=设计部` `unit_type=department` | 303 `?saved=org` |
| 建岗位 | `POST /setup/positions` `position_code=DESIGNER` `title=设计师` | 303 `?saved=position` |
| 建成员 | `POST /setup/pilot` `display_name=李设计` `employee_code=DESIGN001` | 303，**跳转 URL 里带一次性登录令牌**（页面上「当场给出登录链接」的说法属实，但它是 303 的 query 参数，不是页面正文） |

文档说「建立成员并生成登录链接……同时把该岗位的汇报权限一起授好」——核对属实：`DESIGNER` 岗位拿到 `workforce.reports/read`、`workforce.reports/submit`，另有 `org_units/positions/work_items` 的 `read`。

**文档没写**：这样建出来的是**普通员工**，不是「部门管理员」。`README` 的「建第一页」通篇假设你已有「一个部门管理员」和「一个部门负责人」，这两个角色怎么来，只在种子数据（`load_department_data.py data/neutral-demo-departments.json`）那条路里顺带发生。

### 7. 建第一页（`docs/runbooks/first-page-trial.md`）

| 文档 | 实际执行 | 结果 |
|---|---|---|
| 「登录后点左栏『设计部』，页面条最右边是『＋ 新页面』」 | 左栏只有「公司」（全新库没有设计部，我按第 6 步自己建的）；实际按钮文案是「**＋ 新建页面**」，链接 `/departments/<id>/new` | 入口能进，文案与文档不一致 |
| 表单三项：页面名称 / 页面标识 / 页面描述 JSON，点「保存并预览」 | `POST /departments/<id>/new`，字段 `csrf` `name` `slug` `position_id` `descriptor_text`，JSON 从 runbook 里原样抽出（`json.load` 解析通过） | 303 `?saved=1`，页面渲染出「待提交审核」、`提交审核` 与 `保存试填` 两个按钮 |
| 「预览里就能直接填内容试试」 | `POST /departments/<id>/<page_id>` `item=秋1波主推款定稿` `state=进行中` `proof=定稿评审记录 10-30` | 303 `?saved=1`；页面显示「草稿，不进汇总」，汇总行「本部门计入 0 条（0 条进公司汇总）· 1 条草稿」——试填不算数，符合文档 |
| 「点『提交审核』」 | `POST …/submit-review` | 303 `?saved=review`；`/reviews` 里出现这张卡 |

### 8. 过一审 —— **这里断了**

以建页的人（`ADMIN001`，系统管理员）身份打开 `/reviews`：

```
没有等你签的页面，全公司还在等的列在下面。
别处还在等 ...
11-01 18:08  设计部 · 设计部本周进度 v1  系统管理员  部门初审
```

原因查清了，两条叠在一起：

1. 这张卡的提交人是 `ADMIN001`，**作者不能审自己的页面**；
2. 全新库里 `permission_grants` 关于 `workforce.interfaces` 只有三行，全在 `COMPANY/SYSADMIN` 身上（`read` / `review` / `review_company`）；`DESIGNER` 岗位一条 `review` 都没有。

而**没有任何界面能给部门开这条权限**：`/setup` 只有「部门 / 岗位 / 成员」三个表单，`/settings` 里只有「查看审计记录」。`first-page-trial.md` 说「换负责人登录，初审通过」，但全新安装上没有一个「负责人」可换。

我为了把流程走完，手工插了一行授权（这就是文档缺的那一步）：

```sql
INSERT INTO oams.permission_grants
  (subject_type, position_id, resource, action, scope_type, effect, reason)
VALUES ('position', '<DESIGNER 的 position_id>', 'workforce.interfaces', 'review', 'all', 'allow', '上手实跑');
```

之后以 `DESIGN001` 登录，`/reviews` 出现这张卡，两个按钮 `POST /reviews/<id>/approve`（`初审通过`）与 `/reject`（`退回部门`）。点通过 → 303 `?saved=approved`，页面立刻启用（「待提交」标签消失，「＋ 新建页面」出现）。

最后正式提交一条汇报 → 汇总行变成「**本部门计入 1 条（0 条进公司汇总）**」，草稿仍单列。整条链路（建页 → 试填 → 提交审核 → 部门初审 → 启用 → 填报 → 计入）在我补了那一条授权之后是通的，没有报错。

## 三、必须修的地方

### 挡路（照文档走不过去）

1. **全新库无法「过一审」**。要给部门开 `workforce.interfaces/review`，目前只有种子数据或直接写库两条路。二选一：`/setup` 加一步「授权」（哪怕只是勾一个「谁能审页面」），或在 `pilot` 建成员时多一个「部门负责人」角色选项；`README` 的「建第一页」也要写明「先有一个能签字的部门负责人」。
2. **`local-trial.md:36-37` 与 `:40` 的口令对不上**：上文让读者 `export OAMS_DB_PASSWORD="<你的口令>"`，下一段的 `docker run` 却把容器口令写死成 `POSTGRES_PASSWORD=change-me`。读者填自己的口令就连不上，照抄 `change-me` 又与上文矛盾。
3. **`README` 首个代码块缺「库从哪来」**：`oams db init` 只是建表；`README` 既没 `createdb` 也没 `docker run`。`local-trial.md` 有，但那一行写死了作者的容器名与端口，读者必须自己改。

### 磨人（能走，但要猜）

4. **登录这一步 `README` 完全没写**。`oams issue-token` 只在 `local-trial.md`；`OAMS_DEV_AUTOLOGIN` 只在脚注。建议 `README` 的一行命令块里补一句：「本机试用先 `export OAMS_DEV_AUTOLOGIN=1`；要真实会话就 `oams issue-token --member-id …` 再打开 `/login?token=…`」。
5. **Python 3.11 从哪来**没写（macOS 自带 3.9）。补一句「没有 3.11 就 `uv venv --python 3.12` 或 `brew install python@3.11`」即可。
6. **`.env.example` 第一行是成品字面量** `postgresql://oams:change-me@127.0.0.1:5432/oams`（用户 `oams`、端口 `5432`），照抄必失败；建议改成 `<账号>:<口令>@127.0.0.1:5432/<库名>` 占位——顺带也不会被自家检查规则判成口令。
7. **两套端口混在一篇文档里**：`55433`/`55460` 是作者机器的两个 docker 库，读者一个都没有；`README` 又用 `5432`。建议读者视角一律写 `<你的端口>`，把作者的两个库收进单独一节「本项目自己的环境」。
8. **`first-page-trial.md` 通篇假设演示数据**：左栏有「设计部」、页面叫「设计部本周进度」、三张截图都是演示站。全新安装要先去 `/setup` 建部门，这一步文档里没有。

### 好看（不影响走通）

9. 按钮文案：文档「＋ 新页面」，实际「＋ 新建页面」。
10. `first-page-trial.md` 的截图是旧版页面条位置；现在「新建页面」在页面条右侧，截图会让人先去找顶部。
11. `oams serve` 默认 8000 与本机演示站默认同端口，读者第一次跑多半撞 `address already in use`——文档写了怎么换，但可以提前说一句「8000 常被占」。

## 四、给我自己留的两条工具坑（不是文档问题）

- 这些表单的 `csrf` 是**按表单用途分开发**的，同一页上三个表单三个 token；用页面里第一个 `csrf` 去提第二个表单，后端回 `403 {"detail":"invalid form token"}`。浏览器没问题，脚本化时要按表单取。
- 用 `curl -d "name=设计部"` 发中文时，未 URL 编码的原始字节会被存成乱码（`è®¾è®¡é¨`）；改 `--data-urlencode` 就正常。库里的数据是**我脚本的错**，不是应用的问题。

## 五、清理

```sh
docker rm -f oams-onboard-probe     # 临时库整个丢掉
rm -rf /tmp/oams-onboard-probe      # 临时目录
```

两样都已执行；本机 `55433` / `55460` 全程未连。
