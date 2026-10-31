# 汇总两套口径：测试侧改动与变异验证（2026-11-01）

后端 `8b41b1c` 把「部门一面 / 公司一面」拆成两套口径后，`tests/test_entry_rollup.py`
16 条红。本文件记录怎么改的、每条断言钉的是什么、以及变异验证的真实红数。

## 一、口径（代码依据）

| 面 | 谓词 | 状态取值 | 代码 |
| --- | --- | --- | --- |
| 部门页 / 部门面板 | `e.status_entry = 'active' AND e.entry_mode = 'live'` | `counted` / `counted_unlinked` / `draft` / `retracted` | `app/oams/api.py:967` `DEPARTMENT_ROLLUP_PREDICATE`、`:974` `DEPARTMENT_ROLLUP_STATE_SQL` |
| 公司汇总 | 再加 `e.work_item_id IS NOT NULL` | `rolled` / `unlinked` / `draft` / `retracted` | `app/oams/api.py:936` `ROLLUP_PREDICATE`、`:940` `ROLLUP_STATE_SQL` |

`page_entries()` 每行同时带 `rollup_state`（部门面）与 `feeds_company`（进不进公司数），
所以「在本部门算数」和「进公司汇总」这两件事在同一行里是分开说的。

## 二、16 条红怎么改的

1. **状态改名**（`test_each_broken_condition_gets_its_own_state`、
   `test_entry_state_counts_matches_the_rows`、两个 `build_department_aggregates`）：
   `rolled/unlinked` → `counted/counted_unlinked`；`test_..._counts_the_three_states`
   改名 `..._counts_the_four_states`。顺带补 `feeds_company` 断言，把两种「算数」分开钉住。
2. **未关联条目**（原 `test_unlinked_entry_does_not_reach_the_sum`）：语义反了，改成
   `test_unlinked_entry_counts_here_but_not_in_the_company_number`，一次断言两面：
   部门 297 / 4 行，公司 200 / 3 行。
3. **关联动作**（原 `test_an_entry_can_be_linked_and_then_it_counts`）：改名
   `test_linking_an_entry_moves_it_into_the_company_number_not_the_department_one`。
   旧断言的潜台词是「关联才让数字成真」（部门数 200→297）；现在关联只把这行送进公司数，
   部门数全程 297。三步都比对两套数：关联前、关联后、取消关联后。
4. **算术期望按行数重算**：count 3、sum 297、avg 297/4、两页合算 377 与 377/6、
   并集 3、`test_archived_page_still_does_not_count_even_beside_a_live_one` 里新增的
   第二条页是 **active**，它的 30 要计入（327），被排除的是夹具里那个 **archived**
   页——断言同时核 `pages` 名单，别把「归档页不进」和「30 不进」搅在一起。
5. **97 这个值在三条异常行里重复**（unlinked / draft / retracted 都是 97），所以
   「不该进」的断言从按 `progress_value` 判改成按 `entry_id` 判，否则断言会在
   错误的行上通过。

> 自查（写在这儿的错误也记下）：我一度把 `297 + 30` 当成「归档页的 30 被错算进来」，
> 其实插入的第二条页默认就是 `active`，30 本该计入；被排除的是夹具里的 `archived` 页。
> 断言值是对的，是**注释写反了**，已改成「新加的这条是 active 页，它的 30 要计入」，
> 并补一句「归档页不在聚合名单里」。

## 三、顺带补的覆盖（后端这笔新增能力原来一条用例都没有）

`api.EXTRA_AGGREGATE_COLUMNS = ("amount",)`：金额这类没有独立列的标准字段落在
`extra` 里，也要能 sum / avg。新增三条：

- `test_a_field_without_its_own_column_still_sums_from_extra`：`"120.50"` 字符串也按
  数字读，`+80` = 200.5；avg 100.25。
- `test_a_non_numeric_amount_is_skipped_not_counted_as_zero`：`"待定"` 跳过而不是当 0
  （当 0 会把部门总和悄悄拉低且没人看得见）。
- `test_a_page_whose_amounts_are_all_unreadable_has_no_total`：一条都读不出时给
  「没有值」而不是 0——0 会被当成真结论。

## 四、变异验证（真实红数）

在 `b37c850` 的临时 worktree `/tmp/oams-mut` 里逐项打变异、跑完即还原：

| # | 变异 | 该红 | 实际红 | 说明 |
| --- | --- | --- | --- | --- |
| A | 部门谓词加回 `AND e.work_item_id IS NOT NULL` | 部门数相关的都该红 | **13** | 算术、面板、关联、两页合算全线报警 |
| B | 公司谓词去掉 `AND e.work_item_id IS NOT NULL` | 公司面 5-6 条 | **6** | 含 `test_rollup_predicate_names_exactly_the_three_conditions` |
| C | `_column_value` 不再读 `extra` | 3 条金额用例 | **2** | 第三条（全读不出 → None）被下面 D 的情形覆盖，见下 |
| D | `if not numbers: return None` → `return 0`（**只改一处**） | 1 | **0** | 被另一份重复实现掩盖 |
| D2 | 同上，**两处都改** | 1 | **1** | `test_a_page_whose_amounts_are_all_unreadable_has_no_total` |

D 与 D2 的差别是个真问题：`_aggregate_value`（`app/oams/api.py:1149` 起，单页）与
`_combine_pages`（`:1180` 起，多页）**各自实现了一遍** sum / avg / count_distinct /
「没有数就是 None」。只改一处时行为不变，所以单点变异看不见——两份实现会漂移。
建议后端让 `_combine_pages` 复用 `_aggregate_value`（或反过来），把算术收成一份。

**注意**：`b37c850` 的提交信息里写的变异数是「6 / 3 / 3」，那是提笔时还没真跑，
实际是 **13 / 6 / 2(+1)**；共享分支不许 amend，所以更正记在这里。

## 五、验收

- 净树（worktree `b37c850`，只含已提交内容）：`pytest -q` → **731 passed / 0 failed / 0 skipped**。
- 主树当时还有别人未提交的 `app/oams/*.py`、`data/neutral-demo-*.json`，所以主树上的
  数不算数，一律以净树为准（沿用既有口径）。
- 无库档（`OAMS_DATABASE_URL` 指向 127.0.0.1:1）：`569 passed / 158 skipped` 形态不变。
