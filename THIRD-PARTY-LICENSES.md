# 第三方组件与许可证

本文件列出本项目随仓库分发的第三方代码，以及运行/开发依赖的许可证。

> 本文件是清单，不是法律意见。正式发布前请律师复核。

## 一、随仓库分发的第三方代码

### htmx 1.9.12 · 0BSD

- 文件：`app/oams/static/vendor/htmx.min.js`
- 版本：**1.9.12**（文件内 `version:"1.9.12"`）
- 许可证：**0BSD（Zero-Clause BSD）**
- 来源：<https://unpkg.com/htmx.org@1.9.12/>（上游仓库 <https://github.com/bigskysoftware/htmx>，标签 `v1.9.12`）
- 说明：仓库里的这个文件**没有随带许可文本**，所以把上游 `LICENSE` 原文抄录于此。上游该文件本身不含版权人一行。

原文（逐字抄录自 htmx 1.9.12 的 `LICENSE`）：

```text
Zero-Clause BSD
=============

Permission to use, copy, modify, and/or distribute this software for
any purpose with or without fee is hereby granted.

THE SOFTWARE IS PROVIDED “AS IS” AND THE AUTHOR DISCLAIMS ALL
WARRANTIES WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES
OF MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE
FOR ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY
DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN
AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT
OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
```

0BSD 不要求保留版权声明，也不要求衍生作品同样开源；与 AGPL-3.0 兼容。

### Lucide 图标（lucide-static 1.94.0）· ISC（部分图标源自 Feather，MIT）

- 文件：`rust/src/server/shell.rs` 中的线性图标路径（`rail_icon` / `icon_svg`）
- 来源：<https://unpkg.com/lucide-static@1.94.0/icons/>（上游仓库 <https://github.com/lucide-icons/lucide>，`lucide-static@1.94.0`）
- 说明：仅内嵌 24×24 线性图标的 SVG 路径片段，不引入字体、脚本或外部网络请求；组织图标实际绘制样式为统一外层 SVG 的 `stroke-width="1.7"`、圆角端点、`currentColor`。上游许可原文如下。

```text
ISC License

Copyright (c) 2026 Lucide Icons and Contributors

Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted, provided that the above
copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

---

The following Lucide icons are derived from the Feather project:

airplay, alert-circle, alert-octagon, alert-triangle, aperture, arrow-down-circle, arrow-down-left, arrow-down-right, arrow-down, arrow-left-circle, arrow-left, arrow-right-circle, arrow-right, arrow-up-circle, arrow-up-left, arrow-up-right, arrow-up, at-sign, calendar, cast, check, chevron-down, chevron-left, chevron-right, chevron-up, chevrons-down, chevrons-left, chevrons-right, chevrons-up, circle, clipboard, clock, code, columns, command, compass, corner-down-left, corner-down-right, corner-left-down, corner-left-up, corner-right-down, corner-right-up, corner-up-left, corner-up-right, crosshair, database, divide-circle, divide-square, dollar-sign, download, external-link, feather, frown, hash, headphones, help-circle, info, italic, key, layout, life-buoy, link-2, link, loader, lock, log-in, log-out, maximize, meh, minimize, minimize-2, minus-circle, minus-square, minus, monitor, moon, more-horizontal, more-vertical, move, music, navigation-2, navigation, octagon, pause-circle, percent, plus-circle, plus-square, plus, power, radio, rss, search, server, share, shopping-bag, sidebar, smartphone, smile, square, table-2, tablet, target, terminal, trash-2, trash, triangle, tv, type, upload, x-circle, x-octagon, x-square, x, zoom-in, zoom-out

The MIT License (MIT) (for the icons listed above)

Copyright (c) 2013-present Cole Bemis

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## 二、运行依赖

| 包 | 声明范围（`pyproject.toml`） | 验证版本 | 许可证 |
|---|---|---|---|
| fastapi | `>=0.115,<1` | 0.142.4 | MIT |
| uvicorn[standard] | `>=0.34,<1` | 0.54.0 | BSD-3-Clause |
| psycopg[binary,pool] | `>=3.2,<4` | psycopg 3.3.6 / psycopg-binary 3.3.6 / psycopg-pool 3.3.3 | **LGPL-3.0-only** |
| pydantic-settings | `>=2.7,<3` | 2.15.0 | MIT |
| jinja2 | `>=3.1,<4` | 3.1.6 | BSD（上游 classifier 写「BSD License」） |
| python-multipart | `>=0.0.20` | 0.0.32 | Apache-2.0 |
| pyyaml | `>=6,<7` | 6.0.3 | MIT |
| mcp | `>=2.3,<3` | 2.3.0 | MIT |

「验证版本」取自仓库 `uv.lock`；`uv.lock` 未覆盖的包（jinja2、python-multipart、mcp）取本机已安装版本。许可证以各包 `*.dist-info/METADATA` 的 `License-Expression` 字段为准，没有该字段的取其 `Classifier: License ::` 行。

## 三、开发依赖

| 包 | 声明范围 | 验证版本 | 许可证 |
|---|---|---|---|
| pytest | `>=8,<10` | 9.1.1 | MIT |
| httpx | `>=0.27,<1` | 0.28.1 | BSD-3-Clause |

开发依赖不随发布产物分发。

## 四、结论

- **没有 GPL / AGPL 强传染依赖**：运行与开发依赖里没有 GPL 或 AGPL 授权者。
- **psycopg 系列是 LGPL-3.0-only**（弱传染，属 GPL 家族）。它作为**未修改的库被 import 使用**，不要求本项目公开源码；本项目对它的使用方式是动态链接式的库调用，符合 LGPL 的条件。
- **LGPLv3 与 AGPLv3 可以共存**：LGPLv3 明确允许把作品按 GPLv3（进而 AGPLv3）分发，两者之间不存在冲突。
- 商业授权**不改变**这些第三方组件的授权条件：买商业授权得到的是本项目代码的闭源使用许可，第三方组件仍按上表的许可证约束。
