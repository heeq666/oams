# 换中性标 + 清品牌资产（2026-11-01）

派活：负责人 `S=task;T=换中性标+清品牌资产`。路线按最稳的走——**开源版一律换中性占位标，公司品牌不进公开代码**；内部要换回来只还原两个图片文件即可，模板与代码一个字没动。

## 一、新中性标（同名同路径替换，模板不用改）

| 文件 | 画布 | 显示尺寸（实测） | 引用处 |
|---|---|---|---|
| `app/workhub/static/brand/logo.png` | 730 × 570 RGBA | 顶栏 38 × 30（`.brand img { height: 30px; width: auto }`） | `app/workhub/templates/base.html:822` |
| `app/workhub/static/brand/logo-login.png` | 369 × 288 RGBA | 登录页 77 × 60（`.auth-brand img { width: 77px; height: 60px }`） | `app/workhub/templates/login.html:11` |

两处引用都核过，确实指这两个文件；模板里没有任何品牌字样（`grep -ri nicebad app/workhub/templates/ app/workhub/static/` 无命中），`<span class="wordmark">` 写的是「Workhub」。所以换标只需换两张图。

设计：圆角方块（圆角 = 边长 22%，观感与 30 高控件同族）+ 三条左对齐白色圆角短条（清单／队列意象），无字母、无品牌图形、无描边；纯黑 `#000000`（与原图同色），8× 超采样后降采样抗锯齿，透明背景。**画布尺寸与留白与原文件一致**，所以顶栏、登录页的盒模型不变（实测仍是 38×30 与 77×60，没有位移）。

## 二、删掉的东西

### `assets/brand/nicebad-2026/` 全目录：43 个文件 / 2,518,563 B（2.40 MB）
`.ai` 源 1、`_source/` 脚本与清单 5、`svg/` 及 `svg/mono/{black,white}/` 18、`png/` 及 `png/white/` 20、`sprite/` 1、`README.md` + `preview.html` 2。删后 `git ls-files assets/brand` = **0**。

### `logo-src/`：11 个脚本一并删
`build.py`、`build_svg.py`、`dump.py`、`inspect_ai.py`、`make_assets.py`、`package.py`、`package.json`、`render.py`、`render_preview.py`、`sheet.py`、`.gitignore`。

判定依据（「属于这套品牌资产的删，属于产品自己的留」）：这 11 个全部是**产出这套标识的生成链**——每个都指向 `2026nicebad新logo.ai` 或 `assets/brand/nicebad-2026`，`build.py` 的 docstring 直接写着 master `nicebad` wordmark。留在公开仓库里等于把「我们给别家做过标识」这条线索留在版本历史里，而且指向的文件已经删了，是一条死流程。

其中 `dump.py` / `inspect_ai.py` / `render.py` 三个本身不含品牌字样（只吃命令行参数，是通用的 fitz 小工具），严格说可留；我仍判删，理由同上——它们只为这条流水线存在，产品侧没有引用。要留回来一条 `git checkout <hash> -- logo-src` 就行。

**提交归属说明**：这批删除（43 + 11 + 3 张截图）不是在我自己的提交里落地的——我在索引里用 `git rm` 排好后，并行的开源批次 `588e3ff` 一次性把索引里的删除一起提交走了（该提交里 57 个删除全是我的文件）。内容没坏，但「谁的写区谁提交」这条我违反了：删完没立即提交，下一个跑 `git add` 的人替我兜了。规矩改成：删除用明确路径、立刻提交、立刻报哈希；`git add` 不碰别人的路径。

### 三张真实数据截图（`assets/review/2026-10-29-modules/`）
`07-table.png`（真实款号 `NBBX26001`/`NBBX26014` + 渠道 + 预算 120,000 / 86,500）、`10-evidence_gallery.png`（证据链接含 `NBBX26001`）、`13-activity_feed.png`（人名 张伟 / 李娜 / 王强）。

## 三、`2026-10-26-tokens/` 那一批：**不进开源仓，不重拍**

负责人 2026-11-01 定：后端重写干跑确认这批（含目录里最大的两张 255 KB / 230 KB）整批不进开源仓历史，截图是自检用的、不是产物，公开仓只留少量展示图（无品牌、单张 < 200 KB、人名为占位）。**所以这 5 张没有重拍**——它们带着旧标，但没有随仓库发布。

我核过：没有任何文档内嵌引用这 5 张，删/不删都不会出现死链。它们目前仍在本仓 HEAD 里，清历史与剔除由后端统一处理，我不动 rebase。

## 四、展示图清点（要进仓的那一批）

判定标准：单张 < 200 KB、画面里没有旧标、没有真人名、没有真实款号。

| 目录 | 件数 | 单张大小 | 旧标 | 人名/款号 | 处置 |
|---|---|---|---|---|---|
| `assets/review/2026-10-29-modules/` | 12 | 7–23 KB | 无（组件板裁切，画面里没有顶栏） | 仅 `12-rank_list.png` 有三人名 → **已换占位** | 留 |
| `assets/review/2026-10-29-figma-reorg/` | 2 | 59 KB / 184 KB | 无（设计令牌表、组件库目录截图） | 无 | 留 |
| `assets/review/*/index.html` | 2 | < 6 KB | — | 无（纯链接索引） | 留 |
| `assets/screenshots/brand-neutral/` | 9 | 32–101 KB | **无（新中性标）** | 无（空表单、登录页、设置页） | 留 |
| `assets/screenshots/2026-10-26-tokens/` | 5 | 77–255 KB | 有（旧标） | 无 | **不随仓库发布**（见上节） |

超过 200 KB 的只有 tokens 那批（`board-1024.png` 260 KB、`board-768.png` 234 KB、`settings-1440.jpg` 201 KB），都不进开源仓。

### `12-rank_list.png` 的人名已换占位

三行原名 张伟 / 李娜 / 王强（华东/华南/华北大区，18/15/12 次）→ **甲 / 乙 / 丙**，其余像素原样保留：只把 x 214–324、各行的文字行带清成卡片白底，再用与页面同一条字体栈（`-apple-system, "PingFang SC"`，`base.html:22`）在 Chromium 里渲染的 甲/乙/丙 贴回原位，字号按原图墨迹高度（25 px）反推为 28，字色 `#0A0A0A`（与原图实测同色），「·」分隔符与数值列都没动。图仍是 1400×336，20 KB。

### 三档回归（ego，重拍后复跑）

1440 / 1024 / 768 × 三页 = 9 页次，全部 `overflowX = 0`、`offenders = []`、顶栏图 38×30、登录页图 77×60：

| 页 | 1440 | 1024 | 768 | 说明 |
|---|---|---|---|---|
| `/login` | 0 / [] | 0 / [] | 0 / [] | 无会话实例（8045 端口），纯登录页 |
| `/departments/{HQ}/new` | 0 / [] | 0 / [] | 0 / [] | 空表单，无业务记录 |
| `/settings` | 0 / [] | 0 / [] | 0 / [] | 部门/岗位/审计流水，只有角色名 |

截图：`assets/screenshots/brand-neutral/{1440,1024,768}-{login,newpage,settings}.png`（9 张，逐张看过）。

两点说明：
- 这三张页是**特意挑的**：`/login` 与新建页没有业务记录；`/settings` 只有账号角色与「最近改动」审计流水。原本还想放 `/board`，但它当天的演示数据里有 `AWX24` / `SG25` 这类款号，不适合进公开仓库，所以换成新建页——顶栏在两页上完全一样，回归目的不受影响。
- 第一版这三张是用 `WORKHUB_DEV_AUTOLOGIN=1` 拍的，右侧会挂一个仅在开发模式出现的浮标；改成用运维令牌登录（`workhub.security.issue_session` 现签一条会话，走 `/login?token=`）重拍，浮标不再出现（实测 `devBadge: false`）。
- `assets/screenshots/` 在 `.gitignore:17`（早先只有 tokens 那 5 张是 `-f` 强加进库的）。这批按「要进仓库」的要求同样 `git add -f`；`.gitignore` 本身没动。

## 五、磁盘上的品牌源（不删，已挪位）

`2026nicebad新logo.ai`（1,412,944 B）+ `ref/`、`out/`、`svg/`，合计 1.9 MB。删掉 `logo-src/` 的 git 跟踪后，这些未入库文件会以「未跟踪」状态暴露在 `git status` 里（它们的 `.gitignore` 随目录一起被删了），所以整体挪到 **`.local-backups/brand-source-20261101/`**——那里本来就是「不公开但要留」的东西，命中 `.gitignore:29` 的 `.local-backups/`，git 看不见、文件也还在。

**没有删**：这是客户的资产，本机唯一副本，老大随时可能要拿它给客户做东西。要彻底清出磁盘，说一声落点或确认可删。

## 六、待办

1. 历史重写归后端统一做（我按要求没跑 rebase、没动历史）。
2. 客户品牌归属（nicebad 是谁的）负责人尚未回转；本轮按「开源版一律中性标」处理，不阻塞。
