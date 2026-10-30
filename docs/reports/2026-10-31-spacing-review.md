# 间距收口复核（`f7ff703` 的 21 处 + 残留 6px 逐条判定）

2026-10-31 · 测试（Workhub测试）· 派活人：Workhub负责人（m00655）

## 结论先说

1. **界面那 21 处 6px → 8 全部正确**，没有一处改错、没有一处该留 6 的。
2. 全站还剩 **16 处 `6px`**（不含 `gap`）。其中 **4 处是死声明**（被后面的规则整条压掉，写 6 写 8 都不影响渲染），**12 处有依据、该留**（表格密度 30、胶囊/分段 30、徽章内距、命中区）。
3. `base.html:78` 的 `input, select, textarea { padding: 6px 8px }` **不与文档打架**——因为它**不参与计算**，被同文件 `:443`/`:444`/`:691` 覆盖。它是一条死声明，建议删掉 `padding` 部分，否则后人 grep 到 `6px` 会以为控件内距是 6。
4. **`.diff-list` 是死选择器**：全仓没有模板输出它，审核卡真用的是 `div.diff-row`。界面 §3 第 7 条（`.diff-list` gap 6→8）在渲染上零效果——不是「数据里出不来」，是这条规则根本没人用。
5. 顺带补了两条**真渲染**的覆盖（`.wh-link` 证据行、审核卡改动行），变异改回 6 各精确红一条。

## 一、21 处复核

逐条对 `docs/design/design-system-v1.md` §4（`16 / 12 / 8`，2026-10-31 撤销 6）判：**21 处全部正确**。

两处容易看错的，已单独确认：

- `#16 .channel-scorecard .split`：`margin: 8px 0 6px` → `margin: 8px 0`，是「下边距 6 收成 8」，不是把上边距删了。
- `#21 .dev-menu-head`：`padding: 8px 12px 6px` → `padding: 8px 12px`，是「下内距 6 收成 8」，不是把下内距抹成 0。

涉及文件：`app/workhub/templates/base.html`（18 处）、`app/workhub/static/workhub-modules.css`（`.wh-link` 的 `gap`）、`app/workhub/static/workhub-collab.css`（`.collab-search`、`.collab-empty`）。

## 二、残留 16 处 `6px` 判定

判定口径：`docs/design/design-system-v1.md:123-140` §4 的 `16 / 12 / 8`（4 只给方框内部）；`:81` 硬规则「控件基准线 30，高度一律靠 height，不靠 padding 凑」。

### 死声明（4 条，建议删）

| 位置 | 声明 | 被谁覆盖 | 说明 |
| --- | --- | --- | --- |
| `app/workhub/templates/base.html:76` | `button, .btn { padding: 6px 16px }` | `:427`（`padding: 8px 16px`）、`:676`（`height: 30px; padding: 0 16px`） | 同特异性、靠后者胜 |
| `app/workhub/templates/base.html:78` | `input, select, textarea { padding: 6px 8px }` | `:443`（`input:not(…), select { height: 30px; padding: 0 12px }`，特异性 0,1,1 > 0,0,1）、`:444`（`textarea { min-height: 120px; padding: 12px 12px }`，同特异性靠后）、`:691`（`td input, td select, td textarea { height: 32px; padding: 0 12px }`） | 见第三节 |
| `app/workhub/templates/base.html:91` | `.orgnav a { padding: 6px 16px }` | `:624`（`.tabs a, .orgnav a { height: 30px; padding: 0 16px }`） | |
| `app/workhub/templates/base.html:108` | `.tabs a { padding: 6px 16px }` | `:624` 同上 | |

### 生效且有依据（12 条，该留）

| 位置 | 声明 | 为什么留 |
| --- | --- | --- |
| `base.html:117` | `.tabs.layers a { padding: 6px 12px }` | 30 = 18 行盒 + 6 + 6；`:624` 只给 height，压不到这条（0,2,1 > 0,2,1 但属性不同） |
| `base.html:143` | `.flowstrip .clear { padding: 6px 0 }` | 可点区域，不是排版间距 |
| `base.html:172` | `.diff-area { padding: 0 6px }` | 小徽章左右内距（另 `:531` 同名规则给审核卡列宽 56） |
| `base.html:322` | `header.topbar .bar-nav { padding: 0 6px }` | 胶囊容器内距，不是块间距 |
| `base.html:434` | `.btn-sm, button.sm { padding: 6px 12px }` | 小按钮，30 = 18 + 6 + 6（height 由 `:676` 给，`box-sizing: border-box` 在 `:16`） |
| `base.html:473` / `:476` | `th` / `td { padding: 6px 8px; line-height: 18px }` | 表格唯一密度 30，注释在 `:469` |
| `base.html:501` | `.seg a, .seg button { padding: 6px 16px }` | 分段控件 30 = 18 + 6 + 6 |
| `workhub-modules.css:510` | `.wh-table td { padding: 6px 8px }` | 表格密度，同上 |
| `workhub-modules.css:620` | 模块徽章 `padding: 6px 12px` | 组件规格 |
| `workhub-collab.css:378` | `.collab-more { padding: 6px 12px }` | 小按钮 |

### 一处要界面判断

`app/workhub/static/workhub-modules.css:420` 的 `.wh-input { padding: 6px 8px }`：

- 对 `input.wh-input` / `select.wh-input` 是**死值**（被 base `:443` 压掉）；
- 对 `textarea.wh-input` **生效**（base `:444` 特异性 0,0,1 低于 `.wh-input` 的 0,1,0），于是模块里的多行输入是 6/8，外壳里的 textarea 是 12/12，两处不一致。要么让模块 textarea 也走 12，要么显式写清楚为什么不同。

## 三、`base.html:78` 与文档打不打架

**不打架，因为它不参与计算。** 依据行号：

- `app/workhub/templates/base.html:16` —— `* { box-sizing: border-box }`，所以高度不是靠 padding 凑出来的；
- `app/workhub/templates/base.html:443` —— `input:not([type="checkbox"]):not([type="radio"]), select { height: 30px; padding: 0 12px }`，特异性 0,1,1 高于 `:78` 的 0,0,1；
- `app/workhub/templates/base.html:444` —— `textarea { min-height: 120px; padding: 12px 12px }`，同特异性但更靠后；
- `app/workhub/templates/base.html:691` —— `td input, td select, td textarea { height: 32px; padding: 0 12px }`；
- `docs/design/design-system-v1.md:81` —— 「控件基准线 30…高度一律靠 height，不靠 padding 凑」。

结论：`:78` 的 `padding: 6px 8px` 一条都落不到实际控件上，**是死声明**。建议界面把 `padding` 删掉（`border` / `border-radius` / `font-size` / `background` / `color` 保留），避免下一个人把它当口径。

## 四、`.diff-list` 是死选择器

- 样式：`app/workhub/templates/base.html:168` 的 `.diff-list`、`:170` 的 `.diff-list li`；
- 全仓 grep：**没有任何模板输出 `diff-list`**；
- 审核卡实际渲染的是 `app/workhub/templates/reviews.html:58` 的 `div.diff-row`（内部 `.diff-sev` / `.diff-area` / `.diff-body` / `.diff-title` / `.diff-change` / `.diff-why2`），样式在 `base.html:529-536`：`.diff-row { display: flex; gap: 12px; padding: 12px 0; border-top: … }`；
- 审核卡真正用到的头部是 `.diff-head`（`base.html:167`，`margin: 0 0 8px`）。

所以界面把 `.diff-list` 的 `gap` 从 6 改成 8 **在页面上看不到任何变化**。建议：删掉这两条死规则；如果审核卡改动行的间距要验，验 `.diff-row` 的 `gap`（已经是 12，属「元素与元素 12」档）与 `.diff-head` 的 `margin`。

## 五、两条真渲染覆盖（新增 `tests/test_spacing_sweep.py`）

1. `test_an_evidence_link_renders_with_its_row_gap` —— `render_interface()` 渲染 `evidence_gallery` 且 `f_url` 有值，断言输出里真有 `<a class="wh-link" …>`（带 `wh-icon-external`），再解析 `workhub-modules.css` 断言 `.wh-link` 的 `gap` 与 `margin-top` 都是 `8px`。
2. `test_the_evidence_row_disappears_without_a_link` —— `f_url` 为空时一个 `wh-link` 都没有（防空跑）。
3. `test_a_review_card_with_changes_renders_its_change_rows`（`@pytest.mark.db`）—— SQL 插 v1 active → 真实表单建 v2（删掉「等面料」）→ 提交审核 → DESIGN001 GET `/reviews`，断言「这一版改了什么」、`class="diff-row"`、`class="diff-head"`、「等面料」都在，再解析 `base.html` 的 `<style>` 断言 `.diff-head { margin: 0 0 8px }`、`.diff-row { gap: 12px }`。
4. `test_no_template_emits_the_old_diff_list_selector` —— 扫 `templates/**/*.html`（先剥 `<style>` 块），一旦有人把 `diff-list` 写回模板就红，并提示「先给这条选择器补间距断言」。

变异验证（改后逐字还原，工作区干净）：

| 变异 | 结果 |
| --- | --- |
| `workhub-modules.css` 的 `.wh-link { gap }` 改回 `6px` | 只有 `test_an_evidence_link_renders_with_its_row_gap` 红（`test_module_css_tokens.py` 28 条全绿——它只锁 `margin-top`） |
| `base.html` 的 `.diff-head` 改成 `margin: 0 0 6px` | 只有 `test_a_review_card_with_changes_renders_its_change_rows` 红 |

## 六、顺带修的一处（不是界面问题，是我这边的断言过时）

界面 `9e7378a` 把静态引用改成 `{{ static_url('wh-popover.js') }}`，`tests/test_popover_contract.py:138-146` 里 `head.index("/static/wh-popover.js")` 于是抛 `ValueError: substring not found`。改成 `head.index("static_url('wh-popover.js')")`，顺序语义不变（载体在客户端之前），7 条全绿。

## 七、布局用例偶发假红：登录 cookie 竞态（已修）

现象：三个布局用例单独跑有时过、连跑必红一条；`/board`、`/progress` 有数，`/reports`、`/settings` 报 `{'error': 'missing shell elements'}` 或全 None。取证看到那些页面的地址是 `…/login?next=/reports`，正文是登录页——**不是布局坏了，是量到了登录页**。

根因：`/login?token=` 是 302 到落地页，会话 cookie 种在那条 302 响应上；浏览器把 cookie 提交进 jar 是异步的，紧接着 `goto` 下一页偶尔赶在它前面，服务端就按未登录处理。

修法（`scripts/ego-measure.mjs` + `tests/layout_browser.py`）：

- 驱动新增配置键 `login`：登录段最多重试 3 次，每次先 `Network.getAllCookies` 轮询等目标主机上真的出现会话 cookie（25×100ms），再断言落地页有 `.app-frame` 与 `header.topbar`；
- 逐页兜底：某一页量到的没有外壳（被弹回登录页）就重新登录一次再走这一页，仍不行才报错，错误信息是「每一页都要登录：<path>」而不是一堆 None；
- 三个用例改成「登录单独传 `login=`、`paths` 只放被测页」（原来是把 `/login?token=…` 塞进 `paths` 当第一页，靠它的 302 落地页顺带量一页，语义含混）。

验证：三个用例连跑 **3 遍 3 passed**（45.29s / 56.96s / 45.27s）。

## 八、验收数字

| 机器状态 | 结果 |
| --- | --- |
| 真库（55433） | **792 passed / 0 skipped / 0 failed（185.42s）** |
| 指向不存在的库 | **635 passed / 157 skipped** |

## 九、给界面的清单（都不在我写区，我没动）

1. `base.html:76`、`:78`、`:91`、`:108` 四条 `padding: 6px …` 是死声明，建议删（`:78` 只删 padding 部分）。
2. `workhub-modules.css:420` 的 `.wh-input { padding: 6px 8px }`：对 input/select 死值，对 `textarea.wh-input` 生效（6/8 vs 外壳的 12/12），要不要统一请判。
3. `base.html:168`、`:170` 的 `.diff-list` / `.diff-list li` 是死选择器，建议删；审核卡改动行的间距应验 `.diff-row` 的 `gap`。
4. 其余 12 处 `6px`（表格密度、胶囊/分段 30、徽章内距、命中区）有依据，建议保留。
