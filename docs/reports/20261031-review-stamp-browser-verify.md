# 审核盖章：演示站真浏览器自验（2026-10-31）

后端落地 `5877483`、测试两级 e2e 落地 `3c602c4` 之后，按 C经理 第 4 条前置「改完自己走一遍真浏览器，用演示站，两个身份」自跑一遍。
**库：55460（`workhub-live`，演示站 8000 连的那个）**，`127.0.0.1:8000` 已在 `5877483` 上运行。

## 一、基线（动库之前）

```
总行数 16
active 3 / archived 11 / draft 1 / pending 1
待审那一条：design-weekly-pending-demo · department · 作者 STAFF001
审计 370 条
```

## 二、走的路径与每一步看到的

| 步 | 身份 | 动作 | 库里随即的状态 |
|---|---|---|---|
| 1 | ADMIN002（部门管理员·设计部，作者） | `/departments/<id>/new` 建页，描述符写 `meta.visibility=public`、`meta.review.status=draft` | `draft`，建得出来（作者声明公开不再被挡） |
| 2 | 同上 | 页面里点「提交审核」 | `pending` / `department`，`reviewed_by`、`reviewed_at` 都空，`meta.review.status` 仍是作者写的 `draft` |
| 3 | DESIGN001（设计负责人，审批人≠作者） | `/reviews` 待我审 2 张，点本页「初审通过」 | `pending` / `company`，`reviewed_at` **仍为空**（这一票只往上推，不盖章） |
| 4 | ADMIN001（系统管理员，公司终审） | `/reviews` 待我审 1 张，按钮「通过并启用」，点完提示「已通过。该页面现在正式使用，数据进入公司汇总。」 | `active`，`visibility=public` |

第 4 步之后描述符里的章：

```json
{"stage": "company", "status": "approved", "version_no": 1,
 "reviewed_at": "2026-10-30T19:17:41Z", "reviewed_by": "ADMIN001"}
```

行上的 `reviewed_by` = `3fae1ad2-…`（ADMIN001 的 member_id），作者是 ADMIN002（`d383e523-…`），**两者不同**——作者回避与「章上写的是审批人」两条都成立。

## 三、页面真能打开

`GET /interfaces/f25a80f9-…` → 200，页头「设计部 · 版本 v1 · 全公司公共模板」，字段卡正常渲染，无错误页文案。截图 `/tmp/workhub-stamp-page.png`（临时，不进库）。

## 四、一次误点与还原（如实记）

第 3 步第一次点的脚本按「最外层包含页名的容器」找按钮，选错了元素，**把演示待审页 `design-weekly-pending-demo` 点成了通过**（它变成 `active` / `department` / `meta=approved`，并落了一条 `interface.approved` 审计 `687ff290-…`）。

发现后按原状还原：

```sql
DELETE FROM workhub.workforce_audit_events WHERE event_id = '687ff290-…';
UPDATE workhub.interfaces SET status='pending', review_stage='department',
       reviewed_by=NULL, reviewed_at=NULL, review_note=NULL, review_code=NULL,
       descriptor = jsonb_set(descriptor, '{meta,review}', '{"status":"pending"}'::jsonb)
 WHERE slug='design-weekly-pending-demo';
```

还原后该页：`pending` / `department` / `meta.review.status=pending`，与基线一致。

## 五、清理与核对

```sql
DELETE FROM workhub.workforce_audit_events WHERE subject_id='f25a80f9-…';  -- 4 条
DELETE FROM workhub.interfaces WHERE slug='stamp-verify-public';          -- 连带子表 CASCADE
```

清理后回读：

```
总行数 16（active 3 / archived 11 / draft 1 / pending 1）= 基线
审计 370 条 = 基线
```

浏览器复验：DESIGN001 `/reviews` 待我审 **1**（只剩演示待审页，「盖章验证」那页已不在）；ADMIN001 `/reviews` 待我审 **0**。

## 六、结论

测试在 pytest 里断言的 1–8 条，在演示站真浏览器上**逐条都成立**；只有第 9 条（`{"status":"draft"}` 不算签名）是单测断言，浏览器上不另造一版去验。演示库与基线一字不差，验证造的数据全部清掉。

## 七、8000 重启后重走一遍（2026-10-31，C经理要求）

上一轮验完的程序不是演示站跑的那个：`8000` 当时还是改动前的进程。这一节是重启后**在 8000 上**（不是临时实例）重新走的一遍。

### 重启

- 旧进程 `81644` 停掉；顺带清掉遗留的临时实例 `8031`（PID `74027`，上一轮 r2 验证没关）。
- `nohup ./scripts/start-local-trial.sh > /tmp/workhub-8000.log 2>&1 &`，`/login` → 302，新实例连 55460。
- 新代码行为顺手验了一条：中文表单令牌提交回 403 `invalid form token`（旧代码是 500）。

### 走查（每一步都锁行 id）

按 AGENTS.md 新规矩「共享库写操作先锁行 id」：每一步点之前先在页内取到**目标 uuid 自己的**表单（`form[action$="/<uuid>/…"]`），再断言卡片标题与预期一致，不一致立即中止；全流程没有按屏幕文字挑元素。

| 步 | 身份 | 动作 | 库里的状态（55460） |
| --- | --- | --- | --- |
| 1 | ADMIN002 部门管理员 | `/departments/<设计部>/new` 建公开页 | `draft` / `department` / `meta.review.status=draft` |
| 2 | ADMIN002 | 页内「提交审核」 | `pending` / `department` / meta 仍 `draft` |
| 3 | DESIGN001 设计负责人 | `/reviews` 卡上「初审通过」 | `pending` / `company` / `reviewed_by` 仍空 |
| 4 | ADMIN001 系统管理员 | `/reviews` 卡上「通过并启用」 | `active` / `public` / 章已写 |
| 5 | ADMIN001 | 打开 `/interfaces/<id>` | 200，页头「设计部 · 版本 v1 · 全公司公共模板」 |

第 4 步点完后库里那行：

```
status=active  visibility=public  review_stage=department
reviewed_by=3fae1ad2…(ADMIN001)  reviewed_at=2026-10-30 19:22:26+00
created_by=d383e523…(ADMIN002)        ← 作者与审批人不是同一个人
descriptor.meta.review={"stage":"company","status":"approved","version_no":1,
                        "reviewed_at":"2026-10-30T19:22:26Z","reviewed_by":"ADMIN001"}
```

审批人解析成工号：`ADMIN001 / 系统管理员`；作者：`ADMIN002 / 部门管理员`。

截图（不进库）：`assets/screenshots/20261031-stamp-verify/01…06`，六张——建页、提交、部门初审、公司终审、启用后打开、基线待审示例仍在。

### 一处观察（不是本轮要改的，交后端判断）

启用后**行上的 `review_stage` 被写回 `department`**（`app/workhub/web.py:1293`），而描述符里的章是 `stage=company`。代码注释写的是「页面还在等时行上保留 department，批准那一票才是提升」——但批准发生之后这一行仍留在 `department`。

风险：只看行、不看描述符的人会以为这页只过了部门级；和上一轮「标题说初审、表里有公司终审」是同一类误读。

### 清理

```sql
DELETE FROM workhub.workforce_audit_events WHERE subject_id='3b3f4705-…';  -- 4 条
DELETE FROM workhub.interfaces WHERE interface_id='3b3f4705-…';            -- 连带子表
```

回读：总行数 **16**（active 3 / archived 11 / draft 1 / pending 1）、待审 **1**、审计 **370** = 基线；`slug LIKE 'stamp-r2%'` 残留 0 行。

浏览器复验：DESIGN001 `/reviews` 待我审 **1**（只剩演示待审页）；ADMIN001 `/reviews` 待我审 **0**。

## 八、下一轮两笔（`f520c88` / `74fb4be`）在演示站上的复核（2026-10-31 04:0x）

后端交了两笔：手写批准要认人、跨部门入口。测试的全量在他自己净树里是 778 / 0 / 0。这里记我在**真站点 / 真 CLI** 上复核到的，以及一条没能在演示站上看出来的。

### 1. 手写的章现在当场被拒（`/setup/interfaces`，演示站 8000）

用系统管理员身份，把一份「`meta.review.status=approved`、`reviewed_by=FAKE-999`」的公开页描述贴进「界面制作」提交：

```
/setup/interfaces?error=[DATA_RULE_VIOLATION] meta.review: recorded approval must name
an active member: reviewed_by 'FAKE-999' is not an employee code in this company
```

是可读的拒绝（不是 500、不是静默通过），且什么都没写进库：提交前后演示库都是 16 行 / 待审 1 / 审计 370，`slug LIKE 'handwritten%'` 0 行。

截图：`assets/screenshots/20261031-stamp-verify/08-手写章被拒-设置导入.png`。

### 2. `workhub plugin check` 三段都验了（真命令，非用例）

| 跑法 | 结果 |
| --- | --- |
| `plugin check /tmp/hw.json`（无 `--database`） | `OK 通过`，并明写「没验的一条：`meta.review.reviewed_by` 是不是库内成员工号，这条要连库，加 `--database` 再跑一次」，退出码 **0** |
| `--database`（连 55460） | `FAIL 发现 1 条问题：… reviewed_by 'FAKE-999' is not an employee code in this company`，退出码 **1** |
| `--database`（连不上的库 59999） | `连不上数据库，没法验签字人：…`，退出码 **2** |

口径对：离线不假装验过，连库就真判，连不上就明说连不上而不是「通过」。

### 3. 跨部门下拉：演示站上看不到，原因是候选集为空（不是坏）

`/departments/<设计部>/new` 上没出现「基于哪个页面」下拉。查过：模板是 `{% if bases %}`，而演示库只有设计部有已上线页（`design-weekly-test`、`design-sampling`、`design-style-development`，`visibility=department`），公司那台 `COMPANY` 一条 active 都没有 —— 别的部门没有「已上线且你看得见」的页可借，候选集空，下拉按设计就不渲染。

这条路径由 `tests/test_cross_department_review.py`（259 行）覆盖，本轮没在浏览器上造第二个部门去验；要真在站点上看到，得先有第二个部门有内容。

### 4. 一个自己的坑：ego 与 `pytest` 抢同一个浏览器会假红

第一次跑全量时我同时开着 ego 脚本，结果 2 条布局用例红（`test_layout_persistent_rail` / `test_layout_sticky_rail`，`missing shell elements`）。单独重跑这两条 **2 passed**。结论：跑全量时不要同时用 ego；遇到这两条红先看是不是自己占了浏览器，别当成回归。
