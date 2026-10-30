# 全站间距对齐：把档外的 6px 收进 16 / 12 / 8

- 日期：2026-10-31
- 派单人：Workhub负责人（`S=task;T=全站间距对齐`）
- 写区：`app/workhub/static/workhub-modules.css`、`app/workhub/static/workhub-collab.css`、`app/workhub/templates/base.html`、`docs/design/`
- 依据：`docs/design/design-system-v1.md` §4（间距只记 16 / 12 / 8，4 只给方框内部；2026-10-31 已撤销「6」这一档）

## 1. 结论

1. `static/` 与 `templates/` 里的 `gap: 6px` **归零**（改前 10 处声明）。
2. 共改 **21 处 6px**：12 处「元素/行内之间的间距」（10 个 `gap` + `.tabs a .cnt` 的 `margin-left` + `.diff-head` 的 `margin-bottom`），9 处同属行间/元素间的 6px `margin` / `padding`。**没有一处需要留 4**——4 只给方框内部，这 21 处都不在方框内部。
3. 三档（1440 / 1024 / 768）× 八页 = **24 页次，`overflowX` 全 0、`offenders` 全空**（改前改后都是 0，说明这轮没有引入新的溢出）。
4. 有一处需要你拍板：**Figma 自己在四个组件里用了档外值**（Tabs 2 / 6、Empty 10、差异行正文 3、FlowStrip 外层 0）。代码已统一按 8 走，画布没动，见 §6。

## 2. 范围与方法

八个页面（你点名的都在）：进度中心 `/progress`、汇报中心 `/board`、页面审核 `/reviews`、界面列表 `/interfaces`、部门工作台 `/departments/{org}`、新建页 `/departments/{org}/new`、设置/导入 `/setup/interfaces`、协作室三栏（`/progress` 上点开面板）。另补两页取样本：部门详情页（`/departments/{org}/{interface}`）、演示站审核卡（`8000` + DESIGN001 身份，只读）。

量法：ego 浏览器，脚本 `/tmp/spacing-sweep.mjs`（八页×三档）与 `/tmp/spacing-extra.mjs`（两个补充页），每页 `Emulation.setDeviceMetricsOverride` 三档 → 读 `overflowX = scrollWidth - clientWidth`、`offenders`（右边超出视口 +1 的元素）、10 个选择器的 `getComputedStyle().gap` → 截图。本地实例 8038（`WORKHUB_DATABASE_URL` 取 `.env`，`WORKHUB_DEV_AUTOLOGIN=1`）。**跑法与全量 pytest 不并发**。

## 3. 改动清单

| # | 位置 | 选择器 / 用途 | 改前 → 改后 | 判据 |
|---|---|---|---|---|
| 1 | `workhub-modules.css:366` | `.wh-link` 链接文字↔尾随图标 | `gap: 6px` → `8px` | §4 8 档：图标与文字 |
| 2 | `workhub-collab.css:126` | `.collab-search` 放大镜↔输入 | `6` → `8` | Figma `Search 140:3625` itemSpacing 8 |
| 3 | `workhub-collab.css:454` | `.collab-empty` 标题↔说明 | `6` → `8` | §4 8 档：行与行（Figma Empty 是 10，见 §6） |
| 4 | `base.html:124` | `.flowstrip` 阶段胶囊↔箭头 | `6` → `8` | §4 8 档：行内小件之间 |
| 5 | `base.html:129` | `.flowstrip .stage` 文字↔计数 | `6` → `8` | Figma `FlowStrip 3:330` Stage 内 itemSpacing 8 |
| 6 | `base.html:167` | `.diff-head` 表头↔差异行 | `margin-bottom 6` → `8` | §4 8 档：行与行 |
| 7 | `base.html:169` | `.diff-list` 差异行之间 | `gap: 6` → `8` | §4 8 档：行与行 |
| 8 | `base.html:181` | `.page-tabs` tab 之间 | `6` → `8` | §4 8 档：行内小件之间（Figma Tabs 是 2，见 §6） |
| 9 | `base.html:183` | `.page-tab` 文字↔计数 | `6` → `8` | §4 8 档：图标/文字与小件（Figma Tab 内是 6，见 §6） |
| 10 | `base.html:457` | `.wh-list .wh-opt` 对勾↔文字 | `6` → `8` | Figma `Menu Item`（`140:3953` 内）itemSpacing 8 |
| 11 | `base.html:729` | `.dev-badge` 角标内图标↔文字 | `6` → `8` | §4 8 档：行内 |
| 12 | `base.html:111` | `.tabs a .cnt` 导航项↔计数 | `margin-left 6` → `8` | 同上 |
| 13 | `base.html:53` | `.row1 .pos .vac`「空缺」与岗位间距 | `margin-left 6` → `8` | 行内 |
| 14 | `base.html:63` | `.meta` 上一行↔meta | `margin-top 6` → `8` | 行与行 |
| 15 | `base.html:64` | `.note` 上一行↔说明句 | `margin-top 6` → `8` | 行与行 |
| 16 | `base.html:102` | `.channel-scorecard .split` 进度段↔图例 | `margin: 8px 0 6px` → `8px 0` | 行与行 |
| 17 | `base.html:150` | `.bar` 说明↔进度条 | `margin-top 6` → `8` | 行与行 |
| 18 | `base.html:379` | `.account-menu .menu-head` 账号头↔菜单行 | `margin-bottom 6` → `8` | 元素之间（8 下限，未到 12 因为它就在一个盒子内） |
| 19 | `base.html:517` | `.auth-card h1` 标题↔正文 | `margin: 0 0 6px` → `8` | 行与行 |
| 20 | `base.html:774` | `.dev-menu .sep` 分隔线上下的间距 | `margin: 6px 0` → `8px 0` | 行与行 |
| 21 | `base.html:749` | 开发模式菜单脚注 `.dev-menu-head` 内距 | `padding: 8px 12px 6px` → `8px 12px` | 方框内部取 8（不是 6） |

你数的 11 处是这 12 处「间距」里的 10 个 `gap` 声明加一句注释；第 12 处（`.tabs a .cnt`）和第 13–21 处是同类的 6px `margin`/`padding`，一并收了——不一起收，改完 `grep 6px` 还能看到一堆，等于没收干净。

## 4. 三档实测（改前 / 改后）

| 选择器 | 改前 | 改后 | 出现在哪页 |
|---|---|---|---|
| `.collab-search` | 6px | **8px** | 协作室三栏（三档一致） |
| `.collab-empty` | 6px | **8px** | 协作室三栏（三档一致） |
| `.flowstrip` / `.flowstrip .stage` | 6px / 6px | **8px / 8px** | 汇报中心 `/board` |
| `.page-tabs` / `.page-tab` | 6px / 6px | **8px / 8px** | 部门工作台、新建页 |
| `.dev-badge` | 6px | **8px** | 每页（登录后右下角角标） |
| `.diff-head` | gap 12px（不变）、margin 6 → 8 | 同上 | 演示站审核卡（改前改后对照图） |

- `overflowX`：24 页次全 **0**；`offenders`：24 页次全 **`[]`**（改前也是 0 / 空，这轮只动 2px，不新增溢出）。
- 协作室面板：`body.collab-open` 已展开后再拍（等 1.2s），三档 `overflowX` 0。

**两处没能在渲染里量到**（页面当前没有这样的数据，不是没改）：
- `.wh-link`（`evidence_gallery` 里的证据链行）—— 55433 上没有带链接的证据行；改的是同一个 CSS 文件、同一档值，靠 `grep` 与单测兜底。
- `.diff-list`（差异行列表）—— 审核卡在「首版」状态下只出「没有可对比的在线版本」一句，不出 `.diff-list`；有改动行时才渲染。同样靠代码核对。

## 5. 截图

- 改前：`assets/screenshots/spacing-sweep/before/{1440,1024,768}-{progress,board,reviews,interfaces,department,newpage,setup,collab}.png`（24 张）+ `1440-department-detail.png`、`1440-reviews-card-demo.png`
- 改后：`assets/screenshots/spacing-sweep/after/` 同名一套（24 + 2 张）
- `assets/screenshots/` 在 `.gitignore:17`，不进库，自检用。

## 6. 要你拍板：Figma 侧的档外值

以 Figma 为准查了一圈，四个组件**自己在用档外值**：

| 组件 | 画布实测 | 代码现在 |
|---|---|---|
| `Tabs 图层筛选 3:329` | 外层 itemSpacing **2**（tab 紧贴成一条）、每个 Tab 内 **6** | `.page-tabs` 8、`.page-tab` 8 |
| `Empty 空状态 140:3804` | 变体 itemSpacing **10**（图标/标题/说明） | `.collab-empty` 8 |
| `差异行 · 审核改动 172:11297` | 「正文」内 itemSpacing **3** | 未复制（代码用 8） |
| `FlowStrip 流程条 3:330` | 外层 itemSpacing **0**（阶段与箭头紧贴） | `.flowstrip` 8 |

我按 §4 把代码统一收到 8（全站一个尺子），**画布没动**。两个选项：

1. **画布跟上**（我另开一轮改这四处，改完代码与 Figma 一致）——推荐，因为档位规则的价值就在「只有一个尺子」。
2. **保持画布原样**，把「组件内部的极紧间距允许 2/3/6/10」写进 §4 作为例外——我不推荐，那等于给 6 开一个后门，下一个人就会问「什么时候能用 6」。

`docs/design/design-system-v1.md` §4 已按第 1 条的口径写了一段「Figma 侧另有四处档外值，本轮没动画布，代码按 8，别在代码里复写 2/6/10/3」。

## 7. 没动的 6px（分类与理由）

- **表格密度**：`.wh-table td`（`workhub-modules.css:508`）、`td`（`base.html:476`）、`th, td`（`base.html:71` 是 8/12 的那条）`padding: 6px 8px`——§6 的「表格唯一密度」，动它会改行高（现 30）。
- **控件内距**：`input, select, textarea`（`base.html:78`）、`.wh-input`（`workhub-modules.css:418`）、`.btn-sm`（`base.html:434`）、`.tabs a`（`base.html:108`）、`.collab-more`（`workhub-collab.css:376`）、`.flowstrip .clear`（`base.html:143`）——控件高度由 `height: 30px` 撑，垂直内距属于控件内部；要改得连控件基准线一起动。
- **方框内部**：`.diff-area { padding: 0 6px }`（`base.html:171`，小徽章）、`header.topbar .bar-nav { padding: 0 6px }`（`base.html:321`，胶囊）、`workhub-modules.css:620`（模块徽章 `padding: 6px 12px`）。按 §4「4 只给方框内部」，这些属于盒内留白，不是元素间距；真要收得先定「方框内部一律 4 还是 8」。
- **尺寸不是间距**：`.wh-bar { height: 6px }`、`.dev-badge .dot { width/height: 6px }`、`box-shadow ... -6px`。
- **合规的 4**：`.diff-why { padding-left: 4px }`（方框内部，保留）。

**另发现 4 处 10px（也是档外值，不属于这轮的 6px）**：`workhub-modules.css:471`（`.wh-bar` 上边距）、`:532`（`margin: 0 0 10px`）、`workhub-collab.css:173`（`gap: 10px`）、`:318`（`.collab-msg` 行内 gap 10）。要不要并进第二轮，你定。

## 8. 一条观察（不是这轮的活）

`base.html` 引静态文件没带版本号（`/static/workhub-collab.css`、`/static/workhub-modules.css`），服务端只给 `ETag` / `Last-Modified`、没有 `Cache-Control`。我改完 CSS 第一次截「改后」图时，浏览器直接吃了缓存，量的还是 6px——把 ego 的 `Network.setCacheDisabled` 打开才拿到 8px。真实用户改版后也可能短暂看到旧样式，建议后端给静态文件加版本查询串或 `Cache-Control: no-cache`（不在我写区，报给负责人）。

## 9. 复核后的更正（2026-10-31 深夜，测试挖出、本节为准）

§7 那张「没动的 6px」表里有两类判断是错的，原文保留当证据，更正如下：

**一、四条 `padding: 6px` 是死声明，不是「控件内距」**。`button, .btn`（`:76`）、`input, select, textarea`（`:78`）、`.orgnav a`（`:91`）、`.tabs a`（`:108`）后面都被「控件基准线」那条同特异性覆盖（`height: 30px; padding: 0 16/12`，`:443` / `.tabs a, .orgnav a` 那条 / `button, .btn` 那条），页面上从来没有生效过。留着比删掉更糟：下一个看代码的人会以为控件内距是 6。同批还删了完全被覆盖的 `.btn-sm { padding: 6px 12px; font-size: 13px }`（`:435`，被 `height: 32 / padding 0 12 / font-size 12` 那条覆盖）与 `.flowstrip .stage` 的 `padding: 6px 16px`（`:132`，被 `height: 36; padding: 0 16` 覆盖）。删后给复选框/单选框补 `padding: 0`，16px 盒子不变（实测 1440/1024/768 三档 `checkbox` 仍是 16×16）。

**二、`.diff-list` 是死选择器，我那处 6 → 8 在页面上零效果**。审核卡实际用的是 `.diff-row`（`reviews.html:58`）与 `.diff-head`（`reviews.html:44`）：`.diff-row` gap **12**（级别 / 部门 / 正文三列，元素与元素）、`.diff-head` 下 **8**。已删 `.diff-list` / `.diff-list li` / `.diff-value` / `.diff-why` 四条死规则（全仓零输出），并保留一条注释指向真类。测试已加两条保护：`.diff-list` 一旦有模板再用会红；`.diff-row` / `.diff-head` / `.wh-link` 的间距改回 6 会精确红。

**三、`.wh-input` 内距 6/8 → 12**。它对 input/select 本来就是死值（外壳 `height: 30 + padding: 0 12` 特异性更高），只对 `textarea.wh-input` 生效——而外壳 textarea 是 `12px 12px`，同一页两个文本域一高一矮。现已统一 12；实测 `/interfaces/{id}` 三档：`textarea.wh-input` 内距 12 / 高 120，`input.wh-input` 30 高内距 0 12。

**验收**：`base.html` + `static/` 里死 `padding: 6px` 归零（表格 `6px 8px`、芯片 `.tabs.layers a`、`.seg a`、`.flowstrip .clear` 这些**活的**控件内距保留，属上一轮分类的「控件内距」，要动得连基准线一起动）；ego 三档 × `/board` `/progress` `/reviews` `/departments/{HQ}/new` `/setup/interfaces` 五页 + `/interfaces/{id}`：`overflowX` 全 0、`offenders` 全 `[]`，截图 `assets/screenshots/dead-css/`。
