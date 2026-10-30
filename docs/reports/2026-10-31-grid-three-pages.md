# `/progress` `/board` `/reviews` 铺上 12 栅格（2026-10-31）

## 为什么要动

这三页一直是单列纵向堆叠，`scripts/ego-grid-check.mjs` 对它们是**空检**——页面里没有
`.grid-12`，量出来的 `grids` 永远是空数组，看着「通过」其实什么也没验。这一轮让它们真的
有行、有跨度、有同排的两块。

## 分配表（负责人已批）

| 页面 | 块 | 跨度 |
|---|---|---|
| `/progress` | 公司概览 5 指标 | `span-12` |
| | 每张部门卡（一整行） | `span-12`，卡内再分：左「阻塞 · 待决策 + 最近汇报」`span-8`、右「四数字 + 入口」`span-4` |
| | 空态 | `span-12` |
| `/board` | 公司指标条（含不可用的说明卡） | `span-12` |
| | 部门六指标 / 渠道计分卡 | `span-8` / `span-4`，同一行 |
| | 图层切换 · 流程图 · 事项清单 | 各 `span-12` |
| `/reviews` | 每张待审核卡 | `span-12`，卡内：左「这一版改了什么」`span-8`、右「通过 / 退回」`span-4` |
| | 最近决定 · 空态 | `span-12` |

公司指标与部门指标**不并排**：前者是商品漏斗，后者是工作项，计数对象不同，同一行会被读成同一把尺子。

## 改了什么

代码只动了四个模板 + 外壳 CSS（`base.html` 的 `.grid-12` 段落之后）：

- `templates/progress.html`：指标条进 `.grid-12`；部门卡 `span-12` + 卡内 8/4。原来那行
  「3 件未完成 · 1 件阻塞 · …」的纯文本摘要拆成右栏四行数字（未完成 / 阻塞 / 待决策 / 未汇报），
  「查看全部事项与依据 →」从卡头挪到右栏底部（卡头只留部门名）。
- `templates/board_body.html`：`#board-body` 里全部内容包进 `.grid-12`；部门六指标 `span-8`、
  计分卡 `span-4`；图层切换与流程图各占一格 `span-12`，「当前图层」说明跟着切换器同格（去掉原来的
  `<p class="sub">` 默认外边距）。
- `templates/reviews.html`：`.stack-16` → `.grid-12`；每张审核卡 `span-12`，卡内 diff `span-8`、
  决定区 `span-4`；最近决定卡去掉 `margin-top:20px`（间距交给 gap）。
- `templates/base.html`（新增 5 组规则，紧跟在 `.grid-12` 定义之后）：
  - `.grid-12 > .grid.metrics { align-self: stretch; align-content: stretch; grid-auto-rows: 1fr }`
  - `@media (min-width: 1090px) { .grid-12 > .grid.metrics.span-8 { grid-template-columns: repeat(3, minmax(0,1fr)) } }`
    —— 6 个指标挤在 8 列里，auto-fit 会排出「5 + 1」的孤儿行，宽屏固定 3 列两行。
  - `.grid-12 > .channel-scorecard { margin: 0; align-self: stretch }`
  - `.grid-12 > .diff-block, .grid-12 > .decide { align-self: stretch }` + 决定区改成浅底小面板
    （`var(--subtle)` + `--r-small` + 内距 12），两块都有底才谈得上「同行等高」。
  - `.progress-side`：右栏四行数字，浅底小面板，数字在前、词在后（横着两端对齐会把
    「未完成」和「3」拉开半个屏）。

## 验证

`scripts/ego-grid-check.mjs`（ego 浏览器，自起实例，三档 × 5 页 = 15 页次）：

```
✓ 12 栅格：15 页次三档都不横向滚动、无越界元素
```

三页的 `grids` 都量到了行，`offenders: []`：

| 页次 | grid 数 | 同排两块的实测 |
|---|---|---|
| 1440 `/board` | 1 | 部门指标 827 × 172 / 计分卡 406 × 172，**等高** |
| 1440 `/reviews` | 3 | 卡内 806 × 709 / 395 × 709，**等高**；第二张 806 × 236 / 395 × 236，**等高** |
| 1440 `/progress` | 3 | 部门卡内 806 × 138（清单）/ 395 × 191（数字面板），两侧都无底，按规则不撑高 |
| 1024 / 768 三页 | — | 全部收成单列（`span-8/4` 在 ≤1089 变 12），仍 `overflowX: 0` |

`pytest`（live 库全量）：**736 passed / 0 skipped**。

截图：`assets/screenshots/grid/{1440,1024,768}-{progress,board,reviews}.png`（该目录不入库）。

## 没做的和原因

- `scripts/ego-grid-check.mjs` 里那句注释「`/settings` 是唯一用 `.grid-12` 并排的页」
  现在过时了。脚本不在我的写区，没改；谁来改就顺手把 `paths` 与这句注释一起更新。
- 1024 档三页全收单列：这是既有规则（`.span-8/.span-4` ≤1089 变 12），本轮没动断点。
  要 8+4 在 1024 继续并排，得改 `base.html:557` 的折叠档，属于另一件事。
