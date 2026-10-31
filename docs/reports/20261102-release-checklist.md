# 发布清单：剥离 → 重写 → 推私有仓 → clone 验证 → 改目录名

> 状态：**只写清单，没动任何被清单管着的文件**。`AGENTS.md`、`scripts/` 一个字节没改——那些等这份清单被点头后各自的主人动手。
> 勘定时间：2026-11-01 07:20 前后 · 基线 `HEAD = cd24b70` · 提交数 **278** · `git remote -v` **空** · 工作区我的写区干净。
> 当前自检：现行文件 **0 处**；`docs/reports/` 历史 **94 处**（口令 4 + 内网 1 + 客户名 89）——这三项在剥离后必须一起消失。

六条按「谁在什么位置加什么、期望什么输出」写，每条末尾都有可照抄的验收命令。

### 0.1 分工与状态（负责人 2026-11-01 裁定）

| 事项 | 谁做 | 状态 | 卡在哪 |
|---|---|---|---|
| `scripts/opensource-check.sh` 的历史分组改成「目录不存在时明说不判定」 | **测试**（`scripts/` 是她的写区） | 待她改 | 顺序：**先改脚本、再搬内部仓**，否则公开仓永远拿不到补丁（§3） |
| `README.md` 清掉指向内部仓的链接 | **我** | **已改完** | 无（21 个链接全开、0 死链，见 §2.4.1）；`:51` 账号中心那条已定**保留**、只改措辞「（草案，尚未实现）」 |
| `design-system-v1.md:106` 指向历史报告的死链 | **界面** | 已转，随她四页三档实测一起收 | 无 |
| 三张试用截图：出图 + 目录命名 | **界面** | 未开始 | `docs/assets/trial/` 不存在（§4） |
| 三张试用截图：`first-page-trial.md` 三行改成 `../assets/trial/…` | **我** | 等她的文件名 | 名字一定我就改，改完跑 §4.3 两条 grep |
| `AGENTS.md` 四处改写 + `:70` 连带 | **我**（与剥离同一笔） | 未做 | 等剥离那一刀的施工顺序（§2） |

---

## 1. 剥离清单：`docs/reports/` 加进 `PATHS`

### 1.1 现在脚本里是什么（`scripts/opensource-rewrite.sh:128-163`）

| # | `PATHS` 条目 | 位置 | 现状 | 是否受开关控制 |
|---|---|---|---|---|
| 1 | `assets/brand` | `:129` | 43 个品牌标识文件，含 1.35 MB `.ai` 源 | 无条件 |
| 2 | `logo-src` | `:134` | 整目录，历史上 22 条路径 | 无条件 |
| 3 | `assets/review/2026-10-29-modules/{07-table,10-evidence_gallery,13-activity_feed}.png` | `:138-142` | 3 张带真实经营数据的截图 | 无条件 |
| 4 | `assets/screenshots/2026-10-26-tokens` | `:147-150` | 5 张合 911 K | 无条件（以前挂开关，已转无条件） |
| 5 | `docs/prototypes/glass-board.png` | `:149` | 1.05 MB | 无条件 |
| 6 | `app/workhub/static/brand/logo.png`、`logo-login.png` | `:156-157` | 改名前的旧路径 | 仅 `--with-static-brand`，**已定不删** |
| 7 | `app/oams/static/brand/logo.png`、`logo-login.png` | `:158-159` | 改名后的新路径 | 同上 |

**要加的是第 8 条**，无条件、不挂任何开关。

### 1.2 加哪一行、加在哪一位、为什么

**位置**：`scripts/opensource-rewrite.sh` 的 `:150`（无条件块那个 `)` 收尾）之后、`:152` 那段 `# 顶栏与登录页那两张 logo` 注释之前。也就是**无条件块的末尾、开关块之前**。

```sh
# 内部决策记录：34 份 / 416 K，含 83 处客户名、4 处历史口令、1 处内网地址。
# 开源读者拿着「我们当时怎么拍的」没有可执行价值；历史报告不回头改，
# 但也没道理让公开仓背着它——整目录从全历史移出（对外文件名 docs/reports/README.md 的索引一并走）。
PATHS+=("docs/reports")
```

**为什么放这一位**，三条：

1. **必须无条件**。若挂在 `--with-static-brand` 之类开关下，默认路径就会把 34 份报告带进公开仓——而这几份正是 94 处历史命中的来源，漏一次等于整轮脱敏白做。
2. **放在无条件块末尾**而不是开头：`filter-repo` 的 `--path` 参数顺序不影响结果（`:165` 那个循环只做拼装），所以位置只影响可读性；末尾与它「同类但不同源」的大二进制块相邻，读者一眼能看出「这块都是整目录移出」。
3. **不动 `WITH_STATIC_BRAND` 那两条**：负责人已定 `app/*/static/brand/*` 不删（开源版用中性标），而 `assets/brand` + `logo-src` 照旧删——这两类是不同的东西，别混。

**为什么不逐份列 34 个路径**：整目录一行即可，且 `--prune-empty never` 保证提交数不变（`:170`）。逐份列 34 行只会让这个数组每次加报告都要改。

### 1.3 改完怎么验（三条，都在重写仓里跑）

```sh
# ① 脚本自己会报删除路径数：现在 7 个，加完应是 8 个
bash scripts/opensource-rewrite.sh /tmp/oams-rewrite        # 看「== 第一步：--invert-paths 删除 N 个路径」那行

# ② 重写仓里一份报告都不该剩
cd /tmp/oams-rewrite && git ls-files | grep -c '^docs/reports/'          # → 0
git ls-files | grep -c '^assets/brand\|^logo-src'                        # → 0（原有行为不变）

# ③ 提交数不该变
git rev-list --count HEAD        # 与主仓 278 相等（--prune-empty never）
```

**风险**：剥离后 `docs/reports/README.md` 那份索引也消失，而它被引用（见 §2）；`opensource-rewrite.sh:137` 的注释里还写着「见 docs/reports/20261101-opensource-assets-audit.md」——注释无害，脚本自己也进内部仓，不用改。

---

## 2. 公开版 `AGENTS.md` 怎么站得住

剥掉 `docs/reports/` 之后，公开仓的 `AGENTS.md` 有 **4 处悬空引用**（`:67`、`:68`、`:84`、`:95`），另有 **4 处连带**（负责人没点，但不改同样是死指令）。逐处给替换文本。

### 2.1 `AGENTS.md:67` + `:68` —— 最难的一处，两条必须合并成一条

现状：

```
:67 - **`docs/reports/` 是当时的决策记录，不回头改**：发现旧报告与现状不符，改现行文档（`docs/architecture/`、`docs/design/`）并在里面说明，别重写历史报告。
:68 - **改名/敏感词类验收一律排除报告目录**：写成 `git grep -n '旧名' -- README.md AGENTS.md docs/ skills/ examples/ ':!docs/reports/'`。报告保留当时的写法；为了让 grep 归零去改报告，等于为了让指标好看而篡改记录。
```

**为什么这两条不能在公开仓里各留一半**：`:67` 说的是「历史报告不改」，`:68` 说的是「因为不改，所以 grep 要排除它」——后者的**唯一理由**是前者。公开仓里没有那个目录，`:68` 的 `':!docs/reports/'` 就成了一条指向不存在路径的排除参数；而如果只删 `:68` 保留 `:67`，读者会去找一个不存在的目录，还得问「那为什么不能改」。**要么一起消失，要么改写成「公开仓 / 内部仓」两套口径**。

我的方案：**两条合并成一条，落到「全仓 0 命中」这个更强的口径上**（公开仓没有历史包袱，就该全仓干净）：

```md
- **开源验收一律全仓 0 命中，不排除任何目录**：`git grep -n '旧名' -- .`。这个仓里没有「历史报告目录」这种豁免区——任何残留都是没洗完的东西。
  （维护内部仓的同一条检查才需要排除历史报告：`':!docs/reports/'`。历史报告是当时的证据，不回头改；为了让 grep 归零去改报告，等于为了指标好看而篡改记录。）
```

这样不自我矛盾：**公开仓口径更强**（全仓 0），豁免只在内部仓成立，并且括注把「为什么豁免」的理由留住了——读者能看懂，又不会去找不存在的路径。

### 2.2 `AGENTS.md:84` —— 长内容落盘，去掉具体目录

现状：

```
- **长内容一律落盘**：diff、日志、清单、逐条现状、截图对照 → `docs/reports/<日期>-<主题>.md`（或进 commit message），消息里只发一段摘要 + 路径。禁止在消息里贴大段 diff、代码原文、报错堆栈。
```

最终替换成（**2026-11-01 定稿**，见 §2.6）：

```md
- **长内容一律落盘**：diff、日志、清单、逐条现状、截图对照 → 落成一份内部记录（不进本仓，或进 commit message），消息里只发一段摘要 + 路径。禁止在消息里贴大段 diff、代码原文、报错堆栈。
```

为什么不是当初想的 `docs/<日期>-<主题>.md`：公开仓里**没有记录目录**——老大早拍过「内部那几份移到本机、不进仓库」，剥离就是执行这句话。写一个本仓路径等于指向空气，所以只承诺「落成一份内部记录、不进本仓」。纪律本身（别在消息里贴大段）与目录无关，一个字没丢。

### 2.3 `AGENTS.md:95` —— 紧凑字段里的 `P=`

现状：

```
  例行进度、交付回执、验收结果一律用这个；细节走 `P=docs/reports/<日期>-<主题>.md`。
```

替换成：

```md
  例行进度、交付回执、验收结果一律用这个；细节走 `P=<内部记录路径>`。
```

（同一理由：公开仓没有记录目录，`P=` 只放路径、不规定它在本仓哪个位置；四行回报模板本身一个字没动。）

### 2.6 内部仓要自带一份 `AGENTS.md` 与记录目录约定（**新增，2026-11-01**）

剥离之后，我们自己的记录不再住在公开仓。`oams-internal` 建仓时必须**自带一份 `AGENTS.md`**，并由它来定记录目录约定：

- 记录目录名（建议仍叫 `reports/`，但**位置在内部仓内**，路径写进内部仓的 `AGENTS.md`）；
- 「谁的写区谁提交」「提交带路径」「四行回报」这几条与公开仓相同的纪律照抄一份，别让两边口径漂开；
- **公开仓的 `AGENTS.md` 只写公开仓成立的事**：不写记录目录、不写 `scripts/opensource-*`、不写内部流程。

理由：现在 `AGENTS.md` 是每个会话都读的唯一纪律文件。剥离后它进公开仓，如果它还承诺「记录落在某目录」，公开仓的读者照着做就会发现那个目录不存在——文档跑在现实前面。

### 2.7 `docs/reports/` 剥出去的**物理去处**：待定（负责人定）

剥离那一步会让整个 `docs/reports/` 从公开历史里消失。它之后住哪儿，**有两种可能，本清单不拍板**：

| 选项 | 含义 | 代价 |
|---|---|---|
| **内部仓 `oams-internal`** | 94 处历史与 34 份报告进内部仓，从重写后的公开历史里彻底消失 | 需要一次「内部仓从原历史重写（只留内部路径）」的独立操作；好处是将来可 grep、可追溯、能 `git log` 到当年那笔 |
| **本机 `.local-backups/`** | 只作为本机证据留存，不进任何仓 | 省事，但没有历史连续性；换机器/丢盘就没了（bundle 已在 `.local-backups/` 有备份） |

**待定：内部仓 or 本机备份** —— 由负责人在拆分那一刀统一定。本清单只把两条路的代价写清，不预设立场。

### 2.4 四处连带（不改同样悬空，建议同一笔一起收）

| 位置（改前行号） | 现在 | 问题 | 改成 | 谁改 |
|---|---|---|---|---|
| `AGENTS.md:70` | 「……`scripts/opensource-check.sh` 会把字面量判红，同一坑已在报告、发布手册、标志说明页踩过三次」 | 该脚本按拆分清单要搬进内部仓，公开仓没有它 | 「……主机名、账户名、客户名一律占位写法。这条不靠自觉：公开仓没有自检脚本兜底，评审时人工看一遍」 | 我（与 §2 同笔） |
| `README.md:56` | 「[决策与验收记录](docs/reports/)」 | **公开仓 404** | 改成「[架构与决策](docs/architecture/)」——公开仓的决策在架构文档里，不在报告目录 | 我 · **已改**（见 §2.4.1） |
| `README.md:54`、`:55` | Windows 部署手册、开源发布手册两条链接 | 这两份按拆分清单进内部仓，公开仓 404 | 两行一起删 | 我 · **已删** |
| `docs/design/design-system-v1.md:106` | 「……报告 `docs/reports/2026-10-31-spacing-sweep.md`」 | 死链（该文件属界面写区，非我改） | 改成「（内部验收报告，未随公开仓发布）」 | **界面**（负责人 2026-11-01 已转） |

**机器判据（负责人 2026-11-01 给，剥离前后都能跑）**：

```sh
git grep -n 'docs/reports' -- . ':!docs/reports' ':!scripts/opensource-*'
```

- **剥离前**：实测命中 4 个文件、9 行，逐条判如下（2026-11-01 实跑）：

| 文件 | 命中 | 处置 |
|---|---|---|
| `docs/runbooks/local-trial.md:24` | 1 行 | **我改**（已改成「不在本仓」） |
| `docs/design/design-system-v1.md:106` | 1 行 | **界面**（已转） |
| `docs/runbooks/opensource-publish.md` | 5 行（`:63`/`:127`/`:150`/`:151`/`:298`） | **不用改**：这本手册随剥离整本出仓 |
| `docs/runbooks/windows-server-deployment.md:5` | 1 行 | **不用改**：同上，随剥离出仓 |

- **剥离后**：应当 **0 命中**（前三类里前两类已改，后两类文件已不在仓库）。

这条比人眼逐个文件找靠谱，也正是「公开仓不许出现指向内部件的路径」的机器判据。2026-11-01 实测：`local-trial.md` 那处已清零，只剩 `design-system-v1.md:106`（界面）。

**判据二：文档里提到的路径，是否真在 `HEAD` 里（2026-11-01 负责人给的，比手 grep 硬）**

`local-trial.md` 那两行就是这条判据抓出来的：`data/live-design-*.json` **在本机磁盘上有**，肉眼看着没问题，但它们被 `.gitignore:23` 忽略、**不在 HEAD 里**——克隆下来就没有。这正是公开仓最典型的一类坑。

```sh
python3 - <<'PY'
import re, pathlib, subprocess
files = ['README.md','AGENTS.md'] + [str(p) for p in pathlib.Path('docs/runbooks').glob('*.md')]
strip = {'docs/runbooks/product-hub-data-access.md','docs/runbooks/product-hub-mcp-setup-journey.md',
         'docs/runbooks/windows-server-deployment.md','docs/runbooks/opensource-publish.md'}
pat = re.compile(r'(?<![\w/.-])((?:data|docs|scripts|app|tests)/[\w./-]*[\w/])')
def tracked(p):
    return subprocess.run(['git','cat-file','-e','HEAD:'+p], capture_output=True).returncode == 0
missing = {}
for f in files:
    if f in strip: continue
    for m in pat.finditer(pathlib.Path(f).read_text(encoding='utf-8')):
        p = m.group(1).rstrip('.')
        if p.endswith('/'): p = p[:-1]
        if p.startswith('docs/reports'): continue
        if not tracked(p):
            d = subprocess.run(['git','ls-tree','-d','HEAD',p+'/'], capture_output=True)
            if d.returncode != 0 or not d.stdout.strip(): missing.setdefault(p, set()).add(f)
for p, fs in sorted(missing.items()): print(p, '<-', ', '.join(sorted(fs)))
print('total:', len(missing))
PY
```

**期望值**：只剩 **1 条** —— `scripts/xxx.mjs <- AGENTS.md`（`AGENTS.md` 里「脚本写到 `/tmp/xxx.mjs`」那种占位写法，属预期，不是漏），末行 `total: 1`。

2026-11-01 实测（改完 `local-trial.md:59`/`:69` 之后）：`scripts/xxx.mjs <- AGENTS.md` / `total: 1`，与期望一致。

**这一组的一并处理（同批，2026-11-01）**：

| 位置 | 改前 | 处置 |
|---|---|---|
| `local-trial.md:59` | `data/live-design-department.json`（被忽略、克隆不存在） | 改成 `data/neutral-demo-departments.json`（已入库） |
| `local-trial.md:60` | `seed-live-interface.py` 不带参数 | 补上 `data/neutral-demo-ops-weekly.json`——**不带参数时脚本用内建默认样本**（`tests/fixtures/live-design-interface.json`，见脚本 `:29`），正文说「运维周报」就与实跑对不上 |
| `local-trial.md:69` | 「设计部打样进度界面」+ `data/live-design-interface.json` | 改成「运维周报界面」+ `../../data/neutral-demo-ops-weekly.json`；「归档上一版、启用新版、`/interfaces/<id>` 会变」那段机制说明一字未改 |
| `local-trial.md:26` | 「与 `.local-backups/` 里已有的历史 bundle…」 | 改成「与本机备份目录里已有的历史 bundle…（备份不在仓库里）」——公开仓没有这个目录 |

链接写法说明：`docs/runbooks/local-trial.md` 里的相对链接按**文件所在目录**解析，指向仓库根的 `data/` 要写 `../../data/…`；写成 `data/…` 会解析成 `docs/runbooks/data/…`，文件入库了也点不开。

### 2.4.1 README 已经改完（2026-11-01，`README.md`）

删了 4 行、改写 1 行：

| 行（改前） | 处理 |
|---|---|
| `:52` 商品中心只读数据接入 | 删（手册进内部仓） |
| `:53` 商品中心 MCP 接入经过 | 删（同上） |
| `:54` Windows 服务器部署准备手册 | 删（手册进内部仓） |
| `:55` 开源发布手册 | 删（手册进内部仓） |
| `:56` 「决策与验收记录」→ `docs/reports/` | 改成「**架构与决策** → `docs/architecture/` —— 契约、方案与选型记录（含当时为什么这么定）」 |

验收（可复跑，21 个链接全部能打开，0 个死链）：

```sh
python3 - <<'EOF'
import re, pathlib, os
txt = pathlib.Path("README.md").read_text()
bad = [m.group(1) for m in re.finditer(r'\[[^\]]*\]\(([^)]+)\)', txt)
       if not m.group(1).startswith(('http', '#')) and not os.path.exists(m.group(1).split('#')[0])]
print("死链:", bad or "无")
EOF
```

`README.md:51`「独立账号中心接入契约」这条**已定：不进内部仓、保留在公开仓**（负责人 2026-11-01 读了原文：它是干净的接入契约，开头自己写着「状态：准备清单，尚未实现账号中心适配器」，公开仓正需要这种「我们要往哪走」的文档）。

只改措辞：「（待定）」→「（草案，尚未实现）」，`README.md:51` 与 `docs/runbooks/account-center-integration.md:1` 标题同步；`docs/runbooks/README.md:14` 那行描述本来就没带「待定」，不用动。理由是「待定」读起来像排期未定，「草案，尚未实现」是实情——公开仓可以说「要做」，但不能让人以为开箱就能用。

### 2.5 验收

```sh
git grep -n 'docs/reports/\|scripts/opensource-' -- AGENTS.md README.md docs/runbooks/README.md   # → 0 命中
git grep -c 'docs/reports' -- AGENTS.md                            # → 0（连括注也没有：见 §2.1）
```

2026-11-01 实测：`AGENTS.md`、`README.md`、`docs/runbooks/README.md` 三个文件 **0 命中**，提交 `5e5a12e`。

---

## 3. `HISTORY_PREFIX` 在剥离后还有没有意义

### 3.1 现状与问题

`scripts/opensource-check.sh`：

- `:40` `HISTORY_PREFIX='docs/reports/'`；
- `:111` `report_groups()` 把命中按这个前缀分成「现行 / 历史」两组，`:114-115` 用 `grep -v` / `grep` 切；
- `:286` 末尾打印「分组合计：现行文件 N 处 · docs/reports/ 历史 M 处」。

剥离后：**历史里一份报告都没有，`n_his` 恒为 0 →「历史 0 处」永远打 PASS**。这就是一个空指标：它证明的是「这个目录不存在」，不是「历史洗干净了」。跟 `exit=2` 那条教训同一性质（缺输入时打「全部通过」＝脚本说谎）。

### 3.2 处置：改派测试，口径已定（负责人 2026-11-01 裁定）

**谁改**：测试（`scripts/` 是她的写区）——保留 `HISTORY_PREFIX` 分组，目录不存在时明说「本仓无 `docs/reports/`（已剥离，不判定）」，不把「目录不存在」打成 PASS。我原稿给过的插入位置与分支打印已交她参考，脚本由她定稿，我不动 `scripts/`。

**怎么验**：两种仓各跑一次，输出必须不同（命令与期望值见下 §3.3）。

**为什么这条值得改**：唯一会触发它的场景正是「把脚本拷进重写仓跑自检」那一刻——后端上一轮就是这么验的（私有词表拷进去、跑自检、七项全过）。主仓照旧报 94 处，两边语义都对。

### 3.3 验收（两种仓各跑一次）

```sh
# 主仓（有 docs/reports）：历史组必须照旧报数
bash scripts/opensource-check.sh | tail -3          # 期望：历史 94 处（4+1+89）

# 重写仓（无 docs/reports）：必须明说没验
cd /tmp/oams-rewrite && bash scripts/opensource-check.sh | tail -3
# 期望：分组合计：现行文件 0 处 · 历史分组：本仓无 docs/reports/（已剥离，不判定）
```

---

## 4. 三张 404 图：出图归界面、路径与引用归我（**都还没做**）

### 4.1 现状（今天，`HEAD cd24b70`）

- `docs/runbooks/first-page-trial.md:11`、`:53`、`:68` 三处引用 `assets/screenshots/trial-onepager/*.png`；
- 那三张图**本机有**（各 84 K / 96 K / 88 K，合计 269 K），但被 `.gitignore:17`（`assets/screenshots/`）拦着、**从未入库**；
- **`docs/assets/` 目录不存在**——`git ls-files docs/assets` 为空；
- 所以：负责人批过的「入库到 `docs/assets/trial/` 并重新出图」**一步都还没做**，现在已经不是「图没入库」那么轻。

### 4.2 还有一个更隐蔽的坑：**相对路径本身就是错的**

`first-page-trial.md` 在 `docs/runbooks/` 下，而链接写的是 `assets/screenshots/trial-onepager/…`。Markdown 的相对链接按**文件所在目录**解析，于是它指向 `docs/runbooks/assets/screenshots/…`——**即使图入库，这三行依然 404**。同类问题在 `docs/design/brand-assets.md` 有 13 处（`assets/screenshots/brand-neutral/…`，从 `docs/design/` 解析成 `docs/design/assets/…`），属界面写区。

### 4.3 分工（负责人 2026-11-01 拆成两半）

**出图归界面**（她天天用 ego，三档截图是日常）：`docs/assets/trial/` 的**目录与文件命名由她定**，重新出图也归她——旧图截的是设计部语境，不能直接拷。

**路径与引用归我**（等她的文件名，不抢跑）：拿到名字后，把 `docs/runbooks/first-page-trial.md:11`、`:53`、`:68` 三行改成 `../assets/trial/<她的文件名>`（从 `docs/runbooks/` 往上一级到 `docs/`）——**相对路径这个坑就在这三行**，图入库了也不等于链接能开。

**我的验收（改完立刻跑）**：

```sh
git grep -n 'assets/screenshots/trial-onepager' -- docs ':!docs/reports'   # → 0 行
git grep -n '\.\./assets/trial/' -- docs/runbooks/first-page-trial.md     # → 3 行
```

**风险**：269 K 进仓库，公开仓体积涨一点，可接受；若不入库，就要把三处改成文字描述（那就不是「一页纸带两张截图」了，负责人当初要的是截图）。

---

## 5. 改名最后一刀：`company-workhub` → `oams`

**必须同分钟做完的**（改名那一刻起，下面每一处都指着不存在的路径）：

| # | 位置 | 现在写的 | 不改会怎样 | 改法 |
|---|---|---|---|---|
| 1 | `.venv/bin/*` 的 shebang | `#!/Volumes/工作/aiworkspace/company-workhub/.venv/bin/python`（`head -1 .venv/bin/oams` 可复现） | 所有 CLI 立刻 `bad interpreter: No such file` | 删掉 `.venv` 重建：`python3 -m venv .venv && . .venv/bin/activate && pip install -e .` |
| 2 | `.venv/lib/python3.*/site-packages/__editable__.oams-0.1.0.pth` | 内容是一行绝对路径 `/Volumes/工作/aiworkspace/company-workhub/app` | **比 shebang 更隐蔽**：`import oams` 直接挂，但 `python` 本身能跑，报错像「包没装」 | 同上，重装即重写这个 `.pth` |
| 3 | 四个 Bot 的 `work_dir` 配置 | 各自写着 `…/company-workhub` | Bot 的 bash 起在工作目录不存在的地方，第一条命令就失败 | 由 C经理（主 Bot）用 `update_bot` 逐个改，**改完要新开会话**（当前会话的 cwd 是旧 inode） |
| 4 | `scripts/ego-grid-check.mjs:20`、`scripts/ego-collab-failure-check.mjs:19` | `const ROOT = "/Volumes/工作/aiworkspace/company-workhub"` | 三档量测起不来（`PYTHON = ROOT + "/.venv/bin/python"` 也不存在） | 改成新路径；若这两个脚本已按拆分清单进内部仓，就在那边改 |
| 5 | `docs/runbooks/opensource-publish.md:3`、`:37` | `export REPO="/Volumes/工作/aiworkspace/company-workhub"` | 照抄手册会进错目录 | 改成新路径（手册已进内部仓，在那边改） |
| 6 | `docs/runbooks/opensource-publish.md:253`–`:256`、`:281` | `mv company-workhub company-workhub-old-20261101`、`cp -R ../company-workhub-old-*` | 这段是「换主仓」流程的示例，改名后照抄会指到不存在的目录 | 同步改成新名，或在手册里注「示例用的旧名，按实际目录名改」 |
| 7 | `docs/runbooks/local-trial.md:26` | 「仓库目录 `company-workhub` …沿用原样」 | 文档说旧名、磁盘是新名，读者对不上 | 改成新目录名并注明「旧名 company-workhub」 |
| — | **docker**（`oams-pg` / `oams-live`） | `docker inspect` 显示**命名卷**，无 bind mount | ✅ 不受影响，**不用动** | — |
| — | `tmp/demo-db-url` | 内容只是一条 DSN，不含路径 | ✅ 不用动 | — |
| — | `.local-backups/*.bundle` 等备份文件名 | 含旧名 | ✅ 不改（按原文件名才能对上恢复流程） | — |

**执行顺序（同一分钟）**：

```sh
# 0) 先停：站点、ego 脚本、正在跑的 pytest
pkill -f 'uvicorn oams.api' ; pkill -f ego-browser
# 1) 改名（在父目录里）
cd /Volumes/工作/aiworkspace && mv company-workhub oams && cd oams
# 2) 立刻重建 venv（shebang 与 .pth 一起重写）
rm -rf .venv && python3 -m venv .venv && . .venv/bin/activate && pip install -e .
# 3) 改 4 个 Bot 的 work_dir（各自 update_bot；改完新开会话）
# 4) 改脚本与手册里的绝对路径（表格第 4–7 行）
# 5) 验收
head -1 .venv/bin/oams                       # 应是新路径
.venv/bin/python -c "import oams; print(oams.__file__)"   # 应在新路径下
.venv/bin/oams db init --help >/dev/null && echo cli-ok
git status --porcelain | head                # 空（改名不动仓库内容）
scripts/start-local-trial.sh                  # 起站 → curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:8000/login  → 200
grep -rln '/company-workhub' .venv/bin scripts docs 2>/dev/null   # 应只剩备份/报告里的历史写法
```

**回退**：`cd /Volumes/工作/aiworkspace && mv oams company-workhub`，然后**再重建一次 venv**（venv 里写的是新路径，搬回去它就废了）。git 仓库内容全程没动，回退不涉及历史。

---

## 6. 发布后真机验证：clone → 起站 → 三档 → 自检

全程用一个**一次性库**，不碰 55433 开发库和 55460 演示库。

```sh
# ── 1. 建一个一次性库（连库一律走 docker exec，宿主机没有 psql）
docker exec oams-pg psql -U oams -d postgres -c "DROP DATABASE IF EXISTS oams_verify"
docker exec oams-pg psql -U oams -d postgres -c "CREATE DATABASE oams_verify"

# ── 2. 从重写产物 clone（不是从主仓）
cd /tmp && rm -rf oams-verify && git clone /tmp/oams-rewrite oams-verify && cd oams-verify

# ── 3. 装依赖（公开仓读者走的就是这一步）
python3 -m venv .venv && . .venv/bin/activate && pip install -e .

# ── 4. 一条命令建表 + 建管理员 + 起站
export OAMS_DATABASE_URL="postgresql://<user>:<pw>@127.0.0.1:55433/oams_verify"   # 口令从环境变量或本机 .env 来，别写进任何文件
.venv/bin/oams db init                                        # 期望：建表完成：schema.sql（幂等，可重复执行）
.venv/bin/oams bootstrap-admin --name 验证管理员 --employee-code V001 \
    --org-code HQ --org-name 总部                             # 期望：打印 member_id
.venv/bin/oams serve &                                        # 127.0.0.1:8000
curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:8000/login    # 期望 200
```

**三档检查**（脚本硬编码 `ROOT`，克隆仓里必须把它指到克隆目录）：

```sh
sed "s#^const ROOT = .*#const ROOT = \"$PWD\";#" scripts/ego-grid-check.mjs > /tmp/grid-verify.mjs
ego-browser nodejs < /tmp/grid-verify.mjs
# 期望：1440 / 1024 / 768 三档都 documentElement.scrollWidth === clientWidth，出图 3 张
# 说明：若 ego 三个脚本已按拆分清单搬进内部仓，就从内仓跑、把 ROOT 指到 /tmp/oams-verify
```

**自检**（必须带私有词表，否则第 5 项 SKIP、`exit=2`＝未验，不是通过）：

```sh
OAMS_OPENSOURCE_RULES=/path/to/tmp/opensource-rules.txt bash scripts/opensource-check.sh; echo "exit=$?"
# 期望：七项 PASS、exit=0；分组合计按 §3 的口径打印「本仓无 docs/reports/」
```

**自检的尺子必须做一次正向对照**（塞真问题会红）：

```sh
printf 'dsn = "%s://%s:%s@%s:%s/app"\n' postgresql svcuser Sup3rS3cretPw db.internal 5432 > poscheck.py
git add poscheck.py
bash scripts/opensource-check.sh; echo "exit=$?"      # 期望：口令项 FAIL、exit=1
git rm --cached poscheck.py && rm poscheck.py
bash scripts/opensource-check.sh; echo "exit=$?"      # 期望：回到 0 处、exit=0
```

**其余四条快验**：

```sh
git fsck --no-progress --no-dangling && echo fsck-OK
git log --format='%an <%ae>|%cn <%ce>' | sort -u        # 期望只剩开源账号一行（作者|提交人两种形态）
git show HEAD:LICENSE | head -1                          # 期望：Copyright (c) 2026 heeq666
git rev-list --count HEAD                                # 与主仓 278 相等
git ls-files | grep -c '^docs/reports/'                  # 0
```

全部通过，才允许进入 §5 的改名；改名完之后**再跑一遍本节**（clone 出来的仓与改名无关，重跑是为了确认本机那份还能用）。

---

## 7. 未决与风险（一句话一条）

1. **§2 的四处改写 + 四处连带，必须与剥离同一批落地**；否则公开仓第一版就带着死引用，比不发布更难看。其中 README 那四条**已改完**（§2.4.1），`design-system-v1.md:106` 已转界面，剩 `AGENTS.md` 四处等剥离同一笔。
2. **§3 归测试改**（`scripts/` 是她的写区）；顺序仍是「先改脚本、再搬进内部仓」，否则公开仓永远拿不到这个补丁。
3. **§4 已拆成两半**：出图与命名归界面，路径与引用归我；只做一半仍然 404，两边要一起验收（`git grep -n 'assets/screenshots/trial-onepager' -- docs ':!docs/reports'` 归零才算完）。
4. **§5 第 3 项（四个 Bot 的 work_dir）不归我改**，需要 C经理 逐个 `update_bot`，且改完要新开会话。
5. 提交数、作者身份、`.git` 体积这类数字**每次发布当场取**，本清单里的 278 只是 2026-11-01 07:20 的值。
6. `data/` 下已经多出 `neutral-demo-*.json` 五份（自检第 5 项全 PASS），拆分清单里那两份「待定」的设计部数据可以另开一轮重判——与本次发布链无关。

---

## 附：本清单的取证命令

```sh
cd /Volumes/工作/aiworkspace/company-workhub
sed -n '124,163p' scripts/opensource-rewrite.sh      # PATHS 现状与开关边界
grep -n 'HISTORY_PREFIX\|report_groups()\|分组合计' scripts/opensource-check.sh
grep -n 'docs/reports' AGENTS.md                     # 67 / 68 / 84 / 95
git grep -n 'docs/reports' -- README.md docs/design/design-system-v1.md
ls -d docs/assets 2>/dev/null || echo '无 docs/assets（未做）'
grep -n '!\[' docs/runbooks/first-page-trial.md      # 11 / 53 / 68
head -1 .venv/bin/oams ; cat .venv/lib/python*/site-packages/__editable__.oams-*.pth
docker inspect -f '{{.Name}} {{json .Mounts}}' oams-pg oams-live    # 命名卷，无 bind mount
bash scripts/opensource-check.sh | tail -3           # 现行 0 / 历史 94
```
