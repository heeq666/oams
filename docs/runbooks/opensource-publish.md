# 把私有仓变成开源仓（执行手册）

照这份走，任何人不用问作者也能把 `/Volumes/工作/aiworkspace/oams` 的历史洗干净、推成公开仓。
**这不是演练稿**：第 2 步会重写全部历史，第 5 步会换掉本地主仓，都是不可逆动作，按顺序做，别跳步。

> 本手册的数字一律**当场取**（提交数还在涨）。文里出现的数值都标了取样时间，只作对照，别照抄。
> 全文不连数据库、不起服务、不涉及端口；唯一的外部依赖是 GitHub 账号 `heeq666` 的推送权限。

---

## 0. 一句话流程

冻结 → 重写（`scripts/opensource-rewrite.sh`）→ 验（自检七项 + fsck + 身份 + LICENSE）→ 推私有仓 → 换本地主仓 → 确认无误再改公开。

---

## 1. 发布前冻结

### 谁停手

**所有人**——包括我自己和所有 Bot。发起人负责在开工前一条消息通知到位，收到「已停」再往下走。

### 停什么

| 停 | 为什么 |
|---|---|
| `git commit` / `git push` / 新建分支 | 重写期间主仓 HEAD 一动，干跑基线就作废，重写出来的仓和主仓对不上 |
| `oams db init` / 任何写库操作 | 重写只读 git 历史，但同一时间改库会让后面的验收分不清是文档问题还是数据问题 |
| 改 `.env`、`.env.example`、`docker-compose*.yml`、CI 配置 | 这些文件里有口令与内网地址，正被脱敏规则扫，边改边扫结果不稳 |
| 往 `data/`、`tmp/`、`.local-backups/` 塞文件 | 前两个被 git 忽略，但 `tmp/opensource-rules.txt` 是第 2 步的输入，动它会改脱敏结果 |

### 基线怎么记

在**主仓根目录**执行，把输出原样贴进发布记录：

```sh
export REPO="/Volumes/工作/aiworkspace/oams"   # 主仓根目录；本机已改名为 oams，按实际改
cd "$REPO"
git rev-parse HEAD                 # 冻结点的提交哈希
git rev-list --all --count         # 全部分支的提交总数
git remote -v                      # 必须是 0 条输出
git status --short                 # 记录未提交改动；理想状态是空
```

> 后面每一节的命令都默认 `$REPO` 还在环境里（同一个终端）；新开终端要重跑上面那行 `export`。

> **2026-11-01 01:30 实测**：`HEAD = c84c4096d00dc9ad2e28e3a22840eebf2fe4de6b`、`提交数 = 211`、`git remote -v` 空、`git status` 空。
> 你这轮取到的数几乎一定比这个大——按你自己取的记。

---

## 2. 重写历史

### 前置检查

```sh
ls .venv/bin/git-filter-repo        # 重写工具，装不上就停（见下）
ls -l tmp/opensource-rules.txt      # 私有词表，第 2 步要用
git check-ignore -v tmp/opensource-rules.txt   # 必须输出「.gitignore:19:tmp/」这类忽略证据
```

- `git-filter-repo` 找不到时，脚本会依次找 `$GIT_FILTER_REPO` → PATH → `.venv/bin/git-filter-repo`。
  本机装在 `.venv/bin/`（2.47.0，装法见 `/Volumes/工作/aiworkspace/oams-internal/docs/reports/20261101-opensource-rewrite-dryrun.md` 第 1 节）。
- **私有词表必须被 git 忽略**（`tmp/` 已在 `.gitignore:19`）。没被忽略脚本会直接拒绝执行——这是防止真名/主机名被提交进库的设计，别绕过。

### 命令

```sh
cd "$REPO"
rm -rf /tmp/oams-rewrite          # 目标目录必须干净；已存在要 FORCE=1，别用，删了重来
bash scripts/opensource-rewrite.sh /tmp/oams-rewrite
```

参数：唯一位置参数是**目标目录**（默认 `/tmp/oams-rewrite`）。可选 `--with-static-brand`（连同静态品牌资源一起移出）、`FORCE=1`（覆盖已存在的目标）。

护栏（撞上会直接退出，不是 bug）：

- 目标等于主仓或在主仓里面 → 拒绝（**永远不要在 `$REPO` 里跑**）；
- 目标已有 `.git/filter-repo` → 拒绝二次重写；
- 目标目录已存在 → 要 `FORCE=1`。

### 它做什么

在**克隆**上分两阶段跑，主仓只读、一个字节不改：

1. `--invert-paths` 从全部历史移出 **15 个路径**（默认；加 `--with-static-brand` 是 19 个——多出的 4 条是两套历史 logo 路径，在脚本的条件块里）：

   - **品牌资产**：`assets/brand/`（43 个标识文件，含 1.35 MB `.ai` 源文件）、`logo-src/`（整目录，历史里 22 条路径）；
   - **带真实经营数据或品牌顶栏的截图**：`assets/screenshots/2026-10-26-tokens/`（5 张）、`docs/prototypes/glass-board.png`、`assets/review/2026-10-29-modules/` 下 3 张（`07-table.png`、`10-evidence_gallery.png`、`13-activity_feed.png`）；
   - **内部记录与不公开的手册**：`docs/reports/`（整目录——当时的内部记录，写着真实款号、预算与真名）、`docs/runbooks/product-hub-data-access.md`、`docs/runbooks/product-hub-mcp-setup-journey.md`、`docs/runbooks/windows-server-deployment.md`、`docs/runbooks/opensource-publish.md`；
   - **四个自检/重写工具文件**：`scripts/opensource-check.sh`、`scripts/opensource-redact.txt`、`scripts/opensource-rewrite.sh`、`scripts/opensource-mailmap.txt`——删的只是重写仓里的副本，脚本本身还在主仓跑；**要在重写仓里跑自检，得先把 `opensource-check.sh` 与 `opensource-redact.txt` 拷进去**。

   数字以脚本自己打印的那行为准：`== 第一步：--invert-paths 删除 N 个路径`，`N` 是 `${#PATHS[@]}` 现算的，手册里的数只是取样。
2. `--replace-text` 按规则替换全部历史里的口令、内网地址、主机名、本机用户名、品牌词。规则两份合并：
   - 通用规则 `scripts/opensource-redact.txt`（9 条，随仓库走）；
   - **本机私有规则**（真名、真主机名）——脚本从 `$OAMS_OPENSOURCE_RULES` → `tmp/opensource-rules.txt` → `.artifacts/opensource-rules.txt` 依次找，**这份按设计不进库**。
3. `--mailmap scripts/opensource-mailmap.txt` 用 4 条邮箱映射把历史里 5 个身份并线到 `heeq666 <263741288+heeq666@users.noreply.github.com>`（作者、提交人、tagger 一起改）。
4. 收尾 `reflog expire` → `gc --prune=now` → `repack -adf`，然后打印提交数、首尾日期、体积、`fsck`、以及重写后 HEAD 与全历史的命中计数。

`--prune-empty never` 保证提交数不变——历史里只改资产文件的提交会被保留成空提交，这是有意的（保留时间线与提交数）。

### 产物落在哪

- 重写好的仓库：`/tmp/oams-rewrite`（一个独立的、带完整历史的裸克隆，`origin` 已清空）；
- 主仓：**没变**。干跑和正式跑用的都是同一套命令，区别只是目标目录名。

### 私有词表怎么进重写仓

重写时脚本已经读过主仓的 `tmp/opensource-rules.txt`，但**克隆里没有这份文件**（它被忽略）。第 3 步要在重写仓里跑自检，自检第 5 项（客户名/真主机名）同样需要它：

```sh
cd /tmp/oams-rewrite
mkdir -p tmp
cp "$REPO/tmp/opensource-rules.txt" tmp/
```

也可以不拷，改用环境变量指回主仓：`OAMS_OPENSOURCE_RULES="$REPO/tmp/opensource-rules.txt" bash scripts/opensource-check.sh`。
`tmp/` 被忽略，拷进去不会进任何提交。

---

## 3. 验（这一步不许跳）

### 3.1 自检脚本

**先把它拷回来**——重写把四个 `scripts/opensource-*` 从历史里移出了，重写仓里没有这个脚本：

```sh
cp "$REPO/scripts/opensource-check.sh" "$REPO/scripts/opensource-redact.txt" /tmp/oams-rewrite/scripts/
cd /tmp/oams-rewrite
bash scripts/opensource-check.sh; echo "exit=$?"
```

拷进去的这两份是**工作副本、不提交**：验完删掉（`rm /tmp/oams-rewrite/scripts/opensource-check.sh /tmp/oams-rewrite/scripts/opensource-redact.txt`），否则它们会跟着 `git status` 出现在重写仓里，被误当成要发布的内容。

**私有词表也要放进重写仓**：`cp tmp/opensource-rules.txt /tmp/oams-rewrite/tmp/`，然后在重写仓里直接跑（不要用 `OAMS_OPENSOURCE_RULES` 指回主仓的路径）。脚本会用 `git check-ignore` 确认规则文件属于被忽略的位置，**指向仓外或未忽略路径会被直接拒绝执行**（实测报「没有被 git 忽略，可能被提交」，`exit=2`）——这是防止真名被提交的设计，别绕过。验完同样 `rm` 掉。

期望值分三种跑法，别混——**主仓里已经没有 `docs/reports/` 了**（2026-11-01 拆目录时整目录移进内部仓 `oams-internal`），所以「主仓七项全 PASS、`exit=0`」这个期望已经作废，也再不会出现：

**① 主仓正常态**（`bash scripts/opensource-check.sh`，不设 `OAMS_HISTORY_DIR`）：

```
分组合计：现行文件 0 处（必须 0）· docs/reports/ 历史未验（本仓已剥离该目录）
结论：未验 —— 1 项 SKIP（缺私有词表，或本仓已剥离 docs/reports/ 使历史组无从检查）。这不是通过。
```

`exit=2`。**这不是失败**：历史组没有可检查的对象了（历史报告已移进内部仓），脚本按设计记「未验」并把退出码置 2。看到 `exit=0` 反而要停——那说明它把「没东西可查」当成了「查过是干净的」，是假绿。现行文件组必须是 0，这一条照旧。

**② 剥离后的重写仓**：情况和 ① 一样（也没有 `docs/reports/`），期望完全相同——现行文件 0 处、历史组 `[SKIP]`、结论「未验」、`exit=2`。那几行原文是「本仓无 `docs/reports/`（发布时已剥离）：历史组无法检查，记未验，不当通过」。**这里必须看到 `exit=2`**：看到 `exit=0` 就说明脚本把「没有东西可查」当成了「查过是干净的」，那是假绿。

> 公开树侧**不跑这套**：公开仓怎么保证干净，靠重写脚本 `--invert-paths` 逐路径剥离 + `tree-diff` 逐文件比对，不靠自检脚本；树侧本来就没有 `docs/reports/`。

**③ 主仓要历史真数时**（把内部仓的历史目录指进去再跑）：

```sh
export OAMS_HISTORY_DIR=/Volumes/工作/aiworkspace/oams-internal/docs/reports
bash scripts/opensource-check.sh; echo "exit=$?"
```

`exit=1`（**不是 0**），期望：现行文件 0 处（必须 0）· 历史组报出真数字 · **3 项 FAIL 全部落在历史组**——口令/凭据、内网地址/主机、客户名/真主机。结论行是「结论：3 项 FAIL（现行文件 0 处；重写后历史也要归零）」。这 3 项**在主仓是允许的**：历史材料本身就带真名、真主机、旧口令，改不了，只能靠第 2 步的 `--invert-paths` 把它们整个剥离掉。数字随时会随报告增加而滚动——**当场跑一遍取数，别照抄**（2026-11-01 实测 104 处 = 5 + 1 + 98）。

**先验尺子是活的，再信它的 0。** 现行文件组全 PASS 不等于扫得准——被扫的规则自己可能已经被改残。必须做一次正向对照：在重写仓里造一条真问题，重跑自检，**期望第 3 项 `[FAIL]`、现行文件 1 处、`exit=1`**；删掉之后必须回到「现行文件 0 处」——**历史组不参与对照**（剥离后本来就 `[SKIP]`），所以重写仓里的期望仍然是 `exit=2`、结论「未验」。不红就说明尺子弯了，停，先修脚本。

```sh
# 造一条真问题（口令形状的连接串）。这一串只能生成在文件里，别把成品字面量抄进任何文档，
# 否则文档自己就会被第 3 项判红——这个坑我们踩过两次。
printf 'dsn = "%s://%s:%s@%s:%s/app"\n' postgresql svcuser Sup3rS3cretPw db.internal 5432 > poscheck.py
git add poscheck.py
bash scripts/opensource-check.sh; echo "exit=$?"
#   期望：[FAIL] 口令/凭据：现行文件 1 处（必须 0）  +  exit=1

git rm --cached poscheck.py && rm poscheck.py
bash scripts/opensource-check.sh; echo "exit=$?"
#   期望：现行文件 0 处 + 历史组 [SKIP]（已剥离）+  exit=2（未验，不是通过）
```

另：缺私有词表时第 5 项 SKIP，脚本记「未验」并 `exit=2`（不再打「全部通过」）——**看到 `exit=2` 就是没验，不是通过**，补齐词表再跑。

依据：2026-11-01 脱敏规则把 `opensource-check.sh` 自己的口令正则改残，重写仓一度误报「口令 0 处」，就是这条正向对照抓出来的。

- 「现行文件」= 仓里除 `docs/reports/` 之外的全部文件，**任何情况下都必须 0 处**（主仓阶段已清干净）。
- 「`docs/reports/` 历史」= 内部仓里那份历史报告，**在原工作区允许不干净**（它是当时的证据，带着真名真主机，不回头改），**只有重写出来的仓库必须归零**——归零由第 2 步的 `--invert-paths` 剥离 + 第 3 步之后的 `tree-diff` 逐文件比对保证。主仓已无该目录，历史组默认记未验；要数就按上面 ③ 指外部路径。

> 两个退出码都不是「主仓坏了」：`exit=2` 是「历史无从检查（本仓已无该目录）」，`exit=1` 是「历史里沿用旧名（上面 ③ 的预期残留）」。真正的坏只有一种——**现行文件组不是 0**。

> 已知坑：脱敏会把本机账户名（见 `scripts/opensource-redact.txt` 与私有词表）替换成 `example-user`，于是文档里举例写的 `xxx[.]local` 会变成 `example-user[.]local`，**仍匹配 `.local` 主机名规则**——自检第 4 项会红，但那是脱敏自己造出来的假阳性，不是真泄漏。修法是在源文档里把这种举例写成占位形式（`<账户名>.local`）或方括号形式（`example-user[.]local`），不要在脱敏规则里为它开口子。2026-11-01 干跑就是被这一条卡住的，见 `/Volumes/工作/aiworkspace/oams-internal/docs/reports/20261101-rename-oams-cli.md:116`。

### 3.2 仓库完整性

```sh
cd /tmp/oams-rewrite
git fsck --no-progress        # 无输出 = OK；有任何 dangling/error 就停
```

### 3.3 作者与提交人

```sh
git log --format='%an <%ae>' | sort -u     # 必须只有一行
git log --format='%cn <%ce>' | sort -u     # 必须只有一行
git log --format='%h %an <%ae> | %cn <%ce>' -3   # 头三条肉眼看一下
```

期望两边都是 `heeq666 <263741288+heeq666@users.noreply.github.com>`。

### 3.4 提交数与时间线

```sh
git rev-list --all --count                        # 与第 1 步记的基线相等
git log --reverse --format='%ad' --date=short | head -1   # 最早日期不变
git log -1 --format='%ad' --date=short                    # 最新日期不变
```

> **2026-11-01 01:35 实测**：`211 → 211`、最早 `2026-10-09`、最新 `2026-11-01`、`.git` 6.8M → 2.8M、`size-pack 2.64 MiB`、`git fsck` 无输出。

### 3.5 许可证文件原样

```sh
sed -n '1p' LICENSE      # 必须原样是：Copyright (c) 2026 heeq666
```

`LICENSE` 第 1 行是版权行、第 2 行空行、第 3 行起是 AGPL-3.0 原文。重写不该动它——被改了就说明脱敏规则误伤，停下来查 `scripts/opensource-redact.txt`。

---

## 4. 推（先私有）

1. 在 GitHub 建仓 **`heeq666/oams`，可见性选 Private**。建仓时**不要**勾选初始化 README / .gitignore / LICENSE（会造出无关的初始提交）。
2. 推前确认没有远程：

   ```sh
   cd /tmp/oams-rewrite
   git remote -v          # 必须为空
   ```

3. 加远程并推全部分支与标签——**一律走 SSH，不要用 HTTPS**：

   ```sh
   git remote add origin git@github.com:heeq666/oams.git
   git push -u origin --all
   git push origin --tags
   ```

   > 为什么必须是 SSH：这台机器到 `github.com:443` 不通，HTTPS 推会在 `HTTP2 framing layer` / `Empty reply from server` 上失败（2026-11-01 实测）。也**不要把 token 写进 URL**（`https://<token>@github.com/...`）——那样 token 会落进 `.git/config`，还会被 `git remote -v`、截图、日志带出去。

4. 到网页上核对：提交数、最早/最新提交日期、作者头像是否都挂在 `heeq666` 名下。

**此时仓库仍是私有。** 不要在这一步改成公开——第 5 步换完本地主仓、确认一切正常之后再说。

---

## 5. 切换本地主仓

目标：本地主仓的历史换成重写版，旧历史只留一个 bundle 备份。

### 5.1 先把旧历史打包（这一步不做，后面没有退路）

```sh
cd "$REPO"
export BUNDLE="$REPO/.local-backups/workhub-full-history-$(date +%Y%m%d).bundle"
git bundle create "$BUNDLE" --all
git bundle verify "$BUNDLE"
```

`.local-backups/` 已被忽略（`.gitignore:29`），bundle 不会被提交。记下 `git bundle verify` 输出里的提交数，应与第 1 步基线相等。

> bundle 文件名里的 `workhub` 是**已有备份沿用的旧名**：`.local-backups/` 下 2026-11-01 生成的三份都叫 `workhub-full-history-*`，改名后按本节恢复就对不上已有文件。新生成的按同一条命名继续，别单独改名。

### 5.2 换 `.git`（推荐：保住 `.venv`、`.env`、`data/`、`tmp/`）

整目录搬家会让 `.venv` 里所有脚本的 shebang 失效（绝对路径），所以推荐只换 `.git`：

```sh
cd "$REPO"
mv .git /tmp/oams-old-git-20261101          # 先挪走，出问题能挪回来
git clone /tmp/oams-rewrite /tmp/oams-fresh
cp -R /tmp/oams-fresh/.git .git
git reset --hard HEAD                        # 工作区换成重写版内容
git remote add origin git@github.com:heeq666/oams.git
git status --short                           # 应为空（.env / data / tmp / .venv 都是忽略项）
```

`git clone` 出来的 `/tmp/oams-fresh` 只是取 `.git` 用的中转站，确认后可以删。

### 5.3 另一种做法（整目录搬家，要重建 venv）

```sh
cd "$(dirname "$REPO")"
mv oams oams-old-20261101                     # 本机已改名为 oams，按实际改
git clone /tmp/oams-rewrite oams
cd oams
cp -R ../oams-old-20261101/{.env,data,tmp} . 2>/dev/null             # 忽略项要手动带过来
python3.11 -m venv .venv && .venv/bin/pip install -e .               # venv 必须重建
```

旧目录确认无用后删掉，但**先确认 bundle 能恢复**（见 5.4）。

### 5.4 怎么从 bundle 恢复

```sh
git clone "$BUNDLE" /tmp/oams-restored
cd /tmp/oams-restored
git rev-list --all --count      # 应与第 1 步基线相等
```

恢复出来的仓是**旧的、未脱敏的**——只能留作本地备份，绝不能再推任何公开远程。

---

## 6. 红线

1. **任一步失败就停。** 重写仓自检不是「现行文件 0 处 + 历史组 `[SKIP]` 已剥离 + `exit=2` 未验」（含 3.1 的正向对照没红）、`fsck` 不干净、身份不唯一、提交数对不上——停，回到第 1 步重新冻结取基线，不许「先公开后面再补」。
2. **不许跳过第 3 步直接公开。** 重写过的仓库一旦公开，历史就被人拉走了，删不回来。
3. **先私有，后公开。** 第 4 步推完保持 Private，等本地主仓换完、跑过一轮 `pytest`（期望 792 passed / 0 skipped 以上）再改公开。
4. **永远不在主仓里跑重写脚本。** 护栏会拒绝，但别去试 `FORCE=1`。
5. **私有词表不进库。** `tmp/opensource-rules.txt` 一旦被提交，前面的脱敏全白做。
6. **旧历史只有一个副本。** bundle 没验证通过之前，不要删 `.git` 旧目录、也不要删 `oams-old-*`。
7. **公开后不可回退。** 真要撤，只能把仓库删掉重建——那等于重来一遍第 2–5 步。

---

## 附：干跑记录（2026-11-01）

照本手册第 2、3 步实跑了一遍，目标 `/tmp/oams-rewrite-dryrun`（不推送）：

| 检查 | 结果 |
|---|---|
| 提交数 | 211 → 211 |
| 首尾日期 | 2026-10-09 / 2026-11-01，不变 |
| 作者 / 提交人唯一身份 | `heeq666 <263741288+heeq666@users.noreply.github.com>` |
| `git fsck` | 无输出（OK） |
| `.git` 体积 | 6.8M → 2.8M（`size-pack 2.64 MiB`、`in-pack 2091`） |
| 自检（重写仓） | 现行文件组全 PASS；历史组 `[SKIP]`「已剥离，不判定」；`exit=2`、结论「未验」；**且正向对照已验（塞真问题会红）** |
| 分组合计 | 现行文件 0 处 · `docs/reports/` 历史未验（本仓已剥离） |
| `LICENSE:1` | `Copyright (c) 2026 heeq666`，原样 |

> 那次重写还没有剥离 `docs/reports/`（16 条路径是 2026-11-02 才齐的），所以自检是 `exit=0`；剥离之后再重跑，按 3.1 的第二种期望看（`exit=2`、历史组 `[SKIP]`）。

踩到的唯一坑是 3.1 那条假阳性（脱敏后变成 `example-user[.]local` 仍匹配主机名规则），已在源文档改成占位形式，重跑后归零。
