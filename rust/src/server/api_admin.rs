//! 管理面 JSON 写接口（P1）：成员、岗位、任职、部门、授权、应用启停、工作项修改。
//!
//! 这些出口只接受本人会话（Bearer），不接受接入应用代办组织管理；权限与网页
//! 管理页共用同一套 grant 判据，写操作与审计在同一事务里。

use super::admin::{Admin, admin};
use super::pages::{API_MEMBER, GRANT_CONTEXT, canonical_uuid};
use super::session::{bearer, digest, private};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;

type ApiResult<T> = Result<T, Box<Response>>;

fn unauthorized(detail: &str) -> Response {
    private((
        StatusCode::UNAUTHORIZED,
        [(axum::http::header::WWW_AUTHENTICATE, "Bearer")],
        Json(json!({"detail": detail})),
    ))
}

fn error(status: StatusCode, detail: &str) -> Response {
    private((status, Json(json!({"detail": detail}))))
}

async fn guard(
    pool: &PgPool,
    headers: &HeaderMap,
    resource: &str,
    action: &str,
) -> ApiResult<(Admin, String)> {
    let Some(token) = bearer(headers) else {
        return Err(Box::new(unauthorized("Bearer session required")));
    };
    let Some(admin) = admin(pool, token).await else {
        return Err(Box::new(unauthorized("Invalid or expired session")));
    };
    if !admin.company && !admin.can(resource, action) {
        return Err(Box::new(error(StatusCode::FORBIDDEN, "缺少所需权限")));
    }
    Ok((admin, token.to_owned()))
}

fn nonempty(value: &str) -> bool {
    !value.trim().is_empty()
}

#[derive(Deserialize)]
pub(super) struct MemberInput {
    employee_code: Option<String>,
    username: Option<String>,
    display_name: String,
    joined_at: Option<String>,
}

pub(super) async fn create_member(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    Json(input): Json<MemberInput>,
) -> Response {
    let (admin, _) = match guard(&pool, &headers, "workforce.members", "manage").await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    let name = input.display_name.trim();
    if !nonempty(name) {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "display_name 不能为空");
    }
    let login = input
        .username
        .as_deref()
        .or(input.employee_code.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if login.is_none() {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "employee_code 或 username 至少填一个",
        );
    }
    let row = sqlx::query_as::<_, (String, String, String, Option<String>)>(
        "INSERT INTO oams.workforce_members
            (employee_code, username, display_name, joined_at, employment_status)
         VALUES (NULLIF($1, ''), NULLIF($2, ''), $3, $4::date, 'active')
         RETURNING member_id::text, COALESCE(username, employee_code), display_name, joined_at::text",
    )
    .bind(input.employee_code.as_deref().unwrap_or(""))
    .bind(input.username.as_deref().unwrap_or(""))
    .bind(name)
    .bind(input.joined_at)
    .fetch_optional(&pool)
    .await;
    let row = match row {
        Ok(Some(row)) => row,
        Ok(None) => return private(StatusCode::INTERNAL_SERVER_ERROR),
        Err(sqlx::Error::Database(db_error)) if db_error.is_unique_violation() => {
            return error(StatusCode::CONFLICT, "账号已存在");
        }
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let after =
        json!({"member_id": row.0, "username": row.1, "display_name": row.2, "joined_at": row.3});
    if sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
         VALUES ($1::text::uuid, 'member.created', 'member', $2::text::uuid, $3, $4::jsonb)",
    )
    .bind(&admin.member)
    .bind(&row.0)
    .bind(format!("通过管理接口新建了成员「{}」", row.2))
    .bind(after.to_string())
    .execute(&pool)
    .await
    .is_err()
    {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    private((StatusCode::CREATED, Json(after)))
}

#[derive(Deserialize)]
pub(super) struct PositionInput {
    position_code: String,
    title: String,
    org_unit_id: String,
}

pub(super) async fn create_position(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    Json(input): Json<PositionInput>,
) -> Response {
    let (admin, _) = match guard(&pool, &headers, "workforce.positions", "manage").await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    if !canonical_uuid(&input.org_unit_id) {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "org_unit_id 无效");
    }
    if !nonempty(&input.position_code) || !nonempty(&input.title) {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "岗位编号与名称必填");
    }
    let row = sqlx::query_as::<_, (String, String, String, String, String)>(
        "INSERT INTO oams.positions (position_code, title, org_unit_id)
         SELECT $1, $2, $3::text::uuid
          WHERE EXISTS (SELECT 1 FROM oams.org_units WHERE org_unit_id = $3::text::uuid)
         RETURNING position_id::text, position_code, title, org_unit_id::text, status",
    )
    .bind(input.position_code.trim())
    .bind(input.title.trim())
    .bind(&input.org_unit_id)
    .fetch_optional(&pool)
    .await;
    let row = match row {
        Ok(Some(row)) => row,
        Ok(None) => return error(StatusCode::UNPROCESSABLE_ENTITY, "部门不存在"),
        Err(sqlx::Error::Database(db_error)) if db_error.is_unique_violation() => {
            return error(StatusCode::CONFLICT, "岗位编号已存在");
        }
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let after = json!({"position_id": row.0, "position_code": row.1, "title": row.2, "org_unit_id": row.3, "status": row.4});
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
         VALUES ($1::text::uuid, 'position.created', 'position', $2::text::uuid, $3, $4::jsonb)",
    )
    .bind(&admin.member)
    .bind(&row.0)
    .bind(format!("通过管理接口新建了岗位「{}」", row.2))
    .bind(after.to_string())
    .execute(&pool)
    .await;
    private((StatusCode::CREATED, Json(after)))
}

#[derive(Deserialize)]
pub(super) struct OrgInput {
    org_code: String,
    name: String,
    parent_org_unit_id: Option<String>,
    unit_type: Option<String>,
}

pub(super) async fn create_org_unit(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    Json(input): Json<OrgInput>,
) -> Response {
    let (admin, _) = match guard(&pool, &headers, "workforce.org_units", "manage").await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    if !nonempty(&input.org_code) || !nonempty(&input.name) {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "部门编号与名称必填");
    }
    let unit_type = match input.unit_type.as_deref().unwrap_or("department") {
        value @ ("company" | "department" | "team" | "group") => value,
        _ => return error(StatusCode::UNPROCESSABLE_ENTITY, "unit_type 无效"),
    };
    if let Some(parent) = input.parent_org_unit_id.as_deref()
        && !canonical_uuid(parent)
    {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "上级部门编号无效");
    }
    let row = sqlx::query_as::<_, (String, String, String, String)>(
        "INSERT INTO oams.org_units (org_code, name, parent_org_unit_id, unit_type)
         VALUES ($1, $2, NULLIF($3, '')::text::uuid, $4)
         RETURNING org_unit_id::text, org_code, name, unit_type",
    )
    .bind(input.org_code.trim())
    .bind(input.name.trim())
    .bind(input.parent_org_unit_id.as_deref().unwrap_or(""))
    .bind(unit_type)
    .fetch_optional(&pool)
    .await;
    let row = match row {
        Ok(Some(row)) => row,
        Ok(None) => return private(StatusCode::INTERNAL_SERVER_ERROR),
        Err(sqlx::Error::Database(db_error)) if db_error.is_unique_violation() => {
            return error(StatusCode::CONFLICT, "部门编号已存在");
        }
        Err(sqlx::Error::Database(db_error)) if db_error.is_foreign_key_violation() => {
            return error(StatusCode::UNPROCESSABLE_ENTITY, "上级部门不存在");
        }
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let after = json!({"org_unit_id": row.0, "org_code": row.1, "name": row.2, "unit_type": row.3});
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
         VALUES ($1::text::uuid, 'org_unit.created', 'org_unit', $2::text::uuid, $3, $4::jsonb)",
    )
    .bind(&admin.member)
    .bind(&row.0)
    .bind(format!("通过管理接口新建了部门「{}」", row.2))
    .bind(after.to_string())
    .execute(&pool)
    .await;
    private((StatusCode::CREATED, Json(after)))
}

#[derive(Deserialize)]
pub(super) struct AssignmentInput {
    member_id: String,
    position_id: String,
    assignment_type: Option<String>,
    starts_at: String,
    ends_at: Option<String>,
    reason: String,
}

pub(super) async fn create_assignment(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    Json(input): Json<AssignmentInput>,
) -> Response {
    let (admin, _) = match guard(&pool, &headers, "workforce.assignments", "manage").await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    if !canonical_uuid(&input.member_id) || !canonical_uuid(&input.position_id) {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "成员或岗位编号无效");
    }
    if !nonempty(&input.reason) {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "reason 必填");
    }
    let kind = match input.assignment_type.as_deref().unwrap_or("primary") {
        value @ ("primary" | "concurrent" | "acting") => value,
        _ => return error(StatusCode::UNPROCESSABLE_ENTITY, "assignment_type 无效"),
    };
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let eligibility = sqlx::query_as::<_, (String, String)>(
        "SELECT m.employment_status, p.status
           FROM oams.workforce_members m CROSS JOIN oams.positions p
          WHERE m.member_id = $1::text::uuid AND p.position_id = $2::text::uuid",
    )
    .bind(&input.member_id)
    .bind(&input.position_id)
    .fetch_optional(&mut *tx)
    .await;
    match eligibility {
        Ok(Some((member, position))) if member == "active" && position == "active" => {}
        Ok(Some(_)) => return error(StatusCode::CONFLICT, "成员和岗位都必须是在用状态"),
        Ok(None) => return error(StatusCode::UNPROCESSABLE_ENTITY, "成员或岗位不存在"),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    }
    let row = sqlx::query_as::<_, (String, String, String, String, Option<String>)>(
        "INSERT INTO oams.position_assignments
            (member_id, position_id, assignment_type, status, starts_at, ends_at,
             approved_by, approved_at, reason, created_by)
         VALUES ($1::text::uuid, $2::text::uuid, $3,
                 CASE WHEN $4::timestamptz <= now() THEN 'active' ELSE 'scheduled' END,
                 $4::timestamptz, NULLIF($5, '')::timestamptz, $6::text::uuid, now(), $7, $6::text::uuid)
         RETURNING assignment_id::text, member_id::text, position_id::text, status,
                   to_char(starts_at, 'YYYY-MM-DD HH24:MI')",
    )
    .bind(&input.member_id)
    .bind(&input.position_id)
    .bind(kind)
    .bind(input.starts_at.trim())
    .bind(input.ends_at.as_deref().unwrap_or(""))
    .bind(&admin.member)
    .bind(input.reason.trim())
    .fetch_optional(&mut *tx)
    .await;
    let row = match row {
        Ok(Some(row)) => row,
        Ok(None) => return private(StatusCode::INTERNAL_SERVER_ERROR),
        Err(sqlx::Error::Database(db_error)) if db_error.is_unique_violation() => {
            return error(StatusCode::CONFLICT, "任职与现有数据冲突");
        }
        Err(sqlx::Error::Database(db_error)) if db_error.code().as_deref() == Some("23P01") => {
            return error(
                StatusCode::CONFLICT,
                "该成员已有在用主岗，或该岗位已有在职者；先结束原任职",
            );
        }
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let _ = sqlx::query(
        "UPDATE oams.workforce_members SET token_version = token_version + 1, updated_at = now()
          WHERE member_id = $1::text::uuid",
    )
    .bind(&input.member_id)
    .execute(&mut *tx)
    .await;
    let _ = sqlx::query(
        "UPDATE oams.workforce_sessions SET revoked_at = now()
          WHERE member_id = $1::text::uuid AND revoked_at IS NULL",
    )
    .bind(&input.member_id)
    .execute(&mut *tx)
    .await;
    let after = json!({"assignment_id": row.0, "member_id": row.1, "position_id": row.2, "status": row.3, "starts_at": row.4});
    if sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
         VALUES ($1::text::uuid, 'assignment.created', 'assignment', $2::text::uuid, $3, $4::jsonb)",
    )
    .bind(&admin.member)
    .bind(&row.0)
    .bind(input.reason.trim())
    .bind(after.to_string())
    .execute(&mut *tx)
    .await
    .is_err()
        || tx.commit().await.is_err()
    {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    private((StatusCode::CREATED, Json(after)))
}

#[derive(Deserialize)]
pub(super) struct GrantInput {
    subject_type: String,
    position_id: Option<String>,
    member_id: Option<String>,
    resource: String,
    action: String,
    scope_type: String,
    scope_org_unit_id: Option<String>,
    scope_definition: Option<Value>,
    effect: Option<String>,
    valid_from: Option<String>,
    valid_until: Option<String>,
    reason: String,
}

pub(super) async fn create_grant(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    Json(input): Json<GrantInput>,
) -> Response {
    let (admin, _) = match guard(&pool, &headers, "workforce.grants", "manage").await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    if input.subject_type != "member" && input.subject_type != "position" {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "subject_type 无效");
    }
    let subject_id = if input.subject_type == "position" {
        input.position_id.clone()
    } else {
        input.member_id.clone()
    };
    let Some(subject_id) = subject_id.filter(|id| canonical_uuid(id)) else {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "主体编号无效");
    };
    if !nonempty(&input.resource) || !nonempty(&input.action) || !nonempty(&input.reason) {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "资源、动作和原因必填");
    }
    let effect = match input.effect.as_deref().unwrap_or("allow") {
        value @ ("allow" | "deny") => value,
        _ => return error(StatusCode::UNPROCESSABLE_ENTITY, "effect 无效"),
    };
    let scope_type = match input.scope_type.as_str() {
        value @ ("self_position" | "org_unit" | "selected_positions" | "company_aggregate"
        | "all") => value,
        _ => return error(StatusCode::UNPROCESSABLE_ENTITY, "scope_type 无效"),
    };
    if let Some(org) = input.scope_org_unit_id.as_deref()
        && !canonical_uuid(org)
    {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "scope_org_unit_id 无效");
    }
    let row = sqlx::query_as::<_, (String, String, String, String, String)>(
        "INSERT INTO oams.permission_grants
            (subject_type, position_id, member_id, resource, action, scope_type,
             scope_org_unit_id, scope_definition, effect, valid_from, valid_until,
             reason, approved_by, approved_at, created_by)
         VALUES ($1,
                 CASE WHEN $1 = 'position' THEN $2::text::uuid END,
                 CASE WHEN $1 = 'member' THEN $2::text::uuid END,
                 $3, $4, $5, NULLIF($6, '')::text::uuid, COALESCE($7::jsonb, '{}'::jsonb),
                 $8, COALESCE(NULLIF($9, '')::timestamptz, now()),
                 NULLIF($10, '')::timestamptz, $11, $12::text::uuid, now(), $12::text::uuid)
         RETURNING grant_id::text, subject_type, resource, action, scope_type",
    )
    .bind(&input.subject_type)
    .bind(&subject_id)
    .bind(&input.resource)
    .bind(&input.action)
    .bind(scope_type)
    .bind(input.scope_org_unit_id.as_deref().unwrap_or(""))
    .bind(input.scope_definition.as_ref().map(Value::to_string))
    .bind(effect)
    .bind(input.valid_from.as_deref().unwrap_or(""))
    .bind(input.valid_until.as_deref().unwrap_or(""))
    .bind(input.reason.trim())
    .bind(&admin.member)
    .fetch_optional(&pool)
    .await;
    let row = match row {
        Ok(Some(row)) => row,
        Ok(None) => return private(StatusCode::INTERNAL_SERVER_ERROR),
        Err(sqlx::Error::Database(db_error)) if db_error.is_foreign_key_violation() => {
            return error(StatusCode::UNPROCESSABLE_ENTITY, "主体或范围不存在");
        }
        Err(sqlx::Error::Database(db_error)) if db_error.code().as_deref() == Some("23514") => {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "成员授权必须填写 valid_until；org_unit 范围必须填 scope_org_unit_id",
            );
        }
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let after = json!({"grant_id": row.0, "subject_type": row.1, "resource": row.2, "action": row.3, "scope_type": row.4});
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
         VALUES ($1::text::uuid, 'grant.created', $2, $3::text::uuid, $4, $5::jsonb)",
    )
    .bind(&admin.member)
    .bind(&row.1)
    .bind(&subject_id)
    .bind(input.reason.trim())
    .bind(after.to_string())
    .execute(&pool)
    .await;
    private((StatusCode::CREATED, Json(after)))
}

#[derive(Deserialize, Default)]
pub(super) struct RevokeQuery {
    reason: Option<String>,
}

pub(super) async fn revoke_grant(
    State(pool): State<PgPool>,
    Path(grant_id): Path<String>,
    Query(query): Query<RevokeQuery>,
    headers: HeaderMap,
) -> Response {
    let (admin, _) = match guard(&pool, &headers, "workforce.grants", "manage").await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    if !canonical_uuid(&grant_id) {
        return error(StatusCode::NOT_FOUND, "授权不存在");
    }
    let reason = query.reason.unwrap_or_default();
    let reason = reason.trim();
    if reason.is_empty() {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "reason 必填");
    }
    let row = sqlx::query_as::<_, (String, String, Option<String>, Option<String>, String)>(
        "UPDATE oams.permission_grants
            SET revoked_at = now()
          WHERE grant_id = $1::text::uuid AND revoked_at IS NULL
          RETURNING grant_id::text, subject_type,
                    member_id::text, position_id::text, resource",
    )
    .bind(&grant_id)
    .fetch_optional(&pool)
    .await;
    let row = match row {
        Ok(Some(row)) => row,
        Ok(None) => return error(StatusCode::NOT_FOUND, "授权不存在或已收回"),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let subject = row.2.or(row.3).unwrap_or_default();
    let after =
        json!({"grant_id": row.0, "subject_type": row.1, "resource": row.4, "revoked_at": "now"});
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
         VALUES ($1::text::uuid, 'grant.revoked', 'permission_grant', $2::text::uuid, $3, $4::jsonb)",
    )
    .bind(&admin.member)
    .bind(&row.0)
    .bind(reason)
    .bind(after.to_string())
    .execute(&pool)
    .await;
    let _ = subject;
    private(Json(after))
}

#[derive(Deserialize)]
pub(super) struct AppStatusInput {
    status: String,
    reason: Option<String>,
}

pub(super) async fn app_status(
    State(pool): State<PgPool>,
    Path(app_id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<AppStatusInput>,
) -> Response {
    let (admin, _) = match guard(&pool, &headers, "workforce.grants", "manage").await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    if !admin.company {
        return error(StatusCode::FORBIDDEN, "只有公司管理员能启停应用");
    }
    if !canonical_uuid(&app_id) {
        return error(StatusCode::NOT_FOUND, "应用不存在");
    }
    let status = match input.status.as_str() {
        value @ ("active" | "disabled") => value,
        _ => {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "status 只能是 active 或 disabled",
            );
        }
    };
    let reason = input.reason.unwrap_or_default();
    let reason = reason.trim();
    if reason.is_empty() || reason.chars().count() > 500 {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "reason 必填，最多 500 字");
    }
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let prior = sqlx::query_as::<_, (String, String)>(
        "SELECT name, status FROM oams.connected_apps WHERE app_id = $1::text::uuid FOR UPDATE",
    )
    .bind(&app_id)
    .fetch_optional(&mut *tx)
    .await;
    let (name, previous) = match prior {
        Ok(Some(row)) => row,
        Ok(None) => return error(StatusCode::NOT_FOUND, "应用不存在"),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let changed = previous != status;
    let mut revoked = 0u64;
    if changed {
        if status == "disabled" {
            let killed = sqlx::query(
                "UPDATE oams.workforce_sessions SET revoked_at = now()
                  WHERE auth_provider = $1 AND revoked_at IS NULL",
            )
            .bind(format!("connected-app:{app_id}"))
            .execute(&mut *tx)
            .await
            .map(|done| done.rows_affected())
            .unwrap_or(0);
            revoked = killed;
        }
        let _ =
            sqlx::query("UPDATE oams.connected_apps SET status = $1 WHERE app_id = $2::text::uuid")
                .bind(status)
                .bind(&app_id)
                .execute(&mut *tx)
                .await;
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
        let after =
            json!({"status": status, "previous_status": previous, "sessions_revoked": revoked});
        let _ = sqlx::query(
            "INSERT INTO oams.workforce_audit_events
                (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
             VALUES ($1::text::uuid, $2, 'connected_app', $3::text::uuid, $4, $5::jsonb)",
        )
        .bind(&admin.member)
        .bind(event)
        .bind(&app_id)
        .bind(format!("{verb}应用「{name}」。理由：{reason}"))
        .bind(after.to_string())
        .execute(&mut *tx)
        .await;
    }
    if tx.commit().await.is_err() {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    private(Json(json!({
        "app_id": app_id, "name": name, "status": status,
        "previous_status": previous, "sessions_revoked": revoked,
        "changed": changed, "reason": reason,
    })))
}

#[derive(Deserialize)]
pub(super) struct WorkItemPatch {
    title: Option<String>,
    status: Option<String>,
    blocked_reason: Option<String>,
    needs_decision: Option<bool>,
}

pub(super) async fn update_work_item(
    State(pool): State<PgPool>,
    Path(work_item_id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<WorkItemPatch>,
) -> Response {
    let (admin, _) = match guard(&pool, &headers, "workforce.work_items", "manage").await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    if !canonical_uuid(&work_item_id) {
        return error(StatusCode::NOT_FOUND, "工作项不存在");
    }
    if input.title.is_none()
        && input.status.is_none()
        && input.blocked_reason.is_none()
        && input.needs_decision.is_none()
    {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "没有需要更新的字段");
    }
    if let Some(status) = input.status.as_deref()
        && !matches!(
            status,
            "planned" | "in_progress" | "blocked" | "done" | "cancelled"
        )
    {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "status 无效");
    }
    if let Some(title) = input.title.as_deref()
        && !nonempty(title)
    {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "标题不能为空");
    }
    let sql = format!(
        "{API_MEMBER}{GRANT_CONTEXT}
         SELECT w.title, w.status, w.blocked_reason, w.needs_decision,
                (EXISTS (SELECT 1 FROM company_admin)
                 OR w.org_unit_id IN (SELECT org_unit_id FROM department_scope)) AS allowed
           FROM oams.work_items w CROSS JOIN member m
          WHERE w.work_item_id = $2::text::uuid FOR UPDATE OF w"
    );
    let prior = sqlx::query_as::<_, (String, String, Option<String>, bool, bool)>(&sql)
        .bind(digest(&token_from(&headers)))
        .bind(&work_item_id)
        .fetch_optional(&pool)
        .await;
    let (prior_title, prior_status, prior_reason, prior_decision, allowed) = match prior {
        Ok(Some(row)) => row,
        Ok(None) => return error(StatusCode::NOT_FOUND, "工作项不存在"),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    if !allowed {
        return error(StatusCode::FORBIDDEN, "该工作项不在你的部门范围");
    }
    let status = input.status.unwrap_or(prior_status);
    let reason = input.blocked_reason.or(prior_reason);
    if status == "blocked" && reason.as_deref().map(str::trim).unwrap_or("").is_empty() {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "阻塞状态必须填写 blocked_reason",
        );
    }
    let title = input.title.unwrap_or(prior_title);
    let decision = input.needs_decision.unwrap_or(prior_decision);
    let row = sqlx::query_as::<_, (String, String, Option<String>, bool, Option<String>)>(
        "UPDATE oams.work_items
            SET title = $2, status = $3, blocked_reason = $4, needs_decision = $5, updated_at = now()
          WHERE work_item_id = $1::text::uuid
          RETURNING work_item_id::text, title, blocked_reason, needs_decision, status",
    )
    .bind(&work_item_id)
    .bind(&title)
    .bind(&status)
    .bind(&reason)
    .bind(decision)
    .fetch_one(&pool)
    .await;
    let row = match row {
        Ok(row) => row,
        Err(sqlx::Error::Database(db_error)) if db_error.code().as_deref() == Some("23514") => {
            return error(StatusCode::UNPROCESSABLE_ENTITY, "阻塞状态必须填写原因");
        }
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let after = json!({"work_item_id": row.0, "title": row.1, "blocked_reason": row.2, "needs_decision": row.3, "status": row.4});
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
         VALUES ($1::text::uuid, 'work_item.updated', 'work_item', $2::text::uuid, $3, $4::jsonb)",
    )
    .bind(&admin.member)
    .bind(&work_item_id)
    .bind("通过管理接口更新了工作项")
    .bind(after.to_string())
    .execute(&pool)
    .await;
    private(Json(after))
}

/// `GET /v1/positions/{id}/config-versions`
pub(super) async fn list_position_config_versions(
    State(pool): State<PgPool>,
    Path(position_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = guard(&pool, &headers, "workforce.positions", "read").await {
        return *response;
    }
    if !canonical_uuid(&position_id) {
        return error(StatusCode::NOT_FOUND, "岗位不存在");
    }
    let token = token_from(&headers);
    let sql = format!(
        "{API_MEMBER}
         SELECT COALESCE(jsonb_agg(jsonb_build_object(
             'config_version_id', v.config_version_id, 'position_id', v.position_id,
             'version_no', v.version_no, 'status', v.status,
             'effective_from', v.effective_from, 'effective_to', v.effective_to,
             'based_on_version_id', v.based_on_version_id, 'config', v.config,
             'change_reason', v.change_reason, 'created_by', v.created_by,
             'approved_by', v.approved_by, 'approved_at', v.approved_at)
           ORDER BY v.version_no DESC), '[]')::text
           FROM oams.position_config_versions v CROSS JOIN member m
          WHERE v.position_id = $2::text::uuid"
    );
    match sqlx::query_scalar::<_, String>(&sql)
        .bind(digest(&token))
        .bind(&position_id)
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

#[derive(Deserialize)]
pub(super) struct PositionConfigInput {
    effective_from: String,
    config: Option<Value>,
    based_on_version_id: Option<String>,
    change_reason: String,
}

pub(super) async fn create_position_config_version(
    State(pool): State<PgPool>,
    Path(position_id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<PositionConfigInput>,
) -> Response {
    let (admin, _) = match guard(&pool, &headers, "workforce.positions", "manage").await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    if !canonical_uuid(&position_id) {
        return error(StatusCode::NOT_FOUND, "岗位不存在");
    }
    if !nonempty(&input.change_reason) {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "change_reason 必填");
    }
    if let Some(based) = input.based_on_version_id.as_deref()
        && !canonical_uuid(based)
    {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "based_on_version_id 无效");
    }
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM oams.positions WHERE position_id = $1::text::uuid)",
    )
    .bind(&position_id)
    .fetch_one(&mut *tx)
    .await
    .unwrap_or(false);
    if !exists {
        return error(StatusCode::NOT_FOUND, "岗位不存在");
    }
    let next: i32 = sqlx::query_scalar(
        "SELECT COALESCE(max(version_no), 0) + 1 FROM oams.position_config_versions
          WHERE position_id = $1::text::uuid",
    )
    .bind(&position_id)
    .fetch_one(&mut *tx)
    .await
    .unwrap_or(1);
    let row = sqlx::query_as::<_, (String, String, i32, String, Option<String>)>(
        "INSERT INTO oams.position_config_versions
            (position_id, version_no, status, effective_from, based_on_version_id, config, change_reason, created_by)
         VALUES ($1::text::uuid, $2, 'draft', $3::timestamptz, NULLIF($4, '')::text::uuid,
                 COALESCE($5::jsonb, '{}'::jsonb), $6, $7::text::uuid)
         RETURNING config_version_id::text, position_id::text, version_no, status,
                   to_char(effective_from, 'YYYY-MM-DD HH24:MI')",
    )
    .bind(&position_id)
    .bind(next)
    .bind(input.effective_from.trim())
    .bind(input.based_on_version_id.as_deref().unwrap_or(""))
    .bind(input.config.as_ref().map(Value::to_string))
    .bind(input.change_reason.trim())
    .bind(&admin.member)
    .fetch_optional(&mut *tx)
    .await;
    let row = match row {
        Ok(Some(row)) => row,
        Ok(None) => return private(StatusCode::INTERNAL_SERVER_ERROR),
        Err(sqlx::Error::Database(db_error)) if db_error.is_foreign_key_violation() => {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "based_on_version_id 不属于这个岗位",
            );
        }
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let after = json!({"config_version_id": row.0, "position_id": row.1, "version_no": row.2, "status": row.3, "effective_from": row.4});
    if sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
         VALUES ($1::text::uuid, 'position_config.created', 'position_config_version', $2::text::uuid, $3, $4::jsonb)",
    )
    .bind(&admin.member)
    .bind(&row.0)
    .bind(input.change_reason.trim())
    .bind(after.to_string())
    .execute(&mut *tx)
    .await
    .is_err()
        || tx.commit().await.is_err()
    {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    private((StatusCode::CREATED, Json(after)))
}

pub(super) async fn approve_position_config_version(
    State(pool): State<PgPool>,
    Path(version_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (admin, _) = match guard(&pool, &headers, "workforce.positions", "manage").await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    if !canonical_uuid(&version_id) {
        return error(StatusCode::NOT_FOUND, "配置版本不存在");
    }
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let prior = sqlx::query_as::<_, (String, i32, String, bool, Option<String>, String)>(
        "SELECT position_id::text, version_no, status, effective_from <= now(),
                based_on_version_id::text, change_reason
           FROM oams.position_config_versions
          WHERE config_version_id = $1::text::uuid FOR UPDATE",
    )
    .bind(&version_id)
    .fetch_optional(&mut *tx)
    .await;
    let (position_id, version_no, status, past, based_on, reason) = match prior {
        Ok(Some(row)) => row,
        Ok(None) => return error(StatusCode::NOT_FOUND, "配置版本不存在"),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    if status != "draft" {
        return error(StatusCode::NOT_FOUND, "草稿配置版本不存在");
    }
    if let Some(based) = based_on.as_deref() {
        let belongs = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM oams.position_config_versions
               WHERE config_version_id = $1::text::uuid AND position_id = $2::text::uuid)",
        )
        .bind(based)
        .bind(&position_id)
        .fetch_one(&mut *tx)
        .await
        .unwrap_or(false);
        if !belongs {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "based_on_version_id 不属于这个岗位",
            );
        }
    }
    let next_exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM oams.position_config_versions
           WHERE position_id = $1::text::uuid AND status IN ('active', 'scheduled')
             AND effective_from > (SELECT effective_from FROM oams.position_config_versions
                                    WHERE config_version_id = $2::text::uuid))",
    )
    .bind(&position_id)
    .bind(&version_id)
    .fetch_one(&mut *tx)
    .await
    .unwrap_or(false);
    if next_exists {
        return error(
            StatusCode::CONFLICT,
            "不能在已有生效或待生效版本之前排新版本",
        );
    }
    let previous = sqlx::query_scalar::<_, String>(
        "SELECT config_version_id::text FROM oams.position_config_versions
          WHERE position_id = $1::text::uuid AND status IN ('active', 'scheduled')
            AND effective_from < (SELECT effective_from FROM oams.position_config_versions
                                   WHERE config_version_id = $2::text::uuid)
            AND (effective_to IS NULL OR effective_to > (SELECT effective_from FROM oams.position_config_versions
                                                         WHERE config_version_id = $2::text::uuid))
          ORDER BY effective_from DESC LIMIT 1 FOR UPDATE",
    )
    .bind(&position_id)
    .bind(&version_id)
    .fetch_optional(&mut *tx)
    .await
    .ok()
    .flatten();
    if previous.is_some() && past {
        return error(StatusCode::CONFLICT, "已有配置时，新版本必须从未来开始");
    }
    if let Some(previous) = previous {
        let _ = sqlx::query(
            "UPDATE oams.position_config_versions SET effective_to =
               (SELECT effective_from FROM oams.position_config_versions WHERE config_version_id = $2::text::uuid)
             WHERE config_version_id = $1::text::uuid",
        )
        .bind(&previous)
        .bind(&version_id)
        .execute(&mut *tx)
        .await;
    }
    let target = if past { "active" } else { "scheduled" };
    let row = sqlx::query_as::<_, (String, String, i32, String, Option<String>, Option<String>)>(
        "UPDATE oams.position_config_versions
            SET status = $2, approved_by = $3::text::uuid, approved_at = now()
          WHERE config_version_id = $1::text::uuid
          RETURNING config_version_id::text, position_id::text, version_no, status,
                    to_char(effective_from, 'YYYY-MM-DD HH24:MI'), to_char(effective_to, 'YYYY-MM-DD HH24:MI')",
    )
    .bind(&version_id)
    .bind(target)
    .bind(&admin.member)
    .fetch_one(&mut *tx)
    .await;
    let row = match row {
        Ok(row) => row,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let after = json!({"config_version_id": row.0, "position_id": row.1, "version_no": row.2, "status": row.3, "effective_from": row.4, "effective_to": row.5});
    if sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
         VALUES ($1::text::uuid, 'position_config.approved', 'position_config_version', $2::text::uuid, $3, $4::jsonb)",
    )
    .bind(&admin.member)
    .bind(&version_id)
    .bind(&reason)
    .bind(after.to_string())
    .execute(&mut *tx)
    .await
    .is_err()
        || tx.commit().await.is_err()
    {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    let _ = version_no;
    private(Json(after))
}

fn token_from(headers: &HeaderMap) -> String {
    bearer(headers).unwrap_or_default().to_owned()
}
