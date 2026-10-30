# 跨天日期分隔提为通用件（B2 批）

> 一句话：协作室那条「10月25日」横线不再只属于协作室，Figma 在 B2 基础件、代码在 `workhub-modules.css` 里各有一份通用实现，两边取同一套 `--wh-*` 令牌。

## 1. 起因与口径

负责人派活（原话）：「跨天日期分隔条（协作室里那条『2026-10-30』的横线）要提成**通用件**，不再只服务协作室。」

口径两条：

1. 这一件要同时长在**模块层**与**协作室消息区**，所以只能取 `.wh-interface` 那套 `--wh-*`，**不许借外壳的 `--bg / --ink`**（§3.2 两套变量不许混用）。
2. 我这一批只做到「共用层有这个件」为止；`workhub-collab.css` 里现有实现**不动**（后端写区），由后端改成引用这个类。

## 2. Figma

| 位置 | 节点 | 结果 |
| --- | --- | --- |
| 协作室原件 | `172:11526` | 保留待改实例，不再新增第三份 |
| B2 `GROUP · 基础件` `251:15190` → `Grid · 基础件` `251:15192` | 板 `256:15287` | 新增板（板标题 + 板说明 + 组件），第 6 个孩子 |
| 组件 | `256:15292` | `400×17` → **`704×17`**（与模块层内容宽同档）；两段线 `FILL`，实例拉宽即铺满 |
| description | — | 「跨天日期分隔 · 通用件（协作室与模块层共用）…代码：`.wh-date-divider`…请勿在 B4 里再复制一份」 |

B2 高度不变（板在定高网格里，`5917` 未动）。

## 3. 代码

`app/workhub/static/workhub-modules.css`

```css
.wh-date-divider {
  display: flex;
  align-items: center;
  gap: 8px;
  margin: 16px 0;
  font-size: 12px;
  line-height: 17px;
  color: var(--wh-muted);
  white-space: nowrap;
}
.wh-date-divider::before,
.wh-date-divider::after {
  content: "";
  flex: 1 1 0;
  min-width: 8px;
  height: 1px;
  background: var(--wh-line);
}
.wh-date-divider:first-child { margin-top: 0; }
```

用法：`<div class="wh-date-divider">2026年10月30日</div>`（内容就是日期文字，两侧线由伪元素画，不需要额外 span）。

**令牌作用域**：令牌块的选择器由 `.wh-interface` 扩成 `.wh-interface, .wh-date-divider`。原因是协作室消息区不一定包在 `.wh-interface` 里，而这一件现在两处都要用；把作用域复制到本件自身，是最省事又不必借外壳变量的做法（自定义属性只是声明，不改这个节点的版式）。

用量：行内 8（线↔字）、块间 16、字号 12 / 行高 17 —— 都在档内。

## 4. 验证

| 项 | 命令 / 做法 | 结果 |
| --- | --- | --- |
| 单测 | `.venv/bin/python -m pytest tests/test_render_modules.py tests/test_render_interface.py -q` | 227 passed |
| 全量 | `WORKHUB_DATABASE_URL=… .venv/bin/python -m pytest -q` | 见 §5 |
| 几何（ego） | 三档 1440 / 1024 / 768，量 `.wh-date-divider` 计算值 | 704 / 320 两档容器内均铺满、高 17、`::before` 背景 `rgb(229,229,229)`、字色 `rgb(115,115,115)`、`font-size:12px`、`gap:8px`、`margin-top:16px`、无溢出 |
| 无横向滚动 | `document.documentElement.scrollWidth === clientWidth` | 三档全相等 |
| 作用域自证 | 往 `body` 直接塞一个 `.wh-date-divider`（不在 `.wh-interface` 内） | `closest('.wh-interface') === null` 时颜色仍是 `#737373` / `#E5E5E5`，说明令牌自行解析 |
| 截图 | `assets/screenshots/b2-date-divider/{1440,1024,768}.png`（不入库） | 已核 |

## 5. 全量测试

- 全量 `pytest`：**723 passed / 0 skipped / 0 failed**（live 库）。
- 两文件：227 passed。

## 6. 没做的和原因

- **没动 `workhub-collab.css`**：后端写区，现有日期分隔实现由后端改成引用 `.wh-date-divider`；我这边只保证共用层有这个类。
- **没删除 B4 `172:11526`**：B4 里那张拼装稿还在用实例，等后端切完再清。
- **没做「今天 / 昨天」这类相对日期文案**：组件只画分隔，文案由调用方给（协作室传 `10月25日`，模块层可以传 `2026年10月30日`），避免把展示逻辑塞进样式层。

## 7. 文档改哪几行

- `docs/design/design-system-v1.md:210`：组件清单里 `172:11526` 标注「已上提为通用件 `256:15292`，此处保留待改实例」。
- `docs/design/design-system-v1.md:244`：协作室「日期分隔只在跨天处插」那条改成指向 `256:15292` + `.wh-date-divider`，写明别在 `workhub-collab.css` 里再写一份。
- `docs/design/design-system-v1.md` §8.2 新增一条记录（含复核方式）。
- `docs/design/figma-workspace-rules.md:138`：板 `256:15287` 那行改成 `704×17` + 通用件 + 代码类。
