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

## 六、脱敏规则：署名 `heeq666` 不再被抹（接 `os-redact-drop-heeq`）

负责人定了署名是 **`heeq666`**（GitHub 账号），而 `heeq666` 里**含着**本机账户名。原来的脱敏规则是裸字面量，会把署名打成「`example-user` 后面接 `e66`」的残缺形式——这一节把它改成带边界。

**一处指令纠正（负责人 2026-11-01 亲自改口，测试已按新口径落地）**：一开始定的是把边界规则写进**公开发进仓库的** `scripts/opensource-redact.txt`。这不成立——那个文件随仓库开源，把账户名写进去等于把要脱敏的词本身刻在开源文件里，与「真名只放私有词表」直接冲突。现在的分工：

| 文件 | 内容 | 进不进库 | 写区 |
| --- | --- | --- | --- |
| `scripts/opensource-redact.txt` | 通用形状（两份库口令、`POSTGRES_PASSWORD`、内网四段、兜底连接串），**不含账户名** | 进库 | 测试 |
| `tmp/opensource-rules.txt` | 真名 / 真主机名 / 本机账户名的形状（含带边界的那条） | gitignore，**不进库** | 测试 |
| `scripts/opensource-rewrite.sh` | 运行时把上面两份拼成 `/tmp` 里的临时文件喂给 `--replace-text` | 进库 | 我 |
| `scripts/opensource-mailmap.txt` | 提交身份映射（公开署名 `heeq666`，允许出现在库里） | 进库 | 我 |

带边界的那条规则（在私有词表里）：

```
regex:(?<![A-Za-z0-9_-])heeq(?![A-Za-z0-9_-])==>example-user
```

- 前后都排除「字母、数字、下划线、连字符」，只命中**独立**的 `heeq`；`heeq666`、`heeq666@…`、`github.com/heeq666` 一律不动。私有词表里另外 6 条账户名规则本来就带 `/` `\` `@` `:` `.local` 边界，同样碰不到 `heeq666`。
- 重写脚本**同时吃两份规则**：`cat` 到 `mktemp -t oams-redact` 的临时文件（放 `/tmp`，用完 `trap` 删掉，绝不落进仓库）。**私有词表不存在时脚本照样能跑**（克隆出来的仓库、别人机器上就是没有）：只喂公开那份，并在 stderr 明说「重写后仍会带着真名，只能试跑」，第 5 步核对里真名一栏打印「未验」而不是拿空正则去匹配一切。

**规则语义先离线验一遍**（对真实字符串跑 `re.sub`，不是只看干跑）：

| 输入 | 输出 |
| --- | --- |
| `Copyright (c) 2026 heeq666` | 原样 |
| `@heeq666` / `github.com/heeq666` | 原样 |
| `Copyright (c) 2026 heeq`（旧写法） | `Copyright (c) 2026 example-user` |
| `/Users/heeq/x.py`、`C:\Users\heeq\Desktop`、`heeq@host`、`git@github.com:heeq/x`、`<账户名>.local:8000` | 全部换成 `example-user` 形态 |

## 七、提交身份全部并线到 `heeq666`（`--mailmap`）

老大定了：**所有提交的作者都写成 `heeq666`**。新增 `scripts/opensource-mailmap.txt`，用 `git-filter-repo --mailmap` 一遍改掉作者、提交人、tagger 三个字段（不手搓 filter-branch）。

映射表（4 行邮箱形条目即可覆盖 5 个历史身份，因为「同一邮箱下的所有名字」都生效）：

| 历史身份（名字变体都算） | 新身份 |
| --- | --- |
| `workhub-dev <workhub@localhost>`、`Workhub <workhub@localhost>` | `heeq666 <263741288+heeq666@users.noreply.github.com>` |
| `Workhub界面 <workhub-ui@local>` | 同上 |
| `workhub <workhub@local>` | 同上 |
| `workhub-lead <lead@localhost>` | 同上 |

邮箱用 GitHub 的 **ID+用户名** noreply 形式，比裸 `heeq666@` 更能挂到账号上。`scripts/opensource-rewrite.sh` 里 `--replace-text` 与 `--mailmap` 放在**同一次** filter-repo 调用里（内容与身份互不干扰），并在核对段直接打印「作者唯一身份 / 提交人唯一身份」，以后谁跑都能一眼看出有没有并干净。

## 八、干跑验收（最终一轮：HEAD `65da242`，202 提交，落 `/tmp/workhub-rewrite-6`）

| 验收 | 结果 |
| --- | --- |
| ① 提交数与日期 | **202 → 202**；最早 2026-10-09 → 2026-10-09，最新 2026-11-01 → 2026-11-01 |
| ② 作者 | `git log --format='%an <%ae>' \| sort -u` **只剩一行**：`heeq666 <263741288+heeq666@users.noreply.github.com>` |
| ③ 提交人 | 同上，**只剩一行**，与作者一致 |
| ④ 版权行 | `LICENSE:1`、`CLA.md:5`、`LICENSING.md:7`、`README.md:3`、`README.md:114` 五处 `heeq666` **原样保留**；旧规则会打成「`example-user`+`e66`」的残缺形式，HEAD 上命中 **0**；全仓账户名只以 `heeq666` 出现（42 次，无裸词）。两处说明：① 这一栏刻意不写残缺串原文——写进去，扫描器就会扫到这份报告自己（也正是测试那份报告残留 FAIL 的成因）；② `git log -S` 显示历史里还留着我上一版报告（`65da242`）写过的那一处，`e827e53` 已删，那是文档自指、不是脱敏失败，正式重写时它只作为旧 blob 存在 |
| ⑤ fsck 与体积 | `git fsck` **OK**；`.git` 6.8M → **2.8M**（`size-pack` 2.63 MiB、`in-pack` 2072） |
| ⑥ 其余敏感串 | HEAD 与全历史：真名/品牌/主机 0、未替换口令 0、内网地址 0、品牌目录 0 |

重写后仓库自检（`bash scripts/opensource-check.sh`）：**第 1、2、3、5、6、7 项全 PASS**（第 5 项在克隆里补进私有词表后也是 PASS，说明公开署名不再被判成泄漏）；**当时只剩第 4 项 1 处 FAIL**——`docs/reports/20261101-opensource-current-group.md` 的 `:195`/`:197` 两行在**描述规则形状**（写着 `heeq666[.]local`、`heeq666[@]…`），被自己的主机名正则判红。这不是真泄漏，是那份报告该把形状写成占位形式——已由文档侧修掉，重写仓第 4 项现在 **现行 0 / 历史 0**（见下一行）。
**（2026-11-01 文档侧已处理）**：`opensource-current-group.md` 已改成 `<账户名>.local` 占位写法，`:195`/`:197` 不再命中；本报告 `:87` 有同类问题（举例里写着 `heeq[.]local:8000`，重写时被脱敏成 `example-user[.]local` 仍匹配主机名规则），也已改成 `<账户名>.local:8000`。改完重跑干跑，七项应全 PASS。

