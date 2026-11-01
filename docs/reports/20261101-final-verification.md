# 终验记录（2026-11-01）

前提：HEAD `3296808`（「同一份聚合喂三处，那个数三处一字不差」），工作区只剩别人的 `M AGENTS.md`，无未提交的测试改动。
三件套：全量 pytest（真库、看 skip 数）+ 开源自检 + 三档截图。

## 1. 全量 pytest（真库 55433）

```
777 passed / 0 failed / 0 skipped（209.70s）
```

- 树：净树 `3296808`；库：开发库 `55433`（`.env` 的 `OAMS_DATABASE_URL`）。
- `0 skipped` 是验收口径：本机有库时不许靠 skip 撑绿。
- OAMS后端 在 `3296808` 独立复跑同数（777/0/0），两边一致。

## 2. 开源自检（scripts/opensource-check.sh）

```
分组合计：现行文件 0 处（必须 0）· docs/reports/ 历史 94 处（重写后必须 0）
结论：4 项 FAIL（现行文件 0 处；重写后历史也要归零）
exit=1
```

现行那半已达「必须 0」；4 项 FAIL 的构成：

| 项 | 现状 | 说明 |
| --- | --- | --- |
| 3 个被跟踪文件 >200KB | FAIL | 需人工确认（大文件不是泄露，是体积门槛） |
| 口令/凭据 | 现行 0 · 历史 4 | 历史在 `docs/reports/` |
| 内网地址/主机 | 现行 0 · 历史 1 | 同上 |
| 客户名/真主机 | 现行 0 · 历史 89 | 同上 |

历史 94 处全部落在 `docs/reports/`，按发布清单 §3 该目录整体剥出公开仓；剥出后这组改为「历史未验」而不是「历史 0 处」（`8b2eacf` 的防护，`[SKIP]` + exit 2）。
完整输出：`/tmp/oams-check.txt`。

## 3. 三档（1440 / 1024 / 768）

```
✓ 12 栅格：15 页次三档都不横向滚动、无越界元素
exit=0
```

- 命令：`ego-browser nodejs < scripts/ego-grid-check.mjs`（脚本自起服务、不占演示站 8000，连 `.env` 的开发库 55433）。
- 页：`home`、`board`、`progress`、`reviews`、`settings` × 三档 = 15 页次。
- 断言：`documentElement.scrollWidth === clientWidth`、`offenders` 为空。
- 截图：`assets/screenshots/grid/{1440,1024,768}-{home,board,progress,reviews,settings}.png`。

## 未验 / 已知缺口

1. **演示库是否换中性数据**：等老大点头，本轮未动（演示站 8000 连 55460）。
2. **`rank_list` 空态**：`rank.*` 聚合键全仓无生产者（`rank_rows()` 是唯一读方、`render.py:626` 只拼前缀），真实页面上恒空态。负责人定「不造生产者、保留空态、规范里标暂不可用」——规范标注是文档侧的活。
3. **历史 94 处的归零**：靠正式重写工程（`git filter-repo` 那套），不在测试侧；剥出后必须看到 `[SKIP] 历史未验` 且 exit≠0，不许打成「全部通过」。
