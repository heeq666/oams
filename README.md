# OAMS

> OAMS = Organizational App Management System，中文「组织应用中台」。作者：[@heeq666](https://github.com/heeq666)

## OAMS 是什么

OAMS 是组织内 AI 应用的**宿主与应用商店**。应用由各部门自己用 AI 写，但跑在同一套底座上：身份、岗位、任职、权限、数据范围、字段契约、上架审核、公司汇总都由底座统一提供。应用要过审核才能上线，上线后谁能看什么、什么能进公司汇总，也由底座裁决——**自由在形式，不自由在语义**。

技术上是一个 Python + FastAPI + PostgreSQL 的服务端渲染应用，**没有前端构建链**（不需要 npm / 打包步骤），装好就能跑。

许可采用双授权：**AGPL-3.0 或商业授权**，二选一，详见[许可与署名](#许可与署名)。

## 一条命令跑起来

需要两样东西：一个**空的 PostgreSQL 库**（脚本只建表，不替你建库），以及 **uv 或 Python 3.11+**。

装依赖走哪条路由脚本自己挑：**机器上有 `uv` 就一律用 uv**（比 pip 快一个数量级），没有 uv 才退回 `pip`——那条路要求 `python3` 至少 3.11（macOS 自带的是 3.9，所以推荐先 `brew install uv`）。

```sh
# 0. 先有一个库
docker run -d --name oams-pg \
  -e POSTGRES_USER='<账号>' -e POSTGRES_PASSWORD='<你的口令>' -e POSTGRES_DB='<库名>' \
  -p 127.0.0.1:<你的端口>:5432 postgres:16-alpine
# 不设 POSTGRES_USER 时账号是 postgres —— 那下面连接串里的 <账号> 就写 postgres
# 机器上已经装好 PostgreSQL 的，只建库也行：createdb '<库名>'
# 等它起来（约 2–3 秒）再往下跑；立刻连会报 connection refused
```

```sh
# 1. 一条命令：装依赖 → 建表 → 建管理员 → 起服务 → 打印能点开的登录地址
bash scripts/quickstart.sh --database-url "postgresql://<账号>:<口令>@127.0.0.1:<你的端口>/<库名>"
# 库地址也可以先 export OAMS_DATABASE_URL 再跑；脚本不写 .env、也不改你已有的 .env
# 端口默认 8000，被占就加 --port 8080；管理员默认 ADMIN001，可用 --admin-code 改
# 想免登录试用（右下角出身份切换角标）：OAMS_DEV_AUTOLOGIN=1 bash scripts/quickstart.sh ...
```

它每一步重复跑都安全：有 uv 就用 uv 建虚拟环境（已有能用的 `.venv` 直接复用，不重建）；装依赖（走进 pip 那条路、下载又慢时，给 `pip` 加 `-i <镜像地址>` 即可，脚本不写死任何源）；`oams db init`；`oams bootstrap-admin`（库里已有管理员就跳过）；最后起服务，并把一个 `…/login?token=…` 的地址打出来，点进去就落到看板。

**手敲老步骤会撞的两堵墙**（脚本都替你绕过去了）：

- `python -m venv .venv` —— macOS 上只有 `python3`，`python: command not found`；而且自带的 3.9 装不起本项目（要 3.11+）。
- 上一步失败留下半截 `.venv`，再跑 `uv venv --python 3.12 .venv` —— `Use the --clear flag…`。脚本会先清掉用不了的残留再建，不用你手动 `rm -rf`。

想用真实会话（而不是点令牌链接）：

```sh
oams issue-token --employee-code ADMIN001   # 打印能点开的登录地址（终端一行提示 + JSON 里的 login_url）
# 服务不在 8000 上时加 --base-url http://127.0.0.1:<你的端口>，或先 export OAMS_BASE_URL
```

命令是 `oams`。完整步骤与常见报错见[在你电脑上跑起来（本地试用）](docs/runbooks/local-trial.md)。

### 已经在用的怎么升级

按下面顺序做，别跳步：

1. 拉代码：`git pull`
2. 装依赖：`.venv/bin/pip install -e .`
3. **必须**跑建表补丁：`.venv/bin/oams db init`（幂等，补上新列和新约束；库地址从 `OAMS_DATABASE_URL` 或 `.env` 读）
4. 重启服务

第 3 步不能省：不跑的话，库里还是旧约束，代码按新字段写就会在页面上直接报 500（演示库刚踩过：`connected_apps` 少了 `disabled` 状态约束，点“停用应用”就 500）。

### 想跑测试

跑测试要另装一份**开发依赖**（`pytest`、`httpx`），它们不在运行依赖里：

```sh
# 测试连的库和 quickstart 用的是同一个：先把它给出来（写了 .env 的话会自动读，可跳过这一行）
export OAMS_DATABASE_URL="postgresql://<账号>:<口令>@127.0.0.1:<你的端口>/<库名>"
.venv/bin/pip install -e ".[dev]"          # uv 建的环境：VIRTUAL_ENV=.venv uv pip install -e ".[dev]"
.venv/bin/python -m pytest
```

**没有库地址时测试不会报错**：它会把整批数据库用例静默跳过，看到「全绿 + 几秒跑完」不要当成通过——那正是下面那张跳过表在说的假绿。

也可以在第一次就一起装上：`bash scripts/quickstart.sh --database-url … --with-tests`。

**skip 数怎么读**（2026-11-03 在真·全新 clone 上量的，库 55433）：

| 库里有什么 | 主仓（带内部重写脚本） | 公开版 clone（脚本被剥掉） |
| --- | --- | --- |
| 刚 `quickstart` 完：只有表和一个管理员 | **4 skipped** | **7 skipped** |
| 灌过部门种子（`load_department_data.py` + 四个 `seed-live-interface.py`） | **0 skipped** | **3 skipped** |

多出来的两种跳过各有出处，都不是「没验到功能」：`tests/test_collab_directory.py` 那 4 条要有两个以上在职成员才能跑（只有 ADMIN001 时跳过，灌种子就有）；`tests/test_opensource_pw_audit.py` 那 3 条是公开版没带内部重写脚本时的**设计性**跳过，反而证明剥离生效。

真正的假绿是另一类：`tests/conftest.py` 在「schema 没建 / 缺种子行 / 缺 ADMIN001」时会让整批数据库用例静默跳过。看到 skip 比上表多，先按 `oams db init` → `bootstrap-admin` → 种子脚本的顺序查库。

## 建第一页

前提：**先有一个部门，以及那个部门里能签字的负责人**——在 `/setup` 建成员时勾上「部门负责人」，这个人才有权一审；没人能签，下面这一步会卡死。

然后三步：**建部门、岗位、成员** → **写一个页面**（一段 JSON 描述）→ **提交审核，过一审后上线**。

照[建一页、过一审（一页纸）](docs/runbooks/first-page-trial.md)走一遍即可，里面有可直接粘贴的 JSON 和三张截图。页面从草稿到上线要过部门初审；要对外公开或进公司汇总的，再过一道公司终审。

## 开发档案

方案、契约与流程手册，按需要读，不必从头看：

- [部门插件宿主总体构想](docs/architecture/plugin-host-concept.md) —— 现行主线：宿主与应用商店怎么分层
- [P0 接口契约](docs/architecture/p0-interface-contract.md) —— 施工图：模块注册表、指标目录、descriptor、渲染、取数
- [界面规则与模块规范](docs/architecture/interface-rules-and-modules.md) —— 约束层：三视图口径、模块白名单
- [界面描述格式（JSON Schema）](docs/architecture/interface-descriptor-schema.md) —— 应用描述文件长什么样
- [部门页面：制作、试填、审核、启用](docs/runbooks/department-page-lifecycle.md) —— 一页的完整生命周期
- [部门界面使用说明](docs/runbooks/department-interface-guide.md) —— 给部门写应用的人看
- [身份、岗位与权限底座方案](docs/architecture/workforce-identity-position-permission-plan.md) —— 底座为什么这么设计
- [身份、岗位与权限底座首期实现契约](docs/architecture/workforce-identity-position-permission-implementation.md) —— 对应的实现口径
- [独立账号中心接入契约（草案，尚未实现）](docs/runbooks/account-center-integration.md) —— 登录认证交给外部账号中心
- [架构与决策](docs/architecture/) —— 契约、方案与选型记录（含当时为什么这么定）

## 许可与署名

- **作者**：[@heeq666](https://github.com/heeq666)。项目自 2026 年 10 月起由作者发起并持续开发。
- **许可**：**GNU AGPL-3.0** 或**商业授权**，二选一。
  - AGPL-3.0：免费，**商用也免费**；但如果你改了它并让别人通过网络使用这个修改版，你要以 AGPL-3.0 公开修改后的源码。
  - 商业授权：想做成闭源产品售卖、或不接受 AGPL 传染的，向作者购买商业授权即可闭源。联系方式见 [LICENSING.md](LICENSING.md)。
- 许可证全文：[LICENSE](LICENSE)（AGPL-3.0 官方原文）
- 授权说明：[LICENSING.md](LICENSING.md)
- 贡献者协议：[CLA.md](CLA.md)——贡献者保留自己的版权，同时授权作者把贡献用于商业授权
- 第三方组件与许可证：[THIRD-PARTY-LICENSES.md](THIRD-PARTY-LICENSES.md)
- 项目主页：`oams.dev`（尚未上线）
