# 开源自检「现行文件组」清账（2026-11-01）

谁要的：Workhub负责人（2026-11-01 派活，要求两笔分开提交 + 报告贴自检输出）
对应 commit：`db55a01`（口令）、`aeed3d1`（内网地址/绝对路径）、`85b0294`（本报告）
结论：**现行文件组的口令、内网两组已归零**；剩下 4 处是作者署名里的本机用户名，**等版权名**（真名或笔名）定了再统一替换——在此之前冻结，一个字都不改。

## 一、改了什么

### 第一笔：口令 / 凭据（8 处 → 0 处）`db55a01`

| 位置 | 原文 | 改成 |
|---|---|---|
| `docs/runbooks/local-trial.md:11` | `postgresql://postgres:<真口令>@127.0.0.1:55460/workhub` | `postgresql://${WORKHUB_DB_USER}:${WORKHUB_DB_PASSWORD}@127.0.0.1:55460/workhub` |
| `docs/runbooks/local-trial.md:12` | `postgresql://workhub:<真口令>@127.0.0.1:55433/workhub` | 同上变量形式（端口 55433） |
| `docs/runbooks/local-trial.md:27` | `-e POSTGRES_PASSWORD=<真口令>` | `-e POSTGRES_PASSWORD="$WORKHUB_DB_PASSWORD"` |
| `docs/runbooks/local-trial.md:30` | 连接串字面量 | 改为「一次性准备」里统一 `export` 四个变量 |
| `docs/runbooks/local-trial.md:45` | 连接串字面量 | 沿用上面的变量，只留 `export WORKHUB_ADMIN_MEMBER_ID` |
| `docs/runbooks/local-trial.md:65` | 连接串字面量 | 沿用上面的变量 |
| `docs/runbooks/local-trial.md:141` | 连接串字面量 | 沿用上面的变量 |
| `docs/runbooks/windows-server-deployment.md:70` | `psql "postgresql://user:pass@host/db"` | `psql "postgresql://<user>:<password>@<host>/<db>"` |

手册里补了两句口径：

- 表格下面：「连接串里的用户名和口令**一律用变量拼**：口令只放在你自己的环境变量或项目根目录的 `.env` 里，不写进文档、不提交、不贴群里。两个库的用户名口令各不相同。」
- `export` 块后面：「上面那四行 `export` 只在当前终端有效：**新开终端要重跑一遍**。」后面三处命令（loader / serve / issue-token）各加一行注释，说明沿用哪个变量。

### 第二笔：内网地址与带用户名的绝对路径 `aeed3d1`

| 位置 | 原文 | 改成 |
|---|---|---|
| `AGENTS.md:40` | `/Users/<用户名>/.local/bin/ego-browser` | `ego-browser`（按你自己的安装路径，一般已在 PATH 里） |
| `docs/runbooks/windows-server-deployment.md:49` | 真主机名 + `192.168.x.x` | 「a Windows workstation on the office LAN (hostname and IP withheld)」 |
| `docs/runbooks/product-hub-data-access.md:10` | `http://192.168.x.x:8791/mcp` | `http://<商品中心主机>:8791/mcp` |
| `docs/runbooks/product-hub-mcp-setup-journey.md:14` | `url: "http://192.168.x.x:8791/mcp"` | `url: "http://<商品中心主机>:8791/mcp"` |

同一批里 `.env.example:9`、`app/workhub/datacenter.py:390`、`integrations/dsh-product-hub-mcp/cordis.patch.yml:10` 三处不在这轮改动里——`app/` 与 `integrations/` 不在我写区，`chore(opensource): 三处内网地址改成示例主机名`（`608449f`）已由别人改掉，现在一并 PASS。

## 二、口令改成变量后，手册还能照着跑吗

能。实测（变量拼出来的连接串真连了一次演示站库，口令没落盘、没打印）：

```
URL 形如: postgresql://***@127.0.0.1:55460/workhub
连上演示站库，server_version = 16.15
```

`export` 那四行在 bash 里语法有效，`docker run` 用 `"$WORKHUB_DB_PASSWORD"` 与原来的字面量等价。后面三处命令改成「沿用变量」，读起来少三次复制粘贴，也就少三次串库机会。

## 三、自检输出（`bash scripts/opensource-check.sh`，HEAD `608449f`）

```
开源前自检：/Volumes/工作/aiworkspace/company-workhub（HEAD 608449f）
口径：仓库重写后必须全部 0；原始工作区只要求「现行文件」组为 0（docs/reports/ 是历史记录，重写时脱敏）。
私有词表：tmp/opensource-rules.txt（不进仓库）

1. 跟踪的大文件（> 200KB，公开前逐个确认要不要随仓库发布）
            254 KB  assets/screenshots/2026-10-26-tokens/board-1024.png
            229 KB  assets/screenshots/2026-10-26-tokens/board-768.png
           1050 KB  docs/prototypes/glass-board.png
  [FAIL] 3 个被跟踪的文件超过 200KB（上面已列出，需人工确认）

2. 别家品牌资产（assets/brand/ 下被跟踪的文件一律 FAIL）
  [PASS] assets/brand/ 下没有被跟踪的文件

3. 口令 / 凭据（只报位置，不打印命中值）
  [PASS] 口令/凭据：现行文件 0 处
  [FAIL] 口令/凭据：docs/reports/ 历史 6 处（仓库重写后必须 0；原始工作区不要求）
           2 处  docs/reports/20261101-opensource-check-groups.md
           2 处  docs/reports/20261031-review-approval-stamp.md
           2 处  docs/reports/20261031-approval-hardening.md

4. 内网地址与真实主机（RFC1918 / .local）
  [PASS] 内网地址/主机：现行文件 0 处
  [PASS] 内网地址/主机：docs/reports/ 历史 0 处
         本机开发端口（只提示，不算 FAIL）：
           7 处  docs/runbooks/local-trial.md
           3 处  docs/reports/20261101-opensource-rewrite-dryrun.md
           2 处  docs/reports/20261031-review-approval-stamp.md
           2 处  docs/reports/20261031-e2e-trial.md
           2 处  docs/reports/20261031-approval-hardening.md

5. 客户名 / 真主机名（词表来自本机私有规则，仓库里没有这些词）
  [PASS] data/design-style-development.json 未命中词表
  [PASS] data/design-weekly-test.json 未命中词表
  [PASS] data/example-department.json 未命中词表
  [PASS] data/mvp-demo-sales.json 未命中词表
  [PASS] data/mvp-demo.json 未命中词表
  [PASS] data/seed-hr-department.json 未命中词表
  [FAIL] 客户名/真主机：现行文件 4 处（必须 0）
           1 处  LICENSE
           1 处  CLA.md
           2 处  README.md
         CLA.md:5
         LICENSE:1
         README.md:3
         README.md:115
  [FAIL] 客户名/真主机：docs/reports/ 历史 73 处（仓库重写后必须 0；原始工作区不要求）
          57 处  docs/reports/20261101-opensource-assets-audit.md
           5 处  docs/reports/20261101-opensource-rewrite-dryrun.md
           5 处  docs/reports/20261101-opensource-history-audit.md
           5 处  docs/reports/20261101-brand-neutral.md
           1 处  docs/reports/20261101-opensource-check-groups.md

6. 授权与出处（LICENSE / README 的作者版权段 / pyproject 的 license）
  [PASS] 仓库根有 LICENSE
  [PASS] README.md 有作者/版权段
  [PASS] pyproject.toml 有 license 字段

7. 敏感目录有没有被误跟踪（.local-backups/、.venv/、tmp/）
  [PASS] 敏感目录都没有被跟踪
         .gitignore 覆盖了 .local-backups/
         .gitignore 覆盖了 .venv/
         .gitignore 覆盖了 tmp/
         .gitignore 覆盖了 .env

分组合计：现行文件 4 处（必须 0）· docs/reports/ 历史 79 处（重写后必须 0）
结论：4 项 FAIL（现行文件 4 处；重写后历史也要归零）
```

## 四、剩下什么

- **现行文件组 5 处，全是版权署名**：`LICENSE:1`、`CLA.md:5`、`LICENSING.md:7`、`README.md:3`、`README.md:114`。署名已定为 **`heeq666`**（GitHub 账号，2026-11-01 更正）并已改完；这 5 处**故意保留、不在脱敏范围内**，自检脚本与脱敏规则由负责人另派人加白。
- 第 1 项 3 个大文件（`assets/screenshots/2026-10-26-tokens/board-1024.png`、`board-768.png`、`docs/prototypes/glass-board.png`）**是预期残留**，口径与凭据、客户名两组相同：**现行组允许存在，重写后必须为 0**。定案见 `docs/reports/20261101-opensource-rewrite-dryrun.md:107`（由重写脚本移出历史），不是待拍板项。
- `docs/reports/` 历史 79 处按口径要等仓库重写时脱敏，这轮不动。

## 五、验证

- `bash scripts/opensource-check.sh`：第 3 项现行 0 处、第 4 项现行 0 处（改动前 8 处 / 6 处）。
- `.venv/bin/python -m pytest tests/ -q` → **792 passed / 0 skipped**，216.00s。

## 六、版权署名定为公开账号：本机用户名改成「只判外泄形态」（2026-11-01）

负责人裁决：作者署名就是老大的 GitHub 账号（**故意保留**）。上一节冻结的那 4 处
署名行因此不动，改的是**判据**——第 5 项原来把裸词当敏感串，署名一写就永远 FAIL，真问题被淹掉。

### 判据

| 形态 | 判 | 例子 |
|---|---|---|
| 本机绝对路径 | 命中 | `/Users/<名>/Desktop` |
| Windows 路径 | 命中 | `\Users\<名>` |
| 邮箱 | 命中 | `<名>@example.com` |
| `@<名>:` | 命中 | `user@<名>:5432` |
| 主机后缀 | 命中 | `<名>.local` |
| 裸词（署名、`@<名>` 账号、`github.com/<名>`） | **不命中** | `Copyright (c) 2026 <名>`、`作者：[@<名>](https://github.com/<名>)` |

### 改了两处

1. **私有规则**（`tmp/opensource-rules.txt`，不进仓库）：删掉裸词规则，换成上面五种形态的
   正则。这一步是必须的——`scripts/opensource-rewrite.sh` 用的就是这份规则，只改脚本不改规则的话，
   重写会把署名行一起改写成 `example-user`，跟「故意保留署名」直接冲突。
   规则里的名字写成 `[h]eeq` 这种带字符类的形式，因为**规则会作用到规则文件自身**（上一节第 2 个坑），
   写成裸词会让规则把自己的匹配段吃掉。
2. **自检脚本**（`scripts/opensource-check.sh`）：第 5 项标题改成「客户名 / 真主机名 / 本机用户名外泄形态」，
   文件头写清「署名是公开信息，不算外泄」，并加一条**裸词提醒**——私有规则里若出现裸词、且同一个词
   出现在 `LICENSE` / `CLA.md` / `README.md` / `LICENSING.md` 的署名段，就打一行提醒（不算 FAIL，
   因为品牌名的裸词是合理的）。

### 验收

- 原始工作区：**现行文件 0 处**（版权行 5 处都在的前提下），第 3 项口令现行 0、第 4 项内网现行 0；
  `docs/reports/` 历史从 79 处降到 72 处（署名行不再算命中）。
- 全仓重写干跑（`bash scripts/opensource-rewrite.sh`）后在 `/tmp/workhub-rewrite` 里跑自检：
  **现行 0 / 历史 0，七项全 PASS，exit=0**；署名行原样保留（当时署名还是旧的公开账号，见下一节），五种外泄形态全部被脱敏。

### 反向验证（两条，都做了）

1. **外泄形态必须红**：临时建一个被跟踪的文件写一行本机路径 → 第 5 项「现行文件 1 处 [FAIL]」，
   删掉该文件 → 回到「现行文件 0 处 [PASS]」。说明白名单没有把真泄漏一起放过去。
2. **裸词提醒不是空跑**：把裸词规则临时加回私有规则 → 第 5 项现行 5 处 [FAIL]（正是那 5 处署名行）
   并打出裸词提醒；还原后提醒消失、现行 0 处。

### 还剩什么

- 退出码仍是 1，**只因第 1 项 3 个大文件**（`assets/screenshots/2026-10-26-tokens/board-1024.png`、
  `board-768.png`、`docs/prototypes/glass-board.png`）——**预期残留**，口径同凭据、客户名两组：现行组允许存在，重写后必须为 0（定案见 `docs/reports/20261101-opensource-rewrite-dryrun.md:107`）。
- 重写仓里跑的那份脚本是提交前的副本（标题文案还是旧的），判据相同；提交后重跑重写即为最新文案。

## 七、更正：署名是 `heeq666`，本机账户名要单独判，两者不能混（2026-11-01）

上一节按「署名就是本机账户名」写的，负责人更正：**署名是 `heeq666`**（老大 GitHub 号）。关键在子串——
`heeq666` 含本机账户名，所以判据不能是「出现账户名」，只能是「出现账户名的**外泄形态**」，
而且每种形态都要带边界，不能把 `heeq666` 连带判成泄漏。

### 判据（`<账户名>` = 本机账户名，`heeq666` = 公开署名）

| 形态 | 判 | 例子 |
|---|---|---|
| 本机绝对路径 | 命中 | `/Users/<账户名>/Desktop` |
| Windows 路径 | 命中（**后面不能跟字母数字**） | `\Users\<账户名>\Desktop`；`\Users\heeq666\…` 不命中 |
| 邮箱 | 命中 | `<账户名>@example.com` |
| `@<名>:` | 命中 | `user@<账户名>:5432` |
| `<名>:` | 命中 | `<账户名>:5432` |
| 主机后缀 | 命中 | `<账户名>.local` |
| 署名 / 账号 / 仓库地址 | **不命中** | `Copyright (c) 2026 heeq666`、`@heeq666`、`github.com/heeq666`、`heeq666@…` |

> `<账户名>.local` 这种**任何** `.local` 主机名仍会被第 4 项（内网地址/真实主机）判红——那是主机名规则，
> 与账户名无关，本来就该拦（本行按占位写法记，不贴真实后缀）。

### 改了什么

- 私有规则（`tmp/opensource-rules.txt`，不进仓库）：六条形态规则。Windows 路径那条加了
  `([^A-Za-z0-9]|$)` 边界（原来 `\Users\<账户名>` 会把 `\Users\heeq666` 一起吃掉，这正是子串坑）；
  新增 `<账户名>:` 一条。名字仍写成 `[h]eeq` 这种字符类写法，避免规则改到自己。
- `scripts/opensource-check.sh`：文件头写清「两个名字别混 + 每种形态都带边界」，第 5 项标题改成
  「客户名 / 真主机名 / **本机账户名**外泄形态」。

### 反向验证（四条，都做了）

1. **署名形态必须 PASS**：临时跟踪一个文件，写 `Copyright (c) 2026 heeq666`、`@heeq666`、
   `heeq666@example.com`、`\Users\heeq666\Desktop` → 第 3/4/5 项现行**全 0 处 PASS**。
2. **泄漏形态必须 FAIL**：`/Users/<账户名>/Desktop`、`\Users\<账户名>\Desktop`、`<账户名>@example.com`、
   `user@<账户名>:5432`、`<账户名>:5432`、`<账户名>.local` 逐个造 → 第 5 项现行**每次 1 处 FAIL**（`<账户名>.local`
   同时被第 4 项判红）。删掉即回 0。
3. **重写不误伤**：小仓库里跑 `git-filter-repo --replace-text`（通用规则 + 私有规则）→ 署名行与
   `\Users\heeq666\…` **原样保留**，六种泄漏形态全部替换成 `example-user`。
4. **全仓重写干跑**：`bash scripts/opensource-rewrite.sh` → 在 `/tmp/workhub-rewrite` 里跑自检
   **现行 0 / 历史 0，七项全 PASS，exit=0**（`.git` 2.61 MiB、fsck OK、真名与内网全历史命中 0）。

### 还剩什么

- 五处署名（`LICENSE:1`、`CLA.md:5`、`README.md:3`、`README.md:114`、`LICENSING.md:7`）已由文档在
  `0a1523c` 改成 `heeq666`；改完重写后照样保留，上面第 3 条已经验过。
- 退出码仍是 1，只因第 1 项 3 个大文件（`board-1024.png`、`board-768.png`、
  `docs/prototypes/glass-board.png`）——**预期残留**（现行组允许、重写后必须为 0，定案见
  `docs/reports/20261101-opensource-rewrite-dryrun.md:107`）。

## 八、`--mailmap` 版重写复核（2026-11-01 01:3x，后端 `65da242`）

后端把身份并线并进重写脚本（`scripts/opensource-rewrite.sh` 加 `--mailmap`，映射表
`scripts/opensource-mailmap.txt` 进版本库），我按负责人要求用**他的新脚本**又跑了一次全仓干跑。

```sh
FORCE=1 bash scripts/opensource-rewrite.sh /tmp/wh-mailmap   # exit=0
cd /tmp/wh-mailmap && cp <主仓>/tmp/opensource-rules.txt tmp/ && bash scripts/opensource-check.sh
```

四项逐条：

| # | 要看的 | 结果 |
|---|--------|------|
| ① | 版权行原样 | `LICENSE:1` = `Copyright (c) 2026 heeq666`，没被当成账户名脱敏 |
| ② | 六种外泄形态全替 | HEAD 与**全历史**都 0 命中：`/Users/<账户名>/`、`\Users\<账户名>`、`<账户名>@`、`@<账户名>:`、`<账户名>:`、`<账户名>.local`；痕迹全部变成 `example-user` |
| ③ | 合并规则确实生效 | 私有那份没被漏：品牌词替换痕迹 `example-co` / `EXAMPLE-CO` 出现在 6 份报告里；公开那份也还在：`postgresql://…:change-me@` 9 个文件、RFC1918 残留 0 |
| ④ | 作者只剩一行 | 作者与提交人**各**只有 `heeq666 <263741288+heeq666@users.noreply.github.com>` |

自检（在重写仓里跑）：**现行文件 0 处 · `docs/reports/` 历史 0 处，七项全 PASS，exit=0**。
私有词表要手工从主仓 `tmp/opensource-rules.txt` 拷进去——它按设计不进仓库。

规模与完整性：提交数 180 → 180，`.git` 6.8M → 2.8M，`size-pack` 2.62 MiB，`git fsck` OK。

两条给后人的判据：

- **核身份别只看作者**。`--mailmap` 同时改作者、提交人、tagger，只查 `%an` 会漏掉提交人还是旧邮箱的情形；这次两个字段各查了一遍。
- **mailmap 只动元数据、不动内容**。它管不了正文里的账户名与真名，那部分仍靠规则表 + 自检脚本兜底，两者不能互相替代。

## 九、第 4 项口径对账 + 一个更要紧的发现：脱敏规则把工具脚本自己改坏了（2026-11-01 01:3x）

### 9.1 两边的数为什么不一样：不是口径差，是时间差

后端报的 1 处（`20261101-opensource-current-group.md:195`/`:197`，描述 `heeq666[.]local` / `heeq666@…` 那两行）
和我后来报的 1 处（`20261101-rename-oams-cli.md:115`）**都是真的，只是不是同一时刻的树**：

| 时刻 | 那棵树的状态 | 第 4 项 |
|---|---|---|
| 01:21 之前 | 本报告 `:195`/`:197` 还写着真实 `.local`/`@` 形状 | 历史 1 处 |
| `a620162`（01:21:48） | 本报告那两行改成 `<账户名>.local` 占位 | 0 处（我这时跑出 0/0，是真的） |
| `65da242` 之后 | 重写脚本那笔新写的报告 `rename-oams-cli.md:115` 又贴了真实形状 | 历史 1 处（我后来跑到的） |
| `4bdc5c5` + `bf8da63` | 那份报告也改成占位写法 | 0 处 |

**结论：命中一直是「描述规则形状」的文档自指，跟私有词表在不在场无关**；每次多出来的 1 处，
都是那个时刻刚刚新写进去的一句举例。规则一条没改——按判据走，真 `.local` 主机名该红。

但复查这一项时翻出一个更严重的问题，见下。

### 9.2 真问题：`--replace-text` 把三个工具脚本自己的正则改坏了

`git filter-repo --replace-text` 对**所有 blob** 生效，包括规则文件自己以及两个脚本。实测
`65da242` 那版规则跑出来的重写仓里，三个工具文件都被改残了：

| 文件 | 原文 | 重写后 |
|---|---|---|
| `scripts/opensource-check.sh:178` | 连接串正则的用户段 `[^:/@[:space:]]+` | 用户段变成 `[^:change-me@[:space:]]+` |
| `scripts/opensource-redact.txt:1-2` | `...postgres:[^@\s"'\`]+@127\.0\.0\.1:55460` | `...postgres:change-me@\s"'\`]+@127\.0\.0\.1:55460` |
| `scripts/opensource-rewrite.sh:198` | 同上，用户段 `[a-z]+`、口令段 `[^@]+` | 口令段被替成 `change-me@]+`（规则残了） |
| `scripts/opensource-rewrite.sh:201` | 值段 `[^[:space:]\\]+` | 值段被替成 `change-me`，后面的正则尾巴没了 |

**后果比"文件难看"严重得多**：`check.sh` 那条被改掉之后，第 3 项的连接串正则里多出了 `change-me`
的字符集排除，`user:pass@` 这类命中**检不出来**了——我在那个重写仓里跑的「第 3 项 0/0」
就是一条**假绿**（同一个仓库里 `docs/reports/20261101-opensource-current-group.md:20` 明明有一行会被判）。
这条要认：之前那个 0/0 有一部分不是"清干净了"，是"尺子被掰弯了"。

根因：规则里的连接串正则是通用形状，而工具脚本里写着**同一段字面量**；规则的用户段
`[^:/@\s(]+` 允许 `[`、`^` 这些字符，于是把脚本文本当成连接串替换了。

### 9.3 修法（都在我这片写区）

- `scripts/opensource-redact.txt`：通用连接串规则的用户段收成 `[A-Za-z0-9_.-]+`（真实用户名都是这个形状），
  口令段再加一条 `[` 排除；`POSTGRES_PASSWORD` 的负向断言同样补 `[`。
  这样规则**碰不到**「正则文本」这种以 `[` / `(` 开头的伪值，真口令照样替换。
- `scripts/opensource-check.sh`：第 3 项放过 `:pass@` 占位（`user:pass@host/db` 是通用示例，
  与规则表的占位口径一致）。
- `scripts/opensource-check.sh`：**SKIP 不再算通过**。缺私有词表时第 5 项是 SKIP，以前照样打
  「全部通过、exit=0」——等于最关键的一项没跑还给了绿灯。现在结论写「未验」并 `exit=2`，
  与「有泄漏 = 1」分开：未验和泄漏是两件事。

提交 `793e369`。

### 9.4 验证

迷你仓先验规则（4 个文件：三个工具脚本 + 一行真连接串）：重写后**三个脚本一字未变**，
`postgresql://workhub:<真口令>@` → `postgresql://workhub:change-me@`、`POSTGRES_PASSWORD=<真口令>` →
`change-me`、`192.168.1.5` → `198.51.100.10`，替换功能没被削弱。

全仓干跑两轮：

- `/tmp/wh-final4`（`793e369`，规则已修）：三个工具文件与主仓**逐字节一致**；自检**现行 1 / 历史 1**——
  历史那处是本报告上一版的举例，现行那处是新增的发布手册（见 9.5）。
- `/tmp/wh-final5`（`c9d7ee1` + 文档侧 `7d46b5b`）：**现行文件 0 处 / 历史 0 处，七项全 PASS，exit=0**。
  三个工具文件仍与主仓逐字节一致；提交数 217 → 217，作者与提交人各只剩 `heeq666` 一行，
  `size-pack` 2719 KiB，`git fsck` OK；重写日志里「未替换口令」HEAD 0 处、全历史 0 处——
  说明规则收窄之后**真口令照样被替换**，不是靠放宽规则换来的干净。

### 9.5 要别的写区处理的两处

1. ~~`docs/runbooks/opensource-publish.md:131`~~：`13493a7` 新增时正文写着裸账户名和一个伪主机名，
   同时命中第 4 项与第 5 项，等于把账户名留在跟踪文件里。**文档侧 `7d46b5b` 已改成方括号占位**
   （2026-11-01 同期），现在第 4、5 项都是 0。
2. 同文件 `:131` 那段话本身是对的（写清了 `.local` 假阳性的成因和修法），只是自己踩了同一个坑。
