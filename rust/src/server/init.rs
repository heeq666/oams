//! 首次启动初始化：库里还没有系统管理员时，打开站点先建立 `admin` 并当场设置密码。
//!
//! 初始化完成后这个入口自动关闭；已有管理员的库访问 `/init` 会回到登录页。

use super::pages::escape_text;
use super::session::{COOKIE, private, redirect};
use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{Html, Response},
    routing::get,
};
use rand::RngCore;
use sqlx::PgPool;
use std::sync::atomic::{AtomicBool, Ordering};

const INIT_COOKIE: &str = "oams_init";
static INITIALIZED: AtomicBool = AtomicBool::new(false);

pub(super) fn routes() -> Router<PgPool> {
    Router::new().route("/init", get(init_page).post(init_submit))
}

/// 库里是否已经有全公司范围的系统管理员。首次为真之后本进程不再重复查库。
pub(super) async fn initialized(pool: &PgPool) -> bool {
    if INITIALIZED.load(Ordering::Relaxed) {
        return true;
    }
    let ready = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (
            SELECT 1 FROM oams.permission_grants
             WHERE resource = 'workforce.grants' AND action = 'manage'
               AND scope_type = 'all' AND revoked_at IS NULL
         )",
    )
    .fetch_one(pool)
    .await
    .unwrap_or(true);
    if ready {
        INITIALIZED.store(true, Ordering::Relaxed);
    }
    ready
}

fn new_token() -> String {
    let mut bytes = [0u8; 24];
    rand::rng().fill_bytes(&mut bytes);
    base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, bytes)
}

fn cookie_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .filter_map(|part| part.trim().split_once('='))
        .find(|(name, _)| *name == INIT_COOKIE)
        .map(|(_, value)| value)
}

fn with_init_cookie(mut response: Response, token: &str) -> Response {
    let cookie = format!("{INIT_COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age=3600");
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&cookie).expect("init cookie"),
    );
    response
}

fn clear_init_cookie(response: &mut Response) {
    let _ = response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_static("oams_init=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax"),
    );
}

fn page(token: &str, error: Option<&str>) -> String {
    let error = error
        .map(|message| {
            format!(
                "<p class=\"auth-error\" role=\"alert\">{}</p>",
                escape_text(message)
            )
        })
        .unwrap_or_default();
    format!(
        "<div class=\"auth-wrap\"><div class=\"auth-col\"><a class=\"auth-brand\" href=\"/init\" aria-label=\"OAMS\"><img src=\"/static/brand/logo-login.png\" alt=\"OAMS\" width=\"77\" height=\"60\"></a><form method=\"post\" action=\"/init\" class=\"auth-card\"><h1>初始化 OAMS</h1><p class=\"sub\">第一次启动，先建立系统管理员。账号固定为 admin，密码由你在这里设置。</p>{error}<input type=\"hidden\" name=\"csrf\" value=\"{token}\"><div class=\"field\"><label for=\"username\">账号</label><input id=\"username\" value=\"admin\" readonly></div><div class=\"field\"><label for=\"name\">你的姓名</label><input id=\"name\" name=\"name\" value=\"系统管理员\" maxlength=\"80\" required></div><div class=\"field\"><label for=\"org_name\">组织名称</label><input id=\"org_name\" name=\"org_name\" value=\"公司\" maxlength=\"120\" required></div><div class=\"field\"><label for=\"password\">设置密码</label><input id=\"password\" name=\"password\" type=\"password\" autocomplete=\"new-password\" required><p class=\"field-help\">至少 8 个字符。</p></div><div class=\"field\"><label for=\"confirm\">再输一次</label><input id=\"confirm\" name=\"confirm\" type=\"password\" autocomplete=\"new-password\" required></div><button type=\"submit\">完成初始化</button></form><p class=\"auth-foot\">OAMS · 内部系统，仅限公司网络访问</p></div></div>",
        token = escape_text(token),
    )
}

async fn init_page(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    if initialized(&pool).await {
        return private(axum::response::Redirect::to("/login"));
    }
    let token = cookie_token(&headers)
        .map(str::to_owned)
        .unwrap_or_else(new_token);
    with_init_cookie(
        private(Html(super::shell::auth_page_titled(
            "初始化",
            &page(&token, None),
        ))),
        &token,
    )
}

fn value<'a>(pairs: &'a [(String, String)], name: &str) -> &'a str {
    pairs
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.trim())
        .unwrap_or("")
}

async fn init_submit(State(pool): State<PgPool>, headers: HeaderMap, body: Bytes) -> Response {
    if headers
        .get("sec-fetch-site")
        .is_some_and(|site| site == "cross-site")
    {
        return private(StatusCode::FORBIDDEN);
    }
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = cookie_token(&headers).map(str::to_owned) else {
        return private(StatusCode::FORBIDDEN);
    };
    if value(&pairs, "csrf") != token {
        return private(StatusCode::FORBIDDEN);
    }
    if initialized(&pool).await {
        return private(axum::response::Redirect::to("/login"));
    }
    let name = match value(&pairs, "name") {
        "" => "系统管理员",
        value => value,
    };
    let org_name = match value(&pairs, "org_name") {
        "" => "公司",
        value => value,
    };
    if name.chars().count() > 80 || org_name.chars().count() > 120 {
        return with_init_cookie(
            private(Html(super::shell::auth_page_titled(
                "初始化",
                &page(&token, Some("姓名或组织名称太长。")),
            ))),
            &token,
        );
    }
    let password = value(&pairs, "password");
    if !super::passwords::valid(password) {
        return with_init_cookie(
            private(Html(super::shell::auth_page_titled(
                "初始化",
                &page(&token, Some("密码至少 8 个字符。")),
            ))),
            &token,
        );
    }
    if password != value(&pairs, "confirm") {
        return with_init_cookie(
            private(Html(super::shell::auth_page_titled(
                "初始化",
                &page(&token, Some("两次输入的密码不一致。")),
            ))),
            &token,
        );
    }
    let Ok(hashed) = super::passwords::hash(password) else {
        return private(StatusCode::INTERNAL_SERVER_ERROR);
    };

    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    if sqlx::query("SELECT pg_advisory_xact_lock(918273645)")
        .execute(&mut *tx)
        .await
        .is_err()
    {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    let taken = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (
            SELECT 1 FROM oams.permission_grants
             WHERE resource = 'workforce.grants' AND action = 'manage'
               AND scope_type = 'all' AND revoked_at IS NULL
         )",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap_or(true);
    if taken {
        return private(axum::response::Redirect::to("/login"));
    }
    let created: Result<(String, String, String), sqlx::Error> = async {
        let org: String = sqlx::query_scalar(
            "INSERT INTO oams.org_units (org_code, name, unit_type)
             VALUES ('COMPANY', $1, 'company') RETURNING org_unit_id::text",
        )
        .bind(org_name)
        .fetch_one(&mut *tx)
        .await?;
        let member: String = sqlx::query_scalar(
            "INSERT INTO oams.workforce_members
                (employee_code, username, display_name, employment_status,
                 password_hash, password_updated_at)
             VALUES ('admin', 'admin', $1, 'active', $2, now())
             RETURNING member_id::text",
        )
        .bind(name)
        .bind(&hashed)
        .fetch_one(&mut *tx)
        .await?;
        let position: String = sqlx::query_scalar(
            "INSERT INTO oams.positions (position_code, title, org_unit_id)
             VALUES ('SYSADMIN', 'System Administrator', $1::text::uuid)
             RETURNING position_id::text",
        )
        .bind(&org)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO oams.position_assignments
                (member_id, position_id, assignment_type, status, starts_at, reason)
             VALUES ($1::text::uuid, $2::text::uuid, 'primary', 'active', now(), 'initial system bootstrap')",
        )
        .bind(&member)
        .bind(&position)
        .execute(&mut *tx)
        .await?;
        for (resource, action) in [
            ("workforce.org_units", "read"),
            ("workforce.org_units", "manage"),
            ("workforce.members", "read"),
            ("workforce.members", "manage"),
            ("workforce.positions", "read"),
            ("workforce.positions", "manage"),
            ("workforce.assignments", "read"),
            ("workforce.assignments", "manage"),
            ("workforce.grants", "read"),
            ("workforce.grants", "manage"),
            ("workforce.work_items", "read"),
            ("workforce.work_items", "manage"),
            ("workforce.reports", "read"),
            ("workforce.reports", "submit"),
            ("workforce.interfaces", "read"),
            ("workforce.interfaces", "review"),
            ("workforce.interfaces", "review_company"),
            ("workforce.audit", "read"),
        ] {
            sqlx::query(
                "INSERT INTO oams.permission_grants
                    (subject_type, position_id, resource, action, scope_type, effect, valid_from, reason)
                 VALUES ('position', $1::text::uuid, $2, $3, 'all', 'allow', now(), 'initial system bootstrap')",
            )
            .bind(&position)
            .bind(resource)
            .bind(action)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            "INSERT INTO oams.workforce_audit_events
                (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
             VALUES ($1::text::uuid, 'system.bootstrapped', 'member', $1::text::uuid,
                     '首次启动完成初始化', $2)",
        )
        .bind(&member)
        .bind(serde_json::json!({"position_id": position, "org_unit_id": org}))
        .execute(&mut *tx)
        .await?;
        Ok((member, position, org))
    }
    .await;
    let (member, _, _) = match created {
        Ok(created) => created,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    if tx.commit().await.is_err() {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    INITIALIZED.store(true, Ordering::Relaxed);
    let session = match super::session::issue_session(&pool, &member, "local-password").await {
        Ok(token) => token,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let mut response = redirect(
        "/departments",
        format!("{COOKIE}={session}; Path=/; HttpOnly; SameSite=Lax"),
    );
    clear_init_cookie(&mut response);
    private(response)
}
