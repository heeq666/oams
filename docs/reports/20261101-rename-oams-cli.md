# 发行名改成 `oams`（2026-11-01）

**谁要的**：负责人（派活 `os-rename-oams-cli`）。项目对外叫 **OAMS**（Organizational App Management System，组织应用中台），PyPI 上 `oams` 这个名字查过是空的。

**一句话**：发行名与命令入口改叫 `oams`，`workhub` 作为兼容别名一并保留；包目录、导入名、数据库 schema、迁移、测试夹具**一个都没动**——改名只发生在「发布面」上。

## 一、改了什么

| 标识 | 改前 | 改后 | 位置 |
| --- | --- | --- | --- |
| PyPI 发行名 | `company-workhub` | `oams` | `pyproject.toml:4` |
| 命令入口 | `workhub` | `oams`（主）+ `workhub`（别名） | `pyproject.toml:27-29` |
| 帮助里的程序名 | 写死 `workhub` | 按入口自动取：`oams` / `workhub` | `app/workhub/cli.py:111-122` |
| 锁文件里的项目条目 | `company-workhub` | `oams` | `uv.lock:46` |

第三行是顺手必须做的一处：两个入口指向同一个 `main()`，`prog` 写死 `workhub` 会让 `oams --help` 冒充成 `workhub`——用户按名字找不着。现在按 `sys.argv[0]` 的基名取，只认这两个名字，其它调用方式（测试里直接调 `main()`、`python -m`）仍报 `workhub`。

## 二、故意没改的（连带成本写清）

| 东西 | 现状 | 为什么不改 | 真要改的成本 |
| --- | --- | --- | --- |
| 包目录 / 导入名 | `app/workhub/`、`import workhub` | 发行名和模块名本来就可以不同；20 个模块 + 50 多个测试文件的 `from workhub...`、模板引用、`workhub.*` MCP 工具前缀全靠它 | 全仓 import 重写 + 外部 skill 文档同步，一次改完才好，且没有任何收益 |
| 数据库 schema | `workhub` schema 与全部表 | 迁移里写死 `workhub.` 前缀（一百多处 SQL），改要 `ALTER SCHEMA` + 两个库都迁移，回滚复杂 | 一条迁移 + 全仓前缀替换；演示库正在被老大试用，不该在同一笔里动 |
| 环境变量名 | `WORKHUB_DATABASE_URL` 等 `WORKHUB_*` | 部署现场 `.env`、脚本、文档都在用；硬改会让现有部署静默落到默认值 | 需要兼容期（先两个都认，再弃用旧名），属于另一笔 |
| 仓库目录名 | `/Volumes/工作/aiworkspace/company-workhub` | 是磁盘路径不是发行名，`scripts/ego-*.mjs`、`.env`、备份脚本都写死了它 | 改目录要同步本机所有脚本与两个库的连接配置，风险大收益零 |
| `workhub plugin` 的帮助前缀 | 仍显示 `workhub plugin` | 它是二级子命令的标签，两个入口都委托到同一处；动它会让 `tests/test_plugin_signer.py:78` 这类按帮助文本驱动的用例跟着改 | 一处字符串 + 用例复核，要做可以单独一笔 |
| `pyproject.toml` 的 `description` | "Company workforce identity, positions, assignments, and permissions service" | 这是产品定位句，OAMS 的新定位（组织应用中台）归负责人/文档口径，不在改名范围 | 一行 |
| `docs/design/figma-workspace-rules.md:1` 标题 | `# Figma 文件规约（company-workhub）` | 文档写区，不在我这笔的写区 | 一行，交文档 |

`README.md` 里的 `workhub migrate / serve / bootstrap-admin` 仍然可用（别名），所以没有跟着改；要不要把手册统一成 `oams` 由文档定。

## 三、验证

| 项 | 命令 | 结果 |
| --- | --- | --- |
| 装得上 | `uv pip install -e .`（见下「一个说明」） | `+ oams==0.1.0`，旧的 `company-workhub` dist-info 已卸 |
| 主入口 | `.venv/bin/oams --help` | `usage: oams [-h] {migrate,bootstrap-admin,issue-token,serve,plugin} ...`，exit 0 |
| 兼容别名 | `.venv/bin/workhub --help` | `usage: workhub [-h] {...}`，exit 0 |
| 元数据 | `.venv/bin/python -m pip show oams` | `Name: oams` / `Version: 0.1.0` |
| 全量测试 | `set -a; . ./.env; set +a; .venv/bin/python -m pytest -q` | **792 passed / 0 skipped**（280s），与改名前持平 |

**一个说明**：验收写法是 `pip install -e .`，实际执行的是 `uv pip install -e .`——venv 里没有 `setuptools`（当初就是 uv 装的），用 pip 会去走隔离构建下载依赖；uv 自带隔离环境、结果等价。装完 `.venv/bin/` 下 `oams`、`workhub` 两个脚本都在，`site-packages` 里只剩 `oams-0.1.0.dist-info`，旧的 `company_workhub-0.1.0.dist-info` 已卸载干净。

## 四、一个坑：`uv.lock` 本来是旧的

`uv.lock` 里只有 26 个包，**没有 `mcp`、`jinja2`、`python-multipart`**——它锁的是更早那版依赖，早就和 `pyproject.toml` 不同步了。

直接 `uv lock` 会补进 779 行（`attrs`、`rpds-py`、`sse-starlette`、`truststore`…），那是另一件事，**没有塞进这笔提交**：只把锁文件里项目条目的 `name` 改成 `oams`（`uv.lock:46`），其余一行不动。

要不要真同步 lock，请拍一下：同步就是一笔独立的「依赖重锁」，得单独验证全量测试。在此之前 `uv sync` 会发现不一致并想重锁，`uv pip install` 不受影响。

## 五、谁还要跟着改

- **文档**：`docs/design/figma-workspace-rules.md:1` 标题里的 `company-workhub`；`AGENTS.md` 的「运行」段仍写 `workhub` 命令（是别名，可用，要不要统一看文档口径）。
- **负责人/文档**：`pyproject.toml` 的 `description` 是否换成 OAMS 的定位句。
- **没人需要改**：README 的命令、脚本里的 `workhub`、测试夹具、数据库——别名与原 schema 都还在。
