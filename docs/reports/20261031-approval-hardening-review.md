# 审核收口两笔：变异审查报告（2026-10-31）

审查对象：`f520c88`（手写章要认人）、`74fb4be`（跨部门 `based_on` 入口），共 14 条新用例。
审查方式：在 HEAD（`74fb4be`）的临时 worktree 里改实现、看红，改完即弃；主树未动。

## 一、净树验收

| 机器状态 | 命令 | 结果 |
| --- | --- | --- |
| 真库（55433） | `WORKHUB_DATABASE_URL=…:55433/workhub PYTHONPATH=app .venv/bin/python -m pytest -q` | **778 passed / 0 skipped / 0 failed（206s）** |
| 不连库 | 同上，地址改成 `…:1/none` | 625 passed / 153 skipped |

后端报的 778 / 0 skipped 对得上。`/setup/interfaces` 的公开页拒绝实测可读：回 303 + `error=` +
「recorded approval must name an active member: reviewed_by '王二' is not an employee code in
this company」，不是 500（`tests/test_setup_signer_check.py:108` 在净树上绿）。

## 二、变异逐条（他报的红数 / 实际红数）

| # | 变异 | 他报 | 实际 | 结论 |
| --- | --- | --- | --- | --- |
| A | `descriptor._stranger_signature` 直接 `return None` | 4 红（descriptor 2 / plugin 1 / setup 1） | **4 红**，逐条就是这四条 | 对得上 |
| B | 新建页去掉 `based_on` 入口（`if wanted:` → `if False:`） | 3 红 / 1 绿 | **3 红 / 1 绿** | 对得上；绿的是 `test_the_new_page_form_offers_the_other_departments_public_page`，走 `_basis_pages` 另一条路，本来不该红 |
| C | `/setup` 把 `signer_id` 换成调用者的 `principal["member_id"]`（谁上传记谁签的） | — | **0 红** | **没钉住**，见 F1 |
| E | `_active_employee_codes` 去掉 `employment_status = 'active'` | — | **0 红（全量 778 条一条不红）** | **没钉住**，见 F2 |
| F | `_basis_pages` 改成列出所有部门的页（含你看不见的） | — | **1 红**，红在 `tests/test_cross_department_review.py:171` 的 `"人事部内部名单" not in response.text` | 那条断言承重 |

A 的具体四条（供他核对）：
`test_a_hand_written_signature_must_name_somebody_who_works_here`、
`test_an_unverifiable_name_is_not_reported_as_verified_offline`、
`test_a_name_nobody_recognises_is_refused_when_the_list_is_known`、
`test_setup_refuses_a_stamp_signed_by_somebody_who_does_not_work_here`。

## 三、两条「该红没红」

### F1 `/setup` 写进行里的签字人没有被断言

`app/workhub/web.py` 的 `setup_create_interface` 里，那一笔 500 修复的核心是把文件里那个
**被验过的章**落到行上：

```python
signer_id = (_member_id_for_code(conn, signer_code)
             if isinstance(signer_code, str) and signer_code else None)
…
             principal["member_id"], principal["member_id"],
             signer_id, review.get("reviewed_at") or None)).fetchone()
```

`tests/test_setup_signer_check.py:117` 那条（`test_setup_accepts_a_stamp_signed_by_a_real_employee`）
虽然 `SELECT status, reviewed_by`，但只断言了 `row["status"] == "active"`——`reviewed_by` 取了却
没用。把 `signer_id` 换成 `principal["member_id"]`（「谁上传就记谁签的」，正好是这个功能要防的
那种冒充），两条 setup 用例**全绿**。

建议补：

```python
assert row["reviewed_by"] == desk["conn"].execute(
    "SELECT member_id FROM workhub.workforce_members WHERE employee_code = %s",
    (ADMIN,)).fetchone()["member_id"]
```

`reviewed_at` 同理：现在是 `review.get("reviewed_at")`，但没有任何断言确认行上的时间等于文件里
那个时间（写成 `now()` 也不会红）。

### F2 「在职」两个字没人看

`_active_employee_codes()` 的过滤条件是
`WHERE employment_status = 'active' AND employee_code IS NOT NULL`。把 `employment_status = 'active'`
删掉，**全量 778 条一条不红**：种子库里没有离职成员，也没有任何用例造一个「离职的人签的章」。

这正是这条规则的另一半——「签字人得是**在职**员工」。建议在 `tests/test_setup_signer_check.py`
的夹具里加一个 `employment_status = 'left'` 的成员（有工号、能解析到 member_id），让他签章，
断言被拒且理由是 `must name an active member`。加了之后 F1 的变异（改回调用者）仍然应该红，
两个变异一起锁住这条路径。

## 四、小结

- 两笔的主体行为**真被钉住了**：认人那段拆掉正好 4 条红，跨部门入口拆掉正好 3 条红，都跟后端
  自报的数字一致，不是空跑。
- 缺口都在「写进库之后长什么样」这一层：`/setup` 落行时签字人是谁、时间是不是文件里那个，
  以及「在职」这个限定词。用例停在「没报错、状态是 active」，没走到「行上那个人对不对」。
