# 审核死锁修复：把批准从「作者说了」改成「系统盖章」

- **谁要的**：Workhub负责人（m00491），方案见 `docs/reports/20261031-review-deadlock-plan.md`（`3b6acaf`）。
- **范围**：`app/workhub/descriptor.py`、`review.py`、`web.py`、`plugin_cli.py`；`tests/test_descriptor_v02.py`、`tests/test_descriptor_validation.py`。零迁移、零回填。
- **结论**：启用那一票现在真把 `meta.review` 写进库（`status` / `reviewed_by` / `reviewed_at` / `stage` / `version_no`），再读回来能过严格校验；公开页与公司汇总能力在起草、提交时不再拦，只有「没有审核也要上线」的两条口子（`/setup/interfaces`、`workhub plugin check`）还要求文件自带批准。真浏览器走通两段审核，库里两个页面盖的章分别是 `stage=department` 与 `stage=company`。

## 一、两个库先查过：确实没有公开页，也没有公司汇总

查询语句（原样）：

```sql
SELECT slug, status, version_no,
       descriptor->'meta'->>'visibility'       AS meta_visibility,
       descriptor->'capabilities'              AS capabilities
  FROM workhub.interfaces
 WHERE descriptor->'meta'->>'visibility' = 'public'
    OR (descriptor->'capabilities') ? 'aggregate:read:company'
 ORDER BY status, slug;
```

测试库 `postgresql://workhub:devpass@127.0.0.1:55433/workhub`：

```
        slug         | status  | version_no | meta_visibility |                    capabilities
---------------------+---------+------------+-----------------+----------------------------------------------------
 design-sampling-vnext | pending |          7 | public          | ["entries:write", "entries:read:dept", "workforce.reports.read"]
 hq-weekly             | pending |          1 | public          | ["entries:write", "entries:read:dept"]
(2 rows)
```

演示库 `postgresql://postgres:workhub_live_pw@127.0.0.1:55460/workhub`：

```
 slug | status | version_no | meta_visibility | capabilities
------+--------+------------+-----------------+--------------
(0 rows)
```

两库全表规模与 active 数（同一句式一条，避免「没有」被理解成「查不到」）：

```
测试库 55433：SELECT count(*), count(*) FILTER (WHERE status='active') FROM workhub.interfaces; → 8 | 1
演示库 55460：SELECT count(*), count(*) FILTER (WHERE status='active') FROM workhub.interfaces; → 16 | 3
```

两条命中行都是 `pending`、`meta.review = {"status": "draft"}`，由 `tests/test_review_stages.py` 直接写库造出来，真实作者走不到；两库都**没有一行 `active`** 声明公开或公司汇总能力。所以「不做迁移、不回填」有依据：现有线上页面里没有需要补章的对象。

## 二、改了什么

**校验分工**（`descriptor.py`）
- 删掉 `_check_capabilities` 尾部与 `_check_visibility` 里的批准条款：起草一版公开页、声明一项公司汇总能力，现在都是合法请求——拦在这里等于逼作者手写「已批准」，那是让校验去读作者的自述。
- 新增 `_approval_gaps()` 与公开的 `recorded_approval_gaps()`：说出「这份文档声称需要签字的哪几件事还没签」，带 `DATA_RULE_VIOLATION` / `CAPABILITY_ESCALATION` 编码。
- `validate_descriptor(..., require_recorded_approval=False)`：默认不查（起草、提交用），只有决定「能不能直接上线」的调用方传 `True`。
- 顺带修一处自己的错：`status` 字段原来「非空即算填了」，`{"status": "draft"}` 会被当成已批准；改成必须等于 `approved`。

**盖章**（`review.py`）
- 新增 `stamp_approval(descriptor, *, reviewed_by, stage, reviewed_at, version_no)`：纯函数，深拷贝后写入
  `meta.review = {status: "approved", reviewed_by, reviewed_at, stage, version_no}`，覆盖作者写过的任何内容。不取时钟、不碰数据库，时间由调用方给。

**签的那一票**（`web.py`）
- `_activate_page()` 在归档旧版、改 `status='active'` 的同一笔里，把盖好章的 descriptor 一起写回（`descriptor = %s`），并**先自检**：`recorded_approval_gaps(stamped)` 非空就不动数据库、把原因回给审核页。这一层是兜底，不是第二道流程。
- `_activate_page()` 返回值从 `None` 改成 `str | None`；`review_approve` 的两个调用点都接住错误并 303 回 `/reviews?error=…`。
- 部门级初审把页面推给公司终审时**不盖章**——那一票没有让页面生效，页面仍然可以撤回。
- `/setup/interfaces` 的 `validate_descriptor` 传 `require_recorded_approval=True`（口径不变：它仍是唯一没有审核也能上线的口子，所以文件必须自带批准）。

**命令行**（`plugin_cli.py`）
- `check_file()` 传 `require_recorded_approval=True`：`workhub plugin check` 是另一条没有审核的路。

**测试**
- `tests/test_descriptor_v02.py`：两条用例改成「声明时放行 / 严格口子要章」，并锁住「有章就过严格校验」。
- `tests/test_descriptor_validation.py`：同上；另加一条「盖章能过 JSON 往返、读回来仍是 approved，且不就地改调用方的 dict」。

## 三、四条要求逐条

1. **章真写进库了。** 见下面第四节的两个页面：库里的 `descriptor->'meta'->'review'` 就是
   `{"stage": "department", "status": "approved", "version_no": 1, "reviewed_at": "2026-10-30T19:00:20Z", "reviewed_by": "DESIGN001"}`
   与同形状的 `stage=company / reviewed_by=ADMIN001`；`reviewed_by` 是人（工号），不是角色。读得回来：这两个页面按严格口径重跑 `recorded_approval_gaps()` 为空。
2. **两个库查过了**，语句与结果在第一节。
3. **`/setup/interfaces` 仍是严格的**，只多了一句 `require_recorded_approval=True`，其余判定没动。
4. **真浏览器走通两段**（ego，临时实例 `127.0.0.1:8018` 连演示库 55460），见第四节。

## 四、真浏览器验收（demo 库，两个身份，两段审核）

演示库「设计部」只有三个人：设计负责人 `DESIGN001`（`DESIGN_LEAD`，有 `review`）、部门管理员 `ADMIN002`（`DESIGN_MANAGER`，有 `review`）、普通员工 `STAFF001`（`DESIGNER`，无审核权），公司层 `ADMIN001`（`SYSADMIN`，有 `review` + `review_company`）。为了让「作者回避」不把两段审核并成一段，两个待审页的作者写的是 `STAFF001`，审核人分别是设计负责人与系统管理员——这符合真实分工，不是绕开规则。

1. `DESIGN001` 登录 → `/reviews`，卡片「设计部 · 章检查·公开页」→ 填备注 → 点「初审通过」→ 落 `?saved=passed`，页面提示「部门初审通过。这一页要进公司汇总/对外公开，已转到公司终审。」
   此时库里：`status='pending'`、`review_stage='company'`、`meta.review={"status":"draft"}`——**没有盖章**，页面仍可撤回。
2. `DESIGN001` 同页点「章检查·部门页」的「初审通过」→ 落 `?saved=approved`，提示「已通过。该页面现在正式使用」。
   库里：`status='active'`、`meta.review.stage='department'`、`reviewed_by='DESIGN001'`。
3. 换 `ADMIN001` 登录 → `/reviews`（待我审 1，卡片标「公司终审」）→ 点「终审通过」→ 落 `?saved=approved`。
   库里：`status='active'`、`visibility='public'`、`meta.review.stage='company'`、`reviewed_by='ADMIN001'`。
4. 两个页面在浏览器里打开：标题分别是「章检查·部门页 · Workhub」「章检查·公开页 · Workhub」，都没有渲染失败页、没有「不存在，或者不开放给你」。
5. 审计三段（`workhub.workforce_audit_events`，按 `occurred_at`）：

```
19:00:12 DESIGN001 interface.review_stage_passed {'to':'company','from':'department','stage':'department','acting':'department','version_no':1}
19:00:20 DESIGN001 interface.approved            {'to':'active','stage':'department','acting':'department','changes':0,'version_no':1}
19:00:31 ADMIN001 interface.approved            {'to':'active','stage':'company','acting':'company','changes':0,'version_no':1}
```

第一行是「部门放行、还没签」，第二三行才是盖章的那两票，级别各自写明。

6. 收尾：两个页面与它们的审计行已从演示库删除（`remaining scratch rows: 0`），临时实例已关（`8018 closed`）。

**要注意的一句**：`127.0.0.1:8000` 我没有动，它跑的还是改动前的程序，所以现在点开看不到盖章行为；要看到得重启那个站。按上一轮的规矩，8000 归你，我不动。

## 五、验证

- 全量真库 `pytest -q`：**762 passed / 0 skipped**（183 秒）。
- `workhub plugin check examples/production-dept.yaml` → `OK 通过`。
- 同一份文件把 `meta.visibility` 改成 `public`、`review.status` 留 `draft` → `FAIL 发现 3 条问题`，三条正是 `status=approved` / `reviewed_by` / `reviewed_at`。

## 六、还留着的事（都没做，等你拍）

1. **契约 §4「首次上架也二级审批」**：本轮不补（你已拍），代码里仍只按三条判据升级。
2. **跨部门入口**：`based_on` 目前只能指向本部门同 slug 的上一版，所以「跨部门」判据在实际使用中恒假；补入口约 40 行，按你的意思排在死锁修复之后单独一笔。
3. **导入路径接受手写批准**：`/setup` 与 plugin 现在读的是「字段齐不齐」，读不出「这个 `reviewed_by` 是不是库里的人」。下一轮可以加一条「`reviewed_by` 必须是库内成员工号」，那样手写的章会当场被拒。
