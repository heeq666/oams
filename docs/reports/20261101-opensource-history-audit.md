# 开源前体检：全历史 + 依赖授权

- 谁要的：Workhub负责人（2026-11-01 派活，老大要开源）
- 范围：全仓库 171 个提交的**历史**（不只工作区）+ `pyproject.toml` 的 10 个直接依赖 + 1 个 vendored 资产 + 52 个实际安装分发包
- 结论：**历史必须重写，不能只加一笔删除**——158/171 个提交的树里都含敏感串，删除只改 tip，`git log -S` 仍能整段取回；而现在无远程、无发布、无外部使用者，重写几乎零成本。

> 本报告本身要能公开，所以**不贴任何口令原文、不贴完整内网地址与主机名**，只给文件、提交数、命中类型与计数。复现命令见文末，其中口令用变量占位。

---

## 0. 现状

| 项 | 值 |
| --- | --- |
| 提交数 | 171（`main`，HEAD `60a4340`） |
| 跟踪文件 | 317 |
| `.git` 体积 | 7.1 MB |
| 远程 | 无（`git remote -v` 空） |
| 授权文件 | 无（无 `LICENSE` / `NOTICE` / `COPYING`，`pyproject.toml` 也没有 `license` 字段） |
| `.env` 是否入库 | 否（只跟踪 `.env.example`，全历史无 `.env`） |
| 云厂商 key / 私钥 / token 字面量 | 0 命中（`AKIA`、`BEGIN RSA`、`BEGIN OPENSSH`、`sk-…`、`ghp_…`、`Bearer <12+ 位>` 均为 0） |
| 含敏感串的提交 | **158 / 171**（`git rev-list --all` 逐个 `git grep` 的并集） |

---

## 1. 口令与凭据

三处，都只对本机容器有效，**不是生产口令**；但公开仓库里留着明文口令，扫描器会收集、人也会误用。

| 类型 | HEAD 命中文件 | 命中提交数 | 说明 |
| --- | --- | --- | --- |
| 演示库口令（`55460` 那个容器） | `docs/runbooks/local-trial.md`、`scripts/start-local-trial.sh`、`docs/reports/20261031-approval-hardening.md`、`docs/reports/20261031-review-approval-stamp.md` | 5 | 只在 `scripts/start-local-trial.sh` 起的容器里有意义；报告里贴的是它验证时用的连接串 |
| 测试库口令（`55433`） | `tests/conftest.py`、`scripts/test-all.sh`、`docs/runbooks/local-trial.md`、两份 `docs/reports/` | 4 | 同上 |
| 数据库连接串（`postgresql://`） | 11 个文件 | 11 | **只有 6 个是真口令**（`scripts/start-local-trial.sh`、`scripts/test-all.sh`、`tests/conftest.py`、`docs/runbooks/local-trial.md`、两份 `docs/reports/`）；另 5 个是占位符（`.env.example` 的 `change-me`、`db/verify/0004_spaces.sql`、`docs/runbooks/windows-server-deployment.md`、两条 e2e），不用改 |

判断：**只在本机演示库里无害，作为公开仓库内容有害**。没有任何一类是「拿到就能进真实系统」的凭据（没有公网数据库、没有第三方服务 key），所以不构成泄漏事故；但它们会进任何人的词表扫描结果，也会被后来的人复制到自己环境里。

---

## 2. 内网地址与主机信息

| 类型 | 命中提交数 | HEAD 文件数 / 命中数 | 结论 |
| --- | --- | --- | --- |
| 回环地址 `127.0.0.1` | 34 | 34 / 80 | 本身无害；但常与容器端口 `:55460`（8 提交 / 6 文件 / 13 处）、`:55433`（9 提交 / 9 文件 / 9 处）一起出现，等于把本机布局画出来 |
| 局域网地址 `192.168.x.x` | 2 | 6 / 6 | **真实内网服务地址**（product-hub 只读 MCP，Streamable HTTP），出现在 `.env.example:9`、`app/workhub/datacenter.py:390`、`docs/runbooks/product-hub-data-access.md:10`、`docs/runbooks/product-hub-mcp-setup-journey.md:14`、`docs/runbooks/windows-server-deployment.md:49`、`integrations/dsh-product-hub-mcp/cordis.patch.yml:10` |
| Windows 主机名 + 系统版本 | 1 | 1 / 1 | 同一份 `docs/runbooks/windows-server-deployment.md:49`（主机名与 build 号）；配合上一行等于给出「哪台机器、什么系统、开哪个端口」 |
| `localhost` / `*.local` | 6 / 0 | 3 / 4 | `.local` 的 4 处全是本机工具路径与 `.gitignore` 规则，无主机名泄露 |

判断：**回环地址无害，`192.168.x.x` + 主机名成组出现才是有用情报**（定向扫描的起点）。属于「删了就不该发生的披露」，不属于事故。

---

## 3. 身份与真实数据

| 类型 | 命中提交数 | HEAD 文件数 | 判断 |
| --- | --- | --- | --- |
| 演示身份码 `ADMIN00x` | 27 | 32 / 103 处 | 测试与种子数据造的假身份，非真工号 |
| 演示身份码 `DESIGN00x` | 23 | 27 / 58 处 | 同上 |
| 演示身份码 `STAFF00x` | 8 | 6 / 16 处 | 同上 |
| 本机用户名（4 字母，同时被写成种子里的系统管理员成员，工号 `9999`） | 6 | 6 | **唯一真实个人信息**：`AGENTS.md:40`、`data/seed-hr-department.json`、`tests/conftest.py`、`tests/layout_browser.py:21`、`tests/test_board_and_reports_e2e.py`、`tests/test_web_ui_e2e.py`；前两者还带 `/Users/…` 绝对路径 |
| 中文姓名（`韩明远` / `周岚` / `陈默` 等） | — | 6 | `data/*.json` 头部已注明 `FICTIONAL DATA ... invented`，属虚构；但公开后仍会被当作真实员工名单，好在只有姓名+虚工号 |

判断：**没有客户数据、没有真实员工数据入库**（`.gitignore` 已排除 `data/*.local.json`、`data/live-design-*.json`、`.local-backups/`）。要处理的就是那 6 个文件里的本机用户名。演示身份码本身不必改（它们是测试夹具的一部分，改写反而降低可读性）。

---

## 4. 品牌与第三方资产（这一项是法务问题，不是安全问题）

`nicebad` 在 5 个提交、29 个 HEAD 文件里出现，构成五块：

1. `assets/brand/nicebad-2026/` —— 一整包品牌标识：SVG / PNG / 说明页 / `_source/`，其中 `_source/2026nicebad新logo.ai` 是 **1,412,944 字节，全库最大 blob**（第二名 1.07 MB 是 `docs/prototypes/glass-board.png`）。
2. `logo-src/` —— 同一批生成脚本的旧副本（`build.py` / `build_svg.py` / `make_assets.py` / `package.py` / `sheet.py`）。
3. **已随程序发布的位图**：`app/workhub/static/brand/logo.png`（`app/workhub/templates/base.html:822` 顶栏）与 `logo-login.png`（`app/workhub/templates/login.html:11` 登录页）。
4. `data/seed-hr-department.json` 把公司代码与名称直接写成该品牌（`org_units[0]`），`tests/conftest.py` 与两条 e2e 也用它当租户名。
5. `assets/brand/nicebad-2026/README.md` / `preview.html` / `_source/*.py` 里的品牌说明文字。

判断：**必须处理**。品牌标识的著作权与商标权不在项目作者手上，公开仓库 + 附一份开源许可证，等于替权利人对外授权；这不是「删掉备注就行」的事，图形本身就得从发布物里消失或换成占位图。这一项单独就足以让「只加一笔删除」的方案失效——删了也还在历史里，任何人 `git checkout 42f4a0b -- assets/brand` 就能取回。

---

## 5. 依赖授权

直接依赖（`pyproject.toml`）：

| 依赖 | 版本（本机） | 许可证 | 备注 |
| --- | --- | --- | --- |
| fastapi | 0.142.4 | MIT | — |
| uvicorn[standard] | 0.54.0 | BSD-3-Clause | — |
| psycopg[binary,pool] | 3.3.6 / 3.3.3 | **LGPL-3.0-only** | 唯一 copyleft；按库导入、未修改、未 vendored，属 LGPL 允许的使用方式 |
| pydantic-settings | 2.15.0 | MIT | — |
| jinja2 | 3.1.6 | BSD-3-Clause | 元数据只有 `BSD License` 分类器，按 3.1.6 实际是 BSD-3 |
| python-multipart | 0.0.32 | Apache-2.0 | — |
| pyyaml | 6.0.3 | MIT | — |
| mcp | 2.3.0 | MIT | 传递依赖：anyio MIT、httpx2 BSD-3、jsonschema MIT、PyJWT MIT、opentelemetry-api Apache-2.0、sse-starlette BSD-3、starlette BSD-3、cryptography Apache-2.0 OR BSD-3 |
| pytest（dev） | 9.1.1 | MIT | — |
| httpx（dev） | 0.28.1 | BSD-3-Clause | — |

Vendored 资产：

| 资产 | 版本 | 许可证 | 备注 |
| --- | --- | --- | --- |
| `app/workhub/static/vendor/htmx.min.js` | 1.9.12（文件内 `version:"1.9.12"`） | **0BSD（Zero-Clause BSD）** | 已核 v1.9.12 tag 的 `LICENSE` 原文：无署名要求、无使用限制 |

全量扫描：本机实际安装的 **52 个分发包**逐个查过元数据，**没有任何 GPL / AGPL**。弱 copyleft 只有两处——`psycopg` / `psycopg-binary` / `psycopg-pool`（LGPL-3.0-only）与 `certifi`（MPL-2.0，只覆盖它自己的证书包文件）。

三种选择的障碍：

- **MIT：无障碍。** LGPL 的传染只在「修改库本身并分发」时启动，我们只是 `import psycopg`；MPL 是文件级，不覆盖我们的代码。
- **Apache-2.0：无障碍，且更合适。** 多出专利授权与商标条款——商标条款正好配合第 4 节（品牌资产必须移出，许可证不授予商标权这件事写清楚）。代价是会多一个 `NOTICE` 文件的维护要求（分发时保留依赖声明）。
- **AGPL：技术上可行，方向相反。** 没有依赖冲突（我们的依赖比 AGPL 宽松），但它要求任何通过网络提供服务的修改版也必须开源，会把整个项目变成强 copyleft。老大开源是想让人用，不是想设门槛；另外 AGPL 与 psycopg 的 LGPL 叠加时，分发者要同时满足两套义务，解释成本高。**不推荐。**

无论选哪个，公开发布前都要补：`LICENSE` 正文、`NOTICE`（列直接依赖与 htmx 的 0BSD 声明，0BSD 不要求署名但写上更稳）、`static/vendor/` 下 htmx 的许可证文本、`pyproject.toml` 的 `license` / `license-files` 字段。

---

## 6. 结论与建议

**推荐：重写历史（不是加一笔删除）。**

一句理由：**158/171 个提交的树里都含敏感串，删一笔只改 tip，历史原样留在克隆和 fork 里；而现在没有远程、没有发布、没有外部使用者，重写几乎零成本——推出去以后就再也收不回。**

具体三步（顺序不能换）：

1. **移出品牌资产**：用 `git filter-repo` 从全历史删除 `assets/brand/nicebad-2026/`、`logo-src/`、`app/workhub/static/brand/*.png`；`base.html:822` 与 `login.html:11` 的 logo 换成占位图（模板是界面写区，要她配合改并做三档截图）。这一步同时把 `.git` 里的 1.4 MB `.ai` 与 0.37 MB 品牌拼图带走。
2. **全历史文本替换**：两份演示库口令改成「从环境变量读，仓库里不写默认值」（`scripts/start-local-trial.sh`、`tests/conftest.py` 各自留一个 `WORKHUB_DB_PASSWORD` 缺省说明）；`192.168.x.x` 换成文档保留形状的示例网段；主机名换成 `<host>`；本机用户名与 `/Users/…` 换成占位路径。
3. **补法务文件再首次推送**：`LICENSE`（建议 Apache-2.0）、`NOTICE`、vendored 许可证、`pyproject.toml` 的 license 字段；然后才 `git remote add` + 首次 push。

代价与已知影响：

- 重写后**所有提交哈希变化**，`docs/reports/` 里引用的旧哈希（如方案文档里的 `2c754ee`、`5cff622`）会失效。按 AGENTS.md「报告是当时的决策记录、不回头改」，不重写旧报告，届时另写一句说明即可。
- 第 4 节品牌资产移出后，仓库里会有一张占位 logo；要恢复品牌版只能靠自己另行持有那包资产（`logo-src/` 也在移除之列，需要的话先在本机留一份副本）。
- 已经有人加了 `scripts/opensource-check.sh`（`60a4340`），但它只扫**当前跟踪的文件**、不做历史扫描，且把品牌词写成了「命中即 FAIL」的可改词表。重写完成后它应当全绿；**它不能替代本次历史体检**——历史里的东西它结构上看不到。

---

## 附录：复现命令

```sh
# 提交数 / 远程 / 授权文件
git rev-list --all --count; git remote -v; git ls-files | grep -iE 'licen|copying'

# 单串：命中提交数 + HEAD 文件 + 历史文件
git log --all --oneline -S"$NEEDLE" -- . | wc -l
git grep -l -I -F "$NEEDLE" HEAD -- .
git log --all --format=%H -S"$NEEDLE" -- . | while read c; do git grep -l -I -F "$NEEDLE" "$c" -- .; done | sort -u

# 敏感串并集（口令变量见 docs/runbooks/local-trial.md 与 tests/conftest.py）
PAT='<演示库口令>|<测试库口令>|192\.168\.|<主机名>|<本机用户名>|nicebad'
git rev-list --all | while read c; do git grep -q -I -E "$PAT" "$c" -- . && echo "$c"; done | wc -l

# 依赖许可证（逐条，含传递依赖）
.venv/bin/python -c "import importlib.metadata as md; [print(d.metadata['Name'], d.version, d.metadata.get('License-Expression') or d.metadata.get('License')) for d in md.distributions()]"

# vendored 资产版本与许可证
grep -o 'version:"[0-9.]*"' app/workhub/static/vendor/htmx.min.js | head -1
curl -s https://raw.githubusercontent.com/bigskysoftware/htmx/v1.9.12/LICENSE | head -3

# 最大 blob（评估历史体积）
git rev-list --objects --all | git cat-file --batch-check='%(objecttype) %(objectname) %(objectsize) %(rest)' \
  | awk '$1=="blob"{print $3, $4}' | sort -rn | head -5
```
