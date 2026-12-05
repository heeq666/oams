# 身份提供商（SSO）接入设计

状态：**Rust 已实现**（2026-12-03，含本地密码登录），Python 基准尚未实现。迁移脚本 `rust/migrations/0001_identity_providers.sql`。
相关：`docs/runbooks/account-center-integration.md`（对外要对方确认的清单）、
`docs/architecture/member-grant-contract.md`（本地授权层）。

## 1. 边界

- **SSO 只负责认证**：证明「这次请求是某个外部主体」。
- **OAMS 负责授权**：成员、岗位、任职、授权、数据范围、审计，全部留在本地。
- **账号管理不做可选项**：不管接不接 SSO，成员与授权管理都必须存在；SSO 是可配置的登录方式，不是账号体系本身。

一句话：不接 SSO 时系统照常工作；接了 SSO 只是多一条登录入口，并把外部主体映射到已有成员。

## 2. 默认行为（未接入时）

- 登录页显示令牌登录，管理员在「成员」页签发短时令牌，或运维用 CLI 签发。
- 不显示「用公司账号登录」。
- 所有现有会话、审计、权限逻辑不变。

## 3. 数据模型

### 3.1 新表 `oams.identity_providers`

```sql
CREATE TABLE oams.identity_providers (
    provider_id    uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name           text NOT NULL,                 -- 显示名，如「公司统一登录」
    protocol       text NOT NULL,                 -- 'oidc' | 'saml'（v1 只实现 oidc）
    issuer         text NOT NULL,
    client_id      text NOT NULL,
    client_secret  text,                          -- 密文，见 3.3；SAML 时为证书
    scopes         text NOT NULL DEFAULT 'openid profile email',
    tenant_id      text NOT NULL DEFAULT '',      -- 多租户 IdP 的租户标识
    -- 属性映射：从 IdP 的 claim 取哪个值
    claim_subject  text NOT NULL DEFAULT 'sub',
    claim_employee text NOT NULL DEFAULT 'employee_number',
    claim_name     text NOT NULL DEFAULT 'name',
    claim_department text,
    -- 绑定策略
    link_policy    text NOT NULL DEFAULT 'existing_member',  -- 'existing_member' | 'pending_link'
    -- 状态
    status         text NOT NULL DEFAULT 'draft', -- 'draft' | 'active' | 'disabled'
    enforced       boolean NOT NULL DEFAULT false, -- 强制后隐藏令牌登录
    logout_url     text,
    created_by     uuid,
    created_at     timestamptz NOT NULL DEFAULT now(),
    updated_at     timestamptz NOT NULL DEFAULT now(),
    last_tested_at timestamptz,
    CONSTRAINT identity_providers_protocol_check CHECK (protocol IN ('oidc','saml')),
    CONSTRAINT identity_providers_status_check CHECK (status IN ('draft','active','disabled'))
);
```

约束：

- 同一时刻最多一个 `status='active' AND enforced` 的提供商；由服务端在事务里保证，不靠界面。
- `issuer` 与回调地址参与 state/nonce 校验，改配置必须重新测试。
- `status='disabled'` 立即拒绝新登录，并吊销该提供商签发的所有有效会话（`auth_provider = 'sso:<provider_id>'`）。

### 3.2 复用已有表

`oams.member_external_identities`（provider / tenant_id / subject_id / status / revoked_at）已在 schema 中，当前无代码使用。v1 直接用它：

- 一个有效映射由 `(provider, tenant_id, subject_id)` 唯一确定；
- 解绑写 `status='revoked'` 并保留历史，不物理删除；
- 绑定/解绑都写审计。

`oams.org_unit_external_refs` 留给后续组织同步，v1 不使用，也不根据部门 claim 自动授权。

### 3.3 密钥

- `client_secret` 用运行时主密钥加密后落库；主密钥来自环境变量 `OAMS_SECRET_KEY`（缺失时设置页只允许保存 draft，不允许启用）。
- 设置页**只写不回显**：保存后显示「已配置」，提供「重新填写」。
- 密钥轮换：改值即覆盖，历史不入审计正文，只记「更新了客户端密钥」。
- 不允许把密钥写进日志、审计 metadata、错误页或前端脚本。

## 4. 设置页 `/settings/identity`

位置：设置（一级）→ 登录与身份（二级）。权限：`workforce.identity/manage`（公司管理员默认拥有）。

### 4.1 列表页

| 列 | 内容 |
| --- | --- |
| 名称 | 提供商显示名 |
| 协议 | OIDC / SAML |
| 状态 | 草稿 / 已启用 / 已停用 |
| 强制 | 是 / 否 |
| 最近测试 | 时间与结果 |
| 操作 | 编辑、测试连接、启用、停用 |

### 4.2 编辑页字段

| 分组 | 字段 | 说明 |
| --- | --- | --- |
| 基本信息 | 名称、协议、Issuer、Client ID | Issuer 必须与 IdP 的 `iss` 完全一致 |
| 凭据 | Client Secret | 只写；留空表示不变 |
| 回调 | 回调地址 | 只读展示 `https://<本站>/auth/callback/<provider_id>`，复制给 IdP 配置 |
| 范围 | Scopes | 默认 `openid profile email` |
| 属性映射 | 主体 / 工号 / 姓名 / 部门 | 工号默认 `employee_number`；主体必须稳定 |
| 绑定策略 | 仅已有成员 / 允许待绑定 | 默认「仅已有成员」 |
| 登录行为 | 显示入口、强制 SSO、登出地址 | 强制时隐藏令牌登录，保留应急入口 |
| 测试 | 测试连接 | 发现地址走一次授权码流程，不建立成员会话 |

### 4.3 启用流程

1. 保存为草稿（允许参数不全）。
2. 点「测试连接」：服务端拉取发现文档与 JWKS，核对 `issuer`、签名公钥是否可用，把结果写在列表页（最近测试）。完整登录要再用测试账号走一次授权码流程。
3. 测试通过且必填项齐全，才允许「启用」。
4. 启用时二次确认，要求输入提供商名称；同时决定是否勾选「强制 SSO」。
5. 启用写审计；强制 SSO 后，登录页只剩「用公司账号登录」和折叠的应急入口。

### 4.4 回退

- 停用提供商：立即拒绝新登录、吊销该来源的会话，令牌登录恢复。
- 应急入口：仅公司管理员、仅本机或已登录管理员可进入；每次使用写审计（`session.break_glass`），有效期不超过 8 小时。
- 任何配置改动都不影响已签发会话，除非停用或强制切换；强制切换时提示「所有在线用户需要重新登录」。

## 5. 登录流程（OIDC v1）

1. `GET /auth/login/<provider_id>`：生成 `state`、`nonce`、PKCE，存服务端短期状态（5 分钟，一次性），302 到 IdP。
2. `GET /auth/callback/<provider_id>`：校验 `state` 一次性、`iss`、`aud`、签名、`nonce`、时间窗；失败一律不建会话，返回中文错误页并记审计。
3. 取 `sub` → 查 `member_external_identities`：
   - 命中且成员 `employment_status='active'`：建会话，`auth_provider = 'sso:<provider_id>'`。
   - 未命中且策略为「仅已有成员」：拒绝，提示联系管理员。
   - 未命中且策略为「允许待绑定」：写入待绑定请求（审计 + 管理页提示），拒绝登录，不自动建成员、不自动授权。
4. 成员状态为 `suspended` / `departed`：拒绝，并吊销该成员全部会话。
5. 建立会话时沿用现有规则：`token_version` 必须与成员当前版本一致；停用、解绑、离职一律递增版本。

## 6. 安全约束

- 不自动创建成员、不自动安排岗位、不自动发授权；外部部门 claim 只作匹配线索。
- 不在 `.env` 里写具体客户的 IdP 参数；配置只存数据库。
- 回调地址只接受配置中登记的域名；拒绝开放重定向，`next` 只收本站相对路径。
- `state` / `nonce` 一次性且绑定浏览器（短期 cookie 或服务端存储 + 会话绑定）。
- 每次登录、绑定、解绑、启用、停用、强制切换、应急登录都写 `workforce_audit_events`。
- 设置页所有写操作走 CSRF 校验，和现有管理页一致。
- 限流：同一 IP 与同一 provider 的回调失败次数做短时限制，防撞库式探测。
- 不把 IdP 返回的原始 token 落库；只存必要的 claim 快照（脱敏）供排查。

## 7. 审计事件

| 事件 | 触发 |
| --- | --- |
| `identity_provider.created` | 新建草稿 |
| `identity_provider.updated` | 修改配置（不含密钥正文） |
| `identity_provider.tested` | 测试连接（成功/失败） |
| `identity_provider.activated` | 启用 |
| `identity_provider.disabled` | 停用 |
| `identity_provider.enforced` | 切换强制 SSO |
| `member.identity_linked` | 绑定外部主体 |
| `member.identity_revoked` | 解绑 |
| `session.sso_login` | SSO 登录成功 |
| `session.break_glass` | 应急令牌登录 |

## 8. 验收清单

用测试 IdP（本地 mock，和 `check_session.py` 的 MockMcp 同思路）验证：

- [ ] 未配置 SSO 时，令牌登录与现有全部用例不变
- [ ] 草稿状态不改变登录页；启用后才出现入口
- [ ] 测试连接失败（签名错、`iss` 不符、`nonce` 不符、`state` 重放）都不建会话、不落敏感数据
- [ ] 未知主体：默认拒绝；待绑定策略下进待处理列表，仍无权限
- [ ] 已绑定成员登录后，权限/数据范围与令牌登录完全一致
- [ ] 停用成员、解绑身份、停用提供商后，旧会话在约定时限内 401
- [ ] 强制 SSO 后令牌登录隐藏，应急入口仍可用且写审计
- [ ] 设置页密钥不回显、不进日志与审计正文
- [ ] 配置改动、启用、停用都出现在审计页，事件名显示中文

## 9. 不做（v1）

- 密码、找回密码、邮箱验证、MFA —— 永远交给 IdP。
- 自助注册、自动建成员。
- SCIM / HR 组织同步（单独设计，先手工管理成员与岗位）。
- 多提供商同时强制；v1 允许配多个，但同时只有一个 enforced。

## 10. 实施进度

已完成（Rust）：

1. 迁移：`identity_providers` 表 + 索引；`member_external_identities` 的 `(provider, tenant_id, subject_id)` 唯一约束。执行方式：`oams-server migrate`（或直接跑 `rust/migrations/0001_identity_providers.sql`）。
2. 设置页（列表 / 编辑 / 测试 / 启用 / 停用 / 强制）与权限 `workforce.identity`。
3. OIDC 授权码 + PKCE 登录与回调，ID Token 支持 RS256（JWKS）与 HS256；会话写入 `auth_provider='sso:<id>'`。
4. 首次登录按唯一工号自动绑定已存在成员；未知主体拒绝；绑定与失败都写审计。
5. 登录页统一入口、强制 SSO、管理员应急登录；停用提供商即吊销其签发的会话。
6. 隔离演练：`rust/tests/check_session.py` 内置本地 mock IdP，覆盖第 8 节清单。

未做：Python 基准的大屏实现；「待绑定」列表页（当前未知账号只拒绝并记审计）；真实客户 IdP 联调。SAML 2.0 与 SCIM 2.0 见第 12 节。

## 11. 本地账号密码（未接 SSO 时的默认登录）

不接 SSO 的组织不需要另外部署身份服务器：默认用**团队邀请**加入，成员在账号菜单「修改密码」里自改密码。

- 管理员在「成员」页选岗位生成一次性邀请（1 / 7 / 30 天有效），把链接或邀请码发给对方。
- 受邀人打开 `/join/<邀请码>`，自己填工号、姓名和密码；加入后自动安排到该岗位，部门和权限跟着岗位走。
- 邀请只能用一次，可随时撤销；只存摘要，链接与邀请码只在生成时显示一次。
- 管理员直接「新建成员」保留为补录（没有链接可发、HR 导入时用），并可在成员页设置或重置密码（留空随机生成、只显示一次）。

- 密码用 Argon2id 摘要存储（`argon2` 库），不存明文、不回显；至少 8 个字符。
- 登录页默认是「工号 + 密码」；配置并启用 SSO 后多一个「用 XX 登录」；强制 SSO 后密码与令牌入口都收起，只留管理员的令牌应急入口。
- 成员页有「签发应急登录令牌」卡片（8 小时、只显示一次）：只给还没设密码或密码登录出问题时用，日常不用发。
- 同一工号 10 分钟内连续失败 5 次会暂时锁住密码登录；失败与成功都写审计（`session.password_failed` / `session.password_login`）。
- 改密写 `member.password_changed`，管理员设置/重置写 `member.password_set`。

**为什么不用 Keycloak / Casdoor / Authentik 取代本地密码**：那些是完整的身份服务器，要多一个进程、数据库和运维面；对"一个组织自用、成员由管理员维护"的场景过重。它们的价值在客户已经有统一身份或需要多应用单点登录时——那时直接部署它们，把 OIDC 参数填进本页即可。

**已知限制**：登录 `state` 存在进程内存里，只支持单实例；多实例部署前要挪到数据库或 Redis。ID Token 目前只支持 RS256 与 HS256。

## 12. SAML 2.0 与 SCIM 2.0

两者都是通用能力，不按客户开关：OIDC 与 SAML 在「新建身份提供商」时选协议；SCIM 对任一提供商都能单独签发令牌。

### 12.1 SAML 2.0（SP 侧）

- 新增依赖 `saml-rs`（纯 Rust，无 libxml2/xmlsec/OpenSSL C 依赖，Windows 部署不用额外装库）。
- 设置页填 IdP 元数据：可直接贴 XML，也可填 https 地址（本机测试允许 `http://127.0.0.1`），测试连接时拉取并落库。
- 每个提供商固定两条地址：
  - SP 元数据：`/auth/saml/<provider>/metadata`
  - ACS：`/auth/saml/<provider>/acs`（HTTP-POST）
- 登录：`/auth/login/<provider>` 生成 AuthnRequest，走 HTTP-Redirect；RelayState 即一次性 state，5 分钟过期。
- 回调：校验响应/断言签名、签发方、受众、时间窗、Destination/Recipient、InResponseTo 与 RelayState；断言 ID 进重放缓存。
- 只接受签名断言；IdP 元数据本身不强制签名（管理员手工粘贴/HTTPS 拉取），断言签名才是信任根。
- 可选配置 SP 签名私钥与证书（私钥加密落库、只写不回显）：配置后 AuthnRequest 与 LogoutResponse 都用 RSA-SHA256 签名，SP 元数据发布公钥并标记 `AuthnRequestsSigned="true"`。
- 单点登出：SP 侧 `/logout` 会先吊销本地会话，再用 HTTP-Redirect 发 LogoutRequest；IdP 的 LogoutResponse 走 `/auth/saml/<id>/slo`。IdP 发起的 LogoutRequest 也从这里接收，吊销该主体在本提供商的会话并回 LogoutResponse。
- 成员绑定与 OIDC 相同：先按 `provider + tenant + subject` 找绑定，首次登录按账号属性或 NameID 匹配已有成员；不自动建成员、不自动授权。
- 停用提供商同样立即吊销 `auth_provider='sso:<id>'` 的会话。

已知限制：只支持浏览器前通道（HTTP-Redirect 发起、HTTP-POST 响应/SLO），不支持 Artifact 绑定与 SOAP 登出；单实例的 RelayState/replay/登出状态缓存在进程内存。

### 12.2 SCIM 2.0（成员供给）

- 迁移 `0005_saml_scim.sql` 新增 `identity_scim_tokens`，按提供商签发，令牌只存 SHA-256 摘要，页面只显示一次；停用提供商或撤销令牌立即失效。
- Base URL：`/scim/v2/<provider>`，Bearer 令牌鉴权。
- 已实现：
  - `GET /ServiceProviderConfig`、`GET /Schemas`
  - `GET/POST /Users`，`GET/PUT/PATCH/DELETE /Users/{id}`
  - `GET /Groups`、`GET /Groups/{id}`
- 过滤支持 `userName eq "..."` 与 `active eq true/false`；分页 `startIndex/count`（上限 200）；排序支持 `sortBy=userName|displayName|meta.created|meta.lastModified` 与 `sortOrder`。
- 批量：`POST /Bulk`，单次最多 100 个操作，支持 `/Users` 的增删改，`bulkId` 可在后续操作里引用。
- ETag：`GET/PUT/PATCH/DELETE /Users/{id}` 返回 `ETag` 与 `meta.version`；带 `If-Match` 时版本不符返回 412。
- 密码同步：`password` 字段写入 Argon2id 摘要，立即生效并吊销该成员旧会话；`/ServiceProviderConfig` 声明 `changePassword.supported=true`。
- 映射：用户 = 成员（账号、姓名、在职状态）；组 = 部门（只读），成员来自该部门在职岗位。
- SCIM 建成员只写 `username/display_name/employment_status`，不建岗位、不授权；停用与删除都会立即吊销会话并让旧 Cookie 失效。
- 冲突返回 409 `uniqueness`；不支持的过滤/路径返回 400 并带 SCIM 错误体。

已知限制：组只读（岗位与部门仍由 OAMS 管理）；`externalId` 不落库；`DELETE /Users/{id}` 是停用而不是物理删除。
