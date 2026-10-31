# 换中性标 + 清品牌资产（2026-11-01）

派活：负责人 `S=task;T=换中性标+清品牌资产`。路线按最稳的走——**开源版一律换中性占位标，公司品牌不进公开代码**；内部要换回来只还原两个图片文件即可，模板与代码一个字没动。

## 一、新中性标（同名同路径替换，模板不用改）

| 文件 | 画布 | 显示尺寸（实测） | 引用处 |
|---|---|---|---|
| `app/workhub/static/brand/logo.png` | 730 × 570 RGBA | 顶栏 38 × 30（`.brand img { height: 30px; width: auto }`） | `app/workhub/templates/base.html:822` |
| `app/workhub/static/brand/logo-login.png` | 369 × 288 RGBA | 登录页 77 × 60（`.auth-brand img { width: 77px; height: 60px }`） | `app/workhub/templates/login.html:11` |

两处引用都核过，确实指这两个文件；模板里没有任何品牌字样（`grep -ri nicebad app/workhub/templates/ app/workhub/static/` 无命中），`<span class="wordmark">` 写的是「Workhub」。所以换标只需换两张图。

设计：圆角方块（圆角 = 边长 22%，观感与 30 高控件同族）+ 三条左对齐白色圆角短条（清单／队列意象），无字母、无品牌图形、无描边；纯黑 `#000000`（与原图同色），4× 超采样后降采样抗锯齿，透明背景。**画布尺寸与留白与原文件一致**，所以顶栏、登录页的盒模型不变（实测仍是 38×30 与 77×60，没有位移）。

## 二、删掉的东西

### `assets/brand/nicebad-2026/` 全目录：43 个文件 / 2,518,563 B（2.40 MB）
`.ai` 源 1、`_source/` 脚本与清单 5、`svg/` 及 `svg/mono/{black,white}/` 18、`png/` 及 `png/white/` 20、`sprite/` 1、`README.md` + `preview.html` 2。删后 `git ls-files assets/brand` = **0**。

### `logo-src/`：11 个脚本一并删
`build.py`、`build_svg.py`、`dump.py`、`inspect_ai.py`、`make_assets.py`、`package.py`、`package.json`、`render.py`、`render_preview.py`、`sheet.py`、`.gitignore`。

判定依据（「属于这套品牌资产的删，属于产品自己的留」）：这 11 个全部是**产出这套标识的生成链**——每个都指向 `2026nicebad新logo.ai` 或 `assets/brand/nicebad-2026`，`build.py` 的 docstring 直接写着 master `nicebad` wordmark。留在公开仓库里等于把「我们给别家做过标识」这条线索留在版本历史里，而且指向的文件已经删了，是一条死流程。

其中 `dump.py` / `inspect_ai.py` / `render.py` 三个本身不含品牌字样（只吃命令行参数，是通用的 fitz 小工具），严格说可留；我仍判删，理由同上——它们只为这条流水线存在，产品侧没有引用。要留回来一条 `git checkout <hash> -- logo-src` 就行。

### 三张真实数据截图（`assets/review/2026-10-29-modules/`）
`07-table.png`（真实款号 `NBBX26001`/`NBBX26014` + 渠道 + 预算 120,000 / 86,500）、`10-evidence_gallery.png`（证据链接含 `NBBX26001`）、`13-activity_feed.png`（人名 张伟 / 李娜 / 王强）。`git ls-files assets` 66 → **20**。

## 三、顶栏复扫：旧标还出现在哪些图里（**不擅自重拍，只报数**）

`assets/` 剩下 20 个文件全部过了一遍（程序筛尺寸 + 逐张看图）：

| 类别 | 件数 | 旧标 | 说明 |
|---|---|---|---|
| 整页截图 `assets/screenshots/2026-10-26-tokens/` | 5 | **有（全部）** | `board-1024.png`、`board-1440.jpg`、`board-768.png`、`reviews-1440.jpg`、`settings-1440.jpg`——顶栏左侧就是旧标（弧 + nice bad + ®），`board-768.png` 品牌字样最清楚。这 5 张还带旧版文案，本来就要换品牌后重拍。 |
| 模块组件图 `assets/review/2026-10-29-modules/` | 11 | 无 | 组件板裁切，画面里没有顶栏，也没有品牌字样。 |
| Figma 归档 `assets/review/2026-10-29-figma-reorg/` | 2 | 无 | `01-令牌表.png`（设计令牌表）、`90-归档旧骨架-已删除前存档.png`（组件库目录），画面里没有标识。 |
| 页面 `assets/review/*/index.html` ×2 | 2 | — | HTML 索引，纯文本链接。 |

**结论：5 张整页截图带旧标**（就是 `2026-10-26-tokens/` 那一批）。要不要现在重拍，等你一句。

### 顺带发现：第 4 张含真实人名的截图（不在原清单里）
`assets/review/2026-10-29-modules/12-rank_list.png` 里是 **张伟 / 李娜 / 王强**（华东/华南/华北大区 + 18/15/12 次）——和已删的 `13-activity_feed.png` 是同一套演示人名。按「人名不留在开源仓」的同一口径，这张也该删或换假名。我没动它（你说了其余 20 张留着、不许擅自处理），等你定。

## 四、三档回归（ego）

1440 / 1024 / 768 × 三页 = 9 页次，全部 `overflowX = 0`、`offenders = []`：

| 页 | 1440 | 1024 | 768 | 顶栏图实测 |
|---|---|---|---|---|
| `/login`（无会话实例，8045 端口） | 0 / [] | 0 / [] | 0 / [] | 77 × 60 |
| `/departments/{HQ}/new`（空表单） | 0 / [] | 0 / [] | 0 / [] | 38 × 30 |
| `/settings` | 0 / [] | 0 / [] | 0 / [] | 38 × 30 |

截图：`assets/screenshots/brand-neutral/{1440,1024,768}-{login,newpage,settings}.png`（9 张，逐张看过：新标在位、画面里只有演示/占位数据）。

两点说明：
- 这三张页是**特意挑的**：`/login` 与新建页没有业务记录；`/settings` 只有账号角色与「最近改动」审计流水。原本还想放 `/board`，但它当天的演示数据里有 `AWX24` / `SG25` 这类款号，不适合进公开仓库，所以换成新建页——顶栏在两页上完全一样，回归目的不受影响。
- `assets/screenshots/` 在 `.gitignore:17`（早先只有 `2026-10-26-tokens/` 那 5 张是 `-f` 强加进库的）。这批按你「要进仓库」的要求，同样是 `git add -f` 加进去；`.gitignore` 本身没动。

## 五、留给后面 / 要你拍的

1. **5 张带旧标的整页截图**：现在重拍（用新标），还是等截图那批统一换？重拍我半小时内能出。
2. **`12-rank_list.png` 的演示人名**：删、还是换成「甲/乙/丙」这类占位？我倾向换占位（这图本身有价值，是审核清单里唯一展示排行的）。
3. **磁盘上的品牌源**：`2026nicebad新logo.ai`（1,412,944 B）、`ref/`、`out/`、`svg/` 共 1.9 MB。删掉 `logo-src/` 的 git 跟踪后，这些未入库文件会变成「未跟踪」暴露在 `git status` 里（它们的 `.gitignore` 随目录一起被删了）——我把它们整体移到 **`assets/tmp-brand-source/`**，命中根 `.gitignore:18` 的 `assets/tmp-*`，所以 git 看不见、文件也没丢。**没有删**（本机唯一副本，删了不可恢复）；要彻底清出磁盘，告诉我落点（`mv` 到项目外即可），或者确认「可以删」我再删。
4. **历史重写**归后端统一做（我按要求没跑 rebase、没动历史）。
