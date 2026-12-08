//! 应用连接与签发：码、人点允许、换票、断开。
//!
//! 码认不了人，认人发生在人打开 `/connect/<码>` 点下「允许」那一刻；票的有效期
//! 永远不超过人点那一下写下的 `valid_until`。判据与 Python 同一份：范围只给这个人
//! 本来就有权委托的那几项，断开时把这个人经这个应用换出的票一起吊销。

use super::pages::HUMAN_MEMBER;
use axum::{
    Form, Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, Response},
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::pages::{API_MEMBER, GRANT_CONTEXT, canonical_uuid, csrf, page_api_token};
use super::session::{cookie, digest, private};

const REVIEW_POWERS: &str = "
, powers AS (
    SELECT EXISTS (SELECT 1 FROM company_admin) AS admin,
      EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.interfaces' AND action = 'review')
       AND NOT EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.interfaces' AND action = 'review' AND effect = 'deny') AS department,
      EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.interfaces' AND action = 'review_company')
       AND NOT EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.interfaces' AND action = 'review_company' AND effect = 'deny') AS company
)";

const APP_SCOPES: [(&str, &str); 9] = [
    ("entries:read:dept", "读本部门的填报条目"),
    ("interfaces:draft", "新建草稿页面并送审"),
    ("entries:write", "往本部门页面里填报条目"),
    ("interfaces:review", "代为签署页面审核"),
    ("work_items:read:dept", "读本部门的工作项"),
    ("reports:submit", "代为申报进度"),
    ("collab:read", "读协作室"),
    ("collab:post", "代为发言"),
    ("queries:execute", "执行页面已声明的只读查询"),
];

const APP_CODE_TTL_SECONDS: i64 = 600;
const APP_TOKEN_EXCHANGE_SECONDS: i64 = 600;
const APP_DEFAULT_AUTH_DAYS: i64 = 7;
const APP_MAX_AUTH_DAYS: i64 = 30;
const CONNECT_FORM_PURPOSE: &[u8] = b"oams:app-connect:v1";
const APPS_PAGE_PURPOSE: &[u8] = b"oams:apps-page:v1";

fn form_value<'a>(pairs: &'a [(String, String)], name: &str) -> &'a str {
    pairs
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
        .unwrap_or("")
}

#[derive(Deserialize)]
pub(super) struct CodeInput {
    name: Option<String>,
    scopes: Option<Vec<String>>,
    purpose: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct TokenInput {
    code: Option<String>,
}

pub(super) struct ConnectForm {
    csrf: String,
    scope: Vec<String>,
    days: Option<String>,
    approve_all: bool,
}

#[derive(Deserialize)]
pub(super) struct RevokeForm {
    csrf: String,
}

#[derive(Deserialize)]
pub(super) struct RevokeInput {
    reason: Option<String>,
}

type CodeRow = (
    String,
    String,
    Vec<String>,
    String,
    String,
    String,
    String,
    bool,
);
type CodeLock = (String, Vec<String>, String, String, bool, bool);
type CodeTicket = (
    String,
    String,
    bool,
    bool,
    bool,
    bool,
    Vec<String>,
    Option<String>,
    bool,
);
type GrantRow = (
    String,
    String,
    Vec<String>,
    bool,
    bool,
    String,
    String,
    String,
    bool,
);
type GrantRow2 = (String, String, Vec<String>, String, String, Option<String>);

/// 这个人本来就有的权限，加上岗位席位；码上申请的只在这里面挑。
type Powers = (String, bool, bool, bool, bool, bool, bool, bool);

const POWERS_SQL: &str = "
    SELECT m.member_id::text,
           EXISTS(SELECT 1 FROM grants WHERE resource='workforce.reports' AND action='read'
                 GROUP BY resource HAVING NOT bool_or(effect='deny')),
           EXISTS(SELECT 1 FROM grants WHERE resource='workforce.reports' AND action='submit'
                 GROUP BY resource HAVING NOT bool_or(effect='deny')),
           p.admin, p.department, p.company,
           EXISTS(SELECT 1 FROM grants WHERE resource='workforce.work_items' AND action='read'
                 GROUP BY resource HAVING NOT bool_or(effect='deny')),
           EXISTS(SELECT 1 FROM seats)
    FROM member m CROSS JOIN powers p";

fn label(scope: &str) -> &str {
    APP_SCOPES
        .iter()
        .find(|(key, _)| *key == scope)
        .map(|(_, value)| *value)
        .unwrap_or(scope)
}

fn escape_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn refusal(status: StatusCode, message: &str) -> Response {
    private((status, Json(json!({"detail": message}))))
}

fn redirect(location: String) -> Response {
    private(axum::response::Redirect::to(&location))
}

fn quoted(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes()).collect::<String>()
}

fn labels(scopes: &[String]) -> Map<String, Value> {
    scopes
        .iter()
        .map(|scope| (scope.clone(), Value::String(label(scope).to_owned())))
        .collect()
}

fn selectable(powers: &Powers, scope: &str) -> bool {
    let (_member, report_read, report_submit, admin, department, company, work_items, seats) =
        powers;
    match scope {
        "entries:read:dept" => *report_read,
        "interfaces:draft" => *report_read && *report_submit && (*admin || *seats),
        "entries:write" => *report_read && *report_submit,
        "interfaces:review" => *admin || *company || (*department && *seats),
        "work_items:read:dept" => *work_items,
        "reports:submit" => *report_submit,
        "collab:read" | "collab:post" => true,
        "queries:execute" => *admin || *seats,
        _ => false,
    }
}

/// 应用自助取码：码代表不了任何人，攒着也不让人分清哪个是刚才那个。
pub(super) async fn api_create_code(
    State(pool): State<PgPool>,
    Json(input): Json<CodeInput>,
) -> Response {
    let mut seen: Vec<String> = Vec::new();
    for scope in input.scopes.unwrap_or_default() {
        if !seen.contains(&scope) {
            seen.push(scope);
        }
    }
    let unknown: Vec<&str> = seen
        .iter()
        .map(String::as_str)
        .filter(|scope| !APP_SCOPES.iter().any(|(key, _)| *key == *scope))
        .collect();
    if !unknown.is_empty() {
        return refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            &format!(
                "不认识的权限范围：{}；可用的是 {}",
                unknown.join("、"),
                APP_SCOPES
                    .iter()
                    .map(|(key, _)| *key)
                    .collect::<Vec<_>>()
                    .join("、")
            ),
        );
    }
    let name = input.name.unwrap_or_default().trim().to_owned();
    if name.is_empty() {
        return refusal(StatusCode::UNPROCESSABLE_ENTITY, "应用名不能是空的");
    }
    let purpose: String = input
        .purpose
        .unwrap_or_else(|| "connect".to_owned())
        .chars()
        .take(200)
        .collect();
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let outcome: Result<(String, String, String), sqlx::Error> = async {
        let row: Option<(String, String)> = sqlx::query_as(
            "SELECT app_id::text, status FROM oams.connected_apps WHERE name = $1",
        )
        .bind(&name)
        .fetch_optional(&mut *tx)
        .await?;
        let (app_id, status) = match row {
            Some(row) => row,
            None => {
                sqlx::query_as(
                    "INSERT INTO oams.connected_apps (name, status) VALUES ($1, 'active') RETURNING app_id::text, status",
                )
                .bind(&name)
                .fetch_one(&mut *tx)
                .await?
            }
        };
        if status != "active" {
            return Ok((String::new(), String::new(), "该应用已停用".to_owned()));
        }
        let pending: (i64,) = sqlx::query_as(
            "SELECT count(*) FROM oams.app_codes WHERE app_id = $1::text::uuid AND approved_at IS NULL AND expires_at > now()",
        )
        .bind(&app_id)
        .fetch_one(&mut *tx)
        .await?;
        if pending.0 >= 5 {
            return Ok((
                app_id,
                String::new(),
                "该应用已有 5 个未使用的码：请先处理，或等待其过期。".to_owned(),
            ));
        }
        let mut code = String::new();
        for _ in 0..30 {
            let candidate = format!(
                "{:06}",
                sqlx::query_as::<_, (i64,)>("SELECT (floor(random() * 1000000))::bigint")
                    .fetch_one(&mut *tx)
                    .await?
                    .0
            );
            let taken: Option<(i64,)> =
                sqlx::query_as("SELECT 1 FROM oams.app_codes WHERE code = $1")
                    .bind(&candidate)
                    .fetch_optional(&mut *tx)
                    .await?;
            if taken.is_none() {
                code = candidate;
                break;
            }
        }
        if code.is_empty() {
            return Ok((app_id, String::new(), "一次性码暂时发不出来，请重试".to_owned()));
        }
        sqlx::query(
            "INSERT INTO oams.app_codes (code, app_id, purpose, requested_scopes, expires_at)
             VALUES ($1, $2::text::uuid, $3, $4::text[], now() + ($5::double precision) * interval '1 second')",
        )
        .bind(&code)
        .bind(&app_id)
        .bind(&purpose)
        .bind(&seen)
        .bind(APP_CODE_TTL_SECONDS as f64)
        .execute(&mut *tx)
        .await?;
        Ok((app_id, code, String::new()))
    }
    .await;
    if tx.commit().await.is_err() {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    let (app_id, code, message) = outcome.unwrap_or_default();
    if !message.is_empty() {
        let status = if message.contains("停用") {
            StatusCode::CONFLICT
        } else if message.contains("5 个") {
            StatusCode::TOO_MANY_REQUESTS
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        };
        return refusal(status, &message);
    }
    private((
        StatusCode::CREATED,
        Json(json!({
            "code": code,
            "app_id": app_id,
            "app_name": name,
            "scopes": seen,
            "scope_labels": labels(&seen),
            "connect_path": format!("/connect/{code}"),
            "connect_url": format!("/connect/{code}")
        })),
    ))
}

async fn powers(pool: &PgPool, token: &str) -> Result<Powers, sqlx::Error> {
    let sql = format!("{HUMAN_MEMBER}{GRANT_CONTEXT}{REVIEW_POWERS} {POWERS_SQL}");
    sqlx::query_as::<_, Powers>(&sql)
        .bind(digest(token))
        .fetch_one(pool)
        .await
}

/// 人打开一次一码的地方：看清是谁、要什么，再决定点不点。
pub(super) async fn connect_page(
    State(pool): State<PgPool>,
    Path(code): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return redirect(format!("/login?next=/connect/{}", quoted(&code)));
    };
    let caps = super::shell::caps(&pool, token).await;
    let code = code.trim().to_owned();
    let powers = match powers(&pool, token).await {
        Ok(powers) => powers,
        Err(_) => return redirect(format!("/login?next=/connect/{}", quoted(&code))),
    };
    let row: Option<CodeRow> = sqlx::query_as(
        "SELECT c.code, app.app_id::text, c.requested_scopes, app.name, app.status,
                    COALESCE(c.approved_member_id::text, ''), COALESCE(c.approved_at::text, ''),
                    c.expires_at > now()
             FROM oams.app_codes c JOIN oams.connected_apps app USING (app_id) WHERE c.code = $1",
    )
    .bind(&code)
    .fetch_optional(&pool)
    .await
    .unwrap_or(None);
    let reason = match &row {
        None => Some("此码不存在。".to_owned()),
        Some((_, _, _, _, status, approved_member, approved, live)) => {
            if status != "active" {
                Some("该应用已停用。".to_owned())
            } else if !approved.is_empty() && *approved_member != powers.0 {
                Some("此码已由其他成员使用，请让 AI 重新生成。".to_owned())
            } else if approved.is_empty() && !live {
                Some("此码已过期，请重新获取。".to_owned())
            } else {
                None
            }
        }
    };
    let requested = row.as_ref().map(|row| row.2.clone()).unwrap_or_default();
    let allowed: Vec<&str> = requested
        .iter()
        .map(String::as_str)
        .filter(|scope| selectable(&powers, scope))
        .collect();
    let form_token = csrf(token, CONNECT_FORM_PURPOSE);
    let app_name = row.as_ref().map(|row| row.3.as_str()).unwrap_or("这个应用");
    let approved = row.as_ref().is_some_and(|row| !row.6.is_empty());
    let expired = reason.is_some();
    let (pill_class, pill_text) = if row.is_none() {
        ("danger", "链接无效")
    } else if approved {
        ("success", "已允许")
    } else if expired {
        ("warning", "不可用")
    } else {
        ("neutral", "待确认")
    };
    let scope_rows = allowed
        .iter()
        .map(|scope| {
            format!(
                "<label class=\"scope-row\"><input type=\"checkbox\" name=\"scope\" value=\"{scope}\" checked><span>{}</span></label>",
                escape_text(label(scope))
            )
        })
        .collect::<String>();
    let overflow = requested.len().saturating_sub(allowed.len());
    let scope_note = if allowed.is_empty() {
        "<p class=\"notice\">这个账号现在没有可以委托给 AI 的范围。</p>".to_owned()
    } else if overflow > 0 {
        format!("<p class=\"meta\">另有 {overflow} 项超出你这个账号的可委托范围，不会授予。</p>")
    } else {
        String::new()
    };
    let action = if reason.is_some() {
        "<p><a class=\"btn btn-ghost\" href=\"/apps\">返回连接 AI</a></p>".to_owned()
    } else if approved {
        "<p class=\"notice\">已允许。请回到 AI 那一侧完成换取授权，之后它会以你的名义行动。</p>\
         <p><a class=\"btn btn-ghost\" href=\"/apps\">打开「连接 AI」查看授权</a></p>"
            .to_owned()
    } else {
        format!(
            "<form method=\"post\"><input type=\"hidden\" name=\"csrf\" value=\"{form_token}\">\
             <div class=\"scope-list\">{scope_rows}</div>{scope_note}\
             <div class=\"connect-actions\">\
             <label class=\"field\"><span>有效期</span><select name=\"days\"><option value=\"1\">1 天</option><option value=\"7\" selected>7 天</option><option value=\"30\">30 天</option></select></label>\
             <button type=\"submit\">允许连接</button>\
             <a class=\"btn btn-ghost\" href=\"/apps\">取消</a></div></form>"
        )
    };
    let detail = match &reason {
        Some(reason) => format!(
            "<p class=\"notice\" role=\"alert\">{}</p>",
            escape_text(reason)
        ),
        None if approved => {
            "<p class=\"meta\">这次连接已经确认过，同一个码不会再重复授权。</p>".to_owned()
        }
        None => "<p class=\"meta\">连接码十分钟内有效，只绑定当前账号；确认后可以随时断开。</p>"
            .to_owned(),
    };
    private((
        if row.is_some() {
            StatusCode::OK
        } else {
            StatusCode::NOT_FOUND
        },
        Html(super::shell::upgrade_caps(
            &format!(
                "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><title>连接 AI 应用 · OAMS</title>\
                 <div class=\"pagehead\"><div><h1>连接 AI 应用</h1>\
                 <p class=\"sub\">应用 <strong>{app}</strong> 想代表这个账号做事，核对下面的范围再允许。</p></div>\
                 <span class=\"pill {pill_class}\">{pill_text}</span></div>\
                 <div class=\"grid-12\">\
                 <section class=\"card span-8\"><div class=\"row1\"><h2>可以委托的范围</h2>\
                 <span class=\"pos meta\">{code}</span></div>\
                 <p class=\"sub\">确认后只授予这个账号当前能委托的部分，不涉及组织管理和权限调整。</p>\
                 {action}</section>\
                 <section class=\"card span-4\"><h2>这次连接</h2>{detail}\
                 <p class=\"meta\">应用：{app}</p><p class=\"meta\">连接码：{code}</p>\
                 <p class=\"meta\">断开位置：连接 AI → 我的授权</p></section></div>",
                app = escape_text(app_name),
                code = escape_text(&code),
            ),
            "连接 AI 应用",
            "/apps",
            &caps,
        )),
    ))
}

/// 人点「允许」：把范围写进 app_authorizations，并把码标成「已批准」。
pub(super) async fn connect_approve(
    State(pool): State<PgPool>,
    Path(code): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return redirect(format!("/login?next=/connect/{}", quoted(&code)));
    };
    // 复选框同名 scope 以重复键提交，serde_urlencoded 解不成 Vec，这里手动解析。
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let input = ConnectForm {
        csrf: form_value(&pairs, "csrf").to_owned(),
        scope: pairs
            .iter()
            .filter(|(key, _)| key == "scope")
            .map(|(_, value)| value.clone())
            .collect(),
        days: pairs
            .iter()
            .find(|(key, _)| key == "days")
            .map(|(_, value)| value.clone()),
        approve_all: !form_value(&pairs, "approve_all").is_empty(),
    };
    let code = code.trim().to_owned();
    let back = format!("/connect/{}", quoted(&code));
    if !bool::from(subtle::ConstantTimeEq::ct_eq(
        csrf(token, CONNECT_FORM_PURPOSE).as_bytes(),
        input.csrf.as_bytes(),
    )) {
        return private(StatusCode::FORBIDDEN);
    }
    let days = input
        .days
        .and_then(|days| days.parse().ok())
        .unwrap_or(APP_DEFAULT_AUTH_DAYS)
        .clamp(1, APP_MAX_AUTH_DAYS);
    let powers = match powers(&pool, token).await {
        Ok(powers) => powers,
        Err(_) => return redirect(format!("/login?next=/connect/{}", quoted(&code))),
    };
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let outcome: Result<(String, String), sqlx::Error> = async {
        let row: Option<CodeLock> = sqlx::query_as(
            "SELECT c.app_id::text, c.requested_scopes, app.name, app.status,
                    c.approved_at IS NOT NULL, c.expires_at > now()
             FROM oams.app_codes c JOIN oams.connected_apps app USING (app_id)
             WHERE c.code = $1 FOR UPDATE",
        )
        .bind(&code)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((app_id, requested, app_name, status, approved, live)) = row else {
            return Ok((String::new(), "此码不存在".to_owned()));
        };
        if status != "active" {
            return Ok((String::new(), "该应用已停用".to_owned()));
        }
        if approved {
            return Ok((String::new(), String::new()));
        }
        if !live {
            return Ok((String::new(), "此码已过期，请重新获取".to_owned()));
        }
        if input.approve_all
            && (requested.len() != APP_SCOPES.len()
                || !requested
                    .iter()
                    .all(|scope| APP_SCOPES.iter().any(|(key, _)| *key == scope.as_str())))
        {
            return Ok((String::new(), "请核对该应用申请的权限".to_owned()));
        }
        let selection = if input.approve_all {
            requested.clone()
        } else {
            input.scope.clone()
        };
        let mut chosen: Vec<String> = Vec::new();
        for item in selection {
            if requested.contains(&item)
                && selectable(&powers, &item)
                && !chosen.contains(&item)
            {
                chosen.push(item);
            }
        }
        let authorization: (String,) = sqlx::query_as(
            "INSERT INTO oams.app_authorizations (app_id, member_id, scopes, valid_until, approved_by)
             VALUES ($1::text::uuid, $2::text::uuid, $3::text[], now() + ($4::double precision) * interval '1 day', $2::text::uuid)
             RETURNING authorization_id::text",
        )
        .bind(&app_id)
        .bind(&powers.0)
        .bind(&chosen)
        .bind(days as f64)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE oams.app_codes SET approved_at = now(), approved_member_id = $2::text::uuid, authorization_id = $3::text::uuid WHERE code = $1",
        )
        .bind(&code)
        .bind(&powers.0)
        .bind(&authorization.0)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO oams.workforce_audit_events(actor_member_id,event_type,subject_type,subject_id,reason,metadata)
             VALUES($1::uuid,'app.authorization.granted','app_authorization',$2::uuid,$3,$4::jsonb)",
        )
        .bind(&powers.0)
        .bind(&authorization.0)
        .bind(format!("允许「{}」代表本人，共 {} 项范围", app_name, chosen.len()))
        .bind(json!({"app_id": app_id, "scopes": chosen, "days": days}).to_string())
        .execute(&mut *tx)
        .await?;
        Ok((authorization.0, String::new()))
    }
    .await;
    if tx.commit().await.is_err() {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    let (_, message) = outcome.unwrap_or_default();
    if message.is_empty() {
        redirect(format!("{back}?saved=1"))
    } else {
        redirect(format!("{back}?error={}", quoted(&message)))
    }
}

/// 拿「人已经点过允许」的码换一张短期票。一个码只换一次，票不会活过人点允许那一下。
pub(super) async fn api_exchange_token(
    State(pool): State<PgPool>,
    Json(input): Json<TokenInput>,
) -> Response {
    let code = input.code.unwrap_or_default().trim().to_owned();
    let row: Option<CodeTicket> =
        sqlx::query_as(
            "SELECT app.app_id::text, app.name, c.approved_at IS NOT NULL, c.expires_at > now(),
                    c.token_issued_at IS NOT NULL, app.status = 'active', c.requested_scopes,
                    c.authorization_id::text,
                    COALESCE(a.approved_at > now() - ($2::double precision) * interval '1 second', false)
             FROM oams.app_codes c
             JOIN oams.connected_apps app USING (app_id)
             LEFT JOIN oams.app_authorizations a ON a.authorization_id = c.authorization_id
             WHERE c.code = $1",
        )
        .bind(&code)
        .bind(APP_TOKEN_EXCHANGE_SECONDS as f64)
        .fetch_optional(&pool)
        .await
        .unwrap_or(None);
    let Some((
        app_id,
        app_name,
        approved,
        live,
        issued,
        active,
        requested,
        authorization_id,
        in_time,
    )) = row
    else {
        return refusal(StatusCode::NOT_FOUND, "此码不存在");
    };
    if issued {
        return refusal(
            StatusCode::CONFLICT,
            "此码已换取过授权：如需重新连接，请再次获取。",
        );
    }
    if !approved {
        return if live {
            refusal(StatusCode::CONFLICT, "此码尚无成员授权。")
        } else {
            refusal(StatusCode::GONE, "此码已过期，请重新获取。")
        };
    }
    if !in_time {
        return refusal(
            StatusCode::GONE,
            "成员授权后须在 10 分钟内换取授权，此码已作废。",
        );
    }
    if !active {
        return refusal(StatusCode::CONFLICT, "该应用已停用");
    }
    let Some(authorization_id) = authorization_id else {
        return refusal(StatusCode::FORBIDDEN, "这次授权已经被撤销");
    };
    let authorization: Option<(String, Vec<String>, bool, bool)> = sqlx::query_as(
        "SELECT member_id::text, scopes, revoked_at IS NULL, valid_until > now()
         FROM oams.app_authorizations WHERE authorization_id = $1::text::uuid",
    )
    .bind(&authorization_id)
    .fetch_optional(&pool)
    .await
    .unwrap_or(None);
    let Some((member_id, scopes, alive, valid)) = authorization else {
        return refusal(StatusCode::FORBIDDEN, "这次授权已经被撤销");
    };
    if !alive {
        return refusal(StatusCode::FORBIDDEN, "这次授权已经被撤销");
    }
    if !valid {
        return refusal(StatusCode::FORBIDDEN, "这次授权已经到期");
    }
    let member: Option<(String,)> = sqlx::query_as(
        "SELECT display_name FROM oams.workforce_members WHERE member_id = $1::text::uuid",
    )
    .bind(&member_id)
    .fetch_optional(&pool)
    .await
    .unwrap_or(None);
    let token: (String,) =
        sqlx::query_as("SELECT gen_random_uuid()::text || gen_random_uuid()::text")
            .fetch_one(&pool)
            .await
            .unwrap_or((String::new(),));
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let write: Result<(), sqlx::Error> = async {
        let version: (i64,) = sqlx::query_as(
            "SELECT token_version FROM oams.workforce_members WHERE member_id = $1::text::uuid FOR UPDATE",
        )
        .bind(&member_id)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO oams.workforce_sessions (member_id, token_digest, token_version, expires_at, auth_provider)
             VALUES ($1::text::uuid, $2, $3, (SELECT valid_until FROM oams.app_authorizations WHERE authorization_id = $4::text::uuid), $5)",
        )
        .bind(&member_id)
        .bind(digest(&token.0))
        .bind(version.0)
        .bind(&authorization_id)
        .bind(format!("connected-app:{app_id}"))
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE oams.app_codes SET token_issued_at = now() WHERE code = $1")
            .bind(&code)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE oams.app_authorizations SET last_token_issued_at = now() WHERE authorization_id = $1::text::uuid",
        )
        .bind(&authorization_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO oams.workforce_audit_events(actor_member_id,event_type,subject_type,subject_id,reason,metadata)
             VALUES($1::uuid,'session.issued','member',$1::text::uuid,$2,$3::jsonb)",
        )
        .bind(&member_id)
        .bind(format!("接入方「{app_name}」凭一次码换取授权"))
        .bind(json!({"app_id": app_id, "scopes": scopes}).to_string())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
    .await;
    if write.is_err() {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    private((
        StatusCode::OK,
        Json(json!({
            "token": token.0,
            "app_name": app_name,
            "member": member.map(|row| row.0),
            "scopes": scopes,
            "scope_labels": labels(&scopes),
            "authorization_id": authorization_id,
            "requested": requested,
        })),
    ))
}

/// 断开一个应用：与 JSON 出口共用同一行为，票当场吊销。
async fn revoke(
    pool: &PgPool,
    token: &str,
    authorization_id: &str,
    reason: String,
    app_ticket: bool,
) -> Response {
    if !canonical_uuid(authorization_id) {
        return refusal(StatusCode::NOT_FOUND, "没有这条授权");
    }
    let sql = format!(
        "{API_MEMBER}{GRANT_CONTEXT}
         SELECT a.member_id::text, m.member_id::text, a.scopes, a.revoked_at IS NOT NULL,
                (a.member_id = m.member_id) OR EXISTS(SELECT 1 FROM company_admin),
                app.app_id::text, app.name, m.display_name, m.app_id IS NOT NULL
         FROM member m
         JOIN oams.app_authorizations a ON a.authorization_id = $2::text::uuid
         JOIN oams.connected_apps app ON app.app_id = a.app_id"
    );
    let row: Option<GrantRow> = match sqlx::query_as::<
        _,
        (
            String,
            String,
            Vec<String>,
            bool,
            bool,
            String,
            String,
            String,
            bool,
        ),
    >(&sql)
    .bind(digest(token))
    .bind(authorization_id)
    .fetch_optional(pool)
    .await
    {
        Ok(row) => row,
        Err(error) => {
            eprintln!("Rust revoke lookup failed: {error}");
            return private(StatusCode::SERVICE_UNAVAILABLE);
        }
    };
    let Some((target, actor, scopes, revoked, allowed, app_id, app_name, who, bearer_app)) = row
    else {
        return refusal(StatusCode::NOT_FOUND, "没有这条授权");
    };
    if app_ticket && bearer_app && target != actor {
        return refusal(
            StatusCode::FORBIDDEN,
            "本次授权仅可断开自身授权：他人的授权须由本人在工作台断开。",
        );
    }
    if !allowed {
        return refusal(StatusCode::FORBIDDEN, "只有被代表的本人或公司管理员能撤销");
    }
    if revoked {
        return private((
            StatusCode::OK,
            Json(
                json!({"authorization_id": authorization_id, "revoked": true, "sessions_revoked": 0}),
            ),
        ));
    }
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let write: Result<u64, sqlx::Error> = async {
        sqlx::query(
            "UPDATE oams.app_authorizations SET revoked_at = now(), revoke_reason = $2 WHERE authorization_id = $1::text::uuid",
        )
        .bind(authorization_id)
        .bind(&reason)
        .execute(&mut *tx)
        .await?;
        let killed = sqlx::query(
            "UPDATE oams.workforce_sessions SET revoked_at = now()
             WHERE auth_provider = $1 AND member_id = $2::text::uuid AND revoked_at IS NULL",
        )
        .bind(format!("connected-app:{app_id}"))
        .bind(&target)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        sqlx::query(
            "INSERT INTO oams.workforce_audit_events(actor_member_id,event_type,subject_type,subject_id,reason,metadata)
             VALUES($1::uuid,'app.authorization.revoked','app_authorization',$2::uuid,$3,$4::jsonb)",
        )
        .bind(&actor)
        .bind(authorization_id)
        .bind(format!(
            "通过 {app_name} 代表 {who} 撤销授权（同时吊销 {killed} 个授权会话）"
        ))
        .bind(json!({"app_id": app_id, "scopes": scopes, "sessions_revoked": killed, "reason": reason}).to_string())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(killed)
    }
    .await;
    match write {
        Ok(killed) => private((
            StatusCode::OK,
            Json(
                json!({"authorization_id": authorization_id, "revoked": true, "sessions_revoked": killed}),
            ),
        )),
        Err(error) => {
            eprintln!("Rust revoke write failed: {error}");
            private(StatusCode::SERVICE_UNAVAILABLE)
        }
    }
}

#[derive(Deserialize)]
pub(super) struct AppsView {
    disconnected: Option<String>,
    #[serde(default)]
    invalid_code: bool,
    app_changed: Option<String>,
    app_error: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct ConnectInput {
    code: Option<String>,
    csrf: String,
}

fn host_of(headers: &HeaderMap) -> String {
    headers
        .get("host")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("127.0.0.1")
        .to_owned()
}

/// 我允许过的应用：范围用人话写、有效期写日期，每条一个「断开」。
pub(super) async fn apps_page(
    State(pool): State<PgPool>,
    Query(view): Query<AppsView>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return redirect("/login?next=/apps".to_owned());
    };
    let caps = super::shell::caps(&pool, token).await;
    let sql = format!(
        "{HUMAN_MEMBER}
         SELECT a.authorization_id::text, app.name, a.scopes, a.approved_at::text,
                a.valid_until::text, a.last_token_issued_at::text
         FROM member m
         JOIN oams.app_authorizations a ON a.member_id = m.member_id
         JOIN oams.connected_apps app ON app.app_id = a.app_id
         WHERE a.revoked_at IS NULL AND a.valid_until > now()
         ORDER BY a.approved_at DESC"
    );
    let rows: Vec<GrantRow2> = sqlx::query_as::<_, GrantRow2>(&sql)
        .bind(digest(token))
        .fetch_all(&pool)
        .await
        .unwrap_or_default();
    let form_token = csrf(token, APPS_PAGE_PURPOSE);
    let base = format!("http://{}", host_of(&headers));
    let prompt = format!(
        "请帮我连接 OAMS。先读接入指南 {base}/connect-guide，再按指南申请我账号能授予你的全部权限。\
         请把六位连接码和确认链接发给我，等我在 OAMS 点「允许连接」后再完成连接。如果连不上，简单告诉我原因。"
    );
    let cards = rows
        .iter()
        .map(|(id, app_name, scopes, approved, valid, issued)| {
            let pills = if scopes.is_empty() {
                "<p class=\"meta\">未授权任何权限项</p>".to_owned()
            } else {
                format!(
                    "<p class=\"row\" style=\"gap:8px;flex-wrap:wrap\">{}</p>",
                    scopes
                        .iter()
                        .map(|scope| {
                            format!(
                                "<span class=\"pill neutral\">{}</span>",
                                escape_text(label(scope))
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("")
                )
            };
            format!(
                "<section class=\"card span-12\"><div class=\"row1\"><div><strong>{}</strong>\
                 <p class=\"meta\">授权于 {} · 有效期至 {}{}</p></div>\
                 <form method=\"post\" action=\"/apps/{}/revoke\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{form_token}\"><button class=\"ghost\" type=\"submit\">断开连接</button></form></div>{}</section>",
                escape_text(app_name),
                escape_text(approved),
                escape_text(valid),
                if issued.is_none() { " · 等待 AI 完成连接".to_owned() } else { String::new() },
                id,
                pills
            )
        })
        .collect::<Vec<_>>()
        .join("");
    let management = if caps.company {
        let admin_token = csrf(token, b"oams:apps-form:v1");
        let apps: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT app_id::text, name, status FROM oams.connected_apps ORDER BY name",
        )
        .fetch_all(&pool)
        .await
        .unwrap_or_default();
        let mut rows = String::new();
        for (id, name, status) in &apps {
            let active = status == "active";
            let action = if active { "disabled" } else { "active" };
            let button = if active { "停用" } else { "启用" };
            let placeholder = if active {
                "填写停用理由"
            } else {
                "填写启用理由"
            };
            rows.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td><form method=\"post\" action=\"/settings/apps/{}/status\" class=\"form-row\"><input type=\"hidden\" name=\"csrf\" value=\"{admin_token}\"><input type=\"hidden\" name=\"status\" value=\"{action}\"><input name=\"reason\" maxlength=\"300\" required placeholder=\"{placeholder}\"><button type=\"submit\">{button}</button></form></td></tr>",
                escape_text(name),
                if active { "启用中" } else { "已停用" },
                escape_text(id)
            ));
        }
        format!(
            "<h2>应用管理（{} 个）</h2><p class=\"sub\">停用会立刻吊销这个应用换出去的票；启用后需要重新连接。</p><table class=\"wh-table\"><thead><tr><th>应用</th><th>状态</th><th>操作</th></tr></thead><tbody>{}</tbody></table>",
            apps.len(),
            if rows.is_empty() {
                "<tr><td colspan=\"3\">还没有连接过应用。</td></tr>".to_owned()
            } else {
                rows
            }
        )
    } else {
        String::new()
    };
    let notice = if view.app_changed.is_some() {
        "<p role=\"status\">应用状态已更新。</p>".to_owned()
    } else if view.app_error.is_some() {
        "<p role=\"alert\">停用或启用应用要写一句理由。</p>".to_owned()
    } else {
        match (&view.disconnected, view.invalid_code) {
            (Some(count), _) if count != "0" => {
                format!("<p role=\"status\">已断开，相关授权同时失效（{count} 项）。</p>")
            }
            (Some(_), _) => "<p role=\"status\">已断开，相关授权同时失效。</p>".to_owned(),
            (None, true) => "<p role=\"alert\">请输入 AI 返回的六位数字连接码。</p>".to_owned(),
            (None, false) => String::new(),
        }
    };
    private(Html(super::shell::upgrade_caps(
        &format!(
            "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><title>OAMS</title><main>\
         <div class=\"pagehead\"><div><h1>连接 AI</h1>\
         <p class=\"sub\">把 AI 接到这个账号；它只能代表你做你允许它做的事，随时可以断开。</p></div>\
         <a class=\"btn btn-ghost\" href=\"/settings/help#ai\">接入指南</a></div>{notice}\
         <div class=\"grid-12\">\
         <section class=\"card span-6\"><h2>1. 给 AI 发一条新消息</h2>\
         <p class=\"sub\">复制下方指令，在 AI 中新开对话，粘贴并发送。</p>\
         <p><button type=\"button\" class=\"btn\" id=\"copy-ai-prompt\">复制给 AI 的指令</button>\
         <span class=\"meta\" id=\"copy-ai-status\" role=\"status\"></span></p>\
         <textarea id=\"ai-prompt\" readonly rows=\"7\" style=\"width:100%\" aria-label=\"给 AI 的连接指令\">{}</textarea></section>\
         <section class=\"card span-6\"><h2>2. 输入 AI 返回的连接码</h2>\
         <p class=\"sub\">AI 会给你六位数字；填进来核对授权范围。</p>\
         <form method=\"post\" action=\"/apps/connect\">\
         <input type=\"hidden\" name=\"csrf\" value=\"{form_token}\">\
         <div class=\"field\"><label for=\"connect-code\">连接码</label>\
         <input id=\"connect-code\" name=\"code\" inputmode=\"numeric\" pattern=\"[0-9]{{6}}\" maxlength=\"6\" autocomplete=\"off\" required></div>\
         <p><button class=\"btn btn-ghost\" type=\"submit\">核对授权</button></p></form></section></div>\
         <div class=\"pagehead\"><h2>我的授权</h2><span class=\"pill neutral\">{} 项</span></div>\
         <div class=\"grid-12\">{}</div>{}\
         <script>(function(){{var b=document.getElementById('copy-ai-prompt'),t=document.getElementById('ai-prompt'),s=document.getElementById('copy-ai-status');if(!b||!t)return;b.addEventListener('click',function(){{t.select();if(navigator.clipboard&&navigator.clipboard.writeText){{navigator.clipboard.writeText(t.value).then(function(){{s.textContent='已复制';}},function(){{s.textContent='复制失败，请手动选择';}});}}else{{s.textContent='请手动选择并复制';}}}});}})();</script></main></html>",
            escape_text(&prompt),
            rows.len(),
            if cards.is_empty() {
                "<section class=\"card span-12\"><p class=\"meta\">当前没有应用代表成员执行操作。外部应用发起连接并经成员授权后，将显示在此处。</p></section>".to_owned()
            } else {
                cards
            },
            management
        ),
        "连接 AI",
        "/apps",
        &caps,
    )))
}

/// 人在页面上输入连接码：码认不了人，把人带到确认页去点。
pub(super) async fn apps_connect(headers: HeaderMap, Form(input): Form<ConnectInput>) -> Response {
    let Some(token) = cookie(&headers) else {
        return redirect("/login?next=/apps".to_owned());
    };
    if !bool::from(subtle::ConstantTimeEq::ct_eq(
        csrf(token, APPS_PAGE_PURPOSE).as_bytes(),
        input.csrf.as_bytes(),
    )) {
        return private(StatusCode::FORBIDDEN);
    }
    let code = input.code.unwrap_or_default().trim().to_owned();
    if code.len() != 6 || !code.chars().all(|digit| digit.is_ascii_digit()) {
        return redirect("/apps?invalid_code=1".to_owned());
    }
    redirect(format!("/connect/{code}"))
}

pub(super) async fn api_revoke(
    State(pool): State<PgPool>,
    Path(authorization_id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<RevokeInput>,
) -> Response {
    let Some(token) = page_api_token(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    let reason = input
        .reason
        .map(|reason| reason.trim().to_owned())
        .filter(|reason| !reason.is_empty())
        .unwrap_or_else(|| "revoked from the API".to_owned());
    revoke(&pool, token, &authorization_id, reason, true).await
}

pub(super) async fn web_revoke(
    State(pool): State<PgPool>,
    Path(authorization_id): Path<String>,
    headers: HeaderMap,
    Form(input): Form<RevokeForm>,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return redirect("/login?next=/apps".to_owned());
    };
    if !bool::from(subtle::ConstantTimeEq::ct_eq(
        csrf(token, APPS_PAGE_PURPOSE).as_bytes(),
        input.csrf.as_bytes(),
    )) {
        return private(StatusCode::FORBIDDEN);
    }
    revoke(
        &pool,
        token,
        &authorization_id,
        "人在「连接 AI」页断开".to_owned(),
        false,
    )
    .await
}
