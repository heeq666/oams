# 账号中心组织与人员目录同步

状态：**Rust 已实现**（2026-12-19，迁移 `rust/migrations/0019_directory_sync.sql`）。
适用范围：OAMS 作为下游，从账号中心或其他兼容目录接口**单向拉取**部门和全部人员。不绑定具体客户。

## 1. 边界

- 目录源只提供「组织和人员是谁、在哪个部门、担任什么职务」。
- OAMS 继续本地管理岗位权限：同步创建的岗位**不附带任何 `permission_grants`**，不会自动下发管理员或业务权限。
- 成员外部身份用 `provider_id + tenant_id + subject_id` 绑定，`subject_id` 是账号中心的稳定 `user_id`（即 OIDC `sub`），不靠姓名、手机号或工号猜配。
- 同步令牌用 `OAMS_SECRET_KEY` 加密后落库，页面只写不回显、日志与审计不记录正文；改令牌即轮换，清空无法保存。

## 2. 配置

位置：设置 → 登录与身份旁边「组织同步」（需要公司管理员，或 `workforce.identity/manage` 权限）。

每个身份提供商对应一份配置：

| 字段 | 说明 |
| --- | --- |
| 名称 | 页面展示名 |
| 身份提供商 | 必须是「登录与身份」里已经配置的提供商；同步写入的外部身份使用它的 `provider_id` 与 `tenant_id`，OIDC 登录才能直接匹配 |
| 目录接口地址 | 根地址，例如 `https://account.example.com`；OAMS 请求 `<根地址>/api/org-sync/v1/directory` |
| 服务令牌 | 账号中心签发的独立同步令牌（Bearer）；首次必填，之后留空保持不变 |
| 同步间隔 | 1 到 1440 分钟；后台每 60 秒检查一次到期的启用配置 |
| 归属根组织 | 外部顶层部门挂到哪个已有组织下；如果外部返回的顶层部门名称与它相同，则直接对应为它本身（避免重复根） |
| 职务别名 | 每行 `外部原写法=统一岗位名`；保存时归一空白并去掉全角/半角差异 |
| 状态 | 停用后不再定时同步，也不能手动同步 |

修改接口地址、根组织、职务别名或更换令牌以外的结构配置时，游标会清空，下次同步自动拉完整快照并重新套用规则。需要补齐上游新增字段（例如账号加入时间 `joined_at`）或人工核对存量成员时，点同步卡片上的 **完整同步**：本次请求不带游标拉完整快照，成功后用响应里的新游标继续后续增量；不修改配置，失败时保留原游标和原数据。

## 3. 接口契约（v1）

```http
GET {base}/api/org-sync/v1/directory?cursor=<opaque>&limit=200
Authorization: Bearer <sync token>
Accept: application/json
```

```json
{
  "schema_version": 1,
  "generated_at": "2026-12-19T10:00:00Z",
  "full": true,
  "next_cursor": "opaque-token",
  "has_more": false,
  "departments": [
    {
      "external_id": "稳定部门 ID",
      "parent_external_id": "上级稳定部门 ID 或 null",
      "name": "仓储部",
      "path": "NICEBAD/仓储部",
      "status": "active",
      "updated_at": "2026-12-19T10:00:00Z"
    }
  ],
  "users": [
    {
      "external_id": "账号中心 user_id（OIDC sub）",
      "username": "可选登录名",
      "display_name": "姓名",
      "status": "active",
      "department_external_ids": ["稳定部门 ID"],
      "job_title": "质检员",
      "joined_at": "2024-03-15T08:30:00Z",
      "updated_at": "2026-12-19T10:00:00Z"
    }
  ]
}
```

- 状态沿用账号中心的 `active / pending_activation / suspended / departed`；OAMS 映射为 `active / pending / suspended / departed`。
- 人员可选字段 `joined_at`（也接受别名 `joinedAt`）表示账号加入/建账日期：支持 ISO 8601 UTC/带偏移时间戳（如 `2024-03-15T08:30:00Z`）或 `YYYY-MM-DD`。缺省或为 `null` 时保留 OAMS 已有日期，不用本次同步时间填充；格式无法解析时本次同步失败并回滚，不写入半截数据。
- 不带 `cursor` 或游标失效时返回 `full: true` 完整快照；带有效游标返回增量变化（`full: false`），`has_more: true` 时用返回的 `next_cursor` 继续翻页。
- 未知字段忽略；`schema_version` 不是 `1` 拒绝同步；响应上限 8 MB、最多 100 页，单个请求 30 秒超时，不跟随重定向。
- 令牌无效返回 401；OAMS 记录失败原因，保留上次成功的数据和游标，不会把同步失败写成半截数据。

## 4. 落库与映射规则

### 部门

- 用 `org_unit_external_refs.source_system = provider_id` 保存稳定 `external_id` 与本地 `org_units` 的对应。
- 新建部门生成稳定的 `SYNC-xxxxxx` 编号；改名、移动更新同一条 `org_units` 记录，移动前检查循环。
- `status=inactive` 更新为停用；`full: true` 完整快照里不再出现的已同步部门也标记停用（根组织本身不动）。
- 未配置根组织时，外部顶层部门直接作为根；配置了根组织且外部顶层同名时直接映射到它。

### 成员与登录

- 新成员写入 `workforce_members`，`external_job_title` 保留最近一次同步的原始职务；同时写入 `member_external_identities`（状态 active）。
- 全量与增量同步都会把人员 `joined_at` 写入 `workforce_members.joined_at`（`date`）：ISO 时间戳按 Asia/Shanghai 日历日取日期；新增成员一并写入，已有成员日期变化时更新并记 `member.directory_updated`（`before/after.joined_at`）。同一日期重复同步不产生更新（幂等）；缺省/null 不清空已有日期，确实没有日期的新成员保持为空、列表显示「—」，不写同步时间或假数据。
- 待激活 `pending_activation` → `pending`：预建成员和任职，不可登录；不会设置本地密码。账号中心变为 `active` 后同步改为 `active`，之后即可通过已绑定的 OIDC 登录。
- `suspended` / `departed` 自动改为本地对应状态，递增 `token_version` 并吊销全部现有会话；`departed` 还会撤销个人授权、结束所有有效任职并写入 `departed_at`。
- 状态不允许登录时，OIDC/SAML 回调给出明确提示（未激活 / 已停用 / 已离职），不会建立会话。
- 同步不改已有成员的本地账号名，避免破坏密码登录；姓名会跟随目录更新（最长 80 字）。

### 职务到岗位/任职

- 每个「部门 × 归一后的职务」建一个**同步岗位**，在 `positions` 中用 `POS-SYNC-xxxxxx` 编号，并用 `directory_sync_positions` 记录归属，重复同步复用同一岗位。
- 同一岗位第一人为主职 `primary`，其余为 `concurrent`；如果成员已有本地主岗（例如系统管理员），同步任职为 `concurrent`。成员在多个部门时分别建立任职。
- 任职不重复：已有对应有效任职保持不变；调岗或换部门时结束旧任职并创建新任职；已离职成员不再安排新任职。
- 没有有效任职的同步岗位自动标记为停用，重新有人后恢复启用。
- 职务归一：
  - 空职务 → 归入每部门一个的「未填写职务」占位岗位，保留归属；
  - 人工别名优先；
  - 仅当「X」与「X员」两种写法都出现时才把「X员」归并为「X」（例如 质检员/质检、收发货员/收发货）；单独出现的「管理员」不会被改成「管理」；
  - 其他写法按原样建岗位，不猜测同义词。
- 同步页的「最近一次职务映射」列出每个外部原写法、归入岗位、处理方式（原样/自动归并/人工别名/空项占位）与人数，便于管理员核对和加别名。

## 5. 审计与运行记录

- `directory_sync_runs` 保留每个同步源最近 50 次运行（时间、方式 full/incremental、结果、摘要或错误）。
- `workforce_audit_events` 记录 `directory_sync.saved / completed / failed`，以及 `org_unit.directory_created/updated`、`position.directory_created`、`member.directory_created/updated`、`member.identity_linked`、`assignment.directory_created/ended`、`member.status_changed`（同步触发时 actor 为空）。审计只追加不修改。

## 6. 验证步骤

1. 账号中心用 `account-center org-sync-token-create --label ...` 生成令牌（只显示一次），确认账号中心版本包含 `/api/org-sync/v1/directory`。
2. 在 OAMS「设置 → 组织同步」选好身份提供商，填账号中心根地址和令牌，根组织选公司根（例如 NICEBAD），保存。
3. 点「立即同步」。首次应为完整同步：核对成员总数（全部账号，含待激活）、部门数、待激活状态、任职与组织树。
4. 上游已提供 `joined_at` 但存量成员加入时间为空时，点一次「完整同步」：应补齐已有成员的加入日期，在「成员与权限」列表核对「加入时间」显示 `YYYY-MM-DD`，确无日期的个例才显示「—」。
5. 再点「立即同步」：使用游标，增量应为 0 变更，成员、部门、岗位、任职数量与加入日期都不变。
6. 在账号中心改名/调岗/停用/离职/激活后，再同步或等定时任务：核对对应成员状态、部门、职务和旧会话是否失效。
7. 在「审计」里核对同步事件与来源；在「花名册」核对全部成员及部门、职务和状态；在「组织架构」核对缩进部门树与停用标记。

## 7. 已知边界

- 当前是一次最多 8 MB/100 页的拉取；账号中心侧按事件游标增量，未按更新时间做冲突合并，双方以账号中心为准。
- 账号中心每次完整快照会包含历史停用的部门行，OAMS 会按停用状态保留；不会物理删除任何部门或成员。
- 同步不改本地 `workforce_members.username`，也不写本地密码；成员必须通过已配置的 OIDC/SAML 身份提供商登录。
- 同步不创建任何权限授权，不自动把成员放进管理员岗位。
