# 审核死锁：先批准才能声明、先声明才需批准 —— 四问答与改动面

- 谁要的：Workhub负责人（「三条判据各自怎么造出待审页 / 校验该在哪一步要 `status=approved` / 改动面与老数据 / 平台代审怎么配合」，本轮只出方案不动代码）
- 对应文件：`app/workhub/descriptor.py`（`:500-507` 能力条款、`:540-553` 公开条款、`:572` `validate_descriptor`）、`app/workhub/web.py`（`:730` 部门新建、`:1652` `/setup/interfaces`、`:1004` 提交审核、`:1240` `_activate_page`）、`app/workhub/review.py:202` `needs_company_review`
- 结论：卡点不在判据，在**校验位置**——「有没有被批过」被写成了**文档自身的字段要求**，于是只有作者能写、而作者写的时候还没人批。改法是把批准从「作者声明」改成「系统在启用时盖章」：起草与提交不要求，启用那一刻由这次批准写成，只有「管理员直接建上线页」这条无审核的路仍要求文件自带批准。

## 1. 现状：两个东西都拦在同一个错位置

### 1.1 校验发生在**创建**，不在提交、也不在启用

`validate_descriptor` 全仓只有四个调用点：

| 调用点 | 场景 | 现在的要求 |
|---|---|---|
| `web.py:730` | 部门工作台「新建页面」（落 `status='draft'`） | **要求 `meta.review` 已批准** ← 死结在这 |
| `web.py:1652` | `/setup/interfaces` 管理员直接建 `status='active'` | 要求已批准（这条路没有审核过程，合理） |
| `plugin_cli.py:69` | `workhub plugin <file>` 交上去之前自检 | 同上 |
| `upgrade.py:118` | 0.1 → 0.2 转换自检 | 同上 |

而**提交审核**（`web.py:1004` `POST /departments/{org}/{id}/submit-review`）只改 `status='pending'`、`review_stage='department'`，**不重跑校验**；`_activate_page`（`web.py:1240`）也不校验。所以：作者在创建那一刻就被要批准，之后才轮到审核——顺序反了。

### 1.2 没有一行代码会写 `meta.review`

`grep` 全仓，`meta.review` 只有两处**读**（`descriptor.py:502`、`:543`），没有任何地方**写**。也就是说即使审核通过、页面启用，库里那份 descriptor 的 `meta.review` 仍然是作者当初写的 `{"status": "draft"}`。因此这不是「先有鸡还是先有蛋」的哲学问题，而是**这道校验永远无法被满足**：批了也不会有人把 `approved` 写进去。

两条判据的实测（`validate_descriptor` 直调，0.2 样张）：

```
public + review draft     -> [DATA_RULE_VIOLATION] meta.review: public templates require status=approved
public + review approved  -> 只余样张自身的问题，本条消失
capability + review draft -> [CAPABILITY_ESCALATION] capabilities[aggregate:read:company]: needs a recorded second-level approval ...
```

即：**能否通过校验，取决于作者自己在 JSON 里写没写 `approved`**——这是自证，不是审批。作者手写 `"review": {"status": "approved", "reviewed_by": "x", "reviewed_at": "2026-10-30"}` 就能过（第二组结果就是这么来的）。真正的批准记录在数据库里（`interfaces.status/reviewed_by/reviewed_at` + `workforce_audit_events`），文档里那份是一份**副本**，不该是**凭据**。

### 1.3 第三句替作者写的话：现在库里那两条「待审的公开页」是测试直接 INSERT 的

测试库 55433 有 8 行，其中两行是公开页、`meta.review={'status':'draft'}`：

```
design-sampling-vnext  pending  v7  meta.visibility=public  meta.review={'status':'draft'}
hq-weekly              pending  v1  meta.visibility=public  meta.review={'status':'draft'}
```

它们由 `tests/test_review_stages.py:124` 的 `page()` 辅助函数**直接写 SQL**造出来，绕过了创建路由——所以测试里「公开页能走到公司终审」是真的能跑通，只是**真实作者走不到**。这正是缺陷被测试掩盖的方式：单测验了后半段，入口在后半段之前就关了。

## 2. 三条判据各自怎么造出待审页

统一前提（改后）：**作者一律不写 `meta.review`**；写作时想声明什么就声明什么，批准与启用由平台那一票完成。部门初审 → 需升级则转公司终审 → 平台批准时启用并按实际写回 `meta.review`。

### 2.1 公开（`meta.visibility = "public"`）

- **作者写什么**：`"meta": {"visibility": "public", "review": {"status": "draft"}}`（`review` 可省）。行上 `visibility` 列仍是 `department`——`web.py:763` 的草稿插入把可见性写死成 `department`，公开只在启用时由 `_activate_page` 提升（`web.py:1252-1262` 的 `requested_visibility`）。所以草稿和待审期间，公众看不到它。
- **提交**：`status='draft' → 'pending'`、`review_stage='department'`（`web.py:1035`，会把级别重置为部门级，撤回后重交不会抄近路）。
- **谁审**：部门初审（`workforce.interfaces/review` 且页面组织在范围内、非作者）；`needs_company_review` 因 `public` 返回真 → 部门通过只记 `interface.review_stage_passed`、`review_stage='company'`，不写 `reviewed_by`；公司终审（`workforce.interfaces/review_company`）批准。
- **怎么启用**：平台那一票走 `_activate_page`：`status='active'`、`visibility='public'` 落地、descriptor 的 `meta.review` 由系统写回。**这一步是唯一能让它上线的地方。**

### 2.2 声明公司汇总（`capabilities` 含 `aggregate:read:company`）

- **作者写什么**：`"capabilities": ["entries:write", "entries:read:dept", "aggregate:read:company"]`，不写 `meta.review`。
- 其余与 2.1 相同：部门初审 → 升级 → 平台终审 → 启用时盖章。
- 附一句实话：这个能力目前只影响「要不要公司终审」和汇总口径（`preview_descriptor` 的 `aggregates_preview`），运行时没有强制点。盖章让它有了可追溯的出处，真正的强制在数据层，那是另一件事。

### 2.3 跨部门（`based_on` 指向别的部门的页）

- **作者写什么**：无。判据来自行上的 `based_on`（`web.py:1210` `_cross_department` 查 `based_on` 那一行的组织），不来自文档。
- **但这条路现在还造不出来**：`based_on` 全仓只在一处被写（`web.py:763`），取的是**本部门同 slug 的 active 版本**；没有任何入口能让你把起点指到别的部门的页面。所以「跨部门」这条判据在真实使用中恒为假——测试第四轮说的「只有跨部门那条真跑通过」，是通过 `test_review_stages.py:71` 的纯逻辑调用跑通的，不是走过页面。
- **要让这条成立**，需要补一个「以别部门的页面为起点」的入口（最小做法：新建页表单多一个可选的「起点页面」选择器，只列本人读得到的 active 页；服务端校验该 `interface_id` 存在且自己能读，再写进 `based_on`）。这是**第二个缺口**，和本条死锁同源但不同因，改动量约 40 行 + 一个表单字段，建议排在死锁修复之后单独一笔。

## 3. 校验该在哪一步要 `status=approved` —— 答案

**起草不要、提交不要、启用时不要求「它已经有」，而是「由这一票写成它有了」。全仓只剩一处要求文件自带批准：`/setup/interfaces` 管理员直建上线页。**

三条理由：

1. **能写它的只有作者，能批准它的只有别人。** 把「被批准」做成文档字段的前置条件，等于要作者在提交前自证已被批准，逻辑上无解；这也是今天两条判据都卡死的唯一原因。
2. **信源不能是副本。** 批准的权威记录是 `interfaces.status/reviewed_by/reviewed_at/review_stage` 加审计表。文档里的 `meta.review` 只能是**导出用的副本**——由系统在启用时写，谁都不能带着它走进来。这样「手写 approved 混过校验」这条也一并堵死。
3. **一处一处要求才不会两边打架。** 起草处要求、启用处也要求，就是今天这个样子：起草处的要求没人能满足，启用处的要求没人检查。只留启用这**一个**关口，而且这个关口本身是盖戳而不是查验。

具体落法（接口级）：

```python
# descriptor.py
def recorded_approval_gaps(descriptor) -> list[str]:
    """文档自称的批准是否缺失——只在「没有审核过程、文件直接上线」的路上用。"""

def validate_descriptor(descriptor, known_org_unit_codes=None,
                        known_position_codes=None, *, strict_v02=True,
                        require_recorded_approval=False) -> list[str]:
    # 两条旧条款（公开、二级能力）搬进 recorded_approval_gaps，只有显式要求时才并入
```

- `require_recorded_approval` **默认 False**：校验判断的是「这份文档合不合规」，不是「它被没被批过」；后者是流程状态，不该藏在文档校验里。
- `/setup/interfaces`（`web.py:1652`）传 `require_recorded_approval=True`：那条路没有任何人签过字，文件必须自带批准记录，否则平台等于用「导入」绕开了审核。
- `plugin_cli.py:69` 也按 True 走（CLI 的用途就是判断「能不能交上去」，`/setup` 收什么它就查什么）。
- `upgrade.py:118` 保持默认 False：升级自检是给作者看转换结果的，用严格口径会把 0.1 公开页升级报成一片红，等于让人以为转换坏了。
- **不要在提交审核处再加一道校验**：提交处不校验文档正是它该有的样子（作者只交代「我写完了」），要拦的是上线。

启用时的写法（`_activate_page`，`web.py:1253` 那条 UPDATE 之前）：

```python
descriptor = dict(page["descriptor"] or {})
meta = dict(descriptor.get("meta") or {})
meta["review"] = {
    "status": "approved",
    "reviewed_by": <批准人 employee_code>,       # 人，不是角色
    "reviewed_at": <ISO8601 UTC>,
    "stage": signed_level,                        # department / company
    "version_no": page["version_no"],
}
descriptor["meta"] = meta
# UPDATE ... descriptor = %s::jsonb
```

盖章后自检一次：`validate_descriptor(new_descriptor, require_recorded_approval=True)` 若仍有问题就**拒绝启用并回显**（防御手写的 `meta.review` 与系统写入撞车；正常路径下这一步永不为空，它只是兜底，不是第二道流程）。

## 4. 改动面

| 文件 | 改什么 | 规模 |
|---|---|---|
| `app/workhub/descriptor.py` | 新增 `recorded_approval_gaps()`；把 `_check_capabilities`（`:500-507`）与 `_check_visibility`（`:540-553`）里的批准条款搬进去；`validate_descriptor` 加 `require_recorded_approval` 参数；`__all__` 补新函数 | ~55 行 |
| `app/workhub/review.py` | 新增 `stamp_approval(descriptor, *, reviewer_code, at, stage, version_no) -> dict`（纯函数、可单测），`_activate_page` 调用它 | ~25 行 |
| `app/workhub/web.py` | `_activate_page` 写回 descriptor（+ 盖章后自检）；`/setup/interfaces` 传 `require_recorded_approval=True`；新建/提交两处**不动** | ~30 行 |
| `app/workhub/plugin_cli.py` | `check_file` 传 `require_recorded_approval=True`；报告里那句「谁来批」加一行说明 | ~6 行 |
| `app/workhub/upgrade.py` | 不改（默认口径放宽，转换报告少一片假红） | 0 |
| `docs/architecture/p0-interface-contract.md` | §「visibility / capabilities」两段改成「文档可声明，批准由升级节点记录」；`validate_descriptor` 签名那段补 `require_recorded_approval`（签名兼容：可选关键字参数，返回值仍是 `list[str]`） | ~15 行 |
| `tests/test_descriptor_v02.py` | `test_company_aggregate_needs_recorded_approval` 拆成两态：默认不报 / 传 True 报 | ~10 行 |
| `tests/test_descriptor_validation.py` | `test_public_template_needs_approval`、`test_approved_public_template_allowed` 同上 | ~10 行 |
| `tests/test_review_stages.py` | 新增：公开页走完整路由（新建 → 提交 → 部门过 → 平台批）后 `visibility='public'` 且 `meta.review.status='approved'`；能力页同理；`/setup` 不带批准仍被拒；盖章后严格校验通过 | ~90 行 |
| `tests/test_plugin_cli.py` | 公开/能力文件 check 仍判红（与 `/setup` 一致） | ~15 行 |

**不要迁移**：表结构一点不动（`interfaces` 已有 `review_stage`、`reviewed_by`、`reviewed_at`、`descriptor`）。旧数据也不需要回填，理由见下。

### 4.1 老数据怎么办

先查现状（两个库都跑过）：

- 演示库 55460：`workhub.interfaces` 共 16 行，**没有一行**声明 `public`，**没有一行**带 `aggregate:read:company`。→ 新规则对演示库零影响。
- 测试库 55433：共 8 行，两行是公开页（见 §1.3），都是测试直接 INSERT 的、`meta.review={'status':'draft'}`。改后它们从「永远批不了」变成「可以正常走完两级」——这正是要修的症状，不需要补数据。

所以：**零迁移、零回填**。若担心将来出现漏网的 active 公开页，上线前跑一次自检查询即可（结果为空才算清白）：

```sql
SELECT slug, status FROM workhub.interfaces
 WHERE descriptor->'meta'->>'visibility' = 'public'
    OR (descriptor->'capabilities') ? 'aggregate:read:company';
```

（`?` 是 jsonb 的「数组含此元素」。）

## 5. 平台代审怎么配合，不会绕回死结

死结的成因是「作者要自证已批」，代审没有参与过这个循环；改完之后代审只需要按原样工作：

1. **代审只签第一级。** 部门里除作者外没有别的初审人时，平台点的那一票 `acting='company_proxy'`、`stage='department'`，审计里两条都写死——这已经在 `5cff622`/`d1787a4` 里了。
2. **公司终审仍要平台再点一次**，不会因为「刚才已经签过」就自动升格。两条审计记录、两个时间戳，`meta.review.stage` 最终写 `company`。一个人连点两次是概念稿 §4.5 明写允许的（「二级就是两级节点，点通过即可，同一人可连批」），保险在审计与数据层，不在审批环节。
3. **盖章只发生在上线那一票。** 部门代签后若转公司终审，页面还没上线，descriptor 不改（可撤回、可退回，撤回不留下假批准）。
4. **不会形成新环**：作者侧不再看 `meta.review`，平台侧不需要作者先写 `approved`；`needs_company_review` 只看 `visibility`/`capabilities`/`based_on`，与批准状态无关，所以两级判据在两级之间不会翻转（作者在两段之间改不了 descriptor，改内容要撤回重交，`review_stage` 会被重置成部门级）。

## 6. 顺带查出的三件事（都不阻塞本条，列出来免得下一轮又挖一遍）

1. **跨部门判据没有入口**（§2.3）：`based_on` 只能指向本部门同 slug 的上一版。要么补入口，要么承认这条判据暂时只是防御性的。建议补，约 40 行。
2. **契约 §4 说「首次上架」也要二级审批，代码没实现**：`needs_company_review` 只认三条，全新页面只要不是公开/带公司能力，部门一家签完就上线。按 §4 字面该补第四条判据（该 slug 从未有过 active 版本）。**我不建议本轮补**：它会把所有新页都推到平台，属于流程口径变更，该单独拍；本条死锁与它无关。
3. **`meta.review` 现在是「谁写谁说了算」**：改完后它变成系统副本，但**历史文件**里手写的 `approved` 仍会被 `require_recorded_approval=True` 的两条路（`/setup`、CLI）接受。这是有意保留的：导入路径本来就是「平台替文件背书」，唯一能给它加一道的办法是要求 `reviewed_by` 必须是库里的成员工号——建议下一轮做（约 10 行，一个 EXISTS 查询）。

## 7. 验收口径（实现时照这个验）

- 新建公开页不报批准问题；提交后 `review_stage='department'`；部门通过后 `review_stage='company'` 且 `reviewed_by` 仍为空；平台批准后 `status='active'`、`visibility='public'`、`descriptor->meta->review->status='approved'`、`reviewed_by` 是平台工号。
- `/setup/interfaces` 交一份公开但无批准的文件 → 仍被拒，报 `DATA_RULE_VIOLATION ... public templates require status=approved`。
- 作者手写 `meta.review.approved` 走部门路径 → 部门通过后页面**不会**因此跳级（判据不看它），平台批准时被系统覆盖成本次记录。
- `pytest` 真库 0 skipped；`pytest -k "not layout"` 与全量各跑一次。
