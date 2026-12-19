//! 身份提供商（SSO）接入：设置页维护 OIDC 参数，登录入口与回调。
//!
//! 设计见 `docs/architecture/identity-providers.md`。边界：SSO 只负责认证，
//! 成员、岗位、授权与审计仍在本地。未知主体不自动建成员、不自动授权。
//!
//! v1 支持 OIDC 授权码 + PKCE，ID Token 支持 RS256（JWKS）与 HS256（客户端密钥）。
//! 配置里的客户端密钥用 `OAMS_SECRET_KEY` 派生出的 AES-256-GCM 加密后落库，
//! 设置页只写不回显。

use super::pages::{csrf, escape_text};
use super::session::private;
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use axum::{
    Router,
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::RngCore;
use saml_rs::{
    AcsEndpoint, AssertionSignaturePolicy, AuthnRequestSigningPolicy, BrowserInput, CertificatePem,
    Credentials, EntityId, FormField, IdpDescriptor, InMemoryReplayCache, LogoutRequest,
    LogoutResponse, LogoutSubject, MetadataTrustPolicy, PendingAuthnRequest, PendingLogoutRequest,
    PrivateKeyPem, ReplayPolicy, RespondSlo, Saml, SamlValidationContext, SessionIndex,
    SloEndpoint, SpConfig, SpValidationPolicy, SsoResponse, StartSlo, StartSso,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant, SystemTime},
};

const FORM: &[u8] = b"oams:identity-form:v1";
const STATE_TTL: Duration = Duration::from_secs(300);
const SECRET_KEY_ENV: &str = "OAMS_SECRET_KEY";

pub(super) fn routes() -> Router<PgPool> {
    Router::new()
        .route("/settings/identity", get(list).post(create))
        .route("/settings/identity/new", get(new_form))
        .route("/settings/identity/{id}", get(edit_form).post(update))
        .route("/settings/identity/{id}/test", post(test_connection))
        .route("/settings/identity/{id}/activate", post(activate))
        .route("/settings/identity/{id}/disable", post(disable))
        .route("/settings/identity/{id}/enforce", post(enforce))
        .route("/auth/login/{id}", get(login_entry))
        .route("/auth/callback/{id}", get(callback))
        .route("/auth/saml/{id}/metadata", get(sp_metadata))
        .route("/auth/saml/{id}/acs", get(saml_acs_hint).post(saml_acs))
        .route("/auth/saml/{id}/slo", get(saml_slo_get).post(saml_slo_post))
}

#[derive(Clone, Deserialize)]
pub(super) struct Provider {
    pub(super) provider_id: String,
    pub(super) name: String,
    pub(super) protocol: String,
    pub(super) issuer: String,
    pub(super) client_id: String,
    pub(super) client_secret: Option<String>,
    pub(super) scopes: String,
    pub(super) tenant_id: String,
    pub(super) claim_subject: String,
    pub(super) claim_employee: String,
    pub(super) claim_name: String,
    pub(super) claim_department: String,
    pub(super) link_policy: String,
    pub(super) status: String,
    pub(super) enforced: bool,
    pub(super) logout_url: Option<String>,
    pub(super) saml_metadata_url: Option<String>,
    pub(super) saml_metadata_xml: Option<String>,
    pub(super) saml_entity_id: Option<String>,
    pub(super) sp_private_key: Option<String>,
    pub(super) sp_certificate: Option<String>,
    pub(super) last_tested_at: Option<String>,
    pub(super) last_test_ok: Option<bool>,
}

fn provider_json() -> &'static str {
    "jsonb_build_object(
        'provider_id', p.provider_id::text, 'name', p.name, 'protocol', p.protocol,
        'issuer', p.issuer, 'client_id', p.client_id, 'client_secret', p.client_secret,
        'scopes', p.scopes, 'tenant_id', p.tenant_id, 'claim_subject', p.claim_subject,
        'claim_employee', p.claim_employee, 'claim_name', p.claim_name,
        'claim_department', p.claim_department, 'link_policy', p.link_policy,
        'status', p.status, 'enforced', p.enforced, 'logout_url', p.logout_url,
        'saml_metadata_url', p.saml_metadata_url, 'saml_metadata_xml', p.saml_metadata_xml,
        'saml_entity_id', p.saml_entity_id, 'sp_private_key', p.sp_private_key,
        'sp_certificate', p.sp_certificate,
        'last_tested_at', to_char(p.last_tested_at AT TIME ZONE 'Asia/Shanghai', 'YYYY-MM-DD HH24:MI'),
        'last_test_ok', p.last_test_ok)"
}

pub(super) async fn providers(pool: &PgPool) -> Result<Vec<Provider>, sqlx::Error> {
    let sql = format!(
        "SELECT COALESCE(jsonb_agg({} ORDER BY p.created_at), '[]')::text
         FROM oams.identity_providers p",
        provider_json()
    );
    let body: Option<String> = sqlx::query_scalar(&sql).fetch_optional(pool).await?;
    Ok(body
        .and_then(|text| serde_json::from_str::<Vec<Provider>>(&text).ok())
        .unwrap_or_default())
}

pub(super) async fn provider(pool: &PgPool, id: &str) -> Option<Provider> {
    if !canonical_uuid(id) {
        return None;
    }
    let sql = format!(
        "SELECT {}::text FROM oams.identity_providers p WHERE p.provider_id = $1::text::uuid",
        provider_json()
    );
    let body: Option<String> = sqlx::query_scalar(&sql)
        .bind(id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
    body.and_then(|text| serde_json::from_str::<Provider>(&text).ok())
}

fn canonical_uuid(value: &str) -> bool {
    value.len() == 36
        && value.chars().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

pub(super) fn form_value<'a>(pairs: &'a [(String, String)], name: &str) -> &'a str {
    pairs
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.trim())
        .unwrap_or("")
}

pub(super) fn pairs(body: &Bytes) -> Vec<(String, String)> {
    url::form_urlencoded::parse(body).into_owned().collect()
}

fn login_redirect(next: &str) -> Response {
    private(Redirect::to(&format!("/login?next={next}")))
}

fn denied(message: &str) -> Response {
    let heading = super::shell::back_title("没有权限", "/settings/identity", "返回身份提供商");
    let card = format!(
        "<div class=\"auth-wrap\"><div class=\"auth-col\"><div class=\"auth-card\">{heading}<section class=\"card\"><p>{}</p></section></div></div></div>",
        escape_text(message)
    );
    private((
        StatusCode::FORBIDDEN,
        Html(super::shell::auth_page_titled("没有权限", &card)),
    ))
}

// ---- 密钥 ----------------------------------------------------------------

fn secret_key() -> Option<[u8; 32]> {
    let raw = std::env::var(SECRET_KEY_ENV).ok()?;
    if raw.trim().is_empty() {
        return None;
    }
    Some(Sha256::digest(raw.as_bytes()).into())
}

pub(super) fn seal_secret(value: &str) -> Result<String, String> {
    let key = secret_key().ok_or("尚未配置 OAMS_SECRET_KEY，无法保存客户端密钥。")?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| "密钥无效")?;
    let mut nonce = [0u8; 12];
    rand::rng().fill_bytes(&mut nonce);
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce), value.as_bytes())
        .map_err(|_| "加密失败")?;
    let mut packed = nonce.to_vec();
    packed.extend_from_slice(&ciphertext);
    Ok(URL_SAFE_NO_PAD.encode(packed))
}

pub(super) fn open_secret(value: &str) -> Option<String> {
    let key = secret_key()?;
    let cipher = Aes256Gcm::new_from_slice(&key).ok()?;
    let packed = URL_SAFE_NO_PAD.decode(value).ok()?;
    if packed.len() < 13 {
        return None;
    }
    let (nonce, ciphertext) = packed.split_at(12);
    let plain = cipher.decrypt(Nonce::from_slice(nonce), ciphertext).ok()?;
    String::from_utf8(plain).ok()
}

// ---- 待处理登录状态 ---------------------------------------------------------

struct Pending {
    verifier: String,
    nonce: String,
    next: String,
    created: Instant,
}

static PENDING: OnceLock<Mutex<HashMap<String, Pending>>> = OnceLock::new();

fn pending() -> &'static Mutex<HashMap<String, Pending>> {
    PENDING.get_or_init(|| Mutex::new(HashMap::new()))
}

fn remember_state(key: String, value: Pending) {
    let mut map = pending()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    map.retain(|_, item| item.created.elapsed() < STATE_TTL);
    map.insert(key, value);
}

fn take_state(key: &str) -> Option<Pending> {
    let mut map = pending()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let item = map.remove(key)?;
    (item.created.elapsed() < STATE_TTL).then_some(item)
}

// ---- 设置页 ----------------------------------------------------------------

#[allow(clippy::result_large_err)]
pub(super) async fn guard(
    pool: &PgPool,
    headers: &HeaderMap,
    next: &str,
) -> Result<(String, String), Response> {
    let Some(token) = super::session::cookie(headers) else {
        return Err(login_redirect(next));
    };
    let Some(admin) = super::admin::admin(pool, token).await else {
        return Err(login_redirect(next));
    };
    if !admin.company && !admin.can("workforce.identity", "manage") {
        return Err(denied(
            "管理登录与身份需要 workforce.identity/manage 权限。",
        ));
    }
    Ok((token.to_owned(), admin.member))
}

fn status_label(value: &str) -> &'static str {
    match value {
        "active" => "已启用",
        "disabled" => "已停用",
        _ => "草稿",
    }
}

async fn list(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let (token, _) = match guard(&pool, &headers, "/settings/identity").await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let rows = match providers(&pool).await {
        Ok(rows) => rows,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let heading = "<h1>登录与身份</h1>";
    let mut content = format!(
        "<div class=\"wh-page-head\"><div>{heading}<p class=\"sub\">接入公司统一登录（OIDC 或 SAML 2.0），并可用 SCIM 2.0 同步成员。不配置时继续使用账号密码登录；成员与权限始终在本地管理。</p></div><div class=\"wh-page-actions\"><a class=\"page-link\" href=\"/settings/identity/new\">＋ 新建身份提供商</a></div></div>",
    );
    if rows.is_empty() {
        content.push_str("<section class=\"card\"><p class=\"sub\">还没有配置身份提供商。没有它时，登录页只显示令牌登录。</p></section>");
    } else {
        content.push_str("<section class=\"card\"><table><thead><tr><th>名称</th><th>协议</th><th>状态</th><th>强制</th><th>最近测试</th><th></th></tr></thead><tbody>");
        for row in &rows {
            let tested = match &row.last_tested_at {
                Some(at) if row.last_test_ok == Some(true) => format!("{at} · 通过"),
                Some(at) => format!("{at} · 未通过"),
                None => "未测试".to_owned(),
            };
            let id = escape_text(&row.provider_id);
            let csrf_value = csrf(&token, FORM);
            let scim =
                format!(" <a class=\"page-link\" href=\"/settings/identity/{id}/scim\">SCIM</a>");
            let actions = format!(
                "<a class=\"page-link\" href=\"/settings/identity/{id}\">编辑</a>{scim} <form method=\"post\" action=\"/settings/identity/{id}/test\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{csrf_value}\"><button type=\"submit\">测试连接</button></form> {} {} {}",
                action_form(
                    &token,
                    &row.provider_id,
                    "activate",
                    "启用",
                    row.status != "active"
                ),
                action_form(
                    &token,
                    &row.provider_id,
                    "enforce",
                    if row.enforced {
                        "取消强制"
                    } else {
                        "设为强制"
                    },
                    row.status == "active"
                ),
                action_form(
                    &token,
                    &row.provider_id,
                    "disable",
                    "停用",
                    row.status != "disabled"
                ),
            );
            content.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td class=\"actions\">{actions}</td></tr>",
                escape_text(&row.name),
                escape_text(&row.protocol.to_uppercase()),
                status_label(&row.status),
                if row.enforced { "是" } else { "否" },
                escape_text(&tested),
            ));
        }
        content.push_str("</tbody></table></section>");
    }
    content.push_str("<section class=\"card\"><h2>说明</h2><p class=\"sub\">强制使用统一登录后，登录页只保留「用公司账号登录」和管理员的应急登录。停用提供商会立即吊销它签发的会话。客户端密钥只写不回显。</p></section>");
    let caps = super::shell::caps(&pool, &token).await;
    private(Html(super::shell::page_caps(
        "登录与身份",
        &super::shell::rails("/settings/identity"),
        &[],
        &[],
        &content,
        &caps,
    )))
}

fn action_form(token: &str, id: &str, action: &str, label: &str, show: bool) -> String {
    if !show {
        return String::new();
    }
    format!(
        "<form method=\"post\" action=\"/settings/identity/{}/{}\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><button type=\"submit\">{}</button></form>",
        escape_text(id),
        action,
        csrf(token, FORM),
        escape_text(label)
    )
}

fn provider_form(token: &str, row: Option<&Provider>) -> String {
    let field = |name: &str, label: &str, value: &str, kind: &str, help: &str, wide: bool| {
        format!(
            "<div class=\"field{}\"><label for=\"{name}\">{label}</label><input id=\"{name}\" name=\"{name}\" type=\"{kind}\" value=\"{}\"{}>{help}</div>",
            if wide { " wide" } else { "" },
            escape_text(value),
            if kind == "password" {
                " autocomplete=\"new-password\""
            } else {
                ""
            },
            help = if help.is_empty() {
                String::new()
            } else {
                format!("<p class=\"field-help\">{}</p>", escape_text(help))
            }
        )
    };
    let (name, issuer, client_id, scopes, tenant, subject, employee, cname, cdept, logout) = row
        .map(|p| {
            (
                p.name.as_str(),
                p.issuer.as_str(),
                p.client_id.as_str(),
                p.scopes.as_str(),
                p.tenant_id.as_str(),
                p.claim_subject.as_str(),
                p.claim_employee.as_str(),
                p.claim_name.as_str(),
                p.claim_department.as_str(),
                p.logout_url.as_deref().unwrap_or(""),
            )
        })
        .unwrap_or((
            "",
            "",
            "",
            "openid profile email",
            "",
            "sub",
            "employee_number",
            "name",
            "",
            "",
        ));
    let protocol = row.map(|p| p.protocol.as_str()).unwrap_or("oidc");
    let protocol_field = if row.is_some() {
        format!(
            "<div class=\"field\"><label>协议</label><input value=\"{}\" readonly><p class=\"field-help\">协议保存后不能改；要换协议请新建一个提供商。</p></div>",
            escape_text(&protocol.to_uppercase())
        )
    } else {
        format!(
            "<div class=\"field\"><label for=\"protocol\">协议</label><select id=\"protocol\" name=\"protocol\"><option value=\"oidc\"{}>OIDC</option><option value=\"saml\"{}>SAML 2.0</option></select><p class=\"field-help\">OIDC 先试连接再启用；SAML 填 IdP 元数据。</p></div>",
            if protocol == "oidc" { " selected" } else { "" },
            if protocol == "saml" { " selected" } else { "" }
        )
    };
    let secret_help = if row.is_some() {
        "已配置时显示「已保存」，留空表示不修改。"
    } else {
        "仅用于换取 ID Token；保存后不再显示。"
    };
    let secret_placeholder = if row.is_some_and(|p| p.client_secret.is_some()) {
        "已保存（留空不修改）"
    } else {
        "客户端密钥"
    };
    let link = row
        .map(|p| p.link_policy.as_str())
        .unwrap_or("existing_member");
    let link_options = format!(
        "<option value=\"existing_member\"{}>仅已有成员（未知账号拒绝）</option><option value=\"pending_link\"{}>允许进入待绑定（仍不授予权限）</option>",
        if link == "existing_member" {
            " selected"
        } else {
            ""
        },
        if link == "pending_link" {
            " selected"
        } else {
            ""
        }
    );
    let callback = row
        .map(|p| format!("{}/auth/callback/{}", base_url(), p.provider_id))
        .unwrap_or_else(|| format!("{}/auth/callback/<保存后生成>", base_url()));
    let saml_metadata_url = row
        .and_then(|p| p.saml_metadata_url.as_deref())
        .unwrap_or("");
    let saml_metadata_xml = row
        .and_then(|p| p.saml_metadata_xml.as_deref())
        .unwrap_or("");
    let saml_entity = row.and_then(|p| p.saml_entity_id.as_deref()).unwrap_or("");
    let sp_cert = row.and_then(|p| p.sp_certificate.as_deref()).unwrap_or("");
    let sp_key_placeholder = if row.is_some_and(|p| p.sp_private_key.is_some()) {
        "已保存（留空不修改）"
    } else {
        "-----BEGIN PRIVATE KEY-----"
    };
    let (acs, sp_metadata) = row
        .map(|p| {
            (
                format!("{}/auth/saml/{}/acs", base_url(), p.provider_id),
                format!("{}/auth/saml/{}/metadata", base_url(), p.provider_id),
            )
        })
        .unwrap_or_else(|| {
            (
                format!("{}/auth/saml/<保存后生成>/acs", base_url()),
                format!("{}/auth/saml/<保存后生成>/metadata", base_url()),
            )
        });
    format!(
        "<form method=\"post\" action=\"{action}\" class=\"card\"><input type=\"hidden\" name=\"csrf\" value=\"{csrf}\">
        <h2>基本信息</h2>
        <div class=\"form-row\">{name}{protocol_field}<div class=\"field\"><label for=\"link_policy\">绑定策略</label><select id=\"link_policy\" name=\"link_policy\">{link_options}</select></div></div>
        <h2>OIDC</h2>
        <div class=\"form-row\">{issuer}{client}</div>
        <div class=\"form-row\"><div class=\"field\"><label for=\"client_secret\">客户端密钥</label><input id=\"client_secret\" name=\"client_secret\" type=\"password\" autocomplete=\"new-password\" placeholder=\"{placeholder}\"><p class=\"field-help\">{secret_help}</p></div>{scopes}{tenant}</div>
        <div class=\"form-row\">{subject}{employee}{cname}{cdept}</div>
        <div class=\"form-row\">{logout}<div class=\"field wide\"><label>OIDC 回调地址</label><input value=\"{callback}\" readonly><p class=\"field-help\">OIDC 提供商填这一条。</p></div></div>
        <h2>SAML 2.0</h2>
        <div class=\"form-row\">{saml_url}{saml_entity}</div>
        <div class=\"field wide\"><label for=\"saml_metadata_xml\">IdP 元数据 XML</label><textarea id=\"saml_metadata_xml\" name=\"saml_metadata_xml\" rows=\"6\" placeholder=\"粘贴 IdP 的 EntityDescriptor XML；填了地址时这里可以留空\">{saml_xml}</textarea><p class=\"field-help\">也可以只填元数据地址，测试连接时自动拉取。SAML 的账号/姓名属性沿用上面的「账号字段 / 姓名字段」，留空则用 NameID。</p></div>
        <div class=\"form-row\"><div class=\"field wide\"><label>ACS 地址（填给 IdP）</label><input value=\"{acs}\" readonly></div><div class=\"field wide\"><label>SP 元数据地址（填给 IdP）</label><input value=\"{sp_metadata}\" readonly></div></div>
        <div class=\"form-row\"><div class=\"field wide\"><label for=\"sp_certificate\">SP 签名证书（PEM）</label><textarea id=\"sp_certificate\" name=\"sp_certificate\" rows=\"4\" placeholder=\"可选。填了私钥和证书后，AuthnRequest 与登出响应会签名，SP 元数据也会带公钥\">{sp_cert}</textarea></div></div>
        <div class=\"field wide\"><label for=\"sp_private_key\">SP 签名私钥（PEM）</label><textarea id=\"sp_private_key\" name=\"sp_private_key\" rows=\"4\" placeholder=\"{sp_key_placeholder}\"></textarea><p class=\"field-help\">只写不回显，保存后加密存放。要与上面的证书配对；IdP 要求签名请求时才需要。</p></div>
        <div class=\"wh-page-actions\"><button type=\"submit\">保存</button></div>
        </form>",
        action = row
            .map(|p| format!("/settings/identity/{}", escape_text(&p.provider_id)))
            .unwrap_or_else(|| "/settings/identity".to_owned()),
        csrf = csrf(token, FORM),
        name = field("name", "名称", name, "text", "显示在登录页，如「公司统一登录」。", false),
        issuer = field("issuer", "OIDC Issuer", issuer, "text", "必须与身份提供商的 iss 完全一致。", true),
        client = field("client_id", "OIDC Client ID", client_id, "text", "", false),
        scopes = field("scopes", "OIDC Scopes", scopes, "text", "", false),
        tenant = field("tenant_id", "租户标识", tenant, "text", "多租户身份提供商才需要，可留空。", false),
        subject = field("claim_subject", "主体字段", subject, "text", "OIDC 稳定不变的主体标识，默认 sub。", false),
        employee = field("claim_employee", "账号字段", employee, "text", "用来匹配本地成员的账号（兼容旧工号）。OIDC 默认 employee_number；SAML 可留空。", false),
        cname = field("claim_name", "姓名字段", cname, "text", "", false),
        cdept = field("claim_department", "部门字段", cdept, "text", "只作展示与匹配线索，不据此授权。", false),
        logout = field("logout_url", "登出地址", logout, "text", "可留空。", true),
        saml_url = field("saml_metadata_url", "IdP 元数据地址", saml_metadata_url, "text", "可留空，改贴下面的 XML。", true),
        saml_entity = field("saml_entity_id", "IdP Entity ID", saml_entity, "text", "留空表示用元数据里声明的 Entity ID。", false),
        saml_xml = escape_text(saml_metadata_xml),
        placeholder = secret_placeholder,
        secret_help = secret_help,
        callback = escape_text(&callback),
        acs = escape_text(&acs),
        sp_metadata = escape_text(&sp_metadata),
        sp_cert = escape_text(sp_cert),
        sp_key_placeholder = sp_key_placeholder,
    )
}

async fn new_form(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let (token, _) = match guard(&pool, &headers, "/settings/identity").await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let caps = super::shell::caps(&pool, &token).await;
    private(Html(super::shell::page_caps(
        "新建身份提供商",
        &super::shell::rails("/settings/identity"),
        &[],
        &[],
        &format!(
            "{}<p class=\"sub\">保存后先点「测试连接」，通过才能启用。客户端密钥只写不回显。</p>{}",
            super::shell::back_title("新建身份提供商", "/settings/identity", "返回身份提供商"),
            provider_form(&token, None)
        ),
        &caps,
    )))
}

async fn edit_form(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (token, _) = match guard(&pool, &headers, "/settings/identity").await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let Some(row) = provider(&pool, &id).await else {
        return private(StatusCode::NOT_FOUND);
    };
    let caps = super::shell::caps(&pool, &token).await;
    private(Html(super::shell::page_caps(
        "编辑身份提供商",
        &super::shell::rails("/settings/identity"),
        &[],
        &[],
        &format!(
            "{}<p class=\"sub\">状态：{}。修改配置后需要重新测试并启用。</p>{}",
            super::shell::back_title(
                &escape_text(&row.name),
                "/settings/identity",
                "返回身份提供商",
            ),
            status_label(&row.status),
            provider_form(&token, Some(&row))
        ),
        &caps,
    )))
}

struct Input {
    name: String,
    protocol: String,
    issuer: String,
    client_id: String,
    client_secret: Option<String>,
    scopes: String,
    tenant_id: String,
    claim_subject: String,
    claim_employee: String,
    claim_name: String,
    claim_department: String,
    link_policy: String,
    logout_url: String,
    saml_metadata_url: String,
    saml_metadata_xml: String,
    saml_entity_id: String,
    sp_private_key: Option<String>,
    sp_certificate: String,
}

fn input(pairs: &[(String, String)]) -> Input {
    let pick = |name: &str, fallback: &str| {
        let value = form_value(pairs, name);
        if value.is_empty() {
            fallback.to_owned()
        } else {
            value.to_owned()
        }
    };
    let secret = form_value(pairs, "client_secret");
    Input {
        name: form_value(pairs, "name").to_owned(),
        protocol: pick("protocol", "oidc"),
        issuer: form_value(pairs, "issuer").trim_end_matches('/').to_owned(),
        client_id: form_value(pairs, "client_id").to_owned(),
        client_secret: (!secret.is_empty()).then(|| secret.to_owned()),
        scopes: pick("scopes", "openid profile email"),
        tenant_id: form_value(pairs, "tenant_id").to_owned(),
        claim_subject: pick("claim_subject", "sub"),
        claim_employee: form_value(pairs, "claim_employee").to_owned(),
        claim_name: form_value(pairs, "claim_name").to_owned(),
        claim_department: form_value(pairs, "claim_department").to_owned(),
        link_policy: pick("link_policy", "existing_member"),
        logout_url: form_value(pairs, "logout_url").to_owned(),
        saml_metadata_url: form_value(pairs, "saml_metadata_url").to_owned(),
        saml_metadata_xml: form_value(pairs, "saml_metadata_xml").to_owned(),
        saml_entity_id: form_value(pairs, "saml_entity_id").to_owned(),
        sp_private_key: {
            let key = form_value(pairs, "sp_private_key");
            (!key.trim().is_empty()).then(|| key.to_owned())
        },
        sp_certificate: form_value(pairs, "sp_certificate").to_owned(),
    }
}

fn input_error(value: &Input) -> Option<&'static str> {
    if value.name.is_empty() {
        return Some("请填写名称。");
    }
    if !matches!(value.protocol.as_str(), "oidc" | "saml") {
        return Some("协议只能是 OIDC 或 SAML。");
    }
    if !matches!(
        value.link_policy.as_str(),
        "existing_member" | "pending_link"
    ) {
        return Some("绑定策略无效。");
    }
    if value.protocol == "saml" {
        if value.saml_metadata_url.is_empty() && value.saml_metadata_xml.is_empty() {
            return Some("SAML 需要 IdP 元数据地址或元数据 XML 其中一项。");
        }
        if !value.saml_metadata_url.is_empty() {
            let loopback_http = value.saml_metadata_url.starts_with("http://127.0.0.1")
                || value.saml_metadata_url.starts_with("http://localhost");
            if !value.saml_metadata_url.starts_with("https://") && !loopback_http {
                return Some("IdP 元数据地址必须是 https（本机测试可用 http://127.0.0.1）。");
            }
        }
        return None;
    }
    let loopback_http = value.issuer.starts_with("http://127.0.0.1")
        || value.issuer.starts_with("http://localhost");
    if value.issuer.is_empty() || (!value.issuer.starts_with("https://") && !loopback_http) {
        return Some("Issuer 必须是完整的 https 地址（本机测试可用 http://127.0.0.1）。");
    }
    if value.client_id.is_empty() {
        return Some("请填写 Client ID。");
    }
    None
}

async fn create(State(pool): State<PgPool>, headers: HeaderMap, body: Bytes) -> Response {
    let (token, member) = match guard(&pool, &headers, "/settings/identity").await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let data = pairs(&body);
    if form_value(&data, "csrf") != csrf(&token, FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let value = input(&data);
    if let Some(message) = input_error(&value) {
        return private((StatusCode::UNPROCESSABLE_ENTITY, Html(shell_error(message))));
    }
    let sealed = match value.client_secret.as_deref().map(seal_secret).transpose() {
        Ok(secret) => secret,
        Err(message) => {
            return private((
                StatusCode::UNPROCESSABLE_ENTITY,
                Html(shell_error(&message)),
            ));
        }
    };
    let sealed_key = match value.sp_private_key.as_deref().map(seal_secret).transpose() {
        Ok(secret) => secret,
        Err(message) => {
            return private((
                StatusCode::UNPROCESSABLE_ENTITY,
                Html(shell_error(&message)),
            ));
        }
    };
    let created: Result<Option<String>, _> = sqlx::query_scalar(
        "INSERT INTO oams.identity_providers
            (name, protocol, issuer, client_id, client_secret, scopes, tenant_id,
             claim_subject, claim_employee, claim_name, claim_department, link_policy,
             logout_url, saml_metadata_url, saml_metadata_xml, saml_entity_id,
             sp_private_key, sp_certificate, created_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12,
                 NULLIF($13,''), NULLIF($14,''), NULLIF($15,''), NULLIF($16,''), $17, NULLIF($18,''), $19::text::uuid)
         RETURNING provider_id::text",
    )
    .bind(&value.name)
    .bind(&value.protocol)
    .bind(&value.issuer)
    .bind(&value.client_id)
    .bind(&sealed)
    .bind(&value.scopes)
    .bind(&value.tenant_id)
    .bind(&value.claim_subject)
    .bind(&value.claim_employee)
    .bind(&value.claim_name)
    .bind(&value.claim_department)
    .bind(&value.link_policy)
    .bind(&value.logout_url)
    .bind(&value.saml_metadata_url)
    .bind(&value.saml_metadata_xml)
    .bind(&value.saml_entity_id)
    .bind(&sealed_key)
    .bind(&value.sp_certificate)
    .bind(&member)
    .fetch_optional(&pool)
    .await;
    let id = match created {
        Ok(Some(id)) => id,
        _ => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    if audit(
        &pool,
        Some(&member),
        "identity_provider.created",
        &id,
        &format!("新建身份提供商「{}」", value.name),
        json!({}),
    )
    .await
    .is_err()
    {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    private(Redirect::to(&format!("/settings/identity/{id}")))
}

async fn update(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (token, member) = match guard(&pool, &headers, "/settings/identity").await {
        Ok(value) => value,
        Err(response) => return response,
    };
    if !canonical_uuid(&id) {
        return private(StatusCode::NOT_FOUND);
    }
    let data = pairs(&body);
    if form_value(&data, "csrf") != csrf(&token, FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let value = input(&data);
    if let Some(message) = input_error(&value) {
        return private((StatusCode::UNPROCESSABLE_ENTITY, Html(shell_error(message))));
    }
    let sealed = match value.client_secret.as_deref().map(seal_secret).transpose() {
        Ok(secret) => secret,
        Err(message) => {
            return private((
                StatusCode::UNPROCESSABLE_ENTITY,
                Html(shell_error(&message)),
            ));
        }
    };
    let sealed_key = match value.sp_private_key.as_deref().map(seal_secret).transpose() {
        Ok(secret) => secret,
        Err(message) => {
            return private((
                StatusCode::UNPROCESSABLE_ENTITY,
                Html(shell_error(&message)),
            ));
        }
    };
    let changed = sqlx::query(
        "UPDATE oams.identity_providers SET
            name = $2, issuer = $3, client_id = $4,
            client_secret = COALESCE($5, client_secret),
            scopes = $6, tenant_id = $7, claim_subject = $8, claim_employee = $9,
            claim_name = $10, claim_department = $11, link_policy = $12,
            logout_url = NULLIF($13,''), updated_at = now(),
            saml_metadata_url = NULLIF($14,''), saml_metadata_xml = NULLIF($15,''),
            saml_entity_id = NULLIF($16,''),
            sp_private_key = COALESCE($17, sp_private_key),
            sp_certificate = NULLIF($18,''),
            status = CASE WHEN status = 'active' THEN 'draft' ELSE status END,
            last_test_ok = false, enforced = false
         WHERE provider_id = $1::text::uuid",
    )
    .bind(&id)
    .bind(&value.name)
    .bind(&value.issuer)
    .bind(&value.client_id)
    .bind(&sealed)
    .bind(&value.scopes)
    .bind(&value.tenant_id)
    .bind(&value.claim_subject)
    .bind(&value.claim_employee)
    .bind(&value.claim_name)
    .bind(&value.claim_department)
    .bind(&value.link_policy)
    .bind(&value.logout_url)
    .bind(&value.saml_metadata_url)
    .bind(&value.saml_metadata_xml)
    .bind(&value.saml_entity_id)
    .bind(&sealed_key)
    .bind(&value.sp_certificate)
    .execute(&pool)
    .await;
    match changed {
        Ok(done) if done.rows_affected() == 1 => {}
        _ => return private(StatusCode::NOT_FOUND),
    }
    let _ = audit(
        &pool,
        Some(&member),
        "identity_provider.updated",
        &id,
        &format!("修改身份提供商「{}」", value.name),
        json!({}),
    )
    .await;
    private(Redirect::to(&format!("/settings/identity/{id}")))
}

#[derive(Deserialize)]
struct Discovery {
    issuer: Option<String>,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
}

fn http() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(6))
        .build()
        .map_err(|_| "无法创建网络客户端".to_owned())
}

async fn discover(issuer: &str) -> Result<Discovery, String> {
    let client = http()?;
    let url = format!(
        "{}/.well-known/openid-configuration",
        issuer.trim_end_matches('/')
    );
    let response = client
        .get(&url)
        .send()
        .await
        .map_err(|_| format!("连不上 {url}"))?;
    if !response.status().is_success() {
        return Err(format!("发现地址返回 {}", response.status()));
    }
    let discovery: Discovery = response
        .json()
        .await
        .map_err(|_| "发现文档不是有效的 JSON".to_owned())?;
    if let Some(found) = &discovery.issuer
        && found.trim_end_matches('/') != issuer.trim_end_matches('/')
    {
        return Err("发现文档里的 issuer 与填写的不一致".to_owned());
    }
    Ok(discovery)
}

async fn fetch_jwks(uri: &str) -> Result<Value, String> {
    let client = http()?;
    let response = client
        .get(uri)
        .send()
        .await
        .map_err(|_| "取不到 JWKS".to_owned())?;
    if !response.status().is_success() {
        return Err(format!("JWKS 返回 {}", response.status()));
    }
    response
        .json()
        .await
        .map_err(|_| "JWKS 不是有效的 JSON".to_owned())
}

async fn test_connection(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (token, member) = match guard(&pool, &headers, "/settings/identity").await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let data = pairs(&body);
    if form_value(&data, "csrf") != csrf(&token, FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let Some(row) = provider(&pool, &id).await else {
        return private(StatusCode::NOT_FOUND);
    };
    let result = if row.protocol == "saml" {
        match saml_metadata_xml(&row).await {
            Ok(xml) => match saml_descriptor(&row, &xml) {
                Ok(_) => {
                    if row.saml_metadata_url.is_some() {
                        let _ = sqlx::query(
                            "UPDATE oams.identity_providers
                                SET saml_metadata_xml = $2, saml_metadata_fetched_at = now()
                              WHERE provider_id = $1::text::uuid",
                        )
                        .bind(&id)
                        .bind(&xml)
                        .execute(&pool)
                        .await;
                    }
                    Ok(())
                }
                Err(error) => Err(error),
            },
            Err(error) => Err(error),
        }
    } else {
        match discover(&row.issuer).await {
            Ok(discovery) => match fetch_jwks(&discovery.jwks_uri).await {
                Ok(keys) if keys["keys"].as_array().is_some_and(|list| !list.is_empty()) => Ok(()),
                Ok(_) => Err("JWKS 里没有可用的签名公钥".to_owned()),
                Err(error) => Err(error),
            },
            Err(error) => Err(error),
        }
    };
    let ok = result.is_ok();
    let _ = sqlx::query(
        "UPDATE oams.identity_providers SET last_tested_at = now(), last_test_ok = $2, updated_at = now()
         WHERE provider_id = $1::text::uuid",
    )
    .bind(&id)
    .bind(ok)
    .execute(&pool)
    .await;
    let _ = audit(
        &pool,
        Some(&member),
        "identity_provider.tested",
        &id,
        if ok {
            "测试连接通过"
        } else {
            "测试连接未通过"
        },
        json!({"ok": ok}),
    )
    .await;
    let message = match result {
        Ok(()) => {
            "发现文档与签名公钥都取到了，配置可以使用。完整登录请再用测试账号走一遍。".to_owned()
        }
        Err(error) => error,
    };
    let caps = super::shell::caps(&pool, &token).await;
    let heading = super::shell::back_title(
        "测试连接",
        &format!("/settings/identity/{}", escape_text(&id)),
        "返回编辑",
    );
    private(Html(super::shell::page_caps(
        "测试连接",
        &super::shell::rails("/settings/identity"),
        &[],
        &[],
        &format!(
            "{heading}<section class=\"card\"><p>{}</p><p><a class=\"page-link\" href=\"/settings/identity\">身份提供商列表</a></p></section>",
            escape_text(&message),
        ),
        &caps,
    )))
}

async fn activate(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (token, member) = match guard(&pool, &headers, "/settings/identity").await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let data = pairs(&body);
    if form_value(&data, "csrf") != csrf(&token, FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let Some(row) = provider(&pool, &id).await else {
        return private(StatusCode::NOT_FOUND);
    };
    if row.last_test_ok != Some(true) {
        return private((
            StatusCode::UNPROCESSABLE_ENTITY,
            Html(shell_error("先点「测试连接」，通过后才能启用。")),
        ));
    }
    if row.protocol != "saml" && row.client_secret.is_none() {
        return private((
            StatusCode::UNPROCESSABLE_ENTITY,
            Html(shell_error("还没有填写客户端密钥。")),
        ));
    }
    if row.protocol == "saml" && row.saml_metadata_xml.is_none() && row.saml_metadata_url.is_none()
    {
        return private((
            StatusCode::UNPROCESSABLE_ENTITY,
            Html(shell_error("还没有填写 IdP 元数据。")),
        ));
    }
    if sqlx::query(
        "UPDATE oams.identity_providers SET status = 'active', updated_at = now()
         WHERE provider_id = $1::text::uuid",
    )
    .bind(&id)
    .execute(&pool)
    .await
    .is_err()
    {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    let _ = audit(
        &pool,
        Some(&member),
        "identity_provider.activated",
        &id,
        &format!("启用了身份提供商「{}」", row.name),
        json!({}),
    )
    .await;
    private(Redirect::to("/settings/identity"))
}

async fn disable(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (token, member) = match guard(&pool, &headers, "/settings/identity").await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let data = pairs(&body);
    if form_value(&data, "csrf") != csrf(&token, FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    if !canonical_uuid(&id) {
        return private(StatusCode::NOT_FOUND);
    }
    let provider_label = provider(&pool, &id)
        .await
        .map(|p| p.name)
        .unwrap_or_default();
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let _ = sqlx::query(
        "UPDATE oams.identity_providers SET status = 'disabled', enforced = false, updated_at = now()
         WHERE provider_id = $1::text::uuid",
    )
    .bind(&id)
    .execute(&mut *tx)
    .await;
    let revoked = sqlx::query(
        "UPDATE oams.workforce_sessions SET revoked_at = now()
         WHERE auth_provider = 'sso:' || $1 AND revoked_at IS NULL",
    )
    .bind(&id)
    .execute(&mut *tx)
    .await
    .map(|done| done.rows_affected())
    .unwrap_or(0);
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason, metadata)
         VALUES ($1::text::uuid, 'identity_provider.disabled', 'identity_provider', $2::text::uuid, $3, $4::jsonb)",
    )
    .bind(&member)
    .bind(&id)
    .bind(format!("停用了身份提供商「{provider_label}」"))
    .bind(json!({"sessions_revoked": revoked}).to_string())
    .execute(&mut *tx)
    .await;
    if tx.commit().await.is_err() {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    private(Redirect::to("/settings/identity"))
}

async fn enforce(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (token, member) = match guard(&pool, &headers, "/settings/identity").await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let data = pairs(&body);
    if form_value(&data, "csrf") != csrf(&token, FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let Some(row) = provider(&pool, &id).await else {
        return private(StatusCode::NOT_FOUND);
    };
    if row.status != "active" {
        return private((
            StatusCode::UNPROCESSABLE_ENTITY,
            Html(shell_error("只有已启用的提供商才能设为强制。")),
        ));
    }
    let next = !row.enforced;
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    if next {
        let _ = sqlx::query("UPDATE oams.identity_providers SET enforced = false WHERE enforced")
            .execute(&mut *tx)
            .await;
    }
    let _ = sqlx::query(
        "UPDATE oams.identity_providers SET enforced = $2, updated_at = now()
         WHERE provider_id = $1::text::uuid",
    )
    .bind(&id)
    .bind(next)
    .execute(&mut *tx)
    .await;
    let reason = if next {
        format!("把「{}」设为强制登录", row.name)
    } else {
        format!("取消「{}」的强制登录", row.name)
    };
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason, metadata)
         VALUES ($1::text::uuid, 'identity_provider.enforced', 'identity_provider', $2::text::uuid, $3, $4::jsonb)",
    )
    .bind(&member)
    .bind(&id)
    .bind(&reason)
    .bind(json!({"enforced": next}).to_string())
    .execute(&mut *tx)
    .await;
    if tx.commit().await.is_err() {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    private(Redirect::to("/settings/identity"))
}

pub(super) fn base_url() -> String {
    std::env::var("OAMS_BASE_URL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:18947".to_owned())
        .trim_end_matches('/')
        .to_owned()
}

pub(super) fn shell_error(message: &str) -> String {
    let heading = super::shell::back_title("操作未完成", "/settings/identity", "返回身份提供商");
    let card = format!(
        "<div class=\"auth-wrap\"><div class=\"auth-col\"><div class=\"auth-card\">{heading}<section class=\"card\"><p>{}</p></section></div></div></div>",
        escape_text(message)
    );
    super::shell::auth_page_titled("操作未完成", &card)
}

pub(super) async fn audit(
    pool: &PgPool,
    actor: Option<&str>,
    event: &str,
    subject: &str,
    reason: &str,
    metadata: Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason, metadata)
         VALUES ($1::text::uuid, $2, 'identity_provider', $3::text::uuid, $4, $5::jsonb)",
    )
    .bind(actor)
    .bind(event)
    .bind(subject)
    .bind(reason)
    .bind(metadata.to_string())
    .execute(pool)
    .await
    .map(|_| ())
}

// ---- 登录入口与回调 ---------------------------------------------------------

#[derive(Deserialize)]
struct AuthQuery {
    next: Option<String>,
}

pub(super) async fn login_options(pool: &PgPool) -> (Vec<(String, String)>, bool) {
    let rows = providers(pool).await.unwrap_or_default();
    let active: Vec<(String, String)> = rows
        .iter()
        .filter(|row| row.status == "active")
        .map(|row| (row.provider_id.clone(), row.name.clone()))
        .collect();
    let enforced = rows
        .iter()
        .any(|row| row.status == "active" && row.enforced);
    (active, enforced)
}

async fn login_entry(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    Query(query): Query<AuthQuery>,
) -> Response {
    let Some(row) = provider(&pool, &id).await else {
        return private(StatusCode::NOT_FOUND);
    };
    if row.status != "active" {
        return private((
            StatusCode::CONFLICT,
            Html(shell_error("这个身份提供商还没有启用。")),
        ));
    }
    if row.protocol == "saml" {
        return saml_login(&row, query.next.as_deref()).await;
    }
    if row.client_secret.as_deref().and_then(open_secret).is_none() {
        return private((
            StatusCode::SERVICE_UNAVAILABLE,
            Html(shell_error("客户端密钥无法解密，请让管理员重新填写。")),
        ));
    }
    let discovery = match discover(&row.issuer).await {
        Ok(value) => value,
        Err(error) => {
            return private((StatusCode::BAD_GATEWAY, Html(shell_error(&error))));
        }
    };
    let mut state = [0u8; 32];
    rand::rng().fill_bytes(&mut state);
    let state = URL_SAFE_NO_PAD.encode(state);
    let mut nonce = [0u8; 32];
    rand::rng().fill_bytes(&mut nonce);
    let nonce = URL_SAFE_NO_PAD.encode(nonce);
    let mut verifier_bytes = [0u8; 48];
    rand::rng().fill_bytes(&mut verifier_bytes);
    let verifier = URL_SAFE_NO_PAD.encode(verifier_bytes);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let next = super::session::login_destination(query.next.as_deref()).to_owned();
    remember_state(
        state.clone(),
        Pending {
            verifier: verifier.clone(),
            nonce: nonce.clone(),
            next,
            created: Instant::now(),
        },
    );
    let redirect_uri = format!("{}/auth/callback/{}", base_url(), row.provider_id);
    let mut url = match url::Url::parse(&discovery.authorization_endpoint) {
        Ok(url) => url,
        Err(_) => {
            return private((
                StatusCode::BAD_GATEWAY,
                Html(shell_error("身份提供商给的授权地址无效。")),
            ));
        }
    };
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &row.client_id)
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("scope", &row.scopes)
        .append_pair("state", &state)
        .append_pair("nonce", &nonce)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256");
    private(Redirect::to(url.as_str()))
}

// ---- SAML 2.0 ------------------------------------------------------------

struct SamlPending {
    request: PendingAuthnRequest,
    next: String,
    created: Instant,
}

static SAML_PENDING: OnceLock<Mutex<HashMap<String, SamlPending>>> = OnceLock::new();

fn saml_pending() -> &'static Mutex<HashMap<String, SamlPending>> {
    SAML_PENDING.get_or_init(|| Mutex::new(HashMap::new()))
}

fn remember_saml(key: String, value: SamlPending) {
    let mut map = saml_pending()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    map.retain(|_, item| item.created.elapsed() < STATE_TTL);
    map.insert(key, value);
}

fn take_saml(key: &str) -> Option<SamlPending> {
    let mut map = saml_pending()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let item = map.remove(key)?;
    (item.created.elapsed() < STATE_TTL).then_some(item)
}

fn replay_cache() -> &'static Mutex<InMemoryReplayCache> {
    static CACHE: OnceLock<Mutex<InMemoryReplayCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(InMemoryReplayCache::new()))
}

fn sp_entity(row: &Provider) -> String {
    format!("{}/auth/saml/{}/metadata", base_url(), row.provider_id)
}

fn acs_url(row: &Provider) -> String {
    format!("{}/auth/saml/{}/acs", base_url(), row.provider_id)
}

fn slo_url(row: &Provider) -> String {
    format!("{}/auth/saml/{}/slo", base_url(), row.provider_id)
}

fn sp_config(row: &Provider) -> Result<Saml<saml_rs::Sp>, String> {
    let entity =
        EntityId::try_new(sp_entity(row)).map_err(|error| format!("SP 地址无效：{error}"))?;
    let acs = AcsEndpoint::post(acs_url(row)).map_err(|error| format!("ACS 地址无效：{error}"))?;
    let slo = SloEndpoint::post(slo_url(row)).map_err(|error| format!("SLO 地址无效：{error}"))?;
    let mut validation = SpValidationPolicy::recommended();
    // 信任根是签名断言：未签名断言一律拒绝。
    validation.assertions = AssertionSignaturePolicy::RequireSigned;
    let signing = match (row.sp_private_key.as_deref(), row.sp_certificate.as_deref()) {
        (Some(key), Some(cert)) => Some((key, cert)),
        (None, None) => None,
        _ => return Err("SP 签名私钥与证书必须成对填写。".to_owned()),
    };
    if signing.is_some() {
        validation.authn_requests = AuthnRequestSigningPolicy::Sign;
    }
    let mut builder = SpConfig::builder(entity)
        .acs_endpoint(acs)
        .slo_endpoint(slo)
        .validation(validation);
    if let Some((sealed_key, cert)) = signing {
        let key = open_secret(sealed_key)
            .ok_or_else(|| "SP 签名私钥无法解密，请让管理员重新填写。".to_owned())?;
        builder = builder.credentials(Credentials {
            signing_key: Some(PrivateKeyPem::new(key)),
            signing_certificate: Some(CertificatePem::new(cert.to_owned())),
            ..Credentials::default()
        });
    }
    let config = builder
        .build()
        .map_err(|error| format!("SAML 配置无效：{error}"))?;
    Saml::sp(config).map_err(|error| format!("SAML 初始化失败：{error}"))
}

async fn saml_metadata_xml(row: &Provider) -> Result<String, String> {
    if let Some(xml) = row
        .saml_metadata_xml
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return Ok(xml.to_owned());
    }
    if let Some(url) = row
        .saml_metadata_url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let client = http()?;
        let response = client
            .get(url)
            .send()
            .await
            .map_err(|_| format!("连不上 {url}"))?;
        if !response.status().is_success() {
            return Err(format!("IdP 元数据返回 {}", response.status()));
        }
        let body = response
            .text()
            .await
            .map_err(|_| "IdP 元数据不是文本".to_owned())?;
        if body.trim().is_empty() {
            return Err("IdP 元数据是空的".to_owned());
        }
        return Ok(body);
    }
    row.saml_metadata_xml
        .clone()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| "还没有填写 IdP 元数据。".to_owned())
}

fn saml_descriptor(row: &Provider, xml: &str) -> Result<IdpDescriptor, String> {
    let trust = MetadataTrustPolicy::UnsignedForCompatibility;
    let result = match row
        .saml_entity_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(entity) => {
            let entity = EntityId::try_new(entity)
                .map_err(|error| format!("IdP Entity ID 无效：{error}"))?;
            IdpDescriptor::from_metadata_xml_for(entity, xml, trust)
        }
        None => IdpDescriptor::from_metadata_xml(xml, trust),
    };
    result.map_err(|error| format!("IdP 元数据无法使用：{error}"))
}

async fn sp_metadata(State(pool): State<PgPool>, Path(id): Path<String>) -> Response {
    let Some(row) = provider(&pool, &id).await else {
        return private(StatusCode::NOT_FOUND);
    };
    if row.protocol != "saml" {
        return private(StatusCode::NOT_FOUND);
    }
    match sp_config(&row) {
        Ok(sp) => {
            let mut response = sp.metadata_xml().to_owned().into_response();
            response.headers_mut().insert(
                axum::http::header::CONTENT_TYPE,
                axum::http::HeaderValue::from_static("application/samlmetadata+xml"),
            );
            private(response)
        }
        Err(error) => private((StatusCode::INTERNAL_SERVER_ERROR, Html(shell_error(&error)))),
    }
}

async fn saml_login(row: &Provider, next: Option<&str>) -> Response {
    let xml = match saml_metadata_xml(row).await {
        Ok(value) => value,
        Err(error) => return private((StatusCode::BAD_GATEWAY, Html(shell_error(&error)))),
    };
    let idp = match saml_descriptor(row, &xml) {
        Ok(value) => value,
        Err(error) => return private((StatusCode::BAD_GATEWAY, Html(shell_error(&error)))),
    };
    let sp = match sp_config(row) {
        Ok(value) => value,
        Err(error) => {
            return private((StatusCode::INTERNAL_SERVER_ERROR, Html(shell_error(&error))));
        }
    };
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let relay = URL_SAFE_NO_PAD.encode(bytes);
    let relay_state = match saml_rs::RelayStateParam::try_from_option(Some(relay.clone())) {
        Ok(value) => value,
        Err(error) => {
            return private((
                StatusCode::BAD_REQUEST,
                Html(shell_error(&format!("RelayState 无效：{error}"))),
            ));
        }
    };
    let started = match sp.start_sso(&idp, StartSso::redirect().relay_state(relay_state)) {
        Ok(value) => value,
        Err(error) => {
            return private((
                StatusCode::BAD_GATEWAY,
                Html(shell_error(&format!("生成 SAML 登录请求失败：{error}"))),
            ));
        }
    };
    let url = match started.outbound.redirect_url() {
        Ok(value) => value,
        Err(error) => {
            return private((
                StatusCode::BAD_GATEWAY,
                Html(shell_error(&format!("生成 SAML 跳转地址失败：{error}"))),
            ));
        }
    };
    remember_saml(
        relay,
        SamlPending {
            request: started.pending,
            next: super::session::login_destination(next).to_owned(),
            created: Instant::now(),
        },
    );
    private(Redirect::to(url))
}

async fn saml_acs_hint() -> Response {
    private((
        StatusCode::METHOD_NOT_ALLOWED,
        Html(
            "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><main><h1>SAML 登录回调</h1><p>这个地址只接收身份提供商 POST 回来的 SAMLResponse，请从登录页发起登录。</p></main></html>",
        ),
    ))
}

async fn saml_acs(State(pool): State<PgPool>, Path(id): Path<String>, body: Bytes) -> Response {
    let Some(row) = provider(&pool, &id).await else {
        return private(StatusCode::NOT_FOUND);
    };
    if row.protocol != "saml" || row.status != "active" {
        return private((
            StatusCode::CONFLICT,
            Html(shell_error("这个 SAML 身份提供商不可用，请联系管理员。")),
        ));
    }
    let data = pairs(&body);
    if form_value(&data, "SAMLResponse").is_empty() {
        return private((
            StatusCode::BAD_REQUEST,
            Html(shell_error("SAML 回调缺少 SAMLResponse。")),
        ));
    }
    let xml = match saml_metadata_xml(&row).await {
        Ok(value) => value,
        Err(error) => return private((StatusCode::BAD_GATEWAY, Html(shell_error(&error)))),
    };
    let idp = match saml_descriptor(&row, &xml) {
        Ok(value) => value,
        Err(error) => return private((StatusCode::BAD_GATEWAY, Html(shell_error(&error)))),
    };
    let sp = match sp_config(&row) {
        Ok(value) => value,
        Err(error) => {
            return private((StatusCode::INTERNAL_SERVER_ERROR, Html(shell_error(&error))));
        }
    };
    let relay = form_value(&data, "RelayState").to_owned();
    let pending = if relay.is_empty() {
        None
    } else {
        take_saml(&relay)
    };
    let fields: Vec<FormField> = data
        .iter()
        .map(|(name, value)| FormField::new(name.clone(), value.clone()))
        .collect();
    let input = BrowserInput::<SsoResponse>::post(fields);
    // 校验缓存不是 Send，放在独立作用域里，避免跨 await 持有。
    let finished = {
        let mut cache = replay_cache()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let validation =
            SamlValidationContext::new(SystemTime::now(), ReplayPolicy::RequireCache(&mut *cache));
        match &pending {
            Some(item) => sp.finish_sso(&idp, &item.request, input, validation),
            None => sp.accept_unsolicited_sso(&idp, input, validation),
        }
        .map_err(|error| error.to_string())
    };
    let session = match finished {
        Ok(value) => value,
        Err(error) => {
            let _ = audit(
                &pool,
                None,
                "session.saml_login_failed",
                &row.provider_id,
                &format!("SAML 断言校验失败：{error}"),
                json!({}),
            )
            .await;
            return private((
                StatusCode::UNAUTHORIZED,
                Html(shell_error(&format!("SAML 断言校验失败：{error}"))),
            ));
        }
    };
    let subject = session.name_id().value().to_owned();
    if subject.trim().is_empty() {
        return private((
            StatusCode::UNAUTHORIZED,
            Html(shell_error("SAML 断言里没有 NameID。")),
        ));
    }
    // 没配置账号属性、或该属性缺失时，用 NameID 参与账号匹配。
    let employee =
        Some(saml_attribute(&session, &row.claim_employee).unwrap_or_else(|| subject.clone()));
    let display = saml_attribute(&session, &row.claim_name)
        .or_else(|| Some(subject.clone()))
        .unwrap_or_default();
    let next = pending
        .map(|item| item.next)
        .unwrap_or_else(|| "/".to_owned());
    match resolve_member(&pool, &row, &subject, employee.as_deref()).await {
        Ok(Resolved::Member(member)) => {
            let token = match super::session::issue_session(
                &pool,
                &member,
                &format!("sso:{}", row.provider_id),
            )
            .await
            {
                Ok(token) => token,
                Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
            };
            let session_index = session
                .authn_session()
                .session_index()
                .map(|value| value.as_str().to_owned());
            let _ = sqlx::query(
                "UPDATE oams.workforce_sessions SET saml_name_id = $2, saml_session_index = $3
                  WHERE token_digest = $1",
            )
            .bind(super::session::digest(&token))
            .bind(&subject)
            .bind(&session_index)
            .execute(&pool)
            .await;
            let _ = audit(
                &pool,
                Some(&member),
                "session.saml_login",
                &row.provider_id,
                &format!("通过「{}」SAML 登录：{display}", row.name),
                json!({"subject": subject}),
            )
            .await;
            super::session::redirect(&next, super::session::session_cookie(&token))
        }
        Ok(Resolved::Blocked(message)) => {
            let _ = audit(
                &pool,
                None,
                "session.sso_blocked",
                &row.provider_id,
                &format!("账号状态不允许 SAML 登录：{display}（{message}）"),
                json!({"subject": subject}),
            )
            .await;
            private((StatusCode::FORBIDDEN, Html(shell_error(&message))))
        }
        Ok(Resolved::Unlinked) => {
            let _ = audit(
                &pool,
                None,
                "session.saml_unmatched",
                &row.provider_id,
                &format!("未绑定账号尝试 SAML 登录：{display}"),
                json!({"subject": subject, "employee": employee}),
            )
            .await;
            private((
                StatusCode::FORBIDDEN,
                Html(shell_error(
                    "这个账号还没有绑定到 OAMS 成员，请联系管理员。未绑定的账号不会自动获得权限。",
                )),
            ))
        }
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

// ---- SAML 单点登出 --------------------------------------------------------

static LOGOUT_PENDING: OnceLock<Mutex<HashMap<String, (PendingLogoutRequest, Instant)>>> =
    OnceLock::new();

fn logout_pending() -> &'static Mutex<HashMap<String, (PendingLogoutRequest, Instant)>> {
    LOGOUT_PENDING.get_or_init(|| Mutex::new(HashMap::new()))
}

fn remember_logout(key: String, pending: PendingLogoutRequest) {
    let mut map = logout_pending()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    map.retain(|_, (_, at)| at.elapsed() < STATE_TTL);
    map.insert(key, (pending, Instant::now()));
}

fn take_logout(key: &str) -> Option<PendingLogoutRequest> {
    let mut map = logout_pending()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let (pending, at) = map.remove(key)?;
    (at.elapsed() < STATE_TTL).then_some(pending)
}

/// SP 发起登出：本地会话已经吊销，再把 LogoutRequest 交给 IdP。
pub(super) async fn saml_logout_start(
    pool: &PgPool,
    provider_id: &str,
    name_id: &str,
    session_index: Option<&str>,
) -> Response {
    let Some(row) = provider(pool, provider_id).await else {
        return super::session::redirect(
            "/login",
            format!(
                "{}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax",
                super::session::COOKIE
            ),
        );
    };
    let xml = match saml_metadata_xml(&row).await {
        Ok(value) => value,
        Err(_) => return simple_logout_done(),
    };
    let idp = match saml_descriptor(&row, &xml) {
        Ok(value) => value,
        Err(_) => return simple_logout_done(),
    };
    let sp = match sp_config(&row) {
        Ok(value) => value,
        Err(_) => return simple_logout_done(),
    };
    let mut indexes = Vec::new();
    if let Some(value) = session_index.filter(|value| !value.trim().is_empty())
        && let Ok(index) = SessionIndex::try_new(value)
    {
        indexes.push(index);
    }
    let subject = LogoutSubject::new(saml_rs::NameId::new(name_id, None), indexes);
    let mut relay_bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut relay_bytes);
    let relay = URL_SAFE_NO_PAD.encode(relay_bytes);
    let relay_state = match saml_rs::RelayStateParam::try_from_option(Some(relay.clone())) {
        Ok(value) => value,
        Err(_) => return simple_logout_done(),
    };
    let started = match sp.start_slo(&idp, subject, StartSlo::redirect().relay_state(relay_state)) {
        Ok(value) => value,
        Err(_) => return simple_logout_done(),
    };
    let url = match started.outbound.redirect_url() {
        Ok(value) => value,
        Err(_) => return simple_logout_done(),
    };
    remember_logout(relay, started.pending);
    let _ = audit(
        pool,
        None,
        "session.saml_logout_started",
        &row.provider_id,
        "向身份提供商发起 SAML 单点登出",
        json!({"subject": name_id}),
    )
    .await;
    private(Redirect::to(url))
}

fn simple_logout_done() -> Response {
    super::session::redirect(
        "/login",
        format!(
            "{}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax",
            super::session::COOKIE
        ),
    )
}

async fn saml_slo_get(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let raw_query = {
        let mut raw = url::form_urlencoded::Serializer::new(String::new());
        for (key, value) in &query {
            raw.append_pair(key, value);
        }
        raw.finish()
    };
    let data: Vec<(String, String)> = query.into_iter().collect();
    saml_slo(pool, id, data, raw_query, false).await
}

async fn saml_slo_post(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let data = pairs(&body);
    let raw = std::str::from_utf8(&body).unwrap_or("").to_owned();
    saml_slo(pool, id, data, raw, true).await
}

async fn saml_slo(
    pool: PgPool,
    id: String,
    data: Vec<(String, String)>,
    raw_query: String,
    is_post: bool,
) -> Response {
    let Some(row) = provider(&pool, &id).await else {
        return private(StatusCode::NOT_FOUND);
    };
    if row.protocol != "saml" || row.status != "active" {
        return private((
            StatusCode::CONFLICT,
            Html(shell_error("这个 SAML 身份提供商不可用，请联系管理员。")),
        ));
    }
    let xml = match saml_metadata_xml(&row).await {
        Ok(value) => value,
        Err(error) => return private((StatusCode::BAD_GATEWAY, Html(shell_error(&error)))),
    };
    let idp = match saml_descriptor(&row, &xml) {
        Ok(value) => value,
        Err(error) => return private((StatusCode::BAD_GATEWAY, Html(shell_error(&error)))),
    };
    let sp = match sp_config(&row) {
        Ok(value) => value,
        Err(error) => {
            return private((StatusCode::INTERNAL_SERVER_ERROR, Html(shell_error(&error))));
        }
    };
    let relay = form_value(&data, "RelayState").to_owned();
    if !form_value(&data, "SAMLResponse").is_empty() {
        // IdP 对 SP 发起登出的回应。
        let Some(pending) = take_logout(&relay) else {
            return private((
                StatusCode::BAD_REQUEST,
                Html(shell_error("登出已超时或重复使用，请重新登录。")),
            ));
        };
        let finished = {
            let mut cache = replay_cache()
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let validation = SamlValidationContext::new(
                SystemTime::now(),
                ReplayPolicy::RequireCache(&mut *cache),
            )
            .with_replay_retention(Duration::from_secs(600));
            let input = if is_post {
                BrowserInput::<LogoutResponse>::post(
                    data.iter()
                        .map(|(name, value)| FormField::new(name.clone(), value.clone()))
                        .collect(),
                )
            } else {
                BrowserInput::<LogoutResponse>::redirect(raw_query.clone())
            };
            sp.finish_slo(&idp, &pending, input, validation)
                .map_err(|error| error.to_string())
        };
        match finished {
            Ok(_) => {
                let _ = audit(
                    &pool,
                    None,
                    "session.saml_logout_completed",
                    &row.provider_id,
                    "SAML 单点登出完成",
                    json!({}),
                )
                .await;
                simple_logout_done()
            }
            Err(error) => private((StatusCode::UNAUTHORIZED, Html(shell_error(&error)))),
        }
    } else if !form_value(&data, "SAMLRequest").is_empty() {
        // IdP 发起登出：吊销该主体在本提供商的会话，再回一个 LogoutResponse。
        let received = {
            let mut cache = replay_cache()
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let validation = SamlValidationContext::new(
                SystemTime::now(),
                ReplayPolicy::RequireCache(&mut *cache),
            )
            .with_replay_retention(Duration::from_secs(600));
            let input = if is_post {
                BrowserInput::<LogoutRequest>::post(
                    data.iter()
                        .map(|(name, value)| FormField::new(name.clone(), value.clone()))
                        .collect(),
                )
            } else {
                BrowserInput::<LogoutRequest>::redirect(raw_query.clone())
            };
            sp.receive_slo(&idp, input, validation)
                .map_err(|error| error.to_string())
        };
        let received = match received {
            Ok(value) => value,
            Err(error) => {
                return private((StatusCode::UNAUTHORIZED, Html(shell_error(&error))));
            }
        };
        let name_id = received
            .message()
            .name_id()
            .map(|value| value.value().to_owned());
        // 先把回应准备好并释放 Received，避免非 Send 值跨 await。
        let answered = match sp.respond_slo(&idp, &received, RespondSlo::post()) {
            Ok(response) => match response.post_form() {
                Ok(form) => {
                    let fields: String = form
                        .fields()
                        .iter()
                        .map(|field| {
                            format!(
                                "<input type=\"hidden\" name=\"{}\" value=\"{}\">",
                                escape_text(field.name()),
                                escape_text(field.value())
                            )
                        })
                        .collect();
                    Ok(format!(
                        "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><body><form method=\"post\" action=\"{}\">{fields}</form><script>document.forms[0].submit()</script></body></html>",
                        escape_text(form.action().as_str())
                    ))
                }
                Err(error) => Err(format!("生成登出响应失败：{error}")),
            },
            Err(error) => Err(format!("回应该登出请求失败：{error}")),
        };
        drop(received);
        if let Some(name_id) = name_id.as_deref() {
            let revoked = sqlx::query(
                "UPDATE oams.workforce_sessions SET revoked_at = now()
                  WHERE auth_provider = 'sso:' || $1 AND saml_name_id = $2 AND revoked_at IS NULL",
            )
            .bind(&row.provider_id)
            .bind(name_id)
            .execute(&pool)
            .await
            .map(|done| done.rows_affected())
            .unwrap_or(0);
            let _ = audit(
                &pool,
                None,
                "session.saml_logout",
                &row.provider_id,
                "身份提供商发起了 SAML 单点登出",
                json!({"subject": name_id, "sessions_revoked": revoked}),
            )
            .await;
        }
        match answered {
            Ok(html) => private(Html(html)),
            Err(error) => private((StatusCode::BAD_GATEWAY, Html(shell_error(&error)))),
        }
    } else {
        private((
            StatusCode::BAD_REQUEST,
            Html(shell_error(
                "SAML 登出回调缺少 SAMLRequest 或 SAMLResponse。",
            )),
        ))
    }
}

fn saml_attribute(session: &saml_rs::SsoSession, name: &str) -> Option<String> {
    if name.trim().is_empty() {
        return None;
    }
    session
        .attributes()
        .get(name.trim())
        .and_then(|attribute| attribute.values().first())
        .map(|value| value.as_str().to_owned())
        .filter(|value| !value.trim().is_empty())
}

#[derive(Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

#[derive(Deserialize)]
struct TokenResponse {
    id_token: Option<String>,
}

#[derive(Deserialize)]
struct Claims {
    sub: Option<String>,
    nonce: Option<String>,
    #[serde(flatten)]
    extra: HashMap<String, Value>,
}

async fn callback(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    Query(query): Query<CallbackQuery>,
) -> Response {
    let Some(row) = provider(&pool, &id).await else {
        return private(StatusCode::NOT_FOUND);
    };
    if row.status != "active" {
        return private((
            StatusCode::CONFLICT,
            Html(shell_error("这个身份提供商已经停用，请联系管理员。")),
        ));
    }
    if let Some(error) = query.error.as_deref() {
        let detail = query
            .error_description
            .as_deref()
            .filter(|text| !text.is_empty())
            .unwrap_or(error);
        return private((
            StatusCode::UNAUTHORIZED,
            Html(shell_error(&format!("身份提供商拒绝了这次登录：{detail}"))),
        ));
    }
    let (Some(code), Some(state)) = (query.code, query.state) else {
        return private((
            StatusCode::BAD_REQUEST,
            Html(shell_error("登录回调缺少必要参数。")),
        ));
    };
    let Some(pending) = take_state(&state) else {
        return private((
            StatusCode::BAD_REQUEST,
            Html(shell_error("登录已超时或重复使用，请重新登录。")),
        ));
    };
    let Some(client_secret) = row.client_secret.as_deref().and_then(open_secret) else {
        return private((
            StatusCode::SERVICE_UNAVAILABLE,
            Html(shell_error("客户端密钥无法解密，请让管理员重新填写。")),
        ));
    };
    let discovery = match discover(&row.issuer).await {
        Ok(value) => value,
        Err(error) => {
            return private((StatusCode::BAD_GATEWAY, Html(shell_error(&error))));
        }
    };
    let redirect_uri = format!("{}/auth/callback/{}", base_url(), row.provider_id);
    let client = match http() {
        Ok(client) => client,
        Err(error) => return private((StatusCode::SERVICE_UNAVAILABLE, Html(shell_error(&error)))),
    };
    let form = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("redirect_uri", redirect_uri.as_str()),
        ("client_id", row.client_id.as_str()),
        ("client_secret", client_secret.as_str()),
        ("code_verifier", pending.verifier.as_str()),
    ];
    let response = match client
        .post(&discovery.token_endpoint)
        .form(&form)
        .send()
        .await
    {
        Ok(value) => value,
        Err(_) => {
            return private((
                StatusCode::BAD_GATEWAY,
                Html(shell_error("连不上身份提供商的令牌地址。")),
            ));
        }
    };
    if !response.status().is_success() {
        return private((
            StatusCode::UNAUTHORIZED,
            Html(shell_error("用授权码换取令牌失败，请重新登录。")),
        ));
    }
    let token: TokenResponse = match response.json().await {
        Ok(value) => value,
        Err(_) => {
            return private((
                StatusCode::BAD_GATEWAY,
                Html(shell_error("令牌响应无法解析。")),
            ));
        }
    };
    let Some(id_token) = token.id_token else {
        return private((
            StatusCode::UNAUTHORIZED,
            Html(shell_error("身份提供商没有返回 ID Token。")),
        ));
    };
    let claims =
        match verify_id_token(&id_token, &discovery, &row, &client_secret, &pending.nonce).await {
            Ok(value) => value,
            Err(error) => {
                let _ = audit(
                    &pool,
                    None,
                    "session.sso_login_failed",
                    &row.provider_id,
                    &error,
                    json!({}),
                )
                .await;
                return private((StatusCode::UNAUTHORIZED, Html(shell_error(&error))));
            }
        };
    let subject = claim_text(&claims, &row.claim_subject).or_else(|| claims.sub.clone());
    let Some(subject) = subject else {
        return private((
            StatusCode::UNAUTHORIZED,
            Html(shell_error("ID Token 里没有主体标识。")),
        ));
    };
    let employee = claim_text(&claims, &row.claim_employee);
    let display = claim_text(&claims, &row.claim_name).unwrap_or_else(|| subject.clone());
    match resolve_member(&pool, &row, &subject, employee.as_deref()).await {
        Ok(Resolved::Member(member)) => {
            let token = match super::session::issue_session(
                &pool,
                &member,
                &format!("sso:{}", row.provider_id),
            )
            .await
            {
                Ok(token) => token,
                Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
            };
            let _ = audit(
                &pool,
                Some(&member),
                "session.sso_login",
                &row.provider_id,
                &format!("通过「{}」登录：{display}", row.name),
                json!({"subject": subject}),
            )
            .await;
            super::session::redirect(&pending.next, super::session::session_cookie(&token))
        }
        Ok(Resolved::Blocked(message)) => {
            let _ = audit(
                &pool,
                None,
                "session.sso_blocked",
                &row.provider_id,
                &format!("账号状态不允许登录：{display}（{message}）"),
                json!({"subject": subject}),
            )
            .await;
            private((StatusCode::FORBIDDEN, Html(shell_error(&message))))
        }
        Ok(Resolved::Unlinked) => {
            let _ = audit(
                &pool,
                None,
                "session.sso_unmatched",
                &row.provider_id,
                &format!("未绑定账号尝试登录：{display}"),
                json!({"subject": subject, "employee": employee}),
            )
            .await;
            private((
                StatusCode::FORBIDDEN,
                Html(shell_error(
                    "这个账号还没有绑定到 OAMS 成员，请联系管理员。未绑定的账号不会自动获得权限。",
                )),
            ))
        }
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

enum Resolved {
    Member(String),
    Blocked(String),
    Unlinked,
}

async fn resolve_member(
    pool: &PgPool,
    row: &Provider,
    subject: &str,
    employee: Option<&str>,
) -> Result<Resolved, sqlx::Error> {
    let existing: Option<(String, String)> = sqlx::query_as(
        "SELECT m.member_id::text, m.employment_status
           FROM oams.member_external_identities i
           JOIN oams.workforce_members m USING (member_id)
          WHERE i.provider = $1 AND i.tenant_id = $2 AND i.subject_id = $3
            AND i.status = 'active'
          LIMIT 1",
    )
    .bind(&row.provider_id)
    .bind(&row.tenant_id)
    .bind(subject)
    .fetch_optional(pool)
    .await?;
    if let Some((member, status)) = existing {
        return Ok(match status.as_str() {
            "active" => Resolved::Member(member),
            "pending" => {
                Resolved::Blocked("这个账号还没有激活，请先在账号中心完成激活后再登录。".to_owned())
            }
            "suspended" => Resolved::Blocked("这个账号已被停用，请联系管理员。".to_owned()),
            "departed" => Resolved::Blocked("这个账号已离职，不能登录。".to_owned()),
            _ => Resolved::Blocked("这个账号当前不可用，请联系管理员。".to_owned()),
        });
    }
    // 首次登录：用唯一账号（兼容旧工号）匹配已存在的成员，并建立绑定。不自动建成员。
    if let Some(code) = employee
        && !code.trim().is_empty()
        && row.link_policy == "existing_member"
    {
        let candidate: Option<(String, String)> = sqlx::query_as(
            "SELECT member_id::text, employment_status FROM oams.workforce_members
              WHERE lower(username) = lower($1) OR employee_code = $1 LIMIT 1",
        )
        .bind(code.trim())
        .fetch_optional(pool)
        .await?;
        if let Some((member, status)) = candidate
            && status == "active"
        {
            let _ = sqlx::query(
                "INSERT INTO oams.member_external_identities
                    (member_id, provider, tenant_id, subject_id, status)
                 VALUES ($1::text::uuid, $2, $3, $4, 'active')
                 ON CONFLICT (provider, tenant_id, subject_id) DO NOTHING",
            )
            .bind(&member)
            .bind(&row.provider_id)
            .bind(&row.tenant_id)
            .bind(subject)
            .execute(pool)
            .await;
            let _ = audit(
                pool,
                Some(&member),
                "member.identity_linked",
                &row.provider_id,
                "首次登录按账号绑定了外部身份",
                json!({"subject": subject, "employee": code}),
            )
            .await;
            return Ok(Resolved::Member(member));
        }
    }
    Ok(Resolved::Unlinked)
}

fn claim_text(claims: &Claims, name: &str) -> Option<String> {
    if name.is_empty() {
        return None;
    }
    let value = claims.extra.get(name)?;
    match value {
        Value::String(text) if !text.trim().is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

async fn verify_id_token(
    token: &str,
    discovery: &Discovery,
    row: &Provider,
    client_secret: &str,
    nonce: &str,
) -> Result<Claims, String> {
    let header = jsonwebtoken::decode_header(token).map_err(|_| "ID Token 格式无效".to_owned())?;
    let key = match header.alg {
        jsonwebtoken::Algorithm::RS256 => {
            let jwks = fetch_jwks(&discovery.jwks_uri).await?;
            let keys = jwks["keys"].as_array().cloned().unwrap_or_default();
            let picked = keys
                .iter()
                .find(|item| {
                    item["kty"] == "RSA"
                        && (header.kid.is_none()
                            || item["kid"] == header.kid.as_deref().unwrap_or(""))
                })
                .or_else(|| keys.iter().find(|item| item["kty"] == "RSA"))
                .ok_or("JWKS 里没有 RSA 公钥")?;
            let n = picked["n"].as_str().ok_or("JWKS 缺少 n")?;
            let e = picked["e"].as_str().ok_or("JWKS 缺少 e")?;
            jsonwebtoken::DecodingKey::from_rsa_components(n, e)
                .map_err(|_| "JWKS 公钥无效".to_owned())?
        }
        jsonwebtoken::Algorithm::HS256 => {
            jsonwebtoken::DecodingKey::from_secret(client_secret.as_bytes())
        }
        _ => return Err("ID Token 使用了不支持的签名算法".to_owned()),
    };
    let mut validation = jsonwebtoken::Validation::new(header.alg);
    validation.set_audience(&[row.client_id.as_str()]);
    validation.set_issuer(&[row.issuer.as_str()]);
    let decoded = jsonwebtoken::decode::<Claims>(token, &key, &validation)
        .map_err(|_| "ID Token 校验失败（签名、签发方或有效期）".to_owned())?;
    if decoded.claims.nonce.as_deref() != Some(nonce) {
        return Err("ID Token 的 nonce 不匹配".to_owned());
    }
    Ok(decoded.claims)
}

// 供 session.rs 在强制登录时判断“这个人是不是公司管理员”。
