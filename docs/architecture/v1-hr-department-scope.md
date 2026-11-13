# 第一版范围：人事部门进度闭环

日期：2026-10-09
状态：**待开工**。三个前置问题已回答，本文定义第一版做什么、不做什么、怎么验收。

## 1. 已确认的三项

| # | 答案 |
|---|---|
| 管理层能看到多细 | **啥都能看**，包括个人层级明细 |
| 第一个跑闭环的部门 | **人事部门** |
| 谁看第一块看板 | **老板、管理员、人事经理、人事专员** |

### 由此作废的决策 3

实现契约第 6 节原决策 3 为「管理层只能看部门级汇总，不得查看个人明细」。**已作废**，改为：

- 管理层可看个人层级的工作进度明细
- **人事敏感字段不随"管理层"自动放开**：身份证、银行卡、薪资、合同、绩效、入职材料仍需单独授权
- **「管理层」不是一个可见粒度**，必须展开为角色 → 范围矩阵

最小矩阵（第一版）：

| 角色 | 可见范围 | 敏感字段 |
|---|---|---|
| 老板 | 公司级全部 | 需单独确认能否看薪资 / 绩效 / 身份证 |
| 管理员 | 公司级全部（技术角色） | **不应看敏感字段**，管理员是运维不是业务角色 |
| 人事经理 | 人事部 + 本人 | 可看（HR 岗位） |
| 人事专员 | 人事部 + 本人 | 按岗位授权范围，未必等同经理 |

**管理员能看全部 ≠ 管理员该看薪资。** 这条要在实现时分开，别用"管理员最大"一把梭。

敏感字段访问**逐条记审计**：谁、什么时间、看了谁的哪个字段。

## 2. 开工前必须先讲的两件事

### 2.1 迁移 0001 里没有任何工作项

现有表：成员、外部身份映射、组织、岗位、任职、配置版本、授权、会话、审计。

**没有工作项、没有申报记录、没有看板。** 整个"看板"这一侧一行代码都没有，第一版要新建。

### 2.2 选人事部门做第一个部门，有样本偏差

人事部门是这套系统的推动者，人少（经理 + 专员）、离项目近、有动力配合。**他们会填。**

**所以人事部门跑通，只能证明链路是通的，不能证明方案成立。** 真正要验证的是那些散落最严重的部门（业务、运营、技术）会不会持续填。

把这个当成阶段一，别当成结论。人事跑通之后，**必须尽快接一个"难啃"的部门**。

## 3. 第一版范围

**一个部门，四个用户，一块看板。**

- 组织：人事部（一个 `org_unit`）
- 岗位：人事经理、人事专员（两条 `positions`，由 HR 权威维护，符合决策 5）
- 任职：对应成员各一条 `primary`
-工作项：人事部真实工作项，归属 `position_id`
- 看板：人事部进度看板，老板 / 管理员 / 人事经理 / 人事专员 可见

## 4. 需要新建的东西（按依赖顺序）

1. **迁移 0002：工作项与申报** ✅ **已完成**。文件 `app/oams/migrations/0002_work_items_reports_and_policy_gaps.sql`（2026-11-01 起已并入 `app/oams/schema.sql`，原 migrations 目录删除；本行保留当时的实现记录），已在临时 PostgreSQL **16.14** 上实测通过，12 项约束逐条验证（`db/verify/0002_constraints.sql`，全部 PASS）
   - `work_items`：`org_unit_id`、`position_id`、`title`、`kind`、`status`、`blocked_reason`、`needs_decision`、时间戳
   - `work_item_reports`：`work_item_id`、`reported_by_member_id`、`submitted_via`（`human` / `agent`）、`progress_value`、`note`、`evidence`、`reported_at`
   - 补齐：主岗唯一性、审批记录表（双签）、`acting` 90 天 CHECK、字段级脱敏
   - 额外加的两条 DB 强制：`blocked` 必须有非空原因；工作项 `org_unit_id` 必须与其 `position_id` 所属部门一致（触发器，否则看板会按部门聚合错）
   - **双签只做到"每人一票、不可重复"**，DB 不强制"凑齐两票"——数据库不知道谁是哪一角色，这条留给应用层读 `approval_records` 判定
2. **看板聚合接口** ✅ **已完成**（未部署前不算数，当前已在服务器跑通）
   - `GET /v1/board/org-units/{org_unit_id}`：阻塞项 → 待决策项 → 按岗位分组，每条带最新申报与 `submitted_via`
   - 写侧：`POST /v1/work-items`、`PATCH /v1/work-items/{id}`、`GET /v1/work-items`
   - 申报：`POST /v1/work-items/{id}/reports`（`submitted_via` 必填、`evidence` 必填）、`GET /v1/work-items/{id}/reports`（历史，含已撤回）、`POST /v1/reports/{id}/retract`
   - **撤回是标记不是删除**，撤回后看板回退到上一条有效申报（已验证）
   - **申报不改工作项状态**：不允许用"追加一条申报"偷偷改写工作项状态，状态变更必须走显式接口并落审计
   - **沉默也要出现在看板上**：`summary` 返回 `never_reported`（有工作项但从没报过）与 `positions_without_holder`（有工作项但岗位无人）。只显示"填报了什么"的看板，恰好藏掉了管理层最需要看到的那一半
   - `latest_report_by_channel` 的 human / agent 之比就是第一版的成绩单
   - 迁移 0003 补发 `workforce.reports` + `submit` 给既有全范围管理员（`bootstrap-admin` 只能跑一次，拿不到后加的动作）
3. **MCP 适配层**（v1）
   - 读：`list_my_work_items`、`list_work_items_by_position`、`get_department_board`、`who_is_responsible_for`
   - 写：**只有** `submit_progress(work_item_id, value, note, evidence)`
4. **Skill 规则文档**：告诫 AI 如何判断进度、必须留 evidence、不许编造
5. **行级范围过滤**：第一版只有 4 个用户、1 个部门，**可以先做粗粒度**（角色 → 范围硬编码）。**扩到第二个部门之前必须补成通用实现**
6. **敏感字段矩阵**：按第 1 节矩阵实现，访问逐条审计
7. **界面**：管理层看板 + 最小后台，服务端渲染 + HTMX。Web 不做员工填报表单（会污染"AI 把填报成本压到零"这个验证）。详见 `v1-ui-scope.md`

## 5. 三条设计硬规则

1. **工作项挂 `position_id`，不挂 `member_id`。** 这样人走了自动转给继任者（决策 4 已定）。挂人身上就会重演"人走了活没人接"
2. **AI 只能申报进度，不能创建或删除工作项。** 否则 AI 会凭空造工作项，看板变成 AI 的想象。工作项由管理员 / 人事经理在后台维护
3. **`evidence` 必填，看板展示 `submitted_via`。** AI 代笔必须留依据，管理层要能看出这个数是人填的还是 AI 填的

## 6. 两周验收标准（三个都要成立）

1. **人事专员 / 经理第二周仍在填** —— 不是第一周的热情。验证 AI 是否真把填报成本压到接近零
2. **老板实际打开过** —— 查会话与审计记录，不靠嘴说
3. **至少发生一次"因为看到看板而改变的决策"** —— 这条不成立，前面两条都没意义

## 7. 明确不做

- 不做全公司数字孪生
- 不接群聊 / 口头对话 / 本地文件（已降级为可选未来项）
- 不让 AI 搭看板布局（看板结构由管理员配）
- 不做员工自助登录（用 CLI 签发的个人令牌；独立账号中心后续单独接入）
- **MCP 不开放除 `submit_progress` 以外的任何写工具**，尤其不得有 `create_position` / `create_assignment` / `grant_permission`

## 8. 前置阻塞（没做完不开 MCP 给员工用）

- **行级范围过滤（2026-11-13 已收口：工作项一族与管理面读权都按部门收敛）**

  以前这句写的是「未实现」，那是错的，也有害——它让下一个人以为整个都没动，于是既不补管理面、也没人发现工作项面已经能用。实际形状是**两块**：

  - **工作项一族：已做。** `security.effective_grants`（`app/oams/security.py:383`）支持两档——不传 `org_unit_id` 问「有没有这个权」，传了就只算全公司的加上正好这个部门的；另有 `company_only=True` 只认 `scope_type='all'`。**注意这个 `all` 是权限标记，不是范围标记**：种子 67 条授权全是 `all` 档，拿它判「全公司范围」会把每个部门负责人都算成全公司读者；「全公司读者」只认公司本级座位（`security.company_seat`，`app/oams/security.py:536`）。用它收敛过的端点 **6 个**：`GET /v1/me`（`api.py:123`）、`GET /v1/work-items`、`POST /v1/work-items`、`PATCH /v1/work-items/{work_item_id}`、`GET /v1/work-items/{work_item_id}/reports`、`GET /v1/board/org-units/{org_unit_id}`。

    依据与判据（写清楚，因为这组数会被照抄）：逐路由函数 AST 扫描，按每个函数自己的 `lineno..end_lineno` 取函数体（按行号粗切会把下一个函数的守卫算进来，我第一版就这么错过一次）。判据两条，**直接或间接都算**：
    ① 函数体里出现 `has_company_scope` / `active_org_unit_ids` / `require_org_unit_access` / `granted_org_unit_ids` / `accessible_org_unit_ids` —— 命中 5 个；
    ② 函数体里调了 `writable_org_units`（`api.py:71`，内部自己调 `has_company_scope` 与 `accessible_org_unit_ids`）—— 多命中 `GET /v1/me` 一个。
    所以「6」这个数依赖②：**只数直接守卫是 5，加上间接的是 6**。别把 6 当成「6 处写了 SQL 过滤」。
  - **管理面：已做（2026-11-13 按代码实际改写；此前这里写的是「没做」）。** 判据只有一条，集中在 `readable_org_unit_ids`（`app/oams/security.py:626`）：坐在公司本级（`company_seat`）的读者返回 `None`（全公司），其余只返回本部门 ∪ 点名授权部门。按这条收敛的读端点：`GET /v1/org-units`（`api.py:157`）、`GET /v1/members`（`api.py:286`，收窄来自 `da80474`）、`GET /v1/positions`（`api.py:352`）、`GET /v1/assignments`（`api.py:383`）、`GET /v1/grants`（`api.py:412`，按授权行自身的 `scope_org_unit_id` 落在他范围内过滤）、`GET /v1/work-items`（`api.py:665`）。

    **审计单独一处判据**：`api.audit_scope_clause`（`app/oams/api.py:1197`），接口 `GET /v1/audit-events` 与页面 `/admin/audit`（`app/oams/web.py:4051`）共用，不各写一套 SQL。判据是「行为人**事件发生时**所在部门」——查任职时间窗，不看 `assignment.status`。

    已知边界（照这段理解，别当成漏了）：系统事件、公司级行为人的事件只有公司级读者看得到；部门负责人看不到自己**到任之前**本部门的事件——这是「以事件发生时间为准」的必然结果。要看历史得另加一层部门历史视图，目前明确不做。

  **结论：管理面读权已按部门收敛**，向普通成员发令牌的阻塞不再是这一条。要留意的只剩两点：上面那条审计边界，以及敏感字段脱敏与逐条审计（下面两条）。

- ~~**票据范围不收窄**~~ ✅ **已修（2026-11-09，`b7961ad`）**。原状：`api.require_app_scope()` 在 `app/oams/web.py` 有 12 处调用、在 `app/oams/api.py` **0 处**，一张只申请 `entries:read:dept` 的票能 `POST /v1/org-units`、`POST /v1/members`、`POST /v1/grants`（最后一个一次发出公司级管理授权）。

  修法不是逐端点补参数（32 个端点补下来必然还漏），而是**反过来：默认拒绝**。`APP_ROUTE_WHITELIST`（`api.py:2013`）只列「票能碰的路由 + 方法」，不在表里的一律 403；中间件 `block_routes_outside_app_whitelist`（`api.py:2080`）认的是**路由模板**而不是路径串，所以 `/v1/GRANTS`、带查询串、多斜杠都绕不过；票若被塞进 cookie 当会话，同样 403（表单令牌拿 cookie 值当密钥算，票能被当会话就等于能自己签发令牌）。新加的路由**默认对票不可见**，漏的表现是拒绝而不是放行。

  依据：`tests/test_app_route_whitelist.py` 6 条，含一条**穷举闸门**——遍历真路由表、逐条真发请求，不在表里的必须 403（实测逐条覆盖 ≥20 条）。变异验证：白名单里加回 `POST /v1/org-units` → 2 条精确红，还原后 6 绿。主仓全量 1005 passed / 0 skipped。

  **注意这条修的是「票」，不是「人」**：上一条讲的「持部门级授权的成员读全公司」是另一条轴，尚未修。两者不要当成一件事。

- 敏感字段脱敏与逐条审计
- ~~迁移 0002 的四个补齐项~~ ✅ 已完成并实测
- ~~服务器上建独立库、专用账号~~ ✅ 已完成，迁移已应用，首管理员已建
