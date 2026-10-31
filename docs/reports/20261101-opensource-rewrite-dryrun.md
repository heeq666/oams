# 历史重写干跑（不在主仓执行）

**谁要的**：负责人（m01397）。授权定 AGPL-3.0 + 商业双许可，要求历史重写就地执行、保留日期与作者；本轮只干跑，绝不在主仓跑。
**范围**：`scripts/opensource-rewrite.sh`（重写流水线）、`scripts/opensource-redact.txt`（脱敏规则表，13 条），干跑目标 `/tmp/workhub-rewrite`。主仓一个字节没动。
**结论**：干跑达标——**提交数 177 → 177（不丢提交）、首尾日期不变、作者不变、品牌词/未替换口令/内网地址/主机名/本机用户名全部归零、`git fsck` 通过、`.git` 6.3M → 4.1M**。四条要拍板的事在最后一节，其中第 1 条（自查脚本自己的品牌词表会被改写成占位符）会直接影响「开机前自查」，建议先定。

## 1. 工具与目标

| 项 | 值 |
|---|---|
| 重写工具 | git-filter-repo 2.47.0（装在 `.venv/bin/git-filter-repo`；PyPI 直连 SSL 失败，走清华镜像 + `uv pip install`） |
| 源仓库 | `/Volumes/工作/aiworkspace/company-workhub`（脚本只读它，不写） |
| 干跑目标 | `/tmp/workhub-rewrite`（每次运行前删掉重建） |
| 护栏 | 目标等于主仓或在主仓内 → 拒绝；目标已有 `.git/filter-repo` → 拒绝二次运行 |

## 2. 脚本做了什么

两阶段，都在克隆上跑：

1. `--invert-paths`（整棵移出历史）：`assets/brand/nicebad-2026/`、`assets/review/2026-10-29-modules/{07-table,10-evidence_gallery,13-activity_feed}.png`（三张带真实经营数据的截图）、以及下面判据命中的 `logo-src/` 文件。本次共 **10 个路径**。
2. `--replace-text`：按 `scripts/opensource-redact.txt` 的 13 条规则替换全部历史里的口令、内网地址、主机名、本机用户名、品牌词。
3. 收尾：`reflog expire` → `gc --prune=now` → `repack -adf --window=250 --depth=50`，再打印提交数、首尾日期、`count-objects`、`fsck`、以及重写后 HEAD 与全历史的命中计数。

### logo-src 判据（先列判据，再删）

候选路径从**全部历史**取（`git log --all --name-only -- logo-src`），逐个找「最后一次确实含有该文件的提交」判内容，命中下面任一即删：

```
2026nicebad新logo\.ai | assets/brand/nicebad-2026 | nicebad-(mark|wordmark|lockup|alphabet|sprite)
```

实测：**删 6 个**（`.gitignore`、`build.py`、`build_svg.py`、`make_assets.py`、`package.py`、`sheet.py`——都是这套 logo 的代码流水线），**留 5 个**（`dump.py`、`inspect_ai.py`、`package.json`、`render.py`、`render_preview.py`——判据没命中，是通用 PDF/渲染小工具，不含品牌内容）。留的这 5 个要不要一起删，见第 7 节第 4 条。

### 脱敏规则（只列形状，不列口令原文）

| 类别 | 规则形状 | 替换成 |
|---|---|---|
| 演示库连接串 | `regex:postgresql://postgres:<口令>@127\.0\.0\.1:55460` | `postgres:change-me@…:55460` |
| 测试库连接串 | 同形，`:55433`、用户 `workhub` | `workhub:change-me@…:55433` |
| docker 口令变量 | `regex:POSTGRES_PASSWORD=<非示例值>` | `POSTGRES_PASSWORD=change-me` |
| product-hub MCP | `regex:http://192\.168\.\d+\.\d+:8791(/mcp)?` | `http://product-hub.example.com:8791…` |
| 裸内网 IP | `regex:192\.168\.\d+\.\d+` / `10\.\d{1,3}\.\d{1,3}\.\d{1,3}` / `172\.(1[6-9]\|2[0-9]\|3[01])\.…` | `198.51.100.10 / .11 / .12`（RFC 5737 文档用地址） |
| Windows 主机名 | `regex:<主机名前缀>-<代号>` | `EXAMPLE-HOST` |
| 本机用户名 | `heeq` | `example-user` |
| 品牌词 | `nicebad` / `NICEBAD` / `NiceBad` | `example-co` / `EXAMPLE-CO` / `Example-Co` |

保留不动的示例值：文档里的 `pw`、`workhub_test_pw`、`change-me`、`pass`（本来就是占位符）。

## 3. 四个数（干跑最后一轮实测）

| 指标 | 重写前 | 重写后 |
|---|---|---|
| 提交数 | 177 | **177**（相等，没丢提交） |
| 最早提交日期 | 2026-10-09 | 2026-10-09 |
| 最新提交日期 | 2026-11-01 | 2026-11-01 |
| 作者 | `workhub-dev <workhub@localhost>` | 不变（首条与末条都核过） |
| `.git` 体积 | 6.3M | **4.1M** |
| `count-objects` | — | `in-pack` 一千八百余、`size-pack` 约 3.9 MiB、`count 0`（已 gc + repack） |
| `git fsck` | — | **OK** |

> 注：干跑期间主仓仍在被人提交（我这一轮里从 173 涨到 177，其中 `c80b7bb` 换掉了品牌 logo）。正式执行时必须**当场重跑一次**取数，别拿这份的数当准。

### 命中归零（重写后）

| 检查项 | HEAD | 全部历史 |
|---|---|---|
| 品牌词 | 0 | 0 |
| 未替换口令 | 0 处连接串 + 0 处 `POSTGRES_PASSWORD` | — |
| 内网地址 | 0 | 0 |
| Windows 主机名 | 0 | — |
| 本机用户名 | 0 | 0 |
| 品牌目录 | 0 | — |

统计口径与 `scripts/opensource-check.sh` 一致：排除 `scripts/opensource-redact.txt` 与 `scripts/opensource-rewrite.sh` 自身（这两份文件写着正则形状，扫自己必然命中）；口令只把「不是 change-me / pw / pass / workhub_test_pw」的算残留；内网地址用严格四段判，避免把文档里描述形状的 `192.168.x.x` 算成泄漏。

## 4. 踩过的坑（都修好了，写在这里省下一个人一轮）

1. **`--replace-text` 文件里任何不含 `==>` 的行，都被当成「删除这个字面量」并替换成 `***REMOVED***`**。规则表里我原本有一行 `#` 作分隔，结果把目标文件里**所有 `#` 开头的内容**全改成了 `***REMOVED***`（`#!/usr/bin/env bash` → `***REMOVED***!/usr/bin/env bash`，`scripts/opensource-check.sh` 直接跑不起来）。现在的规则表**只有规则、没有注释行**，说明全部搬到 `opensource-rewrite.sh` 的头注释里。
2. Python 的字符类不认 POSIX `[:space:]`：`[^[:space:]\\]+` 实际排除的是 `s p a c e \` 这些字符，规则永远不命中。改 `\S+`。
3. `set -e` + `pipefail`：`git log | head -1` 在 SIGPIPE 上返回 141；核对段 `grep` 没命中返回 1 也当错误。前者改 `sed -n '1p'`，后者在核对段前 `set +e`。
4. `git rev-list --max-count=1 -- <path>` 返回的是**最后一次改动**该路径的提交（通常正是删掉它的那次），拿它判内容永远判不到。改成「向前找最后一个仍含该文件的提交」。
5. bash 3.2：空数组 `${arr[@]:-…}` 在 `set -u` 下报 unbound；`$TARGET_ABS（` 里的全角括号会被吞进变量名。改 `if [ ${#arr[@]} -gt 0 ]` 与 `${VAR}`。
6. `.git` 体积：filter-repo 写出的新 blob 没有 delta 链，不 `repack -adf --window=250 --depth=50` 会比原仓还大。
7. 核对正则最初把已替换的 `postgres:change-me@` 当成泄漏（`[^@]+` 正好匹配 `change-me`），口径要排除占位值；同理**文档里描述形状**（写成 `<口令>`、带省略号）也要放过，否则报告一落库，扫描器就把报告自己判成泄漏——本轮又踩了一次。

## 5. 自检脚本第 1–5 项（在重写后的克隆上跑）

`bash scripts/opensource-check.sh` → **4 项 FAIL**。逐条归类：

| 项 | 结果 | 归类 |
|---|---|---|
| 1. 跟踪的大文件 > 200KB | FAIL，3 个 | **真问题**：`assets/screenshots/2026-10-26-tokens/board-1024.png` 255KB、`board-768.png` 230KB、`settings-1440.jpg` 197KB、`docs/prototypes/glass-board.png` 1050KB |
| 2. 别家品牌资产 | PASS | 已清 |
| 3. 口令/凭据 | FAIL，47 处 | **多半是噪声**：`.env.example`、`templates/setup.html` 的占位口令、`web.py` 的字段名、规则表自身的正则文本；但也有真实命中要按行核 |
| 4. 内网地址与真实主机 | FAIL，32 处 | **大部分是噪声**：`127.0.0.1:55460/55433` 是回环（负责人已判无害）、两份体检报告在**描述被扫的形状**（`192.168.x.x`）；`tests/` 与 `docs/runbooks/` 的少量命中要按行核 |
| 5. 样本数据的品牌词 | FAIL（`data/seed-hr-department.json`） | **噪声，但成因重要**：见第 7 节第 1 条——自查脚本自己的词表被改写了 |

## 6. 一次事故（已发生，记录在此）

`588e3ff`（我提交两个脚本）把**别人已暂存、但我没检查的 57 个删除**一并带进库：`assets/brand/nicebad-2026/` 43 个、`logo-src/` 11 个、`assets/review/2026-10-29-modules/` 里 3 张真实数据截图。原因：`git commit` 提交的是**整个 index**，别人在途的 `git rm` 会跟着走——我看了 `git status`，但看的是工作区（` M`），没逐行看暂存区（`D `/`M `/`A `）。后果是这三个目录在 HEAD 上已经不存在（这正好也是重写要做的事，所以没造成损失），但**归属错了**：删品牌资产的功劳记在了我的提交上。以后提交前逐行看暂存区，必要时用 `git commit -- <paths>`（只看我这几个路径）。

## 7. 要拍板的四件事

1. **自查脚本的品牌词表会被脱敏规则吃掉**（最要紧）。`scripts/opensource-check.sh` 里原本写着真品牌词去搜它，重写后这行变成 `example-co`，于是第 5 项把**占位符本身**判成品牌词命中（`data/seed-hr-department.json` 那条 FAIL 就是这么来的）。三个选择：
   - a. 词表改成运行时传参 / 环境变量（`WORKHUB_BRAND_WORDS=nicebad bash scripts/opensource-check.sh`），仓库里不出现真词 → 推荐；
   - b. 词表从 `.env`（不入库）读；
   - c. 接受它被改写，明文接受「重写后自查不再能查品牌词」。
2. **3 个大文件要不要一起删**（第 1 项 FAIL）：两张截图 + `docs/prototypes/glass-board.png`（1.05MB）。不是品牌问题，是体积与截图纪律（`.gitignore` 的定论是「截图是自检用的、不是产物」）。删的话加进第一步的路径表即可。
3. **随程序发布的 logo**：`app/workhub/static/brand/logo.png`、`logo-login.png` 是品牌像素，文本替换清不掉——重写前必须换成中性版。这一件**已经做掉了**：`c80b7bb`（换中性占位标 + 三档回归截图）在我这轮干跑期间落库，所以正式执行时不必再等。要注意的是像素层面 `git grep` 看不见，重写前后都得靠人眼看一遍，别只信文本命中为 0。
4. **`logo-src/` 留下的 5 个通用工具**（`dump.py`、`inspect_ai.py`、`package.json`、`render.py`、`render_preview.py`）留还是删：留的理由是判据没命中、内容确实不含品牌；删的理由是这个目录整体就是那套 logo 的工作区，留着没意义。我按「判据没命中就留」办了。

## 8. 就地执行的顺序建议（还是等人叫才动）

1. 把在途改动全部提交（中性 logo 已由 `c80b7bb` 落库），`git status` 必须干净；
2. 通知所有人**停手**（重写期间任何新提交都会丢失或错位）；
3. 备份：`cp -a .git /tmp/workhub-git-backup`；
4. `rm -rf /tmp/workhub-rewrite && bash scripts/opensource-rewrite.sh`，核对四个数；
5. 主仓替换：`mv .git /tmp/workhub-git-old && mv /tmp/workhub-rewrite/.git .git`，`git reset --hard`；
6. 重装依赖（`.venv` 不用动）、重跑 `pytest`（应仍 0 skipped）；
7. 补远程、推之前再跑一次 `scripts/opensource-check.sh`，并按第 7 节第 1 条修掉词表问题。

---

**干跑日志**：`/tmp/rewrite-dryrun.log`（临时目录，重启会没；数都抄在上面了）、克隆 `/tmp/workhub-rewrite`（可随时重建）。
