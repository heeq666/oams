//! 本地账号密码：没有接 SSO 时的默认登录方式。
//!
//! 只存 Argon2id 摘要；管理员在「成员」页设初始密码或重置，成员在「修改密码」页自改。
//! 密码登录与统一登录映射到同一个成员，权限与数据范围完全一致。

use super::pages::{csrf, escape_text};
use super::session::private;
use argon2::{
    Argon2,
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString, rand_core::OsRng},
};
use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{Html, Redirect, Response},
    routing::{get, post},
};
use rand::RngCore;
use sqlx::PgPool;

const SELF_FORM: &[u8] = b"oams:account-password:v1";
const ADMIN_FORM: &[u8] = b"oams:member-form:v1";

pub(super) fn routes() -> Router<PgPool> {
    Router::new()
        .route("/account/password", get(self_page).post(self_change))
        .route("/admin/members/password", post(admin_set))
}

pub(super) fn hash(password: &str) -> Result<String, ()> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|_| ())
}

pub(super) fn verify(password: &str, stored: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(stored) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

pub(super) fn valid(password: &str) -> bool {
    (8..=200).contains(&password.chars().count())
}

fn pairs(body: &Bytes) -> Vec<(String, String)> {
    url::form_urlencoded::parse(body).into_owned().collect()
}

fn form_value<'a>(pairs: &'a [(String, String)], name: &str) -> &'a str {
    pairs
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.trim())
        .unwrap_or("")
}

fn login_redirect(next: &str) -> Response {
    private(Redirect::to(&format!("/login?next={next}")))
}

fn page(title: &str, body: &str, caps: &super::shell::Caps) -> Response {
    private(Html(super::shell::page_caps(
        title,
        &super::shell::rails(""),
        &[],
        &[],
        body,
        caps,
    )))
}

async fn audit(pool: &PgPool, member: &str, event: &str, reason: &str) {
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason)
         VALUES ($1::text::uuid, $2, 'member', $1::text::uuid, $3)",
    )
    .bind(member)
    .bind(event)
    .bind(reason)
    .execute(pool)
    .await;
}

fn form_html(
    token: &str,
    has_password: bool,
    must_change: bool,
    saved: bool,
    error: Option<&str>,
) -> String {
    let notice = if saved {
        "<p class=\"sub\" role=\"status\">密码已更新。<a class=\"page-link\" href=\"/\">进入首页</a></p>"
    } else if must_change {
        "<p class=\"sub\">首次登录，请先设置你自己的登录密码。</p>"
    } else {
        ""
    };
    let error = error
        .map(|message| {
            format!(
                "<p class=\"auth-error\" role=\"alert\">{}</p>",
                escape_text(message)
            )
        })
        .unwrap_or_default();
    let current = if has_password && !must_change {
        "<div class=\"field\"><label for=\"current\">当前密码</label><input id=\"current\" name=\"current\" type=\"password\" autocomplete=\"current-password\" required></div>"
    } else {
        ""
    };
    let heading = super::shell::back_title("修改密码", "/", "返回首页");
    format!(
        "{heading}{notice}{error}<form method=\"post\" action=\"/account/password\" class=\"card\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><div class=\"form-row\">{current}<div class=\"field\"><label for=\"new\">新密码</label><input id=\"new\" name=\"new\" type=\"password\" autocomplete=\"new-password\" required><p class=\"field-help\">至少 8 个字符。</p></div><div class=\"field\"><label for=\"confirm\">再输一次</label><input id=\"confirm\" name=\"confirm\" type=\"password\" autocomplete=\"new-password\" required></div></div><button type=\"submit\">保存新密码</button></form>",
        csrf(token, SELF_FORM)
    )
}

async fn self_page(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/account/password");
    };
    let Some((_, member, _)) = super::session::member_for_token(&pool, token).await else {
        return login_redirect("/account/password");
    };
    let caps = super::shell::caps(&pool, token).await;
    let has: Option<(bool, bool)> = sqlx::query_as(
        "SELECT password_hash IS NOT NULL, must_change_password
           FROM oams.workforce_members WHERE member_id = $1::text::uuid",
    )
    .bind(&member)
    .fetch_optional(&pool)
    .await
    .ok()
    .flatten();
    let (has_password, must_change) = has.unwrap_or((false, false));
    let token = token.to_owned();
    page(
        "修改密码",
        &form_html(&token, has_password, must_change, false, None),
        &caps,
    )
}

async fn self_change(State(pool): State<PgPool>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/account/password");
    };
    let Some((_, member, _)) = super::session::member_for_token(&pool, token).await else {
        return login_redirect("/account/password");
    };
    let caps = super::shell::caps(&pool, token).await;
    let data = pairs(&body);
    let token = token.to_owned();
    if form_value(&data, "csrf") != csrf(&token, SELF_FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let row: Option<(Option<String>, bool)> = sqlx::query_as(
        "SELECT password_hash, must_change_password
           FROM oams.workforce_members WHERE member_id = $1::text::uuid",
    )
    .bind(&member)
    .fetch_optional(&pool)
    .await
    .ok()
    .flatten();
    let (stored, must_change) = row.unwrap_or((None, false));
    let current = form_value(&data, "current");
    if !must_change
        && let Some(hash) = stored.as_deref()
        && !verify(current, hash)
    {
        return page(
            "修改密码",
            &form_html(&token, true, false, false, Some("当前密码不正确。")),
            &caps,
        );
    }
    let new = form_value(&data, "new");
    if !valid(new) {
        return page(
            "修改密码",
            &form_html(
                &token,
                stored.is_some(),
                must_change,
                false,
                Some("新密码至少 8 个字符。"),
            ),
            &caps,
        );
    }
    if new != form_value(&data, "confirm") {
        return page(
            "修改密码",
            &form_html(
                &token,
                stored.is_some(),
                must_change,
                false,
                Some("两次输入的新密码不一致。"),
            ),
            &caps,
        );
    }
    let Ok(hashed) = hash(new) else {
        return private(StatusCode::INTERNAL_SERVER_ERROR);
    };
    if sqlx::query(
        "UPDATE oams.workforce_members
            SET password_hash = $2, password_updated_at = now(),
                must_change_password = false, updated_at = now()
          WHERE member_id = $1::text::uuid",
    )
    .bind(&member)
    .bind(&hashed)
    .execute(&pool)
    .await
    .is_err()
    {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    audit(
        &pool,
        &member,
        "member.password_changed",
        if must_change {
            "首次登录设置了登录密码"
        } else {
            "成员自己修改了登录密码"
        },
    )
    .await;
    page(
        "修改密码",
        &form_html(&token, true, false, true, None),
        &caps,
    )
}

pub(super) fn random_password() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnpqrstuvwxyz23456789";
    let mut bytes = [0u8; 12];
    rand::rng().fill_bytes(&mut bytes);
    bytes
        .iter()
        .map(|byte| ALPHABET[*byte as usize % ALPHABET.len()] as char)
        .collect()
}

async fn admin_set(State(pool): State<PgPool>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/admin/members");
    };
    let Some(admin) = super::admin::admin(&pool, token).await else {
        return login_redirect("/admin/members");
    };
    if !admin.company && !admin.can("workforce.members", "manage") {
        let heading = super::shell::back_title("没有权限", "/admin/members", "返回成员");
        let card = format!(
            "<div class=\"auth-wrap\"><div class=\"auth-col\"><div class=\"auth-card\">{heading}<section class=\"card\"><p>设置成员密码需要 workforce.members/manage。</p></section></div></div></div>"
        );
        return private((
            StatusCode::FORBIDDEN,
            Html(super::shell::auth_page_titled("没有权限", &card)),
        ));
    }
    let caps = super::shell::caps(&pool, token).await;
    let data = pairs(&body);
    if form_value(&data, "csrf") != csrf(token, ADMIN_FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let member = form_value(&data, "member_id");
    if !super::pages::canonical_uuid(member) {
        return private(StatusCode::NOT_FOUND);
    }
    let provided = form_value(&data, "password");
    let generated = provided.is_empty();
    let password = if generated {
        random_password()
    } else {
        provided.to_owned()
    };
    if !valid(&password) {
        return private((
            StatusCode::UNPROCESSABLE_ENTITY,
            Html(super::shell::page_caps(
                "设置密码",
                &super::shell::rails("/admin/members"),
                &[],
                &[],
                &format!(
                    "{}<section class=\"card\"><p>密码至少 8 个字符。</p></section>",
                    super::shell::back_title("没有保存", "/admin/members", "回到成员")
                ),
                &caps,
            )),
        ));
    }
    let Ok(hashed) = hash(&password) else {
        return private(StatusCode::INTERNAL_SERVER_ERROR);
    };
    let updated = sqlx::query(
        "UPDATE oams.workforce_members
            SET password_hash = $2, password_updated_at = now(), updated_at = now(),
                token_version = token_version + 1
          WHERE member_id = $1::text::uuid AND employment_status = 'active'",
    )
    .bind(member)
    .bind(&hashed)
    .execute(&pool)
    .await
    .map(|done| done.rows_affected())
    .unwrap_or(0);
    if updated != 1 {
        return private(StatusCode::NOT_FOUND);
    }
    // 管理员重置密码等于收回旧凭证：现有会话立即作废，成员必须用新密码重登。
    let _ = sqlx::query(
        "UPDATE oams.workforce_sessions SET revoked_at = now()
          WHERE member_id = $1::text::uuid AND revoked_at IS NULL",
    )
    .bind(member)
    .execute(&pool)
    .await;
    audit(
        &pool,
        &admin.member,
        "member.password_set",
        if generated {
            "为成员随机生成了登录密码"
        } else {
            "为成员设置了登录密码"
        },
    )
    .await;
    let heading = super::shell::back_title("已设置登录密码", "/admin/members", "回到成员");
    let body = if generated {
        format!(
            "{heading}<section class=\"card\"><p class=\"sub\">这串密码只显示这一次，请通过安全渠道交给本人；对方登录后可在账号菜单里修改。</p><textarea readonly rows=\"2\" style=\"width:100%\">{}</textarea></section>",
            escape_text(&password)
        )
    } else {
        format!(
            "{heading}<section class=\"card\"><p class=\"sub\">密码已保存，不会再次显示。</p></section>"
        )
    };
    private(Html(super::shell::page_caps(
        "设置密码",
        &super::shell::rails("/admin/members"),
        &[],
        &[],
        &body,
        &caps,
    )))
}
