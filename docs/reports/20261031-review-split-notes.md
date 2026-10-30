# 审核分家：四条旧 e2e 为什么红、补了什么、审计里记了什么

- 谁要的：Workhub负责人（「补上代审之后 4 条 e2e 转绿这件事，说清是哪 4 条、原来为什么红」）
- 对应提交：`5cff622`（审核分两级）、本文件同批提交（审计补 `stage`）
- 结论：四条旧用例红的原因不是 csrf 解析、也不是演示站跑旧代码，而是方案 §2 的「部门里除了作者再没有别人能初审时，平台代签第一级」没实现。

## 原来为什么红

平台管理员（ADMIN001）有 `workforce.interfaces/review`，但 `active_org_unit_ids` 只有它自己所在的「公司」一个组织，不含「设计部」。旧实现里部门初审只认「页面所属组织在我的范围内」，于是平台看这一类页面时只落在只读的「别处还在等初审」表里 —— 那一段没有表单，用例跑 `csrf_of(queue)` 时正则匹配 `name="csrf"` 拿到 `None`，报 `AttributeError: 'NoneType' object has no attribute 'group'`。

也就是说：**红的是「平台对部门一级无路可走」这个产品缺口**，只是它以一条读不到令牌的断言露了出来。

## 四条用例

| 用例 | 原来的失败点 |
|---|---|
| `tests/test_page_review_flow.py` | 平台在 `/reviews` 取不到 csrf（队列里没有可动的一页） |
| `tests/test_withdraw_review.py` | 同上，撤回前要先由别人批过一次 |
| `tests/test_review_permission.py` | 同上，且该用例用 DESIGN001 既建页又审，撞上作者回避 |
| `tests/test_review_versions.py` | 同上，同样一人既写又审 |

## 补的规则

部门里**除了作者之外**再没有别的初审人时，平台可以代签第一级：

- 判定只看这一件事（`_stands_in`），有一定写着更明确：作者本人不算「别人」，否则唯一审员又是作者时那一页永远发不出去；
- 页面上标「平台代审」，文案写明这一票是平台代签；
- 有别人能审的时候**不**代签 —— 那是抢部门的活，不是救场（`test_the_platform_stands_in_only_when_the_department_has_nobody_left` 锁住两边）。

## 审计里记了什么

`interface.approved` 的 `after_state`：

```json
{"to": "active", "version_no": 1, "stage": "department", "acting": "company_proxy", "changes": 3}
```

- `actor_member_id` = 真正点击的那个人（代签时是平台的账号，不是部门负责人）；
- `stage` = 这一票签的是哪一级（部门 / 公司），不再靠 `acting` 反推；
- `acting` = `company_proxy` 表示这不是部门自己的签名。

`interface.review_stage_passed`（部门通过、转公司终审那一趟）同样带 `"stage": "department"`。

## 测试数据的改动

`tests/test_review_permission.py` 需要一个「不是审核员的人建页、审核员来批」的组合，而种子库里设计部只有一个岗位持有人。用例内临时给 MVP1001 插一条 `DESIGN_LEAD` 的 concurrent 席位，结束时删掉 —— 改的是测试数据，不是放宽作者回避；用例里写了注释说明这一点。

## 验证

- `pytest tests/test_page_review_flow.py tests/test_withdraw_review.py tests/test_review_permission.py tests/test_review_versions.py tests/test_review_stages.py` → 31 passed
- 全量真库 `pytest -q` → 758 passed / 0 skipped（`5cff622` 时测得）
