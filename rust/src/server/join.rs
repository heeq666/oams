//! 团队邀请：受邀人自己填账号、姓名和密码加入团队。
//!
//! 邀请码一次有效，过期或被撤销后拒绝。邀请可以带一个空缺岗位（部门与权限跟着
//! 岗位走），也可以不指定岗位：对方先成为成员，岗位或权限由管理员之后安排。
//! 不在这里单独发权限。

use super::pages::escape_text;
use super::session::private;
use axum::{
    Router,
    body::Bytes,
    extract::{Path, State},
    http::StatusCode,
    response::{Html, IntoResponse, Response},
    routing::get,
};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

pub(super) fn routes() -> Router<PgPool> {
    Router::new().route("/join/{code}", get(form).post(submit))
}

struct Invite {
    invitation_id: String,
    position_id: Option<String>,
    position_title: Option<String>,
    org_name: Option<String>,
    expires: String,
}

type InviteRow = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
);

fn code_digest(code: &str) -> Vec<u8> {
    Sha256::digest(code.trim().as_bytes()).to_vec()
}

fn form_csrf(digest: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(digest);
    hasher.update(b"|join-form");
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

async fn lookup(pool: &PgPool, digest: &[u8]) -> Option<Invite> {
    let row: Option<InviteRow> = sqlx::query_as(
        "SELECT i.invitation_id::text, p.position_id::text, p.title, o.name,
                    to_char(i.expires_at AT TIME ZONE 'Asia/Shanghai', 'YYYY-MM-DD HH24:MI')
               FROM oams.member_invitations i
               LEFT JOIN oams.positions p ON p.position_id = i.position_id
               LEFT JOIN oams.org_units o ON o.org_unit_id = p.org_unit_id
              WHERE i.code_digest = $1 AND i.used_at IS NULL AND i.revoked_at IS NULL
                AND i.expires_at > now()",
    )
    .bind(digest)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    row.map(
        |(invitation_id, position_id, position_title, org_name, expires)| Invite {
            invitation_id,
            position_id,
            position_title,
            org_name,
            expires,
        },
    )
}

fn page(body: &str) -> Response {
    private(Html(super::shell::auth_page(body)))
}

fn message(title: &str, text: &str) -> Response {
    page(&format!(
        "<div class=\"auth-wrap\"><div class=\"auth-col\"><div class=\"auth-card\"><h1>{}</h1><p class=\"sub\">{}</p><p><a class=\"page-link\" href=\"/login\">去登录</a></p></div></div></div>",
        escape_text(title),
        escape_text(text)
    ))
}

fn form_page(
    digest: &[u8],
    invite: &Invite,
    error: Option<&str>,
    code: &str,
    name: &str,
    raw_code: &str,
) -> Response {
    let error = error
        .map(|message| {
            format!(
                "<p class=\"auth-error\" role=\"alert\">{}</p>",
                escape_text(message)
            )
        })
        .unwrap_or_default();
    let (heading, summary) = match (&invite.org_name, &invite.position_title) {
        (Some(org), Some(position)) => (
            format!("加入 {}", escape_text(org)),
            format!(
                "岗位：{} · 邀请有效期到 {}",
                escape_text(position),
                escape_text(&invite.expires)
            ),
        ),
        _ => (
            "加入团队".to_owned(),
            format!(
                "邀请有效期到 {}。加入后由管理员安排岗位与权限。",
                escape_text(&invite.expires)
            ),
        ),
    };
    page(&format!(
        "<div class=\"auth-wrap\"><div class=\"auth-col\"><a class=\"auth-brand\" href=\"/login\" aria-label=\"OAMS\"><img src=\"/static/brand/logo-login.png\" alt=\"OAMS\" width=\"77\" height=\"60\"></a><form method=\"post\" action=\"/join/{code_path}\" class=\"auth-card\"><h1>{heading}</h1><p class=\"sub\">{summary}</p><input type=\"hidden\" name=\"csrf\" value=\"{csrf}\">{error}<div class=\"field\"><label for=\"username\">账号</label><input id=\"username\" name=\"username\" value=\"{code}\" maxlength=\"40\" autocomplete=\"username\" required><p class=\"field-help\">登录时使用，字母、数字或下划线。</p></div><div class=\"field\"><label for=\"display_name\">姓名</label><input id=\"display_name\" name=\"display_name\" value=\"{name}\" maxlength=\"80\" required></div><div class=\"field\"><label for=\"password\">设置密码</label><input id=\"password\" name=\"password\" type=\"password\" autocomplete=\"new-password\" required><p class=\"field-help\">至少 8 个字符。</p></div><div class=\"field\"><label for=\"confirm\">再输一次</label><input id=\"confirm\" name=\"confirm\" type=\"password\" autocomplete=\"new-password\" required></div><button type=\"submit\">加入并登录</button></form><p class=\"auth-foot\">OAMS · 内部系统，仅限公司网络访问</p></div></div>",
        code_path = escape_text(raw_code),
        csrf = form_csrf(digest),
        code = escape_text(code),
        name = escape_text(name),
    ))
}

async fn form(State(pool): State<PgPool>, Path(code): Path<String>) -> Response {
    let digest = code_digest(&code);
    let Some(invite) = lookup(&pool, &digest).await else {
        return (
            StatusCode::GONE,
            message(
                "邀请已失效",
                "这个邀请已经使用、被撤销或过期了，请联系管理员重新发一个。",
            ),
        )
            .into_response();
    };
    (
        StatusCode::OK,
        form_page(&digest, &invite, None, "", "", &code),
    )
        .into_response()
}

async fn submit(State(pool): State<PgPool>, Path(code): Path<String>, body: Bytes) -> Response {
    let digest = code_digest(&code);
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let value = |name: &str| {
        pairs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.trim())
            .unwrap_or("")
            .to_owned()
    };
    let Some(invite) = lookup(&pool, &digest).await else {
        return (
            StatusCode::GONE,
            message(
                "邀请已失效",
                "这个邀请已经使用、被撤销或过期了，请联系管理员重新发一个。",
            ),
        )
            .into_response();
    };
    let employee = value("username");
    let name = value("display_name");
    let password = value("password");
    if value("csrf") != form_csrf(&digest) {
        return (
            StatusCode::FORBIDDEN,
            message("请求无效", "请重新打开邀请链接。"),
        )
            .into_response();
    }
    let error = if employee.is_empty() {
        Some("请填写账号。")
    } else if name.is_empty() {
        Some("请填写姓名。")
    } else if !super::passwords::valid(&password) {
        Some("密码至少 8 个字符。")
    } else if password != value("confirm") {
        Some("两次输入的密码不一致。")
    } else {
        None
    };
    if let Some(error) = error {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            form_page(&digest, &invite, Some(error), &employee, &name, &code),
        )
            .into_response();
    }
    let Ok(hashed) = super::passwords::hash(&password) else {
        return private(StatusCode::INTERNAL_SERVER_ERROR);
    };
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    // 先锁邀请行，避免同一个链接被两个人同时使用。
    let still_open: Option<String> = sqlx::query_scalar(
        "SELECT invitation_id::text FROM oams.member_invitations
          WHERE code_digest = $1 AND used_at IS NULL AND revoked_at IS NULL AND expires_at > now()
          FOR UPDATE",
    )
    .bind(&digest)
    .fetch_optional(&mut *tx)
    .await
    .ok()
    .flatten();
    if still_open.is_none() {
        let _ = tx.rollback().await;
        return (
            StatusCode::GONE,
            message(
                "邀请已失效",
                "这个邀请已经使用、被撤销或过期了，请联系管理员重新发一个。",
            ),
        )
            .into_response();
    }
    let exists: Option<bool> = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM oams.workforce_members WHERE lower(username) = lower($1))",
    )
    .bind(&employee)
    .fetch_optional(&mut *tx)
    .await
    .ok()
    .flatten();
    if exists == Some(true) {
        let _ = tx.rollback().await;
        return (
            StatusCode::CONFLICT,
            form_page(
                &digest,
                &invite,
                Some("这个账号已经存在，请联系管理员。"),
                &employee,
                &name,
                &code,
            ),
        )
            .into_response();
    }
    let created: Option<String> = sqlx::query_scalar(
        "INSERT INTO oams.workforce_members
            (username, display_name, employment_status, joined_at, password_hash, password_updated_at)
         VALUES ($1, $2, 'active', current_date, $3, now())
         RETURNING member_id::text",
    )
    .bind(&employee)
    .bind(&name)
    .bind(&hashed)
    .fetch_optional(&mut *tx)
    .await
    .ok()
    .flatten();
    let Some(member) = created else {
        let _ = tx.rollback().await;
        return private(StatusCode::SERVICE_UNAVAILABLE);
    };
    // 指定了岗位的邀请，加入时再核对一次是否仍空缺：生成链接到对方加入之间，岗位可能已被占用。
    // 若已不空缺，仍然让对方成为成员（邀请是给人的），只是不自动占座，由管理员之后安排。
    let mut seat_taken = false;
    if let Some(position_id) = &invite.position_id {
        let vacant: Option<bool> = sqlx::query_scalar(
            "SELECT EXISTS (
                SELECT 1 FROM oams.positions p
                 WHERE p.position_id = $1::text::uuid AND p.status = 'active'
                   AND NOT EXISTS (
                     SELECT 1 FROM oams.position_assignments a
                      WHERE a.position_id = p.position_id AND a.assignment_type = 'primary'
                        AND a.status IN ('active', 'scheduled')
                        AND a.starts_at <= now() AND (a.ends_at IS NULL OR now() < a.ends_at)))",
        )
        .bind(position_id)
        .fetch_optional(&mut *tx)
        .await
        .ok()
        .flatten();
        if vacant == Some(true) {
            let assignment: Option<String> = sqlx::query_scalar(
                "INSERT INTO oams.position_assignments
                    (member_id, position_id, assignment_type, status, starts_at, reason, created_by)
                 VALUES ($1::text::uuid, $2::text::uuid, 'primary', 'active', now(), '通过团队邀请加入', $1::text::uuid)
                 RETURNING assignment_id::text",
            )
            .bind(&member)
            .bind(position_id)
            .fetch_optional(&mut *tx)
            .await
            .ok()
            .flatten();
            let Some(assignment) = assignment else {
                let _ = tx.rollback().await;
                return private(StatusCode::SERVICE_UNAVAILABLE);
            };
            let _ = sqlx::query(
                "INSERT INTO oams.workforce_audit_events
                    (actor_member_id, event_type, subject_type, subject_id, reason)
                 VALUES ($1::text::uuid, 'assignment.created', 'position_assignment', $2::text::uuid, '通过团队邀请加入')",
            )
            .bind(&member)
            .bind(&assignment)
            .execute(&mut *tx)
            .await;
        } else {
            seat_taken = true;
        }
    }
    let _ = sqlx::query(
        "UPDATE oams.member_invitations SET used_at = now(), used_by = $2::text::uuid
          WHERE invitation_id = $1::text::uuid",
    )
    .bind(&invite.invitation_id)
    .bind(&member)
    .execute(&mut *tx)
    .await;
    let join_reason = match (invite.org_name.as_deref(), seat_taken) {
        (Some(org), false) => format!("通过邀请加入「{org}」"),
        (Some(org), true) => format!("通过邀请加入「{org}」（原定岗位已有任职，未安排岗位）"),
        (None, _) => "通过邀请加入团队".to_owned(),
    };
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason)
         VALUES ($1::text::uuid, 'member.joined_via_invite', 'member', $1::text::uuid, $2)",
    )
    .bind(&member)
    .bind(join_reason)
    .execute(&mut *tx)
    .await;
    if tx.commit().await.is_err() {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    let token = match super::session::issue_session(&pool, &member, "invite-registration").await {
        Ok(token) => token,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let cookie = super::session::session_cookie(&token);
    private((
        StatusCode::FOUND,
        [
            (axum::http::header::LOCATION, "/"),
            (axum::http::header::SET_COOKIE, cookie.as_str()),
        ],
    ))
    .into_response()
}
