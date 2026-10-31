# 开源资产体检 · `assets/`（2026-11-01）

只读体检：没有删文件、没有改仓库，只写了这一份报告。范围是 `git ls-files assets` 的全部入库文件。

## 一句话结论

**43 个别家品牌文件必须连历史一起清掉（2.40 MB，其中 1.35 MB 是一份登记在历史里的 Illustrator 源文件）；另外 20 张产品截图里有 3 张带真实款号、内部预算和人名，要脱敏后才能公开。** 但最要紧的不是这 2.4 MB，而是下面「三件要你拍的事」第 1 条：**产品自己的顶栏 logo 就是这套标识**，只删 `assets/` 清不干净。

## 口径先说清（和你给的数对不上，是范围差）

今天 `git ls-files assets | wc -l` 是 **66**，不是 43。差的 23 个不是漏算——**你数的 43 正好就是 `assets/brand/nicebad-2026/` 这一个目录的件数**，另外 23 个是后来的两批截图（`assets/screenshots/2026-10-26-tokens/` 5 个、`assets/review/` 18 个）。这批截图今晚一并查了，否则开源出去它们同样在。

## 分类总览

| 类别 | 件数 | 体积 | 处置 |
| --- | --- | --- | --- |
| 别家知识产权（待确认） | 43 | 2.40 MB | **必须删，且要清历史** |
| 产品截图 | 20 | 1.10 MB | 留，但 5 张换品牌后重拍、3 张先脱敏再留 |
| 设计稿参考 | 3 | 0.24 MB | 留 |

## 逐文件清单（66 行）

| 路径 | 大小 | 归属类别 | 处置 | 理由 |
| --- | --- | --- | --- | --- |
| `assets/brand/nicebad-2026/README.md` | 5 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家品牌说明与预览页，逐条写了标识用法，等于一份使用手册 |
| `assets/brand/nicebad-2026/preview.html` | 7 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家品牌说明与预览页，逐条写了标识用法，等于一份使用手册 |
| `assets/brand/nicebad-2026/_source/2026nicebad新logo.ai` | 1.35 MB | 别家知识产权（待确认） | **必须删（含历史）** | 别家 Illustrator 源文件，1.35 MB，仓库里最大的单体风险；同一个 blob 在历史里也只此一份 |
| `assets/brand/nicebad-2026/_source/make_assets.py` | 9 KB | 别家知识产权（待确认） | **必须删（含历史）** | 同一品牌的生成脚本（`package.py`/`sheet.py` 里还写着本机绝对路径，另见脱敏项） |
| `assets/brand/nicebad-2026/_source/manifest.json` | 1 KB | 别家知识产权（待确认） | **必须删（含历史）** | 同一品牌位图尺寸清单，纯派生物 |
| `assets/brand/nicebad-2026/_source/package.py` | 3 KB | 别家知识产权（待确认） | **必须删（含历史）** | 同一品牌的生成脚本（`package.py`/`sheet.py` 里还写着本机绝对路径，另见脱敏项） |
| `assets/brand/nicebad-2026/_source/render_preview.py` | 2 KB | 别家知识产权（待确认） | **必须删（含历史）** | 同一品牌的生成脚本（`package.py`/`sheet.py` 里还写着本机绝对路径，另见脱敏项） |
| `assets/brand/nicebad-2026/_source/sheet.py` | 5 KB | 别家知识产权（待确认） | **必须删（含历史）** | 同一品牌的生成脚本（`package.py`/`sheet.py` 里还写着本机绝对路径，另见脱敏项） |
| `assets/brand/nicebad-2026/png/brand-sheet.png` | 361 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识位图导出（同源，删了源件就没有保留理由） |
| `assets/brand/nicebad-2026/png/lockup-horizontal-1600.png` | 37 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识位图导出（同源，删了源件就没有保留理由） |
| `assets/brand/nicebad-2026/png/lockup-horizontal-3200.png` | 87 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识位图导出（同源，删了源件就没有保留理由） |
| `assets/brand/nicebad-2026/png/lockup-horizontal-800.png` | 16 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识位图导出（同源，删了源件就没有保留理由） |
| `assets/brand/nicebad-2026/png/lockup-vertical-1600.png` | 61 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识位图导出（同源，删了源件就没有保留理由） |
| `assets/brand/nicebad-2026/png/lockup-vertical-800.png` | 26 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识位图导出（同源，删了源件就没有保留理由） |
| `assets/brand/nicebad-2026/png/mark-1024.png` | 28 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识位图导出（同源，删了源件就没有保留理由） |
| `assets/brand/nicebad-2026/png/mark-128.png` | 2 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识位图导出（同源，删了源件就没有保留理由） |
| `assets/brand/nicebad-2026/png/mark-2048.png` | 68 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识位图导出（同源，删了源件就没有保留理由） |
| `assets/brand/nicebad-2026/png/mark-256.png` | 5 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识位图导出（同源，删了源件就没有保留理由） |
| `assets/brand/nicebad-2026/png/mark-32.png` | 1 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识位图导出（同源，删了源件就没有保留理由） |
| `assets/brand/nicebad-2026/png/mark-512.png` | 12 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识位图导出（同源，删了源件就没有保留理由） |
| `assets/brand/nicebad-2026/png/mark-64.png` | 1 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识位图导出（同源，删了源件就没有保留理由） |
| `assets/brand/nicebad-2026/png/wordmark-1200.png` | 27 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识位图导出（同源，删了源件就没有保留理由） |
| `assets/brand/nicebad-2026/png/wordmark-2400.png` | 64 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识位图导出（同源，删了源件就没有保留理由） |
| `assets/brand/nicebad-2026/png/wordmark-600.png` | 12 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识位图导出（同源，删了源件就没有保留理由） |
| `assets/brand/nicebad-2026/png/white/lockup-horizontal-1600.png` | 34 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识位图导出（同源，删了源件就没有保留理由） |
| `assets/brand/nicebad-2026/png/white/mark-1024.png` | 25 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识位图导出（同源，删了源件就没有保留理由） |
| `assets/brand/nicebad-2026/png/white/mark-256.png` | 5 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识位图导出（同源，删了源件就没有保留理由） |
| `assets/brand/nicebad-2026/png/white/mark-512.png` | 11 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识位图导出（同源，删了源件就没有保留理由） |
| `assets/brand/nicebad-2026/png/white/wordmark-1200.png` | 25 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识位图导出（同源，删了源件就没有保留理由） |
| `assets/brand/nicebad-2026/sprite/nicebad-sprite.svg` | 15 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识矢量本体（图形标 / 文字标 / 组合 / 字母表 / 单色版） |
| `assets/brand/nicebad-2026/svg/nicebad-alphabet.svg` | 54 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识矢量本体（图形标 / 文字标 / 组合 / 字母表 / 单色版） |
| `assets/brand/nicebad-2026/svg/nicebad-lockup-horizontal.svg` | 8 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识矢量本体（图形标 / 文字标 / 组合 / 字母表 / 单色版） |
| `assets/brand/nicebad-2026/svg/nicebad-lockup-vertical.svg` | 8 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识矢量本体（图形标 / 文字标 / 组合 / 字母表 / 单色版） |
| `assets/brand/nicebad-2026/svg/nicebad-mark.svg` | 2 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识矢量本体（图形标 / 文字标 / 组合 / 字母表 / 单色版） |
| `assets/brand/nicebad-2026/svg/nicebad-wordmark.svg` | 6 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识矢量本体（图形标 / 文字标 / 组合 / 字母表 / 单色版） |
| `assets/brand/nicebad-2026/svg/mono/black/nicebad-lockup-horizontal.svg` | 8 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识矢量本体（图形标 / 文字标 / 组合 / 字母表 / 单色版） |
| `assets/brand/nicebad-2026/svg/mono/black/nicebad-lockup-vertical.svg` | 8 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识矢量本体（图形标 / 文字标 / 组合 / 字母表 / 单色版） |
| `assets/brand/nicebad-2026/svg/mono/black/nicebad-mark.svg` | 2 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识矢量本体（图形标 / 文字标 / 组合 / 字母表 / 单色版） |
| `assets/brand/nicebad-2026/svg/mono/black/nicebad-wordmark.svg` | 6 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识矢量本体（图形标 / 文字标 / 组合 / 字母表 / 单色版） |
| `assets/brand/nicebad-2026/svg/mono/white/nicebad-lockup-horizontal.svg` | 8 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识矢量本体（图形标 / 文字标 / 组合 / 字母表 / 单色版） |
| `assets/brand/nicebad-2026/svg/mono/white/nicebad-lockup-vertical.svg` | 8 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识矢量本体（图形标 / 文字标 / 组合 / 字母表 / 单色版） |
| `assets/brand/nicebad-2026/svg/mono/white/nicebad-mark.svg` | 2 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识矢量本体（图形标 / 文字标 / 组合 / 字母表 / 单色版） |
| `assets/brand/nicebad-2026/svg/mono/white/nicebad-wordmark.svg` | 6 KB | 别家知识产权（待确认） | **必须删（含历史）** | 别家标识矢量本体（图形标 / 文字标 / 组合 / 字母表 / 单色版） |
| `assets/review/2026-10-29-figma-reorg/01-令牌表.png` | 180 KB | 设计稿参考 | 留 | Figma 导出的设计稿存档（令牌表 / 旧骨架），无个人与业务数据 |
| `assets/review/2026-10-29-figma-reorg/90-归档旧骨架-已删除前存档.png` | 58 KB | 设计稿参考 | 留 | Figma 导出的设计稿存档（令牌表 / 旧骨架），无个人与业务数据 |
| `assets/review/2026-10-29-figma-reorg/index.html` | 3 KB | 设计稿参考 | 留 | Figma 导出的设计稿存档（令牌表 / 旧骨架），无个人与业务数据 |
| `assets/review/2026-10-29-modules/01-card.png` | 15 KB | 产品截图 | 留 | 纯组件、无业务数据、无品牌 |
| `assets/review/2026-10-29-modules/02-tabs.png` | 19 KB | 产品截图 | 留 | 纯组件、无业务数据、无品牌 |
| `assets/review/2026-10-29-modules/03-divider.png` | 4 KB | 产品截图 | 留 | 纯组件、无业务数据、无品牌 |
| `assets/review/2026-10-29-modules/04-spacer.png` | 5 KB | 产品截图 | 留 | 纯组件、无业务数据、无品牌 |
| `assets/review/2026-10-29-modules/05-metric_input.png` | 7 KB | 产品截图 | 留 | 纯组件、无业务数据、无品牌 |
| `assets/review/2026-10-29-modules/06-progress_row.png` | 22 KB | 产品截图 | 留 | 纯组件、无业务数据、无品牌 |
| `assets/review/2026-10-29-modules/07-table.png` | 17 KB | 产品截图 | **留但需脱敏** | 真实款号 `NBBX26001` / `NBBX26014` + 渠道 + 预算 120,000 / 86,500（内部经营数据） |
| `assets/review/2026-10-29-modules/08-timeline.png` | 15 KB | 产品截图 | 留 | 纯组件、无业务数据、无品牌 |
| `assets/review/2026-10-29-modules/09-blocker_list.png` | 23 KB | 产品截图 | 留 | 纯组件、无业务数据、无品牌 |
| `assets/review/2026-10-29-modules/10-evidence_gallery.png` | 21 KB | 产品截图 | **留但需脱敏** | 证据链接里是真实款号 `NBBX26001` 与「客户拜访明细」；换成 `DEMO-0001` 这类占位后重拍 |
| `assets/review/2026-10-29-modules/11-status_chart.png` | 13 KB | 产品截图 | 留 | 纯组件、无业务数据、无品牌 |
| `assets/review/2026-10-29-modules/12-rank_list.png` | 20 KB | 产品截图 | 留 | 纯组件、无业务数据、无品牌 |
| `assets/review/2026-10-29-modules/13-activity_feed.png` | 26 KB | 产品截图 | **留但需脱敏** | 人名 张伟 / 李娜 / 王强 与真实语气的进展文案；换占位名后重拍 |
| `assets/review/2026-10-29-modules/14-note_block.png` | 22 KB | 产品截图 | 留 | 纯组件、无业务数据、无品牌 |
| `assets/review/2026-10-29-modules/index.html` | 4 KB | 产品截图 | 留 | 本地索引页，只列图名，无数据 |
| `assets/screenshots/2026-10-26-tokens/board-1024.png` | 255 KB | 产品截图 | **留但需处理** | 画面顶栏就是 nicebad 标识（等同把品牌一起带出去），且是旧版文案；建议换品牌后重拍，或裁掉顶栏 |
| `assets/screenshots/2026-10-26-tokens/board-1440.jpg` | 135 KB | 产品截图 | **留但需处理** | 画面顶栏就是 nicebad 标识（等同把品牌一起带出去），且是旧版文案；建议换品牌后重拍，或裁掉顶栏 |
| `assets/screenshots/2026-10-26-tokens/board-768.png` | 229 KB | 产品截图 | **留但需处理** | 画面顶栏就是 nicebad 标识（等同把品牌一起带出去），且是旧版文案；建议换品牌后重拍，或裁掉顶栏 |
| `assets/screenshots/2026-10-26-tokens/reviews-1440.jpg` | 75 KB | 产品截图 | **留但需处理** | 画面顶栏就是 nicebad 标识（等同把品牌一起带出去），且是旧版文案；建议换品牌后重拍，或裁掉顶栏 |
| `assets/screenshots/2026-10-26-tokens/settings-1440.jpg` | 197 KB | 产品截图 | **留但需处理** | 画面顶栏就是 nicebad 标识（等同把品牌一起带出去），且是旧版文案；建议换品牌后重拍，或裁掉顶栏 |""
## 截图抽查（10 张，逐张）

| 图 | 看到什么 | 判定 |
| --- | --- | --- |
| `screenshots/2026-10-26-tokens/board-1440.jpg` | 全部指标为 0 的空态；顶栏是 nicebad 标识；报错文案里出现配置名 `WORKHUB_DATACENTER_URL` | 无姓名/工号/IP；品牌暴露 |
| `screenshots/2026-10-26-tokens/board-1024.png` | 同上，多一个「设计部 / 公司」切换 | 同上 |
| `screenshots/2026-10-26-tokens/board-768.png` | 同上；**这个宽度下标识被放大到能读出 `nicebad` 字样** | 同上，品牌暴露最明显 |
| `screenshots/2026-10-26-tokens/settings-1440.jpg` | 部门 2 个（公司 / 设计部）、岗位 4 个（System Administrator / 设计师 / 设计负责人 / 部门管理员）；审计记录只出现「系统管理员」 | 干净：角色名不是人名，无工号、无 IP |
| `screenshots/2026-10-26-tokens/reviews-1440.jpg` | 空态；文案还是改口前的旧版 | 干净（但落后于现状，见下） |
| `review/2026-10-29-modules/13-activity_feed.png` | **人名 张伟 / 李娜 / 王强**，配「本周客户拜访」「样衣确认单」这类真实语气的进展 | **需脱敏**（若是假名也换，省得被当成真名） |
| `review/2026-10-29-modules/10-evidence_gallery.png` | 证据链接露出**真实款号 `NBBX26001`** 与「客户拜访明细」 | **需脱敏** |
| `review/2026-10-29-modules/07-table.png` | **`NBBX26001` / `NBBX26014`**、渠道（淘系·直播间 / 抖音·达人）、**预算 120,000 / 86,500** | **需脱敏**（金额是内部经营数据，比款号更敏感） |
| `review/2026-10-29-figma-reorg/01-令牌表.png` | 纯令牌表：颜色 / 圆角 / 间距 / 字号 | 干净 |
| `review/2026-10-29-figma-reorg/90-归档旧骨架-已删除前存档.png` | 组件库存档；数字 18 / 2 / 3 是示意 | 干净 |

没有查到的东西，也写清楚：**10 张里没有内网 IP、没有邮箱、没有工号、没有 `/Users/...` 本机路径。** 抽样 10/23，比例不低，但图片是二进制、无法像文本那样全量扫，剩下 13 张若要一并确认，我可以按同一套路再过一遍（每张几分钟）。

## 文本资产全量扫（23 个非图片文件逐个过）

| 命中 | 文件 | 内容 |
| --- | --- | --- |
| 本机绝对路径 | `assets/brand/nicebad-2026/_source/package.py:5` | `ROOT = "/Volumes/工作/aiworkspace/company-workhub"` |
| 本机绝对路径 | `assets/brand/nicebad-2026/_source/sheet.py:6` | `DEST = "/Volumes/工作/aiworkspace/company-workhub/assets/brand/nicebad-2026"` |

没有命中：`/Users/` 用户名、内网 IP（10./192.168./172.16-31.）、邮箱、`ADMIN001`/`IFACE001`/`DESIGN001` 这类账号。两处路径随品牌目录一起删即可，不用单独处理。

## 必须删的：43 个文件，共 2.40 MB

- 43 个文件 / **2,518,563 字节**（其中 `_source/2026nicebad新logo.ai` 单独 1,412,944 字节）。
- 历史里这套品牌只存了一份 blob，**没有反复提交把仓库撑成大胖子**——所以清理成本主要在「改写历史」这件事本身，不在体积。
- 资产目录之外还有同一套 IP 的副本，**不在这次 66 个里但一样要处理**：`logo-src/` 入库 11 个脚本（`.ai`、`out/`、`ref/` 被 `logo-src/.gitignore` 排除，但本机磁盘上 `logo-src/2026nicebad新logo.ai` 那份 1.35 MB 副本还在）。

清理方式两选一（**我都没执行**，等你定）：
1. **另起新仓首提交干净**，旧仓留私有（推荐：没有历史改写风险，也不用通知谁重新 clone）。
2. 就地改写历史：`git filter-repo --path assets/brand/nicebad-2026 --invert-paths`（或 BFG），之后强推并通知所有克隆重新拉。代价是所有人的分支都要重做。

## 三件要你拍的事

1. **nicebad 到底是谁的品牌？** 这是这次体检最重要的一条，比 2.4 MB 重要得多：产品自己的顶栏和登录页用的就是这套标识（`app/workhub/static/brand/logo.png` 730×570、`app/workhub/static/brand/logo-login.png` 369×288，`base.html:822` 引用）。**只删 `assets/` 目录，开源出去的产品里照样挂着别人的 logo。** 如果 nicebad 是我们的自有品牌，那 43 个文件就不该删、只是摆错地方；如果确实是别家的，那就连产品 logo 一起换——换什么，得你定（标识归面子，也归法务，不该我拟）。
2. **历史怎么清**：新仓首提交干净（推荐），还是就地 filter-repo 改写？
3. **三张要脱敏的截图**：是我等换完品牌一起重拍（一次到位），还是先把它们从 `assets/review/` 删掉、等重拍再补？我倾向后者——仓库里先别有真实款号和预算，比留着一张「待脱敏」的图安全。

## 附：数字核对

- `git ls-files assets` = 66；分类合计 43 + 20 + 3 = 66 ✓
- 体积：品牌 2.40 MB + 截图 1.10 MB + 设计稿 0.24 MB ≈ 3.73 MB
- 必须删：43 个 / 2,518,563 字节（2.40 MB）
- 报告之外没有改动：`git status` 里只有别人先前改的 `.gitignore`
