# 审核权限分家方案（2026-10-31）

> 谁要的：Workhub负责人（`T=审核权限分家方案`，`V=一页方案`，**先出方案别动代码**）。
> 对应范围：无代码改动。只读核对了 `app/workhub/web.py` 的评审三处、`app/workhub/security.py:267` 的 `effective_grants`、`app/workhub/descriptor.py:500-508`/`543-551` 的 `meta.review`、`app/workhub/migrations/0008_interface_review_permission.sql` 的先例。
> 结论：**推荐「新权限点 + 用现有组织关系收范围」**，不靠岗位类型、不靠组织层级深度；两段审核用新列 `review_stage` 表达，**不动 `status` 枚举**。另外纠正一处判断：R1 里那两个页面打不开**不是权限问题**（管理员实测有 `reports/read`），是 0.1 描述符渲染失败被静默 303 掩盖，详见 §6。

---

## 1. 现在的实况（三条事实）

1. 三处路由只认一个权限点 `workforce.interfaces/review`：队列 `web.py:1082`、批准 `web.py:1127`（`review_approve`）、退回 `web.py:1178`（`review_reject`）。谁拿到它，就能审全公司任何 `pending` 页。
2. 队列没有范围过滤：`web.py:1088-1100` 的 `pending` 是 `WHERE i.status = 'pending'` 全量，`decided` 也是全公司最近 10 条。所以「部门管理员」和「平台审核员」今天看到的是同一张表。
3. 权限的范围机件还没接通：`security.effective_grants`（`security.py:267-288`）带一句自带的 `SCOPE GAP` 注释——只认 `scope_type='all'`，窄授权等于没授权。也就是说即使今天发一条「只限设计部」的 `review`，也不会生效。任何按范围收窄的改动，要么先补 scope，要么绕开 `grants.scope` 用组织关系算。

## 2. 谁能审谁（推荐矩阵）

| 身份 | 能审什么 | 明确不能审 |
|---|---|---|
| 部门管理员（`administered_org_unit_ids` 命中） | 本部门、`visibility='department'` 的页；且该页**没有声明公司级能力** | 别的部门；`public` 模板；声明了 `REVIEWED_CAPABILITIES`（如 `aggregate:read:company`）的页；自己写的页 |
| 平台审核员（新权限点） | 全部 `pending`；`public`、跨部门、带公司级能力的页；部门级无人可审时**代审第一级**（审计里记明代审人） | 自己写的页 |

三条配套规则：

- **作者回避**：`updated_by = 自己` 的页不进「待我审」，只进总览。否则一人既能做又能批，两段审核就是形式。
- **代审可追溯**：部门没有在岗管理员时，平台审核员可代做第一级；审计记录写清 `stage=department`、`acting=<代审人>`，不要伪装成部门自己过的。
- **两级的分工**：第一级看「业务对不对、字段接对没」（部门自己最清楚）；第二级看「会不会改变公司口径、是不是要跨部门共享」（能力提升与共享范围）。

## 3. 队列显示什么

- **部门管理员**：`status='pending' AND review_stage='department' AND org_unit_id IN administered_org_unit_ids AND updated_by <> me`。卡片上标一句「这一页过了部门级还要公司级复核」（当它声明了 `public` 或公司级能力时），否则部门会以为点一下就上线了。
- **平台审核员**：默认只列 `review_stage='company'`；另给一块**只读**「全公司待审总览」，含还没过部门级的页。否则第一级卡住时，平台侧看到的是 0，等于没人管。
- **两种身份都有**：同一页出两个标签（本部门 / 全公司），不合并成一串——合并后看不出自己在以哪个身份点。
- 退回照旧走 `review.REJECTION_CODES` 那七个码，不新增词汇；决定列表按 `review_stage` 分组。

## 4. 怎么区分：三个选项的比较

| 方案 | 能不能表达「本部门」 | 会不会被文案改动打断 | 与现有模型的关系 | 评价 |
|---|---|---|---|---|
| 靠岗位类型（岗位标题/编码字符串匹配） | 勉强 | **会**：改个岗位名就失效 | 把权限写进文案 | 不要 |
| 靠组织层级深度（上级组织可审下级） | 能，但要多重归属与平级规则 | 不会 | 与 `administered_org_unit_ids` 的「管自己部门」语义冲突；公司层没有父部门 | 不推荐 |
| **靠新权限点 + 现有组织关系** | 能 | 不会 | 0008 已开先例（`review` 本来就是从 `workforce.grants/manage` 拆出来的窄权限） | **推荐** |

推荐落点：

- 保留 `workforce.interfaces/review`，语义收窄为**部门级审核**（发给部门管理员岗位）。
- 新增 `workforce.interfaces/review_company` = **公司级审核**（发给平台/系统管理员岗位）：`public` 模板、跨部门页、带 `REVIEWED_CAPABILITIES` 的页，以及代审第一级。
- 范围判断一律用已有的 `administered_org_unit_ids` / `has_company_scope`（`security.py:318-341`），**不新增范围概念**；等 `SCOPE GAP` 补上后，队列过滤可以平滑切到 `grants.scope`，接口不变。

## 5. 状态机与字段（最小改动）

- **不动 `status` 枚举**（`draft` / `pending` / `active` / `archived` 已被迁移、测试和界面文案依赖）。
- 加一列 `review_stage text NOT NULL DEFAULT 'department' CHECK (review_stage IN ('department','company'))`。`status='pending'` + `review_stage='company'` = 第一级已过、等公司级。
- 提交审核入口仍是唯一那一处（`department_workbench.html:87`），不改；提交时写 `review_stage='department'`。
- 批准时推进：`department` 通过 → 若页面声明了 `public` / `REVIEWED_CAPABILITIES` / 跨部门 `based_on`，转 `review_stage='company'`；否则直接 `active`。`company` 通过 → `active`。任一级退回 → `draft`，`review_stage` 复位 `department`。
- `meta.review`（`descriptor.py:500-508`、`543-551`）**不替代**这两个权限点：它记录的是「能力提升的书面批准」，它现在是校验器要求的一个字段，谁都能填。两者一起用才算数——字段有值 **且** 平台审核员点了通过。

## 6. R1 那条并进来：两个页面打不开不是权限

- 演示库（`workhub-live` 55460）实测：ADMIN001 `reports/read=True`、company_scope=True；ADMIN002、DESIGN001 也都 `reports/read=True`；只有 STAFF001 是 `False`。所以「**管理员也被弹回**」不能用权限集解释。
- 真因：那两页是 **schema 0.1**。`design-style-development` 是 active 的 0.1 页；`design-weekly-test` 在演示库没有 active 版本（1 份 draft + 8 份 archived，全是 0.1）。两者 descriptor 里的 `item_card` / `list_block` / `progress_bar` / `evidence_input` 都不在 0.2 模块白名单里 → `render_interface` 抛 `MODULE_NOT_WHITELISTED`。
- 而 GET 上把渲染失败交给 `_denied()`，`_denied` **对 GET 一律 303 跳 `/progress`、且把原因丢掉**（`web.py:201-217`）→ 看起来和「没权限」一模一样。这就是「静默弹回」的全部来源。
- 注意：`_denied` 的静默对**权限**是有意的设计（它的 docstring 写得很清楚：这些链接菜单里本来就没有，来这里的是旧书签或手输 URL，给一句解释只是噪音）。问题不在它——问题在**渲染失败这种服务端缺陷**被塞进了同一个出口。描述没过校验不是「你没资格看」，是「这页现在坏了」。
- 所以：补种子数据的 `reports/read` 只修好 STAFF001 那条，修不好管理员那条；那两页要升到 0.2 或重建才能打开。
- 与本方案同源的病是「判定不通过就静默降级」。审核分家只加权限点、不改这个，使用者看到的仍是「弹回去了」。建议单独一笔：**把渲染失败从 `_denied` 里分出来**——权限与「不存在」保持现状的静默跳转，描述未通过校验则回一个写清原因的页面（`RenderError` 原文 + 这页是哪个 schema 版本 + 该找谁），并且**记一条服务端日志**。可以和本方案同批，但别拖到试用之后。

## 7. 建议实现顺序（等拍板再动）

1. 迁移：加 `review_stage`、加 `workforce.interfaces/review_company`、种子数据按岗位发权限（部门管理员 → `review`，平台/系统管理员 → `review_company`）。
2. `/reviews` 队列按身份过滤（部门级 / 公司级两组 + 只读总览 + 作者回避）。
3. 批准逻辑按 `review_stage` 推进；第一级过后判断要不要转公司级。
4. （独立一笔）渲染失败不再走 `_denied`：回一个写清原因的页面 + 一条服务端日志（权限的静默跳转保持不动）。
