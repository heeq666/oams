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

## 九、`review_stage` 写实签级别 —— 演示站两条分支各走一遍（`1ad65d2` 之后，2026-10-31 04:3x）

**为什么走这一遍**：`1ad65d2` 只改「启用时往行上写哪一级」，页面看不出差别，pytest 也验不到「点下去之后库里长什么样」。而这轮的教训恰好是「pytest 全绿但页面点不通」，所以两条分支都在真站点上点了一遍。

**站点状态**：`127.0.0.1:8000`，库 `55460`（`workhub-live`），重启到 `1ad65d2` 之后的新进程 `95896`（上一轮 92776 跑的还不是这一笔，第一次走的结果是旧值，这条也留在这儿当教训：**演示站不重启，验的是旧代码**）。

**走法**：ADMIN002 在 `/departments/<设计部>/new` 建两页（一页 `visibility=public`、一页 `visibility=department`，描述符 `meta.review` 只有 `{"status":"draft"}`）→ 各自在页详情点「提交审核」→ DESIGN001 在 `/reviews` 对两页点「初审通过」→ ADMIN001 对公开那页点「通过并启用」。每一步都按 interface_id / 页面名锁定，页面上只允许命中 1 张卡或 1 个表单，不命中就中止。

**结果**

| 页面 | 谁签 | 行 `review_stage` | 描述符 `meta.review.stage` | 审计 `stage` / `acting` | 状态 |
| --- | --- | --- | --- | --- | --- |
| `stage-truth-company-075497`（公开） | ADMIN001 | **company** | **company** | company / company | active，页头「设计部 · 版本 v1 · 全公司公共模板」 |
| `stage-truth-dept-075497`（仅本部门） | DESIGN001 | **department** | **department** | department / department | active，页头「设计部 · 版本 v1 · 仅本部门」 |

两页的作者都是 ADMIN002，两处签字人都不等于作者；`reviewed_at` 都非空。**行、描述符里的章、审计三处说同一句话**——这就是这一笔要的效果，部门签的那页没有被写成公司签过，公司签的那页也没有退回部门。

**中间提示语**（真站点原话，做文案的同学习惯照抄）：公开那页初审后是「部门初审通过。这一页要进公司汇总/对外公开，已转到公司终审。」；部门那页初审后直接「已通过。该页面现在正式使用，数据进入公司汇总。」

**截图**：`assets/screenshots/20261031-stage-truth/01-design001-after.png`（初审后队列）、`02-admin001-after.png`（终审后）、`03-open-stage-truth-company-075497.png`、`03-open-stage-truth-dept-075497.png`（两页打开）。不进库。

**清理**：两页与它们的 7 条审计按 id 删除，库回基线 **16 行 / 待审 1 / 审计 370**，残留 0。中途还删掉一条上一轮遗留的 `interface.created`（`73ab627c`，那条页先被删、审计留着没跟上），一并记在这里：删页面要连着删它的审计，先删页面后删审计容易漏。

**同一时间我自己跑的全量**：`781 passed / 0 skipped`（188s，无 ego 并发）。

## 十、间距对齐与静态版本串在演示站上的复核（`ab31675`，2026-10-31 05:2x，我本人）

**站点 / 库 / 版本**：`127.0.0.1:8000`，库 `55460`（`workhub-live`），重启到 `ab31675` 之后（旧进程 `95896` 已停）。上一轮我在旧进程上验 `review_stage` 时栽过一次，这次先重启再验。

**一、静态资源版本串（后端 `7245bd5` + 界面 `9e7378a`）**

`/progress` 的 HTML 里六个静态引用全带内容哈希：

```
/static/vendor/htmx.min.js?v=449317ad      /static/wh-popover.js?v=4b0f85c9
/static/wh-select.js?v=5b04faea            /static/workhub-modules.css?v=674893c4
/static/workhub-collab.css?v=20542d08      /static/brand/logo.png?v=10409f3f
```

响应头两边都对：

| 请求 | 结果 |
| --- | --- |
| `/static/workhub-modules.css?v=674893c4` | `cache-control: public, max-age=31536000, immutable` |
| `/static/workhub-modules.css`（裸地址） | `cache-control: no-cache` |

**为什么值得单独验**：界面第一遍截「改后」图时被浏览器缓存骗成了旧值——那不只是她自己的工具问题，**真实用户在这次间距改动里也会短暂看到旧样式**。现在 URL 随内容变，浏览器不可能拿旧缓存去配新页面。

**二、间距对齐（界面 `f7ff703` + `ab31675`）**

三档 × 五个页面 = 15 个页次（`/board`、`/progress`、`/reviews`、`/setup/interfaces`、`/interfaces`）：`documentElement.scrollWidth === clientWidth` 全成立，`overflowX` 全 0，越界元素 `n=0`。

这一笔里最值得记的不是「21 处都改成 8」，而是测试复核揪出的三件事：**四条 `padding: 6px` 是死声明**（后面被「高 30 + 内距 0」整条覆盖）、**`.diff-list` 是死选择器**（页面真正用的是 `.diff-row`，那次改动在页面上等于没改）、以及 `.wh-input` 对文本域和外壳 textarea 内距不一致。死声明和死选择器都在 `ab31675` 里删了，测试补了两条保护：死类名被捡回来要用会红，真类名的间距改回 6 也会红。

**三、全量与库**

我自己跑的全量：`792 passed / 0 skipped`（182.88s，无 ego 并发）。演示库仍是 **16 行 / 待审 1 / 审计 370**，这轮全是前端与测试，没写库。
