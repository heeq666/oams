use axum::{
    Form, Json, Router,
    extract::{DefaultBodyLimit, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{Executor, PgPool, Postgres};

const COOKIE: &str = "oams_session";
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
        .layer(DefaultBodyLimit::max(8192))
}

#[derive(Deserialize)]
struct Login {
    token: Option<String>,
    next: Option<String>,
}

fn login_destination(next: Option<&str>) -> &str {
    if next == Some("/progress") {
        return "/progress";
    }
    if next == Some("/reviews") {
        return "/reviews";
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
    "/departments"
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

fn form(invalid: bool, next: &str) -> Response {
    let alert = if invalid {
        "<p role=\"alert\">令牌无效、已过期或已被吊销。</p>"
    } else {
        ""
    };
    private(Html(super::shell::upgrade(
        &format!(
            "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><title>登录 · OAMS</title>\
         <main><h1>登录</h1>{alert}<form method=\"post\" action=\"/login\">\
         <input type=\"hidden\" name=\"next\" value=\"{next}\">\
         <label for=\"token\">会话令牌</label>\
         <input id=\"token\" name=\"token\" type=\"password\" autocomplete=\"off\" required>\
         <button>登录</button></form></main></html>"
        ),
        "登录",
        "",
    )))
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
    let next = login_destination(input.next.as_deref());
    match input.token.filter(|token| !token.is_empty()) {
        Some(token) => sign_in(&pool, &token, next).await,
        None => form(false, next),
    }
}

async fn login_form(State(pool): State<PgPool>, Form(input): Form<Login>) -> Response {
    sign_in(
        &pool,
        &input.token.unwrap_or_default(),
        login_destination(input.next.as_deref()),
    )
    .await
}

async fn sign_in(pool: &PgPool, token: &str, next: &str) -> Response {
    if !valid_token(token) {
        return form(true, next);
    }
    match lookup(pool, token).await {
        Ok(Some(_)) => redirect(
            next,
            format!("{COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax"),
        ),
        Ok(None) => form(true, next),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

fn redirect(location: &str, cookie: String) -> Response {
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
    if let Some(token) = cookie(&headers)
        && revoke(&pool, token).await.is_err()
    {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    redirect(
        "/login",
        format!("{COOKIE}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax"),
    )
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
