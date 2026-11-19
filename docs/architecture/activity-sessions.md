# 活动（一场会）· 框架契约 v1

状态：草案（2026-11-19，老大拍板方向：先做「一场活动」的骨架，拿选品会当验收样例）
口径：**这是框架内置的一类页面，不是 descriptor 拼出来的**——它有自己的状态与动作，descriptor 只负责「无状态的展示与登记」。

## 1. 为什么要这一层

现有页面模型是「一次提交一条记录」：填表、提交、看汇总。它没有「一场正在进行的事」这个概念，
所以现场类应用（选品会、评分、报名、排班）压进来都会退化成表单页。这一层补的就是缺的这四件：

1. **一场活动**：有名字、有开始和结束、有「现在进行到哪一项」。
2. **参与人**：能进这一场的人（本轮＝本组织成员；外部临时参会人下一轮）。
3. **每人每项一条**：我的那一票，能改自己的，重复提交覆盖自己；别人看不到我的选值，只看汇总。
4. **只读清单**：这一场所有项、每项汇总，结束后部门可查。

## 2. 数据表（`oams` schema，加在 `schema.sql`）

```sql
create table oams.activities (
  activity_id     uuid primary key,
  org_unit_id     uuid not null references oams.org_units(org_unit_id) on delete cascade,
  title           text not null,
  options         jsonb not null default '["S","A","B+","B","C"]'::jsonb,  -- 可选值，按顺序渲染
  status          text not null default 'draft' check (status in ('draft','live','ended')),
  current_item_id uuid,                       -- 指向 activity_items；null = 还没开始/已结束
  created_by      uuid not null references oams.workforce_members(member_id),
  created_at      timestamptz not null default now(),
  started_at      timestamptz,
  ended_at        timestamptz
);

create table oams.activity_items (
  item_id     uuid primary key,
  activity_id uuid not null references oams.activities(activity_id) on delete cascade,
  position    int  not null,
  title       text not null,
  subtitle    text,
  payload     jsonb not null default '{}'::jsonb,   -- 领域字段（款号、品类、设计师…），只展示不解析
  unique (activity_id, position)
);

create table oams.activity_participants (
  activity_id uuid not null references oams.activities(activity_id) on delete cascade,
  member_id   uuid not null references oams.workforce_members(member_id) on delete cascade,
  role        text not null default 'voter' check (role in ('voter','host')),
  joined_at   timestamptz not null default now(),
  primary key (activity_id, member_id)
);

create table oams.activity_votes (
  activity_id uuid not null,
  item_id     uuid not null,
  member_id   uuid not null references oams.workforce_members(member_id) on delete cascade,
  value       text not null,
  note        text,
  created_at  timestamptz not null default now(),
  updated_at  timestamptz not null default now(),
  primary key (activity_id, item_id, member_id),
  foreign key (activity_id, item_id)
    references oams.activity_items(activity_id, item_id) on delete cascade
);
```

- 主键即约束：`(activity_id, item_id, member_id)` 保证**每人每项一条**，重复投票走 `on conflict … do update`，
  `updated_at` 跟着改（「覆盖自己的原评分」由此成立，不需要应用层去重）。
- `activity_items` 需要补一个 `unique (activity_id, item_id)`，或把主键设成 `(activity_id, item_id)` 以便上面那个复合外键成立——
  实现时二选一，别留一个指不到的复合外键。

## 3. 权限（三档，按人算，不按票算）

| 动作 | 谁能做 |
|---|---|
| 建活动、改项、开始/结束、切当前项 | 该部门管理员；或本活动 `role='host'` 的成员 |
| 投票、改自己那一票 | 本活动参与人（`activity_participants` 有记录）且活动 `status='live'`，且**只能投当前项** |
| 看进行中的实时汇总 | 参与人与部门管理员；**只给汇总，不给别人的选值** |
| 看结束后逐项清单 | 该部门读写权限内（与部门页面一致） |

硬规则：**别人的单条选值永不返回**。参与者视角只拿到「我投了什么 + 每项已评人数 + 每档计数」。

收紧一条（2026-11-19 后端提出、我拍板）：**只能投当前项**。现场是一项一项过的，允许补投历史项等于留下事后改分的口子；切项后旧值留在库里（清单照常统计），但不再接受写入。

拒绝口径：域函数一律抛 `activity.ActivityError`，`str(exc)` 就是可以直接显示给用户的中文句子——界面不再自己编拒绝文案。

### 3.1 域函数入口（`app/oams/activity.py` 的 `__all__`）

改会期只能走这些函数，别在 web 层自己写 SQL：

| 函数 | 做什么 | 谁能做 |
|---|---|---|
| `create_activity(conn, *, actor_id, org_unit_id, title, options=None, participant_ids=())` | 建一场会（草稿态），可同时定参与人 | 部门管理员 |
| `add_item` / `reorder_items` / `delete_item` | 加项、调顺序、删项 | 主持人 |
| `start_activity` / `end_activity` | 开始（草稿→进行中）、结束（进行中→已结束，当前项指针清空） | 主持人 |
| `switch_current_item` | 切当前项 | 主持人 |
| `join_activity(conn, activity_id, member_id, *, role='voter', actor_id=None)` | 把人加进参与人名单（投票人／主持人） | 主持人 |
| `leave_activity(conn, activity_id, member_id, *, actor_id)` | 把人移出参与人名单；**不许踢最后一位主持人**，live 能踢、ended 后拒；**票不删**，返回里给 `removed_with_votes` 与 `votes`，清单照常统计 | 主持人 |
| `resume_activity(conn, activity_id, *, actor_id)` | 只能 ended→live：`ended_at` 置空、当前项回第 1 项、写 `activity.resume` 审计 | 主持人 |
| `cast_vote(conn, activity_id, item_id, *, member_id, value, note=None)` | 投或改自己那一票（只能当前项、只能 live） | 参与人 |

读侧：`get_activity` / `list_activities`（带 `item_count` / `participant_count` / `my_role` / `can_host`）/ `vote_summary` / `my_votes` / `participant_progress` / `can_host`，以及三屏 `vote_screen` / `host_screen` / `items_screen`（键冻结，见 §8）。

## 4. 三屏

1. `/activities/{activity_id}` —— 参与人投票屏（手机优先）
   - 顶部：活动名 · 第 n/N 项 · 已评 x/y 人
   - 当前项标题与副标题（payload 逐行展示）
   - 选值按钮：`options` 逐个大按钮，我已投的那个高亮；点一下即提交，可改
   - 底部：上一项 / 下一项（**只有主持人能切**；参与者只读当前项）
   - 轮询：主持人切项后，其他人的屏在 2–3 秒内跟着换（htmx `hx-trigger="every 3s"`，只换内容区，别整页刷）

2. `/activities/{activity_id}/host` —— 控制台（桌面）
   - 项列表（可加、可删、可上移下移）、当前项高亮并可「切到这一项」
   - 开始 / 结束；结束后当前项置空、状态 ended
   - 实时汇总：每项各档计数、已评人数

3. `/activities/{activity_id}/items` —— 只读清单
   - 全部项 × 各档计数 × 已评人数；排序按 position
   - 结束后才出现「逐条明细」入口（进行中不给，防串票影响现场）

## 5. 与既有模型的关系

- **不进 descriptor**：descriptor 描述「无状态页面」；活动是「有状态的会」。descriptor 的 `actions` 是记录级状态流转，不是会期控制。
- **审计**：开始、结束、切项、删项、恢复写 `workforce_audit_events`（`activity.start` / `activity.end` / `activity.switch_item` / `activity.item_delete` / `activity.resume`）；
  **投票与参与人增删不写审计**（一次会几百条，噪声会淹掉真记录），投票结果本身就在 `activity_votes` 里。
- **导出**：清单页后续接 `export:dept`，本轮不做。
- **MCP**：本轮不加工具；下一轮加「建活动 / 加项 / 看汇总」三个。

### 5.1 票的可见性由数据库策略兜住（2026-11-19）

「别人看不到我的原始选值」不再靠每个接口自己记得过滤，而是 `oams.activity_votes`
上的行级安全策略：

- **看得见**：自己那一行；或本人是这场的主持人（`oams.activity_is_host()`）。
- **看不见**：一条连接没设身份（`oams.member_id` 为空）时一律看不见——漏设身份是收紧，
  不是放开；这条方向反了就等于没做。
- **写入**：只能写 `member_id = 当前身份` 的行，替别人投会被数据库拒绝。
- **汇总**：分档计数与已评人数走 `oams.activity_vote_counts()` /
  `activity_rated_counts()`（`SECURITY DEFINER`，只吐计数不吐谁投了什么），
  移出参与人时的「他投过几票」走 `oams.activity_votes_of()`。
  原因：投票人自己 `group by` 只数得到自己那一票，汇总会永远显示 1。

前置条件：应用必须用**降权的运行时角色**连库（`OAMS_RUNTIME_DATABASE_URL`），
超级用户会绕过一切策略；老库要再跑一次 `oams db init` 才带上策略与函数。

## 6. 验收（拿选品会当样例）

1. 建一场「26C 秋选品会」，灌 18 个款式（款号/品类/设计师来自真实工程的数据形态）。
2. 三个浏览器身份（主持人 + 两个参与人）：主持人开播并切项，参与者**手机上点一个等级**，
   刷新/轮询后三个屏都显示同一当前项，进度从 0/2 → 2/2。
3. 同一人重复投票：库里**仍是一条**，`value` 变了、`updated_at` 变了。
4. 参与者接口返回里**不含**任何别人的 `member_id + value` 组合（用例断言，不是口头保证）。
5. 结束后清单页出现全部 18 项与各档计数；结束前该入口不出现。
6. 非参与人打开投票屏：能看当前项，点按钮被拒（403 或页面明确提示），不是静默无反应。
7. 结束后能恢复：主持人点「恢复活动」→ 状态回进行中、当前项回到第 1 项、结束后才出现的那张清单收起；恢复后投票照常落库。
8. 把人移出参与人名单：**他投过的票不删、清单计数不变**；最后一位主持人移不掉（被拒并给出中文原因）。

## 7. 不做的（本轮明确排除）

- 外部临时参会人（非组织成员）——下一轮。
- 简道云这类外部同步——走平台连接器，不在本层。
- 主持人独占（claim/heartbeat/接管）——本轮用「部门管理员 + host 角色」代替。
- 手机专用外壳版式——先用现有外壳在 430 宽度下可用即可。

## 7.1 payload 不上屏（2026-11-19 我拍板）

`activity_items.payload` 是**机器字段**（排序、筛选、以后接外部同步用），**任何一屏都不印它的键名**。
理由：键名是代码符号（`sku` / `wave` / `designer`），印到页面上违反「界面可见文字只回答这是什么、什么状态、下一步做什么」；
而且它必然与 `title` / `subtitle` 重复。作者要给人看的信息写进 `title` 与 `subtitle`，payload 只往里放机器要用的。

## 8. 三屏数据的键（冻结，2026-11-19 后端定）

要改名先改这份文档、再改代码，两边同时跟。断言与模板都按这里写。

- `vote_screen(conn, activity_id, member_id)`：`activity / index / total / current / options / counts / rated / participants / my_value / my_note / can_vote / can_host / is_participant`
- `host_screen(...)`：`activity / items / participants / current_item_id / can_host / options`
- `items_screen(...)`：`activity / items / participants / options / show_details / can_host`

三条会写错的地方：

1. `vote_screen` 的 `counts`、`rated` 是**当前项**的（没有当前项时 `counts={}`、`rated=0`），不是全场的；全场逐项要看 `host_screen` / `items_screen` 的 `items`。
2. `current` 与 `items` 每项：`item_id / position / title / subtitle / payload / counts / rated`；`activity` 是 `get_activity` 那套（`activity_id / title / status / org_unit_id / org_code / org_name / options / current_item_id / created_by / created_at / started_at / ended_at`）。
3. `participants` 名字一样、形状不一样：`vote_screen` 是**人数（int）**，`host_screen` 是**人名单**（`member_id / display_name / role / joined_at`），`items_screen` 又是**人数**。断言别当同一种。

`show_details` 只按 `status='ended'` 判，没有第二个开关；即便开了，放开的也只是聚合粒度（仍然只有 `counts` / `rated`），任何人的单条选值都不出现。
