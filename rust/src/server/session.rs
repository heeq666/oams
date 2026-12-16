use axum::{
    Form, Json, Router,
    extract::{DefaultBodyLimit, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use rand::RngCore;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{Executor, PgPool, Postgres};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

pub(super) const COOKIE: &str = "oams_session";
/// 登录会话与浏览器 Cookie 一起保存 7 天；更新重启、浏览器重开都不掉登录。
const SESSION_TTL_SECONDS: i64 = 7 * 24 * 60 * 60;
const SESSION_QUERY: &str = "
    SELECT s.session_id::text, m.member_id::text, m.display_name
      FROM oams.workforce_sessions s
      JOIN oams.workforce_members m USING (member_id)
     WHERE s.token_digest = $1 AND s.revoked_at IS NULL
       AND s.expires_at > now() AND m.employment_status = 'active'
       AND m.token_version = s.token_version
       AND (s.auth_provider NOT LIKE 'connected-app:%'
            OR EXISTS (SELECT 1 FROM oams.connected_apps a
                       WHERE a.status = 'active'
                         AND s.auth_provider = 'connected-app:' || a.app_id::text))";

pub(super) fn routes() -> Router<PgPool> {
    Router::new()
        .route("/login", get(login_page).post(login_form))
        .route("/session", get(current_session))
        .route("/logout", post(logout))
        .route("/v1/sessions/current/revoke", post(revoke_current_session))
        .layer(DefaultBodyLimit::max(8192))
}

#[derive(Deserialize)]
struct Login {
    token: Option<String>,
    next: Option<String>,
    bg: Option<String>,
    #[serde(alias = "employee_code")]
    username: Option<String>,
    password: Option<String>,
}

/// 已登录后写入浏览器的会话 Cookie。`Max-Age` 让放在内存里的会话 Cookie 变成持久
/// Cookie：站内更新重启进程、浏览器重开之后仍保持登录；服务端仍按会话表里的过期时间与
/// 吊销状态校验。
pub(super) fn session_cookie(token: &str) -> String {
    format!("{COOKIE}={token}; Path=/; Max-Age={SESSION_TTL_SECONDS}; HttpOnly; SameSite=Lax")
}

pub(super) fn login_destination(next: Option<&str>) -> &str {
    if next == Some("/") {
        return "/";
    }
    if next == Some("/progress") {
        return "/progress";
    }
    if next == Some("/departments") {
        return "/departments";
    }
    if next == Some("/reviews") {
        return "/reviews";
    }
    if next == Some("/system/update") {
        return "/system/update";
    }
    if next == Some("/collab") {
        return "/collab";
    }
    if let Some(path) = next
        && let Some(parts) = path.strip_prefix("/pages/")
        && let Some((org, slug)) = parts.split_once('/')
        && safe_page_segment(org)
        && safe_page_segment(slug)
    {
        return path;
    }
    if let Some(path) = next
        && let Some(parts) = path.strip_prefix("/departments/")
        && let Some((org, page)) = parts.split_once('/')
        && super::pages::canonical_uuid(org)
        && super::pages::canonical_uuid(page)
    {
        return path;
    }
    "/"
}

fn safe_page_segment(value: &str) -> bool {
    let dots = value.to_ascii_lowercase().replace("%2e", ".");
    if matches!(dots.as_str(), "" | "." | "..") {
        return false;
    }
    let mut bytes = value.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            if !bytes.next().is_some_and(|b| b.is_ascii_hexdigit())
                || !bytes.next().is_some_and(|b| b.is_ascii_hexdigit())
            {
                return false;
            }
        } else if !byte.is_ascii_alphanumeric() && !matches!(byte, b'-' | b'_' | b'.' | b'*') {
            return false;
        }
    }
    true
}

fn form(
    error: Option<&str>,
    next: &str,
    sso: &[(String, String)],
    enforced: bool,
    break_glass: bool,
) -> Response {
    let error = error
        .map(|message| {
            format!(
                "<p class=\"auth-error\" role=\"alert\">{}</p>",
                super::pages::escape_text(message)
            )
        })
        .unwrap_or_default();
    let mut sso_buttons = String::new();
    if !sso.is_empty() {
        let encoded = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("next", next)
            .finish();
        for (id, name) in sso {
            sso_buttons.push_str(&format!(
                "<a class=\"auth-sso\" href=\"/auth/login/{}?{}\">用 {} 登录</a>",
                super::pages::escape_text(id),
                encoded,
                super::pages::escape_text(name)
            ));
        }
        sso_buttons.push_str("<div class=\"auth-or\"><span>或</span></div>");
    }
    let (subtitle, fields) = if enforced && !break_glass {
        (
            "使用公司统一登录。",
            "<p class=\"auth-help\">管理员需要应急登录时，<a href=\"/login?bg=1\">使用令牌</a>。</p>".to_owned(),
        )
    } else if break_glass {
        (
            "管理员应急登录。",
            "<div class=\"field\"><label for=\"token\">会话令牌</label><input id=\"token\" name=\"token\" type=\"password\" autocomplete=\"off\" required placeholder=\"粘贴令牌，或直接打开管理员给的链接\"></div><button type=\"submit\">登录</button><p class=\"auth-help\" role=\"note\">应急登录仅限公司管理员，使用会记入审计。</p>".to_owned(),
        )
    } else {
        (
            "使用账号与密码登录。",
            "<div class=\"field\"><label for=\"username\">账号</label><input id=\"username\" name=\"username\" autocomplete=\"username\" required></div><div class=\"field\"><label for=\"password\">密码</label><input id=\"password\" name=\"password\" type=\"password\" autocomplete=\"current-password\" required></div><button type=\"submit\">登录</button><p class=\"auth-help\">还没有密码时，请联系所在部门的负责人或系统管理员。管理员也可以用<a href=\"/login?bg=1\">令牌登录</a>。</p>".to_owned(),
        )
    };
    let hidden_bg = if break_glass {
        "<input type=\"hidden\" name=\"bg\" value=\"1\">"
    } else {
        ""
    };
    private(Html(super::shell::auth_page(&format!(
        "<div class=\"auth-wrap\"><div class=\"auth-col\"><a class=\"auth-brand\" href=\"/login\" aria-label=\"OAMS\"><img src=\"/static/brand/logo-login.png\" alt=\"OAMS\" width=\"77\" height=\"60\"></a><form method=\"post\" action=\"/login\" class=\"auth-card\"><h1>登录</h1><p class=\"sub\">{subtitle}</p><input type=\"hidden\" name=\"next\" value=\"{next}\">{hidden_bg}{error}{sso_buttons}{fields}</form><p class=\"auth-foot\">OAMS · 内部系统，仅限公司网络访问</p></div></div>"
    ))))
}

pub(super) fn private(response: impl IntoResponse) -> Response {
    let mut response = response.into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

pub(super) fn valid_token(token: &str) -> bool {
    // 当前签发器使用 URL-safe base64。只把这种字符写入 Cookie。
    !token.is_empty()
        && token.len() <= 512
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(super) fn cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find_map(|(key, value)| (key == COOKIE && valid_token(value)).then_some(value))
}

pub(super) fn bearer(headers: &HeaderMap) -> Option<&str> {
    let (scheme, token) = headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && valid_token(token)).then_some(token)
}

async fn lookup<'a>(
    db: impl Executor<'a, Database = Postgres>,
    token: &str,
) -> Result<Option<(String, String, String)>, sqlx::Error> {
    sqlx::query_as(SESSION_QUERY)
        .bind(digest(token))
        .fetch_optional(db)
        .await
}

pub(super) fn digest(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

async fn login_page(State(pool): State<PgPool>, Query(input): Query<Login>) -> Response {
    let next = login_destination(input.next.as_deref()).to_owned();
    let (sso, enforced) = super::identity::login_options(&pool).await;
    match input.token.filter(|token| !token.is_empty()) {
        Some(token) => sign_in(&pool, &token, &next, false).await,
        None => form(
            None,
            &next,
            &sso,
            enforced,
            input.bg.as_deref() == Some("1"),
        ),
    }
}

async fn login_form(State(pool): State<PgPool>, Form(input): Form<Login>) -> Response {
    let next = login_destination(input.next.as_deref()).to_owned();
    let (sso, enforced) = super::identity::login_options(&pool).await;
    let break_glass = input.bg.as_deref() == Some("1");
    if enforced && !break_glass {
        return (
            StatusCode::FORBIDDEN,
            Html(super::shell::auth_page(
                "<div class=\"auth-wrap\"><div class=\"auth-col\"><div class=\"auth-card\"><h1>请使用公司账号登录</h1><p class=\"sub\">管理员已启用统一登录。需要应急登录时，打开 <a href=\"/login?bg=1\">令牌登录</a>。</p></div></div></div>",
            )),
        )
            .into_response();
    }
    if let Some(token) = input.token.filter(|token| !token.is_empty()) {
        return sign_in(&pool, &token, &next, break_glass).await;
    }
    let code = input.username.unwrap_or_default();
    let password = input.password.unwrap_or_default();
    password_sign_in(&pool, &code, &password, &next, &sso, enforced, break_glass).await
}

fn window() -> &'static Mutex<HashMap<String, (Instant, u8)>> {
    static RATE: OnceLock<Mutex<HashMap<String, (Instant, u8)>>> = OnceLock::new();
    RATE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn rate_blocked(key: &str) -> bool {
    let mut map = window().lock().unwrap_or_else(|poison| poison.into_inner());
    let now = Instant::now();
    map.retain(|_, (at, _)| now.duration_since(*at) < Duration::from_secs(600));
    map.get(key).is_some_and(|(_, count)| *count >= 5)
}

fn rate_note(key: &str, ok: bool) {
    let mut map = window().lock().unwrap_or_else(|poison| poison.into_inner());
    if ok {
        map.remove(key);
        return;
    }
    let entry = map.entry(key.to_owned()).or_insert((Instant::now(), 0));
    entry.1 = entry.1.saturating_add(1);
}

fn dummy_hash() -> &'static str {
    static DUMMY: OnceLock<String> = OnceLock::new();
    DUMMY.get_or_init(|| {
        super::passwords::hash("oams-dummy-password").unwrap_or_else(|_| String::new())
    })
}

async fn password_sign_in(
    pool: &PgPool,
    code: &str,
    password: &str,
    next: &str,
    sso: &[(String, String)],
    enforced: bool,
    break_glass: bool,
) -> Response {
    let code = code.trim();
    if code.is_empty() || password.is_empty() {
        return form(Some("请输入账号和密码。"), next, sso, enforced, break_glass);
    }
    let key = format!("{}|{}", code.to_lowercase(), password.len());
    if rate_blocked(&code.to_lowercase()) {
        return form(
            Some("尝试次数过多，请 10 分钟后再试，或联系管理员重置密码。"),
            next,
            sso,
            enforced,
            break_glass,
        );
    }
    let found: Option<(String, Option<String>)> = sqlx::query_as(
        "SELECT member_id::text, password_hash FROM oams.workforce_members
          WHERE lower(username) = lower($1) AND employment_status = 'active'",
    )
    .bind(code)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let (member, stored) = match found {
        Some((member, Some(hash))) => (Some(member), hash),
        Some((member, None)) => (Some(member), dummy_hash().to_owned()),
        None => (None, dummy_hash().to_owned()),
    };
    let ok = !stored.is_empty() && super::passwords::verify(password, &stored);
    let _ = key;
    rate_note(&code.to_lowercase(), ok);
    if !ok {
        if let Some(member) = &member {
            let _ = sqlx::query(
                "INSERT INTO oams.workforce_audit_events
                    (actor_member_id, event_type, subject_type, subject_id, reason)
                 VALUES (NULL, 'session.password_failed', 'member', $1::text::uuid, '密码登录失败')",
            )
            .bind(member)
            .execute(pool)
            .await;
        }
        return form(Some("账号或密码不正确。"), next, sso, enforced, break_glass);
    }
    let Some(member) = member else {
        return form(Some("账号或密码不正确。"), next, sso, enforced, break_glass);
    };
    let token = match issue_session(pool, &member, "local-password").await {
        Ok(token) => token,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason)
         VALUES ($1::text::uuid, 'session.password_login', 'member', $1::text::uuid, '使用账号与密码登录')",
    )
    .bind(&member)
    .execute(pool)
    .await;
    redirect(next, session_cookie(&token))
}

/// 用现有成员签发一条 7 天会话；密码登录与统一登录共用。
pub(super) async fn issue_session(
    pool: &PgPool,
    member: &str,
    provider: &str,
) -> Result<String, sqlx::Error> {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let token = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, bytes);
    let issue = sqlx::query_scalar::<_, String>(
        "INSERT INTO oams.workforce_sessions
            (member_id, token_digest, token_version, expires_at, auth_provider)
         SELECT m.member_id, $2, m.token_version, now() + interval '7 days', $3
           FROM oams.workforce_members m
          WHERE m.member_id = $1::text::uuid AND m.employment_status = 'active'
          RETURNING session_id::text",
    )
    .bind(member)
    .bind(digest(&token))
    .bind(provider)
    .fetch_optional(pool)
    .await?;
    issue.ok_or(sqlx::Error::RowNotFound).map(|_| token)
}

pub(super) async fn member_for_token(
    pool: &PgPool,
    token: &str,
) -> Option<(String, String, String)> {
    lookup(pool, token).await.ok().flatten()
}

/// 首次登录还没设自己的密码时返回 true；会话无效时返回 false。
pub(super) async fn password_change_required(pool: &PgPool, token: &str) -> bool {
    let Some((_, member, _)) = member_for_token(pool, token).await else {
        return false;
    };
    sqlx::query_scalar::<_, bool>(
        "SELECT must_change_password FROM oams.workforce_members WHERE member_id = $1::text::uuid",
    )
    .bind(member)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .unwrap_or(false)
}

async fn sign_in(pool: &PgPool, token: &str, next: &str, break_glass: bool) -> Response {
    let (sso, enforced) = super::identity::login_options(pool).await;
    if !valid_token(token) {
        return form(
            Some("令牌无效、已过期或已被吊销。"),
            next,
            &sso,
            enforced,
            break_glass,
        );
    }
    match lookup(pool, token).await {
        Ok(Some((_, member, _))) => {
            let company_admin = matches!(
                super::admin::admin(pool, token).await,
                Some(admin) if admin.company
            );
            if break_glass && !company_admin {
                return (StatusCode::FORBIDDEN, Html(super::shell::auth_page("<div class=\"auth-wrap\"><div class=\"auth-col\"><div class=\"auth-card\"><h1>不允许应急登录</h1><p class=\"sub\">应急登录只对公司管理员开放。</p></div></div></div>"))).into_response();
            }
            if break_glass {
                let _ = sqlx::query(
                    "INSERT INTO oams.workforce_audit_events (actor_member_id, event_type, subject_type, subject_id, reason) VALUES ($1::text::uuid, 'session.break_glass', 'member', $1::text::uuid, '统一登录强制期间使用令牌应急登录')",
                )
                .bind(&member)
                .execute(pool)
                .await;
            }
            redirect(next, session_cookie(token))
        }
        Ok(None) => form(
            Some("令牌无效、已过期或已被吊销。"),
            next,
            &sso,
            enforced,
            break_glass,
        ),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

pub(super) fn redirect(location: &str, cookie: String) -> Response {
    private((
        StatusCode::FOUND,
        [
            (
                header::LOCATION,
                HeaderValue::from_str(location).expect("validated destination"),
            ),
            (
                header::SET_COOKIE,
                HeaderValue::from_str(&cookie).expect("validated cookie"),
            ),
        ],
    ))
}

async fn current_session(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    match lookup(&pool, token).await {
        Ok(Some((_, _, name))) => private(Json(json!({"display_name": name}))),
        Ok(None) => private(StatusCode::UNAUTHORIZED),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

async fn logout(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    if headers
        .get("sec-fetch-site")
        .is_some_and(|site| site == "cross-site")
    {
        return private(StatusCode::FORBIDDEN);
    }
    let saml = match cookie(&headers) {
        Some(token) => sqlx::query_as::<_, (String, Option<String>, Option<String>)>(
            "SELECT auth_provider, saml_name_id, saml_session_index
               FROM oams.workforce_sessions
              WHERE token_digest = $1 AND revoked_at IS NULL",
        )
        .bind(digest(token))
        .fetch_optional(&pool)
        .await
        .ok()
        .flatten(),
        None => None,
    };
    if let Some(token) = cookie(&headers)
        && revoke(&pool, token).await.is_err()
    {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    if let Some((provider, Some(name_id), session_index)) = saml
        && let Some(provider_id) = provider.strip_prefix("sso:")
    {
        return super::identity::saml_logout_start(
            &pool,
            provider_id,
            &name_id,
            session_index.as_deref(),
        )
        .await;
    }
    redirect(
        "/login",
        format!("{COOKIE}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax"),
    )
}

/// `POST /v1/sessions/current/revoke`：只撤当前这条票，和网页退出登录同一件事。
async fn revoke_current_session(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = bearer(&headers) else {
        return private((
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"detail": "Bearer session required"})),
        ));
    };
    if revoke(&pool, token).await.is_err() {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    private(StatusCode::NO_CONTENT)
}

async fn revoke(pool: &PgPool, token: &str) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    if let Some((session, member, _)) = lookup(&mut *tx, token).await? {
        sqlx::query(
            "WITH revoked AS (
            UPDATE oams.workforce_sessions SET revoked_at = now()
            WHERE session_id = $1::text::uuid AND revoked_at IS NULL RETURNING session_id
        ) INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason)
          SELECT $2::text::uuid, 'session.revoked', 'session', session_id, '本人结束了当前登录会话'
          FROM revoked",
        )
        .bind(session)
        .bind(member)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}

#[cfg(test)]
mod tests {
    use super::{COOKIE, session_cookie};

    #[test]
    fn session_cookie_is_persistent_and_http_only() {
        let value = session_cookie("abc-_123");
        assert!(value.starts_with(&format!("{COOKIE}=abc-_123; Path=/;")));
        assert!(
            value.contains("Max-Age=604800"),
            "cookie 需要跨重启保留：{value}"
        );
        assert!(value.contains("HttpOnly") && value.contains("SameSite=Lax"));
    }
}
