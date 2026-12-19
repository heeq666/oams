//! 组织管理：工作项、岗位、成员与任职、授权、审计。
//!
//! 每个写操作都先核对权限，再与审计写在同一事务里；页面上没有权限就不画按钮。

use super::pages::{
    API_MEMBER, GRANT_CONTEXT, HUMAN_MEMBER, canonical_uuid, csrf, describe_event, escape_text,
};
use super::session::{bearer, digest, private};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, Redirect, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;

const WORK_ITEM_FORM: &[u8] = b"oams:work-item-form:v1";
const POSITION_FORM: &[u8] = b"oams:position-form:v1";
const MEMBER_FORM: &[u8] = b"oams:member-form:v1";
const GRANT_FORM: &[u8] = b"oams:grant-form:v1";
const ORG_FORM: &[u8] = b"oams:org-form:v1";
const APP_FORM: &[u8] = b"oams:apps-form:v1";
const ORG_ICON_FORM: &[u8] = b"oams:org-icon-form:v1";

const ICON_CHOICES: &[(&str, &str)] = &[
    ("files", "文件"),
    ("briefcase", "公文包"),
    ("wallet", "财务"),
    ("monitor", "信息"),
    ("users", "人事"),
    ("user-round", "个人"),
    ("megaphone", "市场"),
    ("shield-check", "法务"),
    ("list-checks", "清单"),
    ("sliders-horizontal", "设置"),
    ("history", "历史"),
    ("clipboard-list", "记录"),
    ("clipboard-check", "审核"),
    ("gauge", "仪表"),
];

/// 当前会话的成员与它有的权限（allow 减去 deny，按资源+动作）。
pub(super) struct Admin {
    pub(super) member: String,
    pub(super) granted: Vec<(String, String)>,
    pub(super) company: bool,
}

impl Admin {
    pub(super) fn can(&self, resource: &str, action: &str) -> bool {
        self.granted
            .iter()
            .any(|(res, act)| res == resource && (act == action || act == "manage"))
    }
}

pub(super) async fn admin(pool: &PgPool, token: &str) -> Option<Admin> {
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
SELECT jsonb_build_object(
  'member', (SELECT member_id::text FROM member),
  'company', EXISTS (SELECT 1 FROM company_admin),
  'grants', COALESCE((SELECT jsonb_agg(jsonb_build_array(resource, action))
     FROM grants WHERE effect = 'allow'
       AND NOT EXISTS (SELECT 1 FROM grants d WHERE d.effect = 'deny')), '[]')
)::text"
    );
    let body = sqlx::query_scalar::<_, String>(&sql)
        .bind(digest(token))
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()?;
    let value: serde_json::Value = serde_json::from_str(&body).ok()?;
    Some(Admin {
        member: value["member"].as_str().unwrap_or_default().to_owned(),
        company: value["company"].as_bool().unwrap_or(false),
        granted: serde_json::from_value(value["grants"].clone()).unwrap_or_default(),
    })
}

pub(super) fn login_redirect(next: &str) -> Response {
    private(Redirect::to(&format!("/login?next={next}")))
}

pub(super) fn denied(message: &str) -> Response {
    let heading = super::shell::back_title("没有权限", "/", "返回首页");
    let card = format!(
        "<div class=\"auth-wrap\"><div class=\"auth-col\"><div class=\"auth-card\">{heading}<section class=\"card\"><p>{}</p></section></div></div></div>",
        escape_text(message)
    );
    private((
        StatusCode::FORBIDDEN,
        Html(super::shell::auth_page_titled("没有权限", &card)),
    ))
}

fn form_value<'a>(pairs: &'a [(String, String)], name: &str) -> &'a str {
    pairs
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.trim())
        .unwrap_or("")
}

#[derive(Deserialize)]
pub(super) struct MemberStatusInput {
    employment_status: String,
    reason: String,
}

fn valid_member_status(status: &str) -> bool {
    matches!(status, "active" | "suspended" | "departed")
}

/// 改成员状态，并立即让旧会话失效。
///
/// 停用（suspended）保留岗位与授权，只吊销会话；离职（departed）同时结束任职、
/// 收回授权。两种情况都升 `token_version` 并把现有会话标成已吊销，旧 Cookie
/// 下一次请求就会被拒，不能只靠界面隐藏入口。
pub(super) async fn change_member_status(
    pool: &PgPool,
    actor: Option<&str>,
    target: &str,
    status: &str,
    reason: &str,
) -> Result<Value, StatusCode> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let prior = sqlx::query_as::<_, (String, String, String)>(
        "SELECT member_id::text, display_name, employment_status
           FROM oams.workforce_members WHERE member_id = $1::text::uuid FOR UPDATE",
    )
    .bind(target)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let Some((_, _, previous_status)) = prior else {
        return Err(StatusCode::NOT_FOUND);
    };

    let updated = sqlx::query_as::<_, (String, String, Option<String>)>(
        "UPDATE oams.workforce_members
            SET employment_status = $2::text,
                departed_at = CASE WHEN $2::text = 'departed' THEN CURRENT_DATE
                                   WHEN $2::text = 'active' THEN NULL
                                   ELSE departed_at END,
                token_version = token_version + 1,
                updated_at = now()
          WHERE member_id = $1::text::uuid
          RETURNING display_name, employment_status, to_char(departed_at, 'YYYY-MM-DD')",
    )
    .bind(target)
    .bind(status)
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;

    let sessions = sqlx::query(
        "UPDATE oams.workforce_sessions SET revoked_at = now()
          WHERE member_id = $1::text::uuid AND revoked_at IS NULL",
    )
    .bind(target)
    .execute(&mut *tx)
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;

    if status == "departed" {
        sqlx::query(
            "UPDATE oams.permission_grants SET revoked_at = now()
              WHERE member_id = $1::text::uuid AND revoked_at IS NULL",
        )
        .bind(target)
        .execute(&mut *tx)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        sqlx::query(
            "UPDATE oams.position_assignments
                SET status = 'ended', ends_at = LEAST(COALESCE(ends_at, now()), now()),
                    ended_at = now(), ended_by = $2::text::uuid
              WHERE member_id = $1::text::uuid AND status = 'active' AND starts_at < now()",
        )
        .bind(target)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        sqlx::query(
            "UPDATE oams.position_assignments SET status = 'cancelled'
              WHERE member_id = $1::text::uuid AND status = 'scheduled'",
        )
        .bind(target)
        .execute(&mut *tx)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    }

    let value = json!({
        "member_id": target,
        "display_name": updated.0,
        "employment_status": updated.1,
        "departed_at": updated.2,
        "previous_status": previous_status,
        "sessions_revoked": sessions.rows_affected(),
    });
    sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
         VALUES ($1::text::uuid, 'member.status_changed', 'member', $2::text::uuid, $3, $4::jsonb)",
    )
    .bind(actor)
    .bind(target)
    .bind(reason)
    .bind(value.to_string())
    .execute(&mut *tx)
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    tx.commit()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(value)
}

async fn api_guard(
    pool: &PgPool,
    headers: &HeaderMap,
    resource: &str,
    action: &str,
) -> Result<Admin, Box<Response>> {
    let unauthorized = |detail: &str| {
        private((
            StatusCode::UNAUTHORIZED,
            [(axum::http::header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"detail": detail})),
        ))
    };
    let Some(token) = bearer(headers) else {
        return Err(Box::new(unauthorized("Bearer session required")));
    };
    let Some(admin) = admin(pool, token).await else {
        return Err(Box::new(unauthorized("Invalid or expired session")));
    };
    if !admin.company && !admin.can(resource, action) {
        return Err(Box::new(private((
            StatusCode::FORBIDDEN,
            Json(json!({"detail": "缺少所需权限"})),
        ))));
    }
    Ok(admin)
}

/// `GET /v1/members`：按部门范围返回成员。公司级读者能看到还没排岗位的人，
/// 部门级读者只看到本部门岗位上的人。
pub(super) async fn api_members(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let error =
        |status: StatusCode, detail: &str| private((status, Json(json!({"detail": detail}))));
    let Some(token) = bearer(&headers) else {
        return private((
            StatusCode::UNAUTHORIZED,
            [(axum::http::header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"detail": "Bearer session required"})),
        ));
    };
    let Some(admin) = admin(&pool, token).await else {
        return error(StatusCode::UNAUTHORIZED, "Invalid or expired session");
    };
    if !admin.company && !admin.can("workforce.members", "read") {
        return error(StatusCode::FORBIDDEN, "缺少成员读取权限");
    }
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
         SELECT COALESCE(jsonb_agg(jsonb_build_object(
             'member_id', m.member_id,
             'username', COALESCE(m.username, m.employee_code),
             'employee_code', m.employee_code,
             'display_name', m.display_name,
             'employment_status', m.employment_status,
             'joined_at', m.joined_at,
             'departed_at', m.departed_at)
           ORDER BY m.display_name), '[]')::text
           FROM oams.workforce_members m
          WHERE EXISTS (SELECT 1 FROM company_admin)
             OR EXISTS (
                 SELECT 1 FROM oams.position_assignments a
                 JOIN oams.positions p USING (position_id)
                 WHERE a.member_id = m.member_id
                   AND a.status IN ('active', 'scheduled')
                   AND a.starts_at <= now() AND (a.ends_at IS NULL OR now() < a.ends_at)
                   AND p.org_unit_id IN (SELECT org_unit_id FROM department_scope))"
    );
    match sqlx::query_scalar::<_, String>(&sql)
        .bind(digest(token))
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(raw)) => match serde_json::from_str::<Value>(&raw) {
            Ok(value) => private(Json(value)),
            Err(_) => private(StatusCode::INTERNAL_SERVER_ERROR),
        },
        Ok(None) => error(StatusCode::UNAUTHORIZED, "Invalid or expired session"),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

#[derive(Deserialize, Default)]
pub(super) struct AuditQuery {
    limit: Option<i64>,
}

/// `GET /v1/audit-events`：公司级读者看全部，部门级读者只看本部门成员产生的记录。
pub(super) async fn api_audit_events(
    State(pool): State<PgPool>,
    Query(query): Query<AuditQuery>,
    headers: HeaderMap,
) -> Response {
    let error =
        |status: StatusCode, detail: &str| private((status, Json(json!({"detail": detail}))));
    let Some(token) = bearer(&headers) else {
        return private((
            StatusCode::UNAUTHORIZED,
            [(axum::http::header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"detail": "Bearer session required"})),
        ));
    };
    let Some(admin) = admin(&pool, token).await else {
        return error(StatusCode::UNAUTHORIZED, "Invalid or expired session");
    };
    if !admin.company && !admin.can("workforce.audit", "read") {
        return error(StatusCode::FORBIDDEN, "缺少审计读取权限");
    }
    let limit = query.limit.unwrap_or(100).clamp(1, 500);
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
         SELECT COALESCE(jsonb_agg(jsonb_build_object(
             'event_id', e.event_id,
             'actor_member_id', e.actor_member_id,
             'event_type', e.event_type,
             'subject_type', e.subject_type,
             'subject_id', e.subject_id,
             'occurred_at', e.occurred_at,
             'reason', e.reason,
             'before_state', e.before_state,
             'after_state', e.after_state,
             'metadata', e.metadata)
           ORDER BY e.occurred_at DESC), '[]')::text
           FROM (SELECT * FROM oams.workforce_audit_events
                  ORDER BY occurred_at DESC LIMIT $2) e
          WHERE EXISTS (SELECT 1 FROM company_admin)
             OR EXISTS (
                 SELECT 1 FROM oams.position_assignments a
                 JOIN oams.positions p USING (position_id)
                 WHERE a.member_id = e.actor_member_id
                   AND a.starts_at <= e.occurred_at
                   AND (a.ends_at IS NULL OR e.occurred_at < a.ends_at)
                   AND p.org_unit_id IN (SELECT org_unit_id FROM department_scope))"
    );
    match sqlx::query_scalar::<_, String>(&sql)
        .bind(digest(token))
        .bind(limit)
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(raw)) => match serde_json::from_str::<Value>(&raw) {
            Ok(value) => private(Json(value)),
            Err(_) => private(StatusCode::INTERNAL_SERVER_ERROR),
        },
        Ok(None) => error(StatusCode::UNAUTHORIZED, "Invalid or expired session"),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

/// `GET /v1/positions`
pub(super) async fn api_positions(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    if let Err(response) = api_guard(&pool, &headers, "workforce.positions", "read").await {
        return *response;
    }
    let token = bearer(&headers).unwrap_or_default();
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
         SELECT COALESCE(jsonb_agg(jsonb_build_object(
             'position_id', p.position_id, 'position_code', p.position_code, 'title', p.title,
             'org_unit_id', p.org_unit_id, 'org_code', o.org_code, 'status', p.status)
           ORDER BY o.org_code, p.position_code), '[]')::text
           FROM oams.positions p JOIN oams.org_units o USING (org_unit_id)
          WHERE EXISTS (SELECT 1 FROM company_admin)
             OR p.org_unit_id IN (SELECT org_unit_id FROM department_scope)"
    );
    api_json_array(&pool, token, &sql).await
}

#[derive(Deserialize, Default)]
pub(super) struct AssignmentQuery {
    member_id: Option<String>,
    position_id: Option<String>,
}

/// `GET /v1/assignments`
pub(super) async fn api_assignments(
    State(pool): State<PgPool>,
    Query(query): Query<AssignmentQuery>,
    headers: HeaderMap,
) -> Response {
    let error =
        |status: StatusCode, detail: &str| private((status, Json(json!({"detail": detail}))));
    for id in [&query.member_id, &query.position_id].into_iter().flatten() {
        if !canonical_uuid(id) {
            return error(StatusCode::UNPROCESSABLE_ENTITY, "成员或岗位编号无效");
        }
    }
    if let Err(response) = api_guard(&pool, &headers, "workforce.assignments", "read").await {
        return *response;
    }
    let token = bearer(&headers).unwrap_or_default();
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
         SELECT COALESCE(jsonb_agg(jsonb_build_object(
             'assignment_id', a.assignment_id, 'member_id', a.member_id,
             'display_name', m.display_name, 'position_id', a.position_id,
             'position_code', p.position_code, 'title', p.title,
             'assignment_type', a.assignment_type, 'status', a.status,
             'starts_at', a.starts_at, 'ends_at', a.ends_at, 'reason', a.reason,
             'approved_by', a.approved_by, 'approved_at', a.approved_at)
           ORDER BY a.starts_at DESC), '[]')::text
           FROM oams.position_assignments a
           JOIN oams.workforce_members m USING (member_id)
           JOIN oams.positions p USING (position_id)
          WHERE (EXISTS (SELECT 1 FROM company_admin)
                 OR p.org_unit_id IN (SELECT org_unit_id FROM department_scope))
            AND ($2::text IS NULL OR a.member_id = $2::text::uuid)
            AND ($3::text IS NULL OR a.position_id = $3::text::uuid)"
    );
    match sqlx::query_scalar::<_, String>(&sql)
        .bind(digest(token))
        .bind(query.member_id)
        .bind(query.position_id)
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(raw)) => match serde_json::from_str::<Value>(&raw) {
            Ok(value) => private(Json(value)),
            Err(_) => private(StatusCode::INTERNAL_SERVER_ERROR),
        },
        _ => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

#[derive(Deserialize, Default)]
pub(super) struct GrantQuery {
    subject_type: Option<String>,
    subject_id: Option<String>,
}

/// `GET /v1/grants`
pub(super) async fn api_grants(
    State(pool): State<PgPool>,
    Query(query): Query<GrantQuery>,
    headers: HeaderMap,
) -> Response {
    let error =
        |status: StatusCode, detail: &str| private((status, Json(json!({"detail": detail}))));
    if let Some(kind) = query.subject_type.as_deref()
        && kind != "member"
        && kind != "position"
    {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "subject_type 只能是 member 或 position",
        );
    }
    if let Some(id) = query.subject_id.as_deref()
        && !canonical_uuid(id)
    {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "主体编号无效");
    }
    if let Err(response) = api_guard(&pool, &headers, "workforce.grants", "read").await {
        return *response;
    }
    let token = bearer(&headers).unwrap_or_default();
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
         SELECT COALESCE(jsonb_agg(jsonb_build_object(
             'grant_id', g.grant_id, 'subject_type', g.subject_type,
             'position_id', g.position_id, 'member_id', g.member_id,
             'resource', g.resource, 'action', g.action, 'scope_type', g.scope_type,
             'scope_org_unit_id', g.scope_org_unit_id, 'scope_definition', g.scope_definition,
             'effect', g.effect, 'valid_from', g.valid_from, 'valid_until', g.valid_until,
             'revoked_at', g.revoked_at, 'reason', g.reason,
             'approved_by', g.approved_by, 'approved_at', g.approved_at)
           ORDER BY g.created_at DESC), '[]')::text
           FROM oams.permission_grants g
          WHERE (EXISTS (SELECT 1 FROM company_admin)
                 OR (g.scope_type = 'org_unit'
                     AND g.scope_org_unit_id IN (SELECT org_unit_id FROM department_scope)))
            AND ($2::text IS NULL OR g.subject_type = $2::text)
            AND ($3::text IS NULL OR (CASE WHEN g.subject_type = 'member'
                                           THEN g.member_id ELSE g.position_id END) = $3::text::uuid)"
    );
    match sqlx::query_scalar::<_, String>(&sql)
        .bind(digest(token))
        .bind(query.subject_type)
        .bind(query.subject_id)
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(raw)) => match serde_json::from_str::<Value>(&raw) {
            Ok(value) => private(Json(value)),
            Err(_) => private(StatusCode::INTERNAL_SERVER_ERROR),
        },
        _ => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

/// `GET /v1/org-units`
pub(super) async fn api_org_units(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    if let Err(response) = api_guard(&pool, &headers, "workforce.org_units", "read").await {
        return *response;
    }
    let token = bearer(&headers).unwrap_or_default();
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
         SELECT COALESCE(jsonb_agg(jsonb_build_object(
             'org_unit_id', o.org_unit_id, 'parent_org_unit_id', o.parent_org_unit_id,
             'org_code', o.org_code, 'name', o.name, 'unit_type', o.unit_type, 'status', o.status)
           ORDER BY o.org_code), '[]')::text
           FROM oams.org_units o
          WHERE EXISTS (SELECT 1 FROM company_admin)
             OR o.org_unit_id IN (SELECT org_unit_id FROM department_scope)"
    );
    api_json_array(&pool, token, &sql).await
}

/// `GET /v1/apps`：公司管理员看应用清单。
pub(super) async fn api_apps(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let admin = match api_guard(&pool, &headers, "workforce.grants", "manage").await {
        Ok(admin) => admin,
        Err(response) => return *response,
    };
    if !admin.company {
        return private((
            StatusCode::FORBIDDEN,
            Json(json!({"detail": "只有公司管理员能查看应用清单"})),
        ));
    }
    let token = bearer(&headers).unwrap_or_default();
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
         SELECT jsonb_build_object('apps', COALESCE(jsonb_agg(jsonb_build_object(
             'app_id', p.app_id, 'name', p.name, 'status', p.status,
             'created_at', p.created_at,
             'authorized_members', (SELECT count(*) FROM oams.app_authorizations a
                 WHERE a.app_id = p.app_id AND a.revoked_at IS NULL AND a.valid_until > now()),
             'last_token_issued_at', (SELECT max(a.last_token_issued_at)
                 FROM oams.app_authorizations a WHERE a.app_id = p.app_id),
             'owner_name', m.display_name)
           ORDER BY p.created_at DESC), '[]'::jsonb),
           'total', count(*))::text
           FROM oams.connected_apps p
           LEFT JOIN oams.workforce_members m ON m.member_id = p.owner_member_id"
    );
    match sqlx::query_scalar::<_, String>(&sql)
        .bind(digest(token))
        .fetch_one(&pool)
        .await
    {
        Ok(raw) => match serde_json::from_str::<Value>(&raw) {
            Ok(value) => private(Json(value)),
            Err(_) => private(StatusCode::INTERNAL_SERVER_ERROR),
        },
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

async fn api_json_array(pool: &PgPool, token: &str, sql: &str) -> Response {
    match sqlx::query_scalar::<_, String>(sql)
        .bind(digest(token))
        .fetch_optional(pool)
        .await
    {
        Ok(Some(raw)) => match serde_json::from_str::<Value>(&raw) {
            Ok(value) => private(Json(value)),
            Err(_) => private(StatusCode::INTERNAL_SERVER_ERROR),
        },
        _ => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

/// `PATCH /v1/members/{id}/status`：给运维/账号中心用的 JSON 接口。
pub(super) async fn api_member_status(
    State(pool): State<PgPool>,
    Path(member_id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<MemberStatusInput>,
) -> Response {
    let unauthorized =
        |detail: &str| private((StatusCode::UNAUTHORIZED, Json(json!({"detail": detail}))));
    let error =
        |status: StatusCode, detail: &str| private((status, Json(json!({"detail": detail}))));
    let Some(token) = bearer(&headers) else {
        return unauthorized("Bearer session required");
    };
    let Some(admin) = admin(&pool, token).await else {
        return unauthorized("Invalid or expired session");
    };
    if !admin.company && !admin.can("workforce.members", "manage") {
        return error(StatusCode::FORBIDDEN, "缺少成员管理权限");
    }
    // 成员状态属于组织管理，不接受接入应用代办；只允许本人会话。
    let app_sql = format!("{API_MEMBER} SELECT COALESCE(app_id::text, '') FROM member");
    match sqlx::query_scalar::<_, String>(&app_sql)
        .bind(digest(token))
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(app)) if !app.is_empty() => {
            return error(StatusCode::FORBIDDEN, "接入应用不能修改成员状态");
        }
        Ok(Some(_)) => {}
        Ok(None) => return unauthorized("Invalid or expired session"),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    }
    if !canonical_uuid(&member_id) {
        return error(StatusCode::NOT_FOUND, "成员不存在");
    }
    let status = input.employment_status.trim();
    let reason = input.reason.trim();
    if !valid_member_status(status) {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "employment_status 只能是 active、suspended 或 departed",
        );
    }
    if reason.is_empty() || reason.chars().count() > 1000 {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "reason 必填，最多 1000 字",
        );
    }
    match change_member_status(&pool, Some(&admin.member), &member_id, status, reason).await {
        Ok(value) => private(Json(value)),
        Err(StatusCode::NOT_FOUND) => error(StatusCode::NOT_FOUND, "成员不存在"),
        Err(status) => private(status),
    }
}

/// 成员页的状态表单：停用/离职之后回到列表并提示旧会话已失效。
pub(super) async fn member_status_form(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/admin/members");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/admin/members");
    };
    if !admin.company && !admin.can("workforce.members", "manage") {
        return denied("停用或离职成员需要 workforce.members/manage 权限。");
    }
    if form_value(&pairs, "csrf") != csrf(token, MEMBER_FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let member_id = form_value(&pairs, "member_id");
    let status = form_value(&pairs, "employment_status");
    let reason = form_value(&pairs, "reason");
    if !canonical_uuid(member_id) || !valid_member_status(status) {
        return private(Redirect::to("/admin/members?status_error=invalid"));
    }
    if reason.is_empty() || reason.chars().count() > 1000 {
        return private(Redirect::to("/admin/members?status_error=reason"));
    }
    match change_member_status(&pool, Some(&admin.member), member_id, status, reason).await {
        Ok(_) => private(Redirect::to("/admin/members?status_saved=1")),
        Err(StatusCode::NOT_FOUND) => private(Redirect::to("/admin/members?status_error=notfound")),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

#[derive(Deserialize, Default)]
pub(super) struct EndAssignmentQuery {
    reason: Option<String>,
}

/// 结束任职：在职的立即结束，尚未开始的直接取消。两种都升 token_version 并
/// 吊销会话，避免换岗后旧会话还带着原岗位的权限继续用。
async fn end_assignment(
    pool: &PgPool,
    actor: &str,
    assignment_id: &str,
    reason: &str,
) -> Result<Value, StatusCode> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let prior = sqlx::query_as::<_, (String, String, String, bool)>(
        "SELECT assignment_id::text, member_id::text, status, starts_at >= now()
           FROM oams.position_assignments
          WHERE assignment_id = $1::text::uuid FOR UPDATE",
    )
    .bind(assignment_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let Some((_, member_id, status, future)) = prior else {
        return Err(StatusCode::NOT_FOUND);
    };
    if status != "active" && status != "scheduled" {
        return Err(StatusCode::NOT_FOUND);
    }
    let updated = sqlx::query_as::<_, (String, String, String, Option<String>)>(
        "UPDATE oams.position_assignments
            SET status = CASE WHEN $2 THEN 'cancelled' ELSE 'ended' END,
                ends_at = CASE WHEN $2 THEN ends_at
                               ELSE LEAST(COALESCE(ends_at, now()), now()) END,
                ended_at = CASE WHEN $2 THEN NULL ELSE now() END,
                ended_by = $3::text::uuid
          WHERE assignment_id = $1::text::uuid
          RETURNING assignment_id::text, member_id::text, status,
                    to_char(ends_at, 'YYYY-MM-DD HH24:MI')",
    )
    .bind(assignment_id)
    .bind(future)
    .bind(actor)
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    sqlx::query(
        "UPDATE oams.workforce_members SET token_version = token_version + 1, updated_at = now()
          WHERE member_id = $1::text::uuid",
    )
    .bind(&member_id)
    .execute(&mut *tx)
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    sqlx::query(
        "UPDATE oams.workforce_sessions SET revoked_at = now()
          WHERE member_id = $1::text::uuid AND revoked_at IS NULL",
    )
    .bind(&member_id)
    .execute(&mut *tx)
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let value = json!({
        "assignment_id": updated.0,
        "member_id": updated.1,
        "status": updated.2,
        "ends_at": updated.3,
        "cancelled_future": future,
    });
    sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
         VALUES ($1::text::uuid, 'assignment.ended', 'assignment', $2::text::uuid, $3, $4::jsonb)",
    )
    .bind(actor)
    .bind(assignment_id)
    .bind(reason)
    .bind(value.to_string())
    .execute(&mut *tx)
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    tx.commit()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(value)
}

/// `POST /v1/assignments/{id}/end?reason=...`：给运维/账号中心用的 JSON 接口。
pub(super) async fn api_end_assignment(
    State(pool): State<PgPool>,
    Path(assignment_id): Path<String>,
    Query(query): Query<EndAssignmentQuery>,
    headers: HeaderMap,
) -> Response {
    let unauthorized =
        |detail: &str| private((StatusCode::UNAUTHORIZED, Json(json!({"detail": detail}))));
    let error =
        |status: StatusCode, detail: &str| private((status, Json(json!({"detail": detail}))));
    let Some(token) = bearer(&headers) else {
        return unauthorized("Bearer session required");
    };
    let Some(admin) = admin(&pool, token).await else {
        return unauthorized("Invalid or expired session");
    };
    if !admin.company && !admin.can("workforce.assignments", "manage") {
        return error(StatusCode::FORBIDDEN, "缺少任职管理权限");
    }
    if !canonical_uuid(&assignment_id) {
        return error(StatusCode::NOT_FOUND, "任职不存在");
    }
    let reason = query.reason.unwrap_or_default();
    let reason = reason.trim();
    if reason.is_empty() || reason.chars().count() > 1000 {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "reason 必填，最多 1000 字",
        );
    }
    match end_assignment(&pool, &admin.member, &assignment_id, reason).await {
        Ok(value) => private(Json(value)),
        Err(StatusCode::NOT_FOUND) => error(StatusCode::NOT_FOUND, "任职不存在或已结束"),
        Err(status) => private(status),
    }
}

pub(super) async fn end_assignment_form(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/admin/members");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/admin/members");
    };
    if !admin.company && !admin.can("workforce.assignments", "manage") {
        return denied("结束任职需要 workforce.assignments/manage 权限。");
    }
    if form_value(&pairs, "csrf") != csrf(token, MEMBER_FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let assignment_id = form_value(&pairs, "assignment_id");
    let reason = form_value(&pairs, "reason");
    if !canonical_uuid(assignment_id) {
        return private(Redirect::to("/admin/members?assignment_error=invalid"));
    }
    if reason.is_empty() || reason.chars().count() > 1000 {
        return private(Redirect::to("/admin/members?assignment_error=reason"));
    }
    match end_assignment(&pool, &admin.member, assignment_id, reason).await {
        Ok(_) => private(Redirect::to("/admin/members?assignment_saved=1")),
        Err(StatusCode::NOT_FOUND) => {
            private(Redirect::to("/admin/members?assignment_error=notfound"))
        }
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

pub(super) async fn work_items_list(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/progress/work-items");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/progress/work-items");
    };
    if !admin.can("workforce.work_items", "read") && !admin.company {
        return denied("查看工作项需要 workforce.work_items/read 权限。");
    }
    let items_sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
SELECT COALESCE(jsonb_agg(jsonb_build_array(w.title, w.status, w.kind, p.title, o.name, w.work_item_id::text)
  ORDER BY CASE w.status WHEN 'blocked' THEN 0 WHEN 'in_progress' THEN 1 WHEN 'planned' THEN 2 ELSE 3 END,
           w.updated_at DESC), '[]')::text
FROM oams.work_items w JOIN oams.positions p USING (position_id)
JOIN oams.org_units o ON o.org_unit_id = w.org_unit_id
CROSS JOIN member m
WHERE EXISTS (SELECT 1 FROM member)
  AND (EXISTS (SELECT 1 FROM company_admin) OR w.org_unit_id IN (SELECT org_unit_id FROM department_scope))"
    );
    let rows: Vec<(String, String, String, String, String, String)> =
        match sqlx::query_scalar::<_, String>(&items_sql)
            .bind(digest(token))
            .fetch_optional(&pool)
            .await
        {
            Ok(Some(body)) => serde_json::from_str(&body).unwrap_or_default(),
            _ => return login_redirect("/progress/work-items"),
        };
    let positions_sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
SELECT COALESCE(jsonb_agg(jsonb_build_array(p.position_id::text, p.position_code, p.title, o.name) ORDER BY o.name, p.position_code), '[]')::text
FROM oams.positions p JOIN oams.org_units o USING (org_unit_id) CROSS JOIN member m
WHERE p.status = 'active' AND EXISTS (SELECT 1 FROM member)
  AND (EXISTS (SELECT 1 FROM company_admin) OR p.org_unit_id IN (SELECT org_unit_id FROM department_scope))"
    );
    let positions: Vec<(String, String, String, String)> =
        match sqlx::query_scalar::<_, String>(&positions_sql)
            .bind(digest(token))
            .fetch_optional(&pool)
            .await
        {
            Ok(Some(body)) => serde_json::from_str(&body).unwrap_or_default(),
            _ => Vec::new(),
        };
    let heading = super::shell::back_title("工作项", "/progress", "返回公司总览");
    let mut content = format!("{heading}<p class=\"sub\">按状态排序；新建后立刻出现在看板上。</p>");
    if admin.can("workforce.work_items", "manage") && !positions.is_empty() {
        let mut options = String::new();
        for (id, code, title, org) in &positions {
            options.push_str(&format!(
                "<option value=\"{}\">{} · {} · {}</option>",
                escape_text(id),
                escape_text(org),
                escape_text(code),
                escape_text(title)
            ));
        }
        content.push_str(&format!(
            "<form method=\"post\" action=\"/admin/work-items\" class=\"card\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><h2>新建工作项</h2><label>岗位<select name=\"position_id\">{options}</select></label><label>标题<input name=\"title\" maxlength=\"120\" required></label><label>类型<select name=\"kind\"><option value=\"routine\">日常</option><option value=\"project\">项目</option><option value=\"adhoc\">临时</option></select></label><label>状态<select name=\"status\"><option value=\"planned\">计划中</option><option value=\"in_progress\">进行中</option><option value=\"blocked\">阻塞</option><option value=\"done\">已完成</option></select></label><label>阻塞原因<input name=\"blocked_reason\" maxlength=\"300\"></label><button type=\"submit\">新建</button></form>",
            csrf(token, WORK_ITEM_FORM)
        ));
    }
    content.push_str("<table class=\"wh-table\"><thead><tr><th>标题</th><th>状态</th><th>类型</th><th>岗位</th><th>部门</th></tr></thead><tbody>");
    for (title, status, kind, position, org, _id) in &rows {
        let status_label = match status.as_str() {
            "planned" => "计划中",
            "in_progress" => "进行中",
            "blocked" => "阻塞",
            "done" => "已完成",
            "cancelled" => "已取消",
            other => other,
        };
        let kind_label = match kind.as_str() {
            "project" => "项目",
            "adhoc" => "临时",
            _ => "日常",
        };
        content.push_str(&format!(
            "<tr><td>{}</td><td>{status_label}</td><td>{kind_label}</td><td>{}</td><td>{}</td></tr>",
            escape_text(title),
            escape_text(position),
            escape_text(org)
        ));
    }
    if rows.is_empty() {
        content.push_str("<tr><td colspan=\"5\">还没有工作项。</td></tr>");
    }
    content.push_str("</tbody></table>");
    // 用会话能力而不是只凭 grant 重算：这里还带着顶栏要显示的姓名与岗位名。
    let caps = super::shell::caps(&pool, token).await;
    private(Html(super::shell::page_caps(
        "工作项",
        &super::shell::rails("/progress/work-items"),
        &[],
        &[],
        &content,
        &caps,
    )))
}

pub(super) async fn work_items_create(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/progress/work-items");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/progress/work-items");
    };
    if !admin.can("workforce.work_items", "manage") && !admin.company {
        return denied("新建工作项需要 workforce.work_items/manage 权限。");
    }
    if form_value(&pairs, "csrf") != csrf(token, WORK_ITEM_FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let position = form_value(&pairs, "position_id").to_owned();
    let title = form_value(&pairs, "title").to_owned();
    let kind = match form_value(&pairs, "kind") {
        "project" => "project",
        "adhoc" => "adhoc",
        _ => "routine",
    };
    let status = match form_value(&pairs, "status") {
        "in_progress" => "in_progress",
        "blocked" => "blocked",
        "done" => "done",
        _ => "planned",
    };
    let reason = form_value(&pairs, "blocked_reason");
    if title.is_empty() || (status == "blocked" && reason.is_empty()) {
        return private(Redirect::to("/admin/work-items?error=blocked"));
    }
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
INSERT INTO oams.work_items (org_unit_id, position_id, title, kind, status, blocked_reason, created_by)
SELECT p.org_unit_id, p.position_id, $2, $3, $4, NULLIF($5, ''), m.member_id
FROM oams.positions p CROSS JOIN member m
WHERE p.position_id = $6::text::uuid AND p.status = 'active'
  AND (EXISTS (SELECT 1 FROM company_admin) OR p.org_unit_id IN (SELECT org_unit_id FROM department_scope))
RETURNING work_item_id::text"
    );
    let created: Option<String> = sqlx::query_scalar(&sql)
        .bind(digest(token))
        .bind(&title)
        .bind(kind)
        .bind(status)
        .bind(reason)
        .bind(&position)
        .fetch_optional(&pool)
        .await
        .unwrap_or(None);
    let Some(created) = created else {
        return private(StatusCode::FORBIDDEN);
    };
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events (actor_member_id, event_type, subject_type, subject_id, reason, after_state) VALUES ($1::text::uuid, 'work_item.created', 'work_item', $2::text::uuid, $3, $4::jsonb)",
    )
    .bind(&admin.member)
    .bind(&created)
    .bind(format!("新建了工作项「{title}」"))
    .bind(serde_json::json!({"title": title, "status": status}).to_string())
    .execute(&pool)
    .await;
    private(Redirect::to("/admin/work-items?created=1"))
}

pub(super) async fn positions_list(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/admin/positions");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/admin/positions");
    };
    if !admin.can("workforce.positions", "read") && !admin.company {
        return denied("查看岗位需要 workforce.positions/read 权限。");
    }
    let rows: Vec<(String, String, String, String, String, i64)> = sqlx::query_as(
        "SELECT p.position_id::text, p.position_code, p.title, p.status, o.name,
                (SELECT count(*) FROM oams.position_assignments a
                  WHERE a.position_id = p.position_id AND a.status IN ('active', 'scheduled')
                    AND a.starts_at <= now() AND (a.ends_at IS NULL OR now() < a.ends_at))
         FROM oams.positions p JOIN oams.org_units o USING (org_unit_id)
         ORDER BY o.org_code, p.position_code",
    )
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let orgs: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT org_unit_id::text, org_code, name FROM oams.org_units WHERE status = 'active' ORDER BY org_code",
    )
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let heading = super::shell::back_title("岗位", "/setup", "返回组织");
    let mut content = format!(
        "{heading}<p class=\"sub\">岗位是工作项和权限的挂靠点。权限跟着岗位走，不跟着人走。</p>",
    );
    if admin.can("workforce.positions", "manage") {
        let mut options = String::new();
        for (id, code, name) in &orgs {
            options.push_str(&format!(
                "<option value=\"{}\">{} · {}</option>",
                escape_text(id),
                escape_text(code),
                escape_text(name)
            ));
        }
        content.push_str(&format!(
            "<form method=\"post\" action=\"/admin/positions\" class=\"card\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><h2>新建岗位</h2><label>部门<select name=\"org_unit_id\">{options}</select></label><label>岗位编号<input name=\"position_code\" maxlength=\"64\" required></label><label>岗位名称<input name=\"title\" maxlength=\"120\" required></label><button type=\"submit\">新建</button></form>",
            csrf(token, POSITION_FORM)
        ));
    }
    content.push_str("<table class=\"wh-table\"><thead><tr><th>岗位编号</th><th>名称</th><th>部门</th><th>状态</th><th>在岗</th></tr></thead><tbody>");
    for (_, code, title, status, org, holders) in &rows {
        let state = match status.as_str() {
            "active" => "启用中",
            "inactive" => "已停用",
            other => other,
        };
        let holder = if *holders == 0 {
            "<span class=\"badge vacant\">空缺</span>".to_owned()
        } else {
            holders.to_string()
        };
        content.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{state}</td><td>{holder}</td></tr>",
            escape_text(code),
            escape_text(title),
            escape_text(org)
        ));
    }
    content.push_str("</tbody></table>");
    // 用会话能力而不是只凭 grant 重算：这里还带着顶栏要显示的姓名与岗位名。
    let caps = super::shell::caps(&pool, token).await;
    private(Html(super::shell::page_caps(
        "岗位",
        &super::shell::rails("/admin/positions"),
        &super::shell::org_tabs("/admin/positions"),
        &[],
        &content,
        &caps,
    )))
}

pub(super) async fn positions_create(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/admin/positions");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/admin/positions");
    };
    if !admin.can("workforce.positions", "manage") && !admin.company {
        return denied("新建岗位需要 workforce.positions/manage 权限。");
    }
    if form_value(&pairs, "csrf") != csrf(token, POSITION_FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let result = sqlx::query(
        "INSERT INTO oams.positions (position_code, title, org_unit_id) VALUES ($1, $2, $3::text::uuid)",
    )
    .bind(form_value(&pairs, "position_code"))
    .bind(form_value(&pairs, "title"))
    .bind(form_value(&pairs, "org_unit_id"))
    .execute(&pool)
    .await;
    match result {
        Ok(_) => private(Redirect::to("/admin/positions?created=1")),
        Err(_) => private(Redirect::to("/admin/positions?error=duplicate")),
    }
}

pub(super) async fn grants_list(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/admin/grants");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/admin/grants");
    };
    if !admin.can("workforce.grants", "manage") {
        return denied("参与授权需要 workforce.grants/manage 权限。");
    }
    let rows: Vec<(String, String, String, String, String, String, String)> = sqlx::query_as(
        "SELECT g.grant_id::text, g.subject_type,
                COALESCE(m.display_name, p.title, ''), g.resource, g.action,
                COALESCE(o.name, CASE g.scope_type WHEN 'all' THEN '全公司' ELSE g.scope_type END),
                g.reason
         FROM oams.permission_grants g
         LEFT JOIN oams.workforce_members m ON m.member_id = g.member_id
         LEFT JOIN oams.positions p ON p.position_id = g.position_id
         LEFT JOIN oams.org_units o ON o.org_unit_id = g.scope_org_unit_id
         WHERE g.revoked_at IS NULL AND g.valid_from <= now()
           AND (g.valid_until IS NULL OR now() < g.valid_until)
         ORDER BY g.created_at DESC LIMIT 300",
    )
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let members: Vec<(String, String)> = sqlx::query_as(
        "SELECT member_id::text, display_name FROM oams.workforce_members WHERE employment_status = 'active' ORDER BY display_name",
    )
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let heading = "<h1>权限</h1>";
    let mut content = format!(
        "{heading}<p class=\"sub\">这里只做授权：谁能管理哪些部门。成员目录与邀请在「成员与邀请」，岗位在「组织架构」。收回后立刻生效。</p>",
    );
    let mut member_options = String::new();
    for (id, name) in &members {
        member_options.push_str(&format!(
            "<option value=\"{}\">{}</option>",
            escape_text(id),
            escape_text(name)
        ));
    }
    content.push_str(&format!(
        "<form method=\"post\" action=\"/admin/grants\" class=\"card\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><h2>授予权限</h2><label>成员<select name=\"member_id\">{member_options}</select></label><label>资源<input name=\"resource\" placeholder=\"workforce.reports\" maxlength=\"80\" required></label><label>动作<input name=\"action\" placeholder=\"read / submit / manage\" maxlength=\"40\" required></label><label>范围<select name=\"scope_type\"><option value=\"all\">全公司</option><option value=\"org_unit\">指定部门</option></select></label><label>部门编号（选了指定部门才填）<input name=\"scope_org\" maxlength=\"36\"></label><label>有效天数<input name=\"days\" type=\"number\" min=\"1\" max=\"3650\" value=\"365\"></label><label>原因<input name=\"reason\" maxlength=\"200\" required></label><button type=\"submit\">授予</button></form>",
        csrf(token, GRANT_FORM)
    ));
    content.push_str("<table class=\"wh-table\"><thead><tr><th>对象</th><th>资源</th><th>动作</th><th>范围</th><th>原因</th><th></th></tr></thead><tbody>");
    for (id, subject, who, resource, action, scope, reason) in &rows {
        let subject_label = if subject == "position" {
            "岗位"
        } else {
            "成员"
        };
        content.push_str(&format!(
            "<tr><td>{subject_label} · {}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td><form method=\"post\" action=\"/admin/grants/{}/revoke\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><button class=\"wh-btn-sm\" type=\"submit\">收回</button></form></td></tr>",
            escape_text(who),
            escape_text(resource),
            escape_text(action),
            escape_text(scope),
            escape_text(reason),
            escape_text(id),
            csrf(token, GRANT_FORM)
        ));
    }
    content.push_str("</tbody></table>");
    if admin.company {
        let apps: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT app_id::text, name, status FROM oams.connected_apps ORDER BY name",
        )
        .fetch_all(&pool)
        .await
        .unwrap_or_default();
        if !apps.is_empty() {
            content.push_str("<section class=\"card\"><h2>已接入应用</h2><table class=\"wh-table\"><thead><tr><th>应用</th><th>状态</th><th>启停</th></tr></thead><tbody>");
            for (id, name, status) in &apps {
                let (state, next, label) = if status == "disabled" {
                    ("停用", "active", "启用")
                } else {
                    ("启用", "disabled", "停用")
                };
                content.push_str(&format!(
                    "<tr><td>{}</td><td>{state}</td><td><form method=\"post\" action=\"/settings/apps/{}/status\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"status\" value=\"{next}\"><input name=\"reason\" maxlength=\"120\" placeholder=\"理由\" required><button class=\"wh-btn-sm\" type=\"submit\">{label}</button></form></td></tr>",
                    escape_text(name),
                    escape_text(id),
                    csrf(token, APP_FORM)
                ));
            }
            content.push_str("</tbody></table></section>");
        }
    }
    // 用会话能力而不是只凭 grant 重算：这里还带着顶栏要显示的姓名与岗位名。
    let caps = super::shell::caps(&pool, token).await;
    private(Html(super::shell::page_caps(
        "权限",
        &super::shell::rails("/admin/grants"),
        &[],
        &[],
        &content,
        &caps,
    )))
}

pub(super) async fn grants_create(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/admin/grants");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/admin/grants");
    };
    if !admin.can("workforce.grants", "manage") {
        return denied("参与授权需要 workforce.grants/manage 权限。");
    }
    if form_value(&pairs, "csrf") != csrf(token, GRANT_FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let resource = form_value(&pairs, "resource");
    let action = form_value(&pairs, "action");
    let reason = form_value(&pairs, "reason");
    if resource.is_empty() || action.is_empty() || reason.is_empty() {
        return private(StatusCode::BAD_REQUEST);
    }
    let scope_type = if form_value(&pairs, "scope_type") == "org_unit" {
        "org_unit"
    } else {
        "all"
    };
    let scope_org = form_value(&pairs, "scope_org");
    let days: i64 = form_value(&pairs, "days")
        .parse()
        .unwrap_or(365)
        .clamp(1, 3650);
    let sql = "INSERT INTO oams.permission_grants
        (subject_type, member_id, resource, action, scope_type, scope_org_unit_id,
         valid_until, reason, created_by)
        VALUES ('member', $1::text::uuid, $2, $3, $4, NULLIF($5, '')::text::uuid,
                now() + make_interval(days => $8), $6, $7::text::uuid)
        RETURNING grant_id::text";
    let created: Option<String> = sqlx::query_scalar(sql)
        .bind(form_value(&pairs, "member_id"))
        .bind(resource)
        .bind(action)
        .bind(scope_type)
        .bind(scope_org)
        .bind(reason)
        .bind(&admin.member)
        .bind(days as i32)
        .fetch_optional(&pool)
        .await
        .unwrap_or(None);
    let Some(created) = created else {
        return private(StatusCode::BAD_REQUEST);
    };
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events (actor_member_id, event_type, subject_type, subject_id, reason) VALUES ($1::text::uuid, 'grant.created', 'permission_grant', $2::text::uuid, $3)",
    )
    .bind(&admin.member)
    .bind(&created)
    .bind(format!("授予了 {resource}/{action}"))
    .execute(&pool)
    .await;
    private(Redirect::to("/admin/grants?created=1"))
}

pub(super) async fn grant_revoke(
    State(pool): State<PgPool>,
    axum::extract::Path(grant_id): axum::extract::Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/admin/grants");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/admin/grants");
    };
    if !admin.can("workforce.grants", "manage") {
        return denied("收回授权需要 workforce.grants/manage 权限。");
    }
    if form_value(&pairs, "csrf") != csrf(token, GRANT_FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let updated = sqlx::query(
        "UPDATE oams.permission_grants SET revoked_at = now() WHERE grant_id = $1::text::uuid AND revoked_at IS NULL",
    )
    .bind(&grant_id)
    .execute(&pool)
    .await
    .map(|done| done.rows_affected())
    .unwrap_or(0);
    if updated == 0 {
        return private(StatusCode::NOT_FOUND);
    }
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events (actor_member_id, event_type, subject_type, subject_id, reason) VALUES ($1::text::uuid, 'grant.revoked', 'permission_grant', $2::text::uuid, '收回了权限')",
    )
    .bind(&admin.member)
    .bind(&grant_id)
    .execute(&pool)
    .await;
    private(Redirect::to("/admin/grants?revoked=1"))
}

pub(super) async fn audit_list(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/admin/audit");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/admin/audit");
    };
    if !admin.can("workforce.audit", "read") && !admin.company {
        return denied("查看审计需要 workforce.audit/read 权限。");
    }
    let rows: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT to_char(e.occurred_at AT TIME ZONE 'Asia/Shanghai', 'MM-DD HH24:MI'),
                COALESCE(m.display_name, ''), e.event_type, COALESCE(e.reason, '')
         FROM oams.workforce_audit_events e
         LEFT JOIN oams.workforce_members m ON m.member_id = e.actor_member_id
         ORDER BY e.occurred_at DESC, e.event_id DESC LIMIT 200",
    )
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let heading = "<h1>审计</h1>";
    let mut content = format!(
        "{heading}<p class=\"sub\">最近 200 条操作；事件名已换成中文。</p><table class=\"wh-table\"><thead><tr><th>时间</th><th>操作人</th><th>做了什么</th><th>说明</th></tr></thead><tbody>",
    );
    for (when, who, event, reason) in &rows {
        content.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            escape_text(when),
            escape_text(who),
            escape_text(describe_event(event)),
            escape_text(reason)
        ));
    }
    content.push_str("</tbody></table>");
    // 用会话能力而不是只凭 grant 重算：这里还带着顶栏要显示的姓名与岗位名。
    let caps = super::shell::caps(&pool, token).await;
    private(Html(super::shell::page_caps(
        "审计",
        &super::shell::rails("/admin/audit"),
        &[],
        &[],
        &content,
        &caps,
    )))
}

#[derive(Deserialize, Default)]
pub(super) struct MemberListView {
    status_saved: Option<String>,
    status_error: Option<String>,
    assignment_saved: Option<String>,
    assignment_error: Option<String>,
}

pub(super) async fn members_list(
    State(pool): State<PgPool>,
    Query(view): Query<MemberListView>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/admin/members");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/admin/members");
    };
    if !admin.can("workforce.members", "read") && !admin.can("workforce.members", "manage") {
        return denied("查看成员需要 workforce.members/read 权限。");
    }
    let can_manage = admin.can("workforce.members", "manage");
    let rows: Vec<(String, Option<String>, String, String, String, String)> = sqlx::query_as(
        "SELECT m.member_id::text, COALESCE(m.username, m.employee_code), m.display_name, m.employment_status,
                COALESCE(p.title, ''), COALESCE(o.name, '')
         FROM oams.workforce_members m
         LEFT JOIN LATERAL (
           SELECT p.title, o.name FROM oams.position_assignments a
             JOIN oams.positions p USING (position_id) JOIN oams.org_units o USING (org_unit_id)
            WHERE a.member_id = m.member_id AND a.status IN ('active', 'scheduled')
              AND a.starts_at <= now() AND (a.ends_at IS NULL OR now() < a.ends_at)
            ORDER BY a.starts_at DESC LIMIT 1) p ON true
         LEFT JOIN oams.org_units o ON o.name = p.name
         ORDER BY m.display_name",
    )
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let positions: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT p.position_id::text, p.position_code, p.title FROM oams.positions p WHERE p.status = 'active' ORDER BY p.position_code",
    )
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let mut content = String::from("<div class=\"wh-page-head\"><h1>成员</h1>");
    if can_manage {
        content.push_str("<div class=\"wh-page-actions\"><a class=\"page-link\" href=\"/admin/invitations\">邀请成员</a></div>");
    }
    content.push_str("</div>");
    if view.status_saved.is_some() {
        content.push_str("<div class=\"flash\">成员状态已更新，旧会话已失效。</div>");
    }
    if let Some(kind) = view.status_error.as_deref() {
        let message = match kind {
            "reason" => "请填写改动原因。",
            "notfound" => "成员不存在，可能已被删除。",
            _ => "状态或成员编号无效。",
        };
        content.push_str(&format!("<div class=\"flash error\">{message}</div>"));
    }
    if view.assignment_saved.is_some() {
        content.push_str("<div class=\"flash\">任职已结束或取消，座位已释放，旧会话已失效。</div>");
    }
    if let Some(kind) = view.assignment_error.as_deref() {
        let message = match kind {
            "reason" => "请填写结束任职的原因。",
            "notfound" => "任职不存在或已经结束。",
            _ => "任职编号无效。",
        };
        content.push_str(&format!("<div class=\"flash error\">{message}</div>"));
    }
    // 成员操作全部收进表格每一行：不再为「安排任职／设密码／发令牌／改状态／结束任职」
    // 各摆一张卡、各放一个成员下拉。面板按行展开，成员由行决定。
    let mut position_options = String::new();
    let mut assignments: Vec<(String, String, String, String, String)> = Vec::new();
    let mut form_token = String::new();
    if can_manage {
        content.push_str(&format!(
            "<details class=\"member-create\"><summary>＋ 新建成员</summary><form method=\"post\" action=\"/admin/members\" class=\"member-create-form\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><label>账号<input name=\"username\" maxlength=\"40\" autocomplete=\"off\" required></label><label>姓名<input name=\"display_name\" maxlength=\"80\" required></label><label>状态<select name=\"employment_status\"><option value=\"active\">在职</option><option value=\"pending\">待启用</option><option value=\"suspended\">停用</option></select></label><button type=\"submit\">新建</button></form></details>",
            csrf(token, MEMBER_FORM)
        ));
        assignments = sqlx::query_as(
            "SELECT a.assignment_id::text, a.member_id::text, p.title, o.name,
                    to_char(a.starts_at, 'YYYY-MM-DD')
               FROM oams.position_assignments a
               JOIN oams.positions p USING (position_id)
               JOIN oams.org_units o USING (org_unit_id)
              WHERE a.status IN ('active', 'scheduled')
              ORDER BY a.starts_at",
        )
        .fetch_all(&pool)
        .await
        .unwrap_or_default();
        for (id, code, title) in &positions {
            position_options.push_str(&format!(
                "<option value=\"{}\">{} · {}</option>",
                escape_text(id),
                escape_text(code),
                escape_text(title)
            ));
        }
        form_token = csrf(token, MEMBER_FORM);
    }
    let ops_head = if can_manage {
        "<th class=\"member-ops-head\">操作</th>"
    } else {
        ""
    };
    content.push_str(&format!(
        "<table class=\"wh-table members-table\"><thead><tr><th>成员</th><th>岗位</th><th>部门</th><th>状态</th>{ops_head}</tr></thead><tbody>"
    ));
    for (member_id, code, name, status, title, org) in &rows {
        let state = match status.as_str() {
            "active" => "在职",
            "pending" => "待启用",
            "suspended" => "停用",
            "departed" => "离职",
            other => other,
        };
        let mut ops = String::new();
        let mut panel = String::new();
        if can_manage {
            let toggle_id = format!("member-open-{}", escape_text(member_id));
            let display_name = escape_text(name);
            ops.push_str(&format!(
                "<input type=\"checkbox\" class=\"member-open\" id=\"{toggle_id}\" aria-label=\"管理 {display_name}\"><label class=\"member-open-btn\" for=\"{toggle_id}\">管理</label>"
            ));
            let member = escape_text(member_id);
            let mut blocks = String::new();
            if status == "active" {
                blocks.push_str(&format!(
                    "<section class=\"member-block\"><h3>安排任职</h3><form method=\"post\" action=\"/admin/assignments\"><input type=\"hidden\" name=\"csrf\" value=\"{form_token}\"><input type=\"hidden\" name=\"member_id\" value=\"{member}\"><label>岗位<select name=\"position_id\">{position_options}</select></label><label>原因<input name=\"reason\" value=\"组织管理页面安排\" maxlength=\"120\"></label><button type=\"submit\">安排</button></form></section>"
                ));
                blocks.push_str(&format!(
                    "<section class=\"member-block\"><h3>设置登录密码</h3><form method=\"post\" action=\"/admin/members/password\"><input type=\"hidden\" name=\"csrf\" value=\"{form_token}\"><input type=\"hidden\" name=\"member_id\" value=\"{member}\"><label>新密码<input name=\"password\" type=\"password\" minlength=\"8\" placeholder=\"留空则随机生成，只显示一次\"></label><button type=\"submit\">设置密码</button></form></section>"
                ));
                blocks.push_str(&format!(
                    "<section class=\"member-block\"><h3>应急登录令牌</h3><p class=\"meta\">8 小时有效、只显示一次；日常请用密码登录。</p><form method=\"post\" action=\"/admin/members/token\"><input type=\"hidden\" name=\"csrf\" value=\"{form_token}\"><input type=\"hidden\" name=\"member_id\" value=\"{member}\"><button type=\"submit\">签发令牌</button></form></section>"
                ));
            }
            let selected = |value: &str| {
                if status.as_str() == value {
                    " selected"
                } else {
                    ""
                }
            };
            blocks.push_str(&format!(
                "<section class=\"member-block\"><h3>成员状态</h3><form method=\"post\" action=\"/admin/members/status\"><input type=\"hidden\" name=\"csrf\" value=\"{form_token}\"><input type=\"hidden\" name=\"member_id\" value=\"{member}\"><label>新状态<select name=\"employment_status\"><option value=\"active\"{}>在职</option><option value=\"suspended\"{}>停用</option><option value=\"departed\"{}>离职</option></select></label><label>原因<input name=\"reason\" maxlength=\"1000\" required placeholder=\"例如：离职交接完成\"></label><button type=\"submit\">更新状态</button></form></section>",
                selected("active"),
                selected("suspended"),
                selected("departed")
            ));
            for (assignment_id, _, position, unit, starts) in
                assignments.iter().filter(|a| a.1 == *member_id)
            {
                blocks.push_str(&format!(
                    "<section class=\"member-block\"><h3>结束任职</h3><form method=\"post\" action=\"/admin/members/assignment/end\"><input type=\"hidden\" name=\"csrf\" value=\"{form_token}\"><input type=\"hidden\" name=\"assignment_id\" value=\"{assignment}\"><p class=\"meta\">{} · {}（{} 起）</p><label>原因<input name=\"reason\" maxlength=\"1000\" required placeholder=\"例如：调岗到财务部\"></label><button type=\"submit\">结束任职</button></form></section>",
                    escape_text(position),
                    escape_text(unit),
                    escape_text(starts),
                    assignment = escape_text(assignment_id)
                ));
            }
            panel = format!(
                "<tr class=\"member-panel\"><td colspan=\"5\"><div class=\"member-panel-body\">{blocks}</div></td></tr>"
            );
        }
        content.push_str(&format!(
            "<tr class=\"member-row\"><td><span class=\"member-who\"><strong>{name}</strong><span class=\"member-code\">{code}</span></span></td><td>{title}</td><td>{org}</td><td><span class=\"member-state is-{status}\">{state}</span></td>{ops_wrap}</tr>{panel}",
            name = escape_text(name),
            code = escape_text(code.as_deref().unwrap_or("—")),
            title = escape_text(if title.is_empty() { "未安排" } else { title.as_str() }),
            org = escape_text(if org.is_empty() { "—" } else { org.as_str() }),
            status = escape_text(status),
            ops_wrap = if can_manage { format!("<td class=\"member-ops\">{ops}</td>") } else { String::new() }
        ));
    }
    content.push_str("</tbody></table>");
    // 用会话能力而不是只凭 grant 重算：这里还带着顶栏要显示的姓名与岗位名。
    let caps = super::shell::caps(&pool, token).await;
    private(Html(super::shell::page_caps(
        "成员",
        &super::shell::rails("/admin/members"),
        &super::shell::member_tabs("/admin/members"),
        &[],
        &content,
        &caps,
    )))
}

pub(super) async fn invitations_page(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/admin/invitations");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/admin/invitations");
    };
    if !admin.can("workforce.members", "manage") && !admin.can("workforce.assignments", "manage") {
        return denied(
            "邀请成员需要 workforce.members/manage 或 workforce.assignments/manage 权限。",
        );
    }
    let vacancies: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT p.position_id::text, p.position_code, p.title
           FROM oams.positions p
          WHERE p.status = 'active'
            AND NOT EXISTS (
              SELECT 1 FROM oams.position_assignments a
               WHERE a.position_id = p.position_id AND a.assignment_type = 'primary'
                 AND a.status IN ('active', 'scheduled')
                 AND a.starts_at <= now() AND (a.ends_at IS NULL OR now() < a.ends_at))
          ORDER BY p.position_code",
    )
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let invitations: Vec<(String, String, String, String, String)> = sqlx::query_as(
        "SELECT i.invitation_id::text, COALESCE(p.title, ''), COALESCE(o.name, ''), COALESCE(i.note, ''),
                to_char(i.expires_at AT TIME ZONE 'Asia/Shanghai', 'MM-DD HH24:MI')
           FROM oams.member_invitations i
           LEFT JOIN oams.positions p ON p.position_id = i.position_id
           LEFT JOIN oams.org_units o ON o.org_unit_id = p.org_unit_id
          WHERE i.used_at IS NULL AND i.revoked_at IS NULL AND i.expires_at > now()
          ORDER BY i.created_at DESC",
    )
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let heading = super::shell::back_title("邀请", "/admin/members", "返回成员");
    let mut content = heading;
    // 邀请只负责把人加进来；岗位是可选项：选了就按岗位落座，不选就先成为没有岗位的成员。
    let mut positions = String::new();
    if vacancies.is_empty() {
        positions.push_str("<option value=\"\">不指定岗位（先加入成员目录）</option>");
    } else {
        positions.push_str("<optgroup label=\"空缺岗位（可选）\">");
        for (id, code, title) in &vacancies {
            positions.push_str(&format!(
                "<option value=\"{}\">{code} · {}</option>",
                escape_text(id),
                escape_text(title)
            ));
        }
        positions.push_str("</optgroup>");
    }
    let vacancy_note = if vacancies.is_empty() {
        "当前没有空缺岗位，可以直接不指定岗位邀请。"
    } else {
        ""
    };
    content.push_str(&format!(
        "<form method=\"post\" action=\"/admin/invitations\" class=\"card\"><input type=\"hidden\" name=\"csrf\" value=\"{}\" ><h2>邀请成员</h2><p class=\"sub\">生成一次性邀请链接，受邀人自己填账号、姓名和密码加入。指定岗位时，部门和权限跟着岗位走；不指定时，对方先加入成员目录，之后再在「成员」里安排岗位，或在「权限」里直接授权。{vacancy_note}链接和邀请码只显示一次。</p><label>岗位（可选）<select name=\"position_id\"><option value=\"\">不指定岗位（先加入成员目录）</option>{positions}</select></label><label>有效期<select name=\"days\"><option value=\"1\">1 天</option><option value=\"7\" selected>7 天</option><option value=\"30\">30 天</option></select></label><label>备注<input name=\"note\" maxlength=\"120\" placeholder=\"例如：财务部新同事\"></label><button type=\"submit\">生成邀请</button></form>",
        csrf(token, MEMBER_FORM)
    ));
    if invitations.is_empty() {
        content.push_str("<section class=\"card\"><h2>有效邀请</h2><p class=\"sub\">现在没有待使用的邀请。</p></section>");
    } else {
        content.push_str("<section class=\"card\"><h2>有效邀请</h2><table class=\"wh-table\"><thead><tr><th>岗位</th><th>部门</th><th>备注</th><th>到期</th><th></th></tr></thead><tbody>");
        for (id, title, org, note, expires) in &invitations {
            content.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td><form method=\"post\" action=\"/admin/invitations/{}/revoke\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><button type=\"submit\">撤销</button></form></td></tr>",
                escape_text(if title.is_empty() { "未指定（加入后安排）" } else { title }),
                escape_text(if org.is_empty() { "—" } else { org }),
                escape_text(if note.is_empty() { "—" } else { note }),
                escape_text(expires),
                escape_text(id),
                csrf(token, MEMBER_FORM)
            ));
        }
        content.push_str("</tbody></table></section>");
    }
    // 用会话能力而不是只凭 grant 重算：这里还带着顶栏要显示的姓名与岗位名。
    let caps = super::shell::caps(&pool, token).await;
    private(Html(super::shell::page_caps(
        "邀请",
        &super::shell::rails("/admin/invitations"),
        &super::shell::member_tabs("/admin/invitations"),
        &[],
        &content,
        &caps,
    )))
}

pub(super) async fn members_create(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/admin/members");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/admin/members");
    };
    if !admin.can("workforce.members", "manage") {
        return denied("新建成员需要 workforce.members/manage 权限。");
    }
    if form_value(&pairs, "csrf") != csrf(token, MEMBER_FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let name = form_value(&pairs, "display_name");
    if name.is_empty() {
        return private(StatusCode::BAD_REQUEST);
    }
    let status = match form_value(&pairs, "employment_status") {
        "pending" => "pending",
        "suspended" => "suspended",
        _ => "active",
    };
    let created: Option<String> = sqlx::query_scalar(
        "INSERT INTO oams.workforce_members (username, display_name, employment_status)
         VALUES (NULLIF($1, ''), $2, $3) RETURNING member_id::text",
    )
    .bind(form_value(&pairs, "username"))
    .bind(name)
    .bind(status)
    .fetch_optional(&pool)
    .await
    .unwrap_or(None);
    let Some(created) = created else {
        return private(Redirect::to("/admin/members?error=duplicate"));
    };
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events (actor_member_id, event_type, subject_type, subject_id, reason) VALUES ($1::text::uuid, 'member.created', 'workforce_member', $2::text::uuid, $3)",
    )
    .bind(&admin.member)
    .bind(&created)
    .bind(format!("新建了成员「{name}」"))
    .execute(&pool)
    .await;
    private(Redirect::to("/admin/members?created=1"))
}

pub(super) async fn assignments_create(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/admin/members");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/admin/members");
    };
    if !admin.can("workforce.assignments", "manage") {
        return denied("安排任职需要 workforce.assignments/manage 权限。");
    }
    if form_value(&pairs, "csrf") != csrf(token, MEMBER_FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let reason = form_value(&pairs, "reason");
    let created: Option<String> = sqlx::query_scalar(
        "INSERT INTO oams.position_assignments
           (member_id, position_id, assignment_type, status, starts_at, reason, created_by)
         VALUES ($1::text::uuid, $2::text::uuid, 'primary', 'active', now(), $3, $4::text::uuid)
         RETURNING assignment_id::text",
    )
    .bind(form_value(&pairs, "member_id"))
    .bind(form_value(&pairs, "position_id"))
    .bind(if reason.is_empty() {
        "组织管理页面安排"
    } else {
        reason
    })
    .bind(&admin.member)
    .fetch_optional(&pool)
    .await
    .unwrap_or(None);
    let Some(created) = created else {
        return private(StatusCode::BAD_REQUEST);
    };
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events (actor_member_id, event_type, subject_type, subject_id, reason) VALUES ($1::text::uuid, 'assignment.created', 'position_assignment', $2::text::uuid, '安排了任职')",
    )
    .bind(&admin.member)
    .bind(&created)
    .execute(&pool)
    .await;
    private(Redirect::to("/admin/members?assigned=1"))
}

pub(super) async fn member_token(
    State(pool): State<PgPool>,
    axum::extract::Path(member_id): axum::extract::Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    issue_token(&pool, &headers, &body, Some(member_id)).await
}

pub(super) async fn member_token_form(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    issue_token(&pool, &headers, &body, None).await
}

async fn issue_token(
    pool: &PgPool,
    headers: &HeaderMap,
    body: &axum::body::Bytes,
    provided: Option<String>,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(body).into_owned().collect();
    let Some(token) = super::session::cookie(headers) else {
        return login_redirect("/admin/members");
    };
    let Some(admin) = admin(pool, token).await else {
        return login_redirect("/admin/members");
    };
    if !admin.can("workforce.members", "manage") {
        return denied("签发登录令牌需要 workforce.members/manage 权限。");
    }
    let member_id = provided.unwrap_or_else(|| form_value(&pairs, "member_id").to_owned());
    if form_value(&pairs, "csrf") != csrf(token, MEMBER_FORM)
        || !super::pages::canonical_uuid(&member_id)
    {
        return private(StatusCode::FORBIDDEN);
    }
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let issued = URL_SAFE_NO_PAD.encode(bytes);
    let created: Option<String> = sqlx::query_scalar(
        "INSERT INTO oams.workforce_sessions (member_id, token_digest, token_version, expires_at, auth_provider)
         SELECT m.member_id, $2, m.token_version, now() + interval '8 hours', 'administrator-issued'
         FROM oams.workforce_members m
         WHERE m.member_id = $1::text::uuid AND m.employment_status = 'active'
         RETURNING session_id::text",
    )
    .bind(&member_id)
    .bind(super::session::digest(&issued))
    .fetch_optional(pool)
    .await
    .unwrap_or(None);
    let Some(session) = created else {
        return private(Redirect::to("/admin/members?error=token"));
    };
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events (actor_member_id, event_type, subject_type, subject_id, reason, metadata)
         VALUES ($1::text::uuid, 'session.issued', 'member', $2::text::uuid, '由组织管理页面签发了应急登录会话', $3::jsonb)",
    )
    .bind(&admin.member)
    .bind(&member_id)
    .bind(serde_json::json!({"session_id": session}).to_string())
    .execute(pool)
    .await;
    let base =
        std::env::var("OAMS_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:18947".to_owned());
    let login = format!("{}/login?token={issued}", base.trim_end_matches('/'));
    // 用会话能力而不是只凭 grant 重算：这里还带着顶栏要显示的姓名与岗位名。
    let caps = super::shell::caps(pool, token).await;
    let heading = super::shell::back_title("已签发应急登录令牌", "/admin/members", "回到成员");
    private(Html(super::shell::page_caps(
        "登录令牌",
        &super::shell::rails("/admin/members"),
        &super::shell::member_tabs("/admin/members"),
        &[],
        &format!(
            "{heading}<p class=\"sub\">这串令牌只显示这一次；8 小时后失效。日常登录请让成员用密码。</p><p><a href=\"{0}\">打开登录链接</a></p><textarea readonly rows=\"2\" style=\"width:100%\">{0}</textarea>",
            escape_text(&login)
        ),
        &caps,
    )))
}

pub(super) async fn invitations_create(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/admin/members");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/admin/members");
    };
    if !admin.can("workforce.members", "manage") && !admin.can("workforce.assignments", "manage") {
        return denied(
            "邀请成员需要 workforce.members/manage 或 workforce.assignments/manage 权限。",
        );
    }
    if form_value(&pairs, "csrf") != csrf(token, MEMBER_FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let position = form_value(&pairs, "position_id");
    let has_position = !position.is_empty();
    if has_position && !super::pages::canonical_uuid(&position) {
        return private(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let days: i64 = form_value(&pairs, "days").parse().unwrap_or(7);
    let days = days.clamp(1, 30);
    if has_position {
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
        .bind(&position)
        .fetch_optional(&pool)
        .await
        .ok()
        .flatten();
        if vacant != Some(true) {
            let caps = super::shell::caps(&pool, token).await;
            let heading =
                super::shell::back_title("没有生成邀请", "/admin/invitations", "回到邀请");
            return private((
                StatusCode::UNPROCESSABLE_ENTITY,
                Html(super::shell::page_caps(
                    "邀请成员",
                    &super::shell::rails("/admin/members"),
                    &super::shell::member_tabs("/admin/members"),
                    &[],
                    &format!(
                        "{heading}<section class=\"card\"><p>这个岗位已经有在职的人，或者不存在。请换一个空缺岗位，或返回邀请页选择不指定岗位。</p></section>"
                    ),
                    &caps,
                )),
            ));
        }
    }
    use rand::RngCore;
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnpqrstuvwxyz23456789";
    let mut raw = [0u8; 12];
    rand::rng().fill_bytes(&mut raw);
    let code: String = raw
        .iter()
        .map(|byte| ALPHABET[*byte as usize % ALPHABET.len()] as char)
        .collect();
    let digest = super::session::digest(&code);
    let created: Option<String> = sqlx::query_scalar(
        "INSERT INTO oams.member_invitations (code_digest, position_id, note, expires_at, created_by)
         VALUES ($1, NULLIF($2, '')::text::uuid, NULLIF($3, ''), now() + ($4 || ' days')::interval, $5::text::uuid)
         RETURNING invitation_id::text",
    )
    .bind(&digest)
    .bind(position)
    .bind(form_value(&pairs, "note"))
    .bind(days.to_string())
    .bind(&admin.member)
    .fetch_optional(&pool)
    .await
    .unwrap_or(None);
    let Some(id) = created else {
        return private(StatusCode::BAD_REQUEST);
    };
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events (actor_member_id, event_type, subject_type, subject_id, reason)
         VALUES ($1::text::uuid, 'invitation.created', 'member_invitation', $2::text::uuid, $3)",
    )
    .bind(&admin.member)
    .bind(&id)
    .bind(format!("生成了 {days} 天有效的团队邀请"))
    .execute(&pool)
    .await;
    let base =
        std::env::var("OAMS_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:18947".to_owned());
    let link = format!("{}/join/{code}", base.trim_end_matches('/'));
    // 用会话能力而不是只凭 grant 重算：这里还带着顶栏要显示的姓名与岗位名。
    let caps = super::shell::caps(&pool, token).await;
    let heading = super::shell::back_title("已生成邀请", "/admin/invitations", "回到邀请");
    let seat_hint = if has_position {
        ""
    } else {
        "未指定岗位：对方加入后可在「成员」里安排岗位，或在「权限」里直接授权。"
    };
    private(Html(super::shell::page_caps(
        "邀请成员",
        &super::shell::rails("/admin/members"),
        &super::shell::member_tabs("/admin/members"),
        &[],
        &format!(
            "{heading}<p class=\"sub\">把链接或邀请码发给对方，只能使用一次；{days} 天后过期。这串内容只显示这一次。{seat_hint}</p><p><a href=\"{link}\">打开邀请链接</a></p><textarea readonly rows=\"2\" style=\"width:100%\">{link}</textarea><p class=\"sub\">邀请码：<strong>{code}</strong></p>",
            link = escape_text(&link),
            code = escape_text(&code)
        ),
        &caps,
    )))
}

pub(super) async fn invitation_revoke(
    State(pool): State<PgPool>,
    axum::extract::Path(id): axum::extract::Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/admin/members");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/admin/members");
    };
    if !admin.can("workforce.members", "manage") && !admin.can("workforce.assignments", "manage") {
        return denied(
            "撤销邀请需要 workforce.members/manage 或 workforce.assignments/manage 权限。",
        );
    }
    if form_value(&pairs, "csrf") != csrf(token, MEMBER_FORM) || !super::pages::canonical_uuid(&id)
    {
        return private(StatusCode::FORBIDDEN);
    }
    let _ = sqlx::query(
        "UPDATE oams.member_invitations SET revoked_at = now()
          WHERE invitation_id = $1::text::uuid AND used_at IS NULL AND revoked_at IS NULL",
    )
    .bind(&id)
    .execute(&pool)
    .await;
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events (actor_member_id, event_type, subject_type, subject_id, reason)
         VALUES ($1::text::uuid, 'invitation.revoked', 'member_invitation', $2::text::uuid, '撤销了团队邀请')",
    )
    .bind(&admin.member)
    .bind(&id)
    .execute(&pool)
    .await;
    private(Redirect::to("/admin/members"))
}

pub(super) async fn setup_page(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/setup");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/setup");
    };
    if !admin.can("workforce.org_units", "manage") {
        return denied("新建部门需要 workforce.org_units/manage 权限。");
    }
    let orgs: Vec<(String, String, String, String, Option<String>, String)> = sqlx::query_as(
        "SELECT org_unit_id::text, org_code, name, unit_type, parent_org_unit_id::text, status
           FROM oams.org_units ORDER BY (unit_type <> 'company'), org_code, name",
    )
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let mut options = String::new();
    for (id, code, name, _, _, status) in &orgs {
        if status != "active" {
            continue;
        }
        options.push_str(&format!(
            "<option value=\"{}\">{} · {}</option>",
            escape_text(id),
            escape_text(code),
            escape_text(name)
        ));
    }
    let mut children: std::collections::HashMap<Option<String>, Vec<usize>> =
        std::collections::HashMap::new();
    for (index, org) in orgs.iter().enumerate() {
        children.entry(org.4.clone()).or_default().push(index);
    }
    let mut rows = String::new();
    let mut visited = std::collections::HashSet::new();
    for (index, org) in orgs.iter().enumerate() {
        if org.4.is_none() {
            push_org_tree(&orgs, &children, index, 0, &mut rows, &mut visited);
        }
    }
    // 上级指向已不存在部门的孤儿行也要列出来，不能从组织页消失。
    for index in 0..orgs.len() {
        if !visited.contains(&index) {
            push_org_tree(&orgs, &children, index, 0, &mut rows, &mut visited);
        }
    }
    let heading = "<h1>组织</h1>";
    let content = format!(
        "{heading}<p class=\"sub\">新建部门后，再到「成员」「岗位」里安排人。目录同步来的部门按上下级缩进显示，停用的部门保留在列表里。</p><form method=\"post\" action=\"/setup/org-units\" class=\"card\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><h2>新建部门</h2><label>部门编号<input name=\"org_code\" maxlength=\"40\" required></label><label>名称<input name=\"name\" maxlength=\"80\" required></label><label>上级<select name=\"parent_org_unit_id\"><option value=\"\">（无）</option>{options}</select></label><label>类型<select name=\"unit_type\"><option value=\"department\">部门</option><option value=\"team\">小组</option></select></label><button type=\"submit\">新建</button></form><table class=\"wh-table\"><thead><tr><th>编号</th><th>名称</th><th>类型</th><th>状态</th><th>图标</th></tr></thead><tbody>{rows}</tbody></table>",
        csrf(token, ORG_FORM)
    );
    // 用会话能力而不是只凭 grant 重算：这里还带着顶栏要显示的姓名与岗位名。
    let caps = super::shell::caps(&pool, token).await;
    private(Html(super::shell::page_caps(
        "组织",
        &super::shell::rails("/setup"),
        &super::shell::org_tabs("/setup"),
        &[],
        &content,
        &caps,
    )))
}

fn push_org_tree(
    orgs: &[(String, String, String, String, Option<String>, String)],
    children: &std::collections::HashMap<Option<String>, Vec<usize>>,
    index: usize,
    depth: usize,
    rows: &mut String,
    visited: &mut std::collections::HashSet<usize>,
) {
    if index >= orgs.len() || !visited.insert(index) {
        return;
    }
    let (id, code, name, kind, _, status) = &orgs[index];
    let label = match kind.as_str() {
        "company" => "公司",
        "team" | "group" => "小组",
        _ => "部门",
    };
    let state = if status == "active" {
        "启用中"
    } else {
        "已停用"
    };
    let prefix = if depth == 0 {
        String::new()
    } else {
        format!("{}└ ", "　".repeat(depth - 1))
    };
    let icon = if status == "active" {
        format!(
            "<a class=\"link\" href=\"/setup/icons/{}\">换图标</a>",
            escape_text(id)
        )
    } else {
        "—".to_owned()
    };
    rows.push_str(&format!(
        "<tr><td>{}</td><td>{}{}</td><td>{label}</td><td>{state}</td><td>{icon}</td></tr>",
        escape_text(code),
        prefix,
        escape_text(name)
    ));
    if let Some(kids) = children.get(&Some(id.clone())) {
        for kid in kids {
            push_org_tree(orgs, children, *kid, depth + 1, rows, visited);
        }
    }
}

pub(super) async fn org_icon_page(
    State(pool): State<PgPool>,
    axum::extract::Path(org): axum::extract::Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/setup");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/setup");
    };
    if !admin.can("workforce.org_units", "manage") {
        return denied("换图标需要 workforce.org_units/manage 权限。");
    }
    let row: Option<(String, Option<String>)> = sqlx::query_as(
        "SELECT name, icon_key FROM oams.org_units WHERE org_unit_id=$1::text::uuid AND status='active'",
    )
    .bind(&org)
    .fetch_optional(&pool)
    .await
    .unwrap_or(None);
    let Some((name, current)) = row else {
        return private(StatusCode::NOT_FOUND);
    };
    let current = current.unwrap_or_else(|| "files".to_owned());
    let mut cells = String::new();
    for (key, label) in ICON_CHOICES {
        let class = if *key == current {
            "icon-cell on"
        } else {
            "icon-cell"
        };
        cells.push_str(&format!(
            "<form method=\"post\" action=\"/setup/icons/{org}\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"icon\" value=\"{key}\"><button type=\"submit\" class=\"{class}\" title=\"{label}\" aria-label=\"{label}\"{}><svg viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.6\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">{}</svg></button></form>",
            csrf(token, ORG_ICON_FORM),
            if *key == current { " aria-pressed=\"true\"" } else { "" },
            super::shell::icon_svg(key)
        ));
    }
    let heading = super::shell::back_title(
        &format!("换图标 · {}", escape_text(&name)),
        "/setup",
        "返回组织",
    );
    let content = format!(
        "<div class=\"pagehead\"><div>{heading}<p class=\"sub\">图标显示在「部门页面」的分组上，也用于区分各部门。</p></div></div><div class=\"card\"><div class=\"icon-groups\">{cells}</div></div>"
    );
    // 用会话能力而不是只凭 grant 重算：这里还带着顶栏要显示的姓名与岗位名。
    let caps = super::shell::caps(&pool, token).await;
    private(Html(super::shell::page_caps(
        "换图标",
        &super::shell::rails("/setup"),
        &super::shell::org_tabs("/setup"),
        &[],
        &content,
        &caps,
    )))
}

pub(super) async fn org_icon_save(
    State(pool): State<PgPool>,
    axum::extract::Path(org): axum::extract::Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/setup");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/setup");
    };
    if !admin.can("workforce.org_units", "manage") {
        return denied("换图标需要 workforce.org_units/manage 权限。");
    }
    if form_value(&pairs, "csrf") != csrf(token, ORG_ICON_FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let icon = form_value(&pairs, "icon");
    if !ICON_CHOICES.iter().any(|(key, _)| *key == icon) {
        return private(Redirect::to(&format!("/setup/icons/{org}?error=icon")));
    }
    let updated = sqlx::query("UPDATE oams.org_units SET icon_key=$2 WHERE org_unit_id=$1::text::uuid AND status='active'")
        .bind(&org)
        .bind(icon)
        .execute(&pool)
        .await
        .map(|done| done.rows_affected())
        .unwrap_or(0);
    if updated == 0 {
        return private(StatusCode::NOT_FOUND);
    }
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events (actor_member_id, event_type, subject_type, subject_id, reason) VALUES ($1::text::uuid, 'org_unit.icon_changed', 'org_unit', $2::text::uuid, $3)",
    )
    .bind(&admin.member)
    .bind(&org)
    .bind(format!("把部门图标换成了「{icon}」"))
    .execute(&pool)
    .await;
    private(Redirect::to("/setup?saved=icon"))
}

pub(super) async fn org_create(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/setup");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/setup");
    };
    if !admin.can("workforce.org_units", "manage") {
        return denied("新建部门需要 workforce.org_units/manage 权限。");
    }
    if form_value(&pairs, "csrf") != csrf(token, ORG_FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let kind = if form_value(&pairs, "unit_type") == "team" {
        "team"
    } else {
        "department"
    };
    let created: Option<String> = sqlx::query_scalar(
        "INSERT INTO oams.org_units (org_code, name, parent_org_unit_id, unit_type)
         VALUES ($1, $2, NULLIF($3, '')::text::uuid, $4) RETURNING org_unit_id::text",
    )
    .bind(form_value(&pairs, "org_code"))
    .bind(form_value(&pairs, "name"))
    .bind(form_value(&pairs, "parent_org_unit_id"))
    .bind(kind)
    .fetch_optional(&pool)
    .await
    .unwrap_or(None);
    let Some(created) = created else {
        return private(Redirect::to("/setup?error=duplicate"));
    };
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events (actor_member_id, event_type, subject_type, subject_id, reason) VALUES ($1::text::uuid, 'org_unit.created', 'org_unit', $2::text::uuid, $3)",
    )
    .bind(&admin.member)
    .bind(&created)
    .bind(format!("新建了部门「{}」", form_value(&pairs, "name")))
    .execute(&pool)
    .await;
    private(Redirect::to("/setup?created=1"))
}

pub(super) async fn app_status(
    State(pool): State<PgPool>,
    axum::extract::Path(app_id): axum::extract::Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/admin/grants");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/admin/grants");
    };
    if !admin.company {
        return denied("只有公司级管理员能改应用状态。");
    }
    if form_value(&pairs, "csrf") != csrf(token, APP_FORM) || !super::pages::canonical_uuid(&app_id)
    {
        return private(StatusCode::FORBIDDEN);
    }
    let status = if form_value(&pairs, "status") == "disabled" {
        "disabled"
    } else {
        "active"
    };
    let reason = form_value(&pairs, "reason");
    if reason.is_empty() {
        return private(Redirect::to("/apps?app_error=reason"));
    }
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let app: Option<(String, String)> = sqlx::query_as(
        "SELECT name, status FROM oams.connected_apps WHERE app_id = $1::text::uuid FOR UPDATE",
    )
    .bind(&app_id)
    .fetch_optional(&mut *tx)
    .await
    .unwrap_or(None);
    let Some((name, previous)) = app else {
        return private(StatusCode::NOT_FOUND);
    };
    let mut revoked = 0i64;
    if status == "disabled" {
        revoked = sqlx::query(
            "UPDATE oams.workforce_sessions SET revoked_at = now()
             WHERE auth_provider = 'connected-app:' || $1 AND revoked_at IS NULL",
        )
        .bind(&app_id)
        .execute(&mut *tx)
        .await
        .map(|done| done.rows_affected() as i64)
        .unwrap_or(0);
    }
    match sqlx::query("UPDATE oams.connected_apps SET status = $1 WHERE app_id = $2::text::uuid")
        .bind(status)
        .bind(&app_id)
        .execute(&mut *tx)
        .await
    {
        Ok(_) => {}
        Err(error) => eprintln!("app status update failed: {error}"),
    }
    let event = if status == "disabled" {
        "app.status.disabled"
    } else {
        "app.status.enabled"
    };
    let verb = if status == "disabled" {
        "停用"
    } else {
        "启用"
    };
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
         VALUES ($1::text::uuid, $2, 'connected_app', $3::text::uuid, $4, $5::jsonb)",
    )
    .bind(&admin.member)
    .bind(event)
    .bind(&app_id)
    .bind(format!("{verb}应用「{name}」。理由：{reason}"))
    .bind(serde_json::json!({"status": status, "previous_status": previous, "sessions_revoked": revoked}).to_string())
    .execute(&mut *tx)
    .await;
    let _ = tx.commit().await;
    private(Redirect::to("/apps?app_changed=1"))
}

pub(super) async fn settings(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    // 「设置」是顶栏的一级栏目，本身不再是一张入口页：进来直接落在组织与成员。
    let _ = (&pool, &headers);
    private(Redirect::to("/admin/members"))
}
