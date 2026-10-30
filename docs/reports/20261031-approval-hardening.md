# 批准收口与跨部门入口：手写的章要认人，借别人的页面要升到公司

- **谁要的**：Workhub负责人（m00730），两笔各自提交；写区边界见 m00884。
- **范围**：第一笔 `app/workhub/descriptor.py`、`plugin_cli.py`、`web.py`（`/setup/interfaces` 与启用那一票）；第二笔 `app/workhub/web.py`（`based_on` 入口）与 `templates/department_new_page.html`。新增 `tests/test_plugin_signer.py`、`tests/test_setup_signer_check.py`、`tests/test_cross_department_review.py`。
- **结论**：手写 JSON 自带的章现在要过两道——形状对，而且 `reviewed_by` 必须是**库内在职成员工号**；离线那条门拿不到名单，就明说「这一条没验」，不假装验过。跨部门的 `based_on` 打通了，借别的部门的页起手，部门初审过了**不上线**，`review_stage` 翻成 company，平台终审过完才 active。

## 一、手写批准收口（第一笔）

### 问题

上一轮把批准改成了「启用时系统盖章」，但「没有审核也要上线」还留着两条口子：`/setup/interfaces`（管理员直建 active）与 `workhub plugin check`（离线自检）。这两条口子读的是文件里自带的 `meta.review`，于是**谁都能自己写一个 `reviewed_by: 张三` 把章贴上**，系统只是照着念。

### 做法

`descriptor.recorded_approval_gaps()` 保持一套口径，多一个可选名单：

- `known_employee_codes` 给了名单 → `reviewed_by` 不在名单里算缺口：`recorded approval must name an active member: reviewed_by '王二' is not an employee code in this company`；
- 给了空集合 → 同样算缺口（「谁都不在职」和「这人不在职」是一个结论）；
- 给 `None` → 不判，这是离线门，报告里必须写清「这一条没验」。

`validate_descriptor(..., known_employee_codes=...)` 只是把名单透传下去，没有第二套规则。

两处调用者各自按自己的处境给名单：

| 调用点 | 名单从哪来 | 判不了时 |
|---|---|---|
| `/setup/interfaces` | `workhub.workforce_members` 里 `employment_status='active'` 的工号 | 不适用（连着库） |
| `workhub plugin check --database` | 同上 | 连不上库 → stderr 报错、退出码 2 |
| `workhub plugin check`（不带 `--database`） | `None` | 报告尾部写「没验的一条：…加 `--database` 再跑一次」 |

### 顺手补掉的一个真 bug

`/setup/interfaces` 插入公开页时**从来没写过 `reviewed_by` / `reviewed_at` 两列**，而 `interfaces` 表自己的约束要求 `visibility='public'` 的行这两列非空。也就是说：一条公开页走这条路，会以 `CheckViolation` 崩成 500，而不是给一句能读的话。现在按文件里那个被验过的章把两列一起写上（工号换成 member_id，`reviewed_at` 走 `::timestamptz`）。

## 二、跨部门入口（第二笔）

### 问题

`based_on` 原来只在「本部门同 slug 的上一版」时写入，而 `review.needs_company_review(cross_department=True)` 是拿 `based_on` 指向的那一行去比部门的。两条凑在一起：跨部门这条判据**在真实使用里恒假**，公司终审那半条升级路径一次都没被走到过。

### 做法（约 40 行）

新建页多一个 `based_on` 下拉（`GET /departments/{id}/new` 传 `bases`），候选是**别的部门的、已上线的、你看得见的页**：公开页全公司可见，部门自己的页只给自己部门的人看。选择后：

1. `based_on` 指向那一页，写进库；
2. 提交审核仍进部门初审队列；
3. 部门初审通过 → 页面**不上线**，只把 `review_stage` 翻成 `company`，审计记 `interface.review_stage_passed`、`stage=department`；
4. 平台终审通过 → active，章上 `stage=company`。

三种拒绝各说一句话，且都不确认「那页存在」：

- 看不见的页 → 「这个来源页面不存在，或者不开放给你」（一句话盖住两种，分开说等于确认它存在）；
- 选自己部门上一版 → 「同一部门的上一版会自动作为基础，不用指定来源」；
- 编号不是 UUID → 「来源页面编号不对」。

## 三、两个库先查过

查询语句（原样）：

```sql
SELECT slug, status, version_no,
       descriptor->'meta'->>'visibility'  AS meta_visibility,
       descriptor->'capabilities'         AS capabilities
  FROM workhub.interfaces
 WHERE descriptor->'meta'->>'visibility' = 'public'
    OR (descriptor->'capabilities') ? 'aggregate:read:company'
 ORDER BY status, slug;
```

测试库 `postgresql://workhub:devpass@127.0.0.1:55433/workhub`（本轮开始时、全量跑之前）：

```
        slug          | status  | version_no | meta_visibility | capabilities
----------------------+---------+------------+-----------------+-----------------------------------------------
 design-sampling-vnext | pending | 7          | public          | [entries:write, entries:read:dept, workforce.reports.read]
 hq-weekly             | pending | 1          | public          | [entries:write, entries:read:dept]
(2 rows)  -- 全表 8 行，active 1
```

演示库 `postgresql://postgres:workhub_live_pw@127.0.0.1:55460/workhub`：

```
(0 rows)  -- 全表 16 行，active 3
```

两行测试库的公开页都是 `tests/test_review_stages.py` 直接写库造出来的，真实作者走不到；所以这两条不是「库里已有的公开页会炸」，而是「新规则上线后这两种页的造法变了」。

## 四、验收

全量（真库，`set -a; . ./.env; set +a; .venv/bin/python -m pytest -q`）见提交信息里的数字：0 failed / 0 skipped。

新增与改动的用例：

| 文件 | 条数 | 钉住什么 |
|---|---|---|
| `tests/test_descriptor_validation.py` | +2 | 手写的章：名单里没有则拒；拿不到名单必须报「没验」 |
| `tests/test_plugin_signer.py` | 6 | 离线口径：拒绝、真工号通过、报告写「没验的一条」、`--json` 里 `signer_verified=false`、`--database` 开关存在 |
| `tests/test_setup_signer_check.py` | 3 | `/setup/interfaces`：假工号被拒且话里带名字；真工号能上线且**行上的签字人就是章上那个人**（不是点按钮的人）、`reviewed_at` 用的是文件里那个时间；已离职的人签章被拒 |
| `tests/test_cross_department_review.py` | 4 | 选择里只有看得见的页；选完 `based_on` 落库；部门过 → pending+company；平台过 → active+`stage=company`；看不见的页与自家上一版各一句拒绝 |
| `tests/test_activation_stage.py` | 2 | 启用时行上记实际签的那一级：平台终审启用 → 行 `review_stage='company'`；部门点通过直接启用 → 行 `review_stage='department'`。两条都同时核描述符 `meta.review.stage` 与审计 `after_state['stage']` |

### 变异验证（把守卫去掉，看会不会红）

| 变异 | 去掉什么 | 结果 |
|---|---|---|
| A | `_stranger_signature()` 直接 `return None`（不认人） | **4 条红**：`test_a_hand_written_signature_must_name_somebody_who_works_here`、`test_an_unverifiable_name_is_not_reported_as_verified_offline`、`test_a_name_nobody_recognises_is_refused_when_the_list_is_known`、`test_setup_refuses_a_stamp_signed_by_somebody_who_does_not_work_here` |
| B | `department_create_page` 里 `if wanted:` 改成 `if False:`（入口失效，`based_on` 被无视） | **3 条红**（该文件 4 条中 3 条）：`test_a_page_built_on_another_departments_page_goes_to_the_company`、`test_a_page_you_cannot_see_cannot_be_chosen_as_a_basis`、`test_choosing_your_own_departments_previous_version_is_pointless_and_says_so`；剩下 1 条（下拉里能看见那页）走的是另一条路，本来就该绿 |
| C | `/setup` 落行时把 `signer_id` 换成 `principal["member_id"]`（签字人拿点按钮的人顶） | **1 条红**：`test_setup_accepts_a_stamp_signed_by_a_real_employee`（签字人故意挑了不是登录者的人，所以这条能看出来） |
| D | `_active_employee_codes()` 去掉 `employment_status = 'active'`（离职的也算在职） | **1 条红**：`test_a_signature_from_somebody_who_already_left_is_refused` |
| E | `/setup` 落行时 `reviewed_at` 写成库里的 `now()`（不取文件里的章） | **1 条红**：同一条成功用例（时间断言比到秒） |
| F | `_activate_page` 的 `review_stage` 写死成 `'department'`（替没签过的公司级背书） | **1 条红**：`test_a_company_signature_leaves_the_row_at_the_company_level`（该红 1，实际红 1） |
| G | `_activate_page` 的 `review_stage` 写死成 `'company'`（把部门那一票说成公司签过） | **1 条红**：`test_a_department_signature_that_goes_live_stays_a_department_signature`（该红 1，实际红 1） |

五 次变异都在同一棵工作区里做、做完立刻还原（`cp` 备份还原，`grep -rn "变异：" app/workhub/` 为空，`git diff app/workhub/web.py` 为空）。C/D/E 是测试审出「该红没红」之后补的断言 —— 前三条断言之前，把签字人换成点按钮的人、把离职的人算成在职、把时间换成落库时刻，全量都还是绿的。

## 五、踩到并修掉的坑

1. **会话 principal 不带工号**。`security.principal_for_token()` 查出来的行里没有 `employee_code`，我第一版拿它盖章，回落到 `member_id`，于是浏览器里的每一次批准都被当成「陌生人签的」，`tests/test_page_review_flow.py` 与 `tests/test_review_permission.py` 当场红。改成按 `member_id` 回查在职工号（`_employee_code_of`）。
2. **新用例的 fixture 没关事务**。第一条用例跑完连接还开着，第二条用例的同名插入（`DESIGNER` 岗位、`DESIGN002` 成员）就等在这条事务的锁上，整组卡住十分钟才被 faulthandler 打出来。修法是 `finally: conn.rollback(); conn.close()`——和 `tests/test_review_stages.py` 里的写法一致。

## 六、启用时，行上写的是「实际签的那一级」

批准之后那一行会变成 `active`，它的 `review_stage` 原来写死成 `'department'`（那是当初给待审队列用的默认值）。
部门点通过就直接上线的时候，这一格跟审计、跟描述符里的章对得上；平台终审上线的时候它就说谎了——行上写「部门」，
章和审计写「公司」。

改法只有一处：`web.py` 的 `_activate_page` 里 `review_stage` 改成写 `signed_level`（实际盖章的那一级），
`'department'` / `'company'` 两个值都还在 CHECK 允许的范围里，没有迁移、没有回填。

安全性先查过（负责人查的，我复核）：全仓 16 处读 `review_stage` 的地方**全部先判 `status`**——待审队列
（`_review_refusal` 开头 `if page["status"] != "pending"`、`_acting_stage`）、撤回（只发生在 `draft`）、
`reviews.html`（只画待审卡片）；两张页面模板不显示这一格；那个部分索引是
`ON interfaces(review_stage, org_unit_id) WHERE status='pending'`，`active` 行的值根本进不了索引；
列注释原文也是「`review_stage` answers 等待谁签」。所以已上线行的这一格从没人读，改了不会动任何分支。

为什么不是反过来「统一写 company」：部门那一票也可能直接启用（部门自己的页面、不公开、没声明公司级能力），
那种页面写 `company` 等于替一个没签过的公司级背书，还会跟审计里的 `acting=department` 打架。
行、章、审计三处必须说同一句话。

## 七、没动的

- 契约 `docs/architecture/p0-interface-contract.md` §4「首次上架触发二级审批」：负责人拍板本轮不动（C经理去问老大）。
- `templates/` 里那处本轮唯一的模板改动只是给新建页加了个下拉，没有碰别人的样式与文案。
- 演示站 8000 跑的是旧代码（负责人起的进程），本轮没有重启、没有动它的库。
