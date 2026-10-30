# tests/ 里「直接 SQL 造审核状态」的清单（2026-10-31，只查不改）

口径：凡是绕过界面/接口，用 SQL 把 `workhub.interfaces` 写成 `pending` / `active`（= 已批准） / `archived` / 已决定（`reviewed_at` 有值）的，都列。最后一列回答「真实作者在界面上走不走得到这个状态」。

| # | 文件:行 | 造的状态 | 真实作者走得到吗 | 用途 |
|---|---|---|---|---|
| 1 | `tests/conftest.py:471` | `active`（已启用）+ `reviewed_by`/`reviewed_at` 都填 ADMIN001，描述符 `meta.review.status='active'` | **走得到**（要经部门初审→平台终审），seed 直接给了 | 演示种子页 `design-sampling`，让工作台/队列有东西看 |
| 2 | `tests/test_roles_and_visibility.py:103` | `active`，`reviewed_by`/`reviewed_at` 全 NULL，描述符只有 `{schema_version,name}` | **走不到**：active 必须经批准；这种描述符也过不了 `validate_descriptor`，界面提交不了 | 验角色可见性（只看 `_publish` 的页面） |
| 3 | `tests/test_entry_rollup.py:96`（helper `_insert_interface`，`status="active"` 默认） | 调用点 `:166` active、`:167` archived、`:587`/`:609`/`:626`/`:643` 第二页 active | active **走不到**（要批准）；archived 走得到（新版启用后旧版归档） | 汇总/口径计算，跟审核无关 |
| 4 | `tests/test_interface_persistence.py:121` | `active`（同 slug 持久化） | **走不到**（要批准） | 验落库与版本号 |
| 5 | `tests/test_interface_persistence.py:134` | 第二条 `active` 同 slug —— **期望 `UniqueViolation` 后 rollback** | 不适用（负向探约束，不真造态） | 验「一个部门一个 slug 只能有一条 active」 |
| 6 | `tests/test_interface_persistence.py:151` | `draft` + `visibility='public'` —— **期望 `CheckViolation` 后 rollback** | 不适用（负向探约束） | 验「public 必须有 reviewed_by」 |
| 7 | `tests/test_interface_persistence.py:115` | `UPDATE ... status='archived'`（清场用） | 走得到（新版启用时旧版归档） | 清场 |
| 8 | `tests/test_render_failed.py:88` | `active` + 0.1 旧描述符 | **走不到**（现在建不出可渲染的 0.1 页） | 验渲染失败页（`_render_failed`） |
| 9 | **`tests/test_review_stages.py:124`**（`page()` 助手，`:127` 的 INSERT） | `pending`，且 `review_stage` 可传 `department` / **`company`**；作者可选 | `department` **走得到**（draft → 提交审核）；**`company` 走不到**（见下） | 审核分级队列与终审签名——本文件所有用例都靠它造待审页 |
| 10 | `tests/test_review_versions.py:261` | `active`（探针页，作者 ADMIN001） | **走不到**（要批准） | 验版本 diff / 二审 |
| 11 | `tests/test_withdraw_review.py:148` | `UPDATE ... reviewed_at=now(), reviewed_by=...`，页面仍是 `pending` | 「已决定」本身走得到（退回时会写），但这个组合走不到：**pending + 已有决定**在真实流程里不会同时成立 | 验「有决定就不能撤回」 |

## 为什么 `review_stage='company'` 说「走不到」

`needs_company_review`（`app/workhub/review.py:202`）三条判据，在界面上**没有一条能造出公司终审待审页**：

1. 想公开（`meta.visibility='public'`）：`validate_descriptor` 要求 `meta.review` 已经 `status=approved` 且有 `reviewed_by`/`reviewed_at`（`descriptor.py:542-552`），提交那一刻就回 `[DATA_RULE_VIOLATION] meta.review: public templates require status=approved`；
2. 声明 `aggregate:read:company`：同一条路，回 `[CAPABILITY_ESCALATION] ... needs a recorded second-level approval`（`descriptor.py:499-508`）；
3. 跨部门 `based_on`：`based_on` 只在 `web.py:763` 建页时写入，值永远是**同部门同 slug 的 active 版**（`_cross_department` 比较 org 必然相等），界面上没有「拿别的部门的页做底」的入口。

结论：今天 `review_stage='company'` 只能靠直接 SQL（或先 SQL 塞一条 active 再走接口）造出来。**这不是测试的问题，是产品缺口**——已经在 `docs/reports/20261031-e2e-trial.md` 的「第四轮」一节报给负责人。

## 真正全程走界面的两份（对照，不用改）

- `tests/test_page_review_flow.py`：`/departments/{org}/new` 建页 → `submit-review` → 部门 403 自审被挡 → 平台通过 → 断言 `active` + `reviewed_by`。
- `tests/test_review_permission.py`：同样建页 → 提交 → 部门负责人通过 → 断言 `active` + `reviewed_by`。

两份都只覆盖「部门初审 → 直接启用」这一条腿，**没有任何一份覆盖「部门初审 → 公司终审 → 启用」**——因为上面那条产品缺口，走界面根本到不了公司终审。
