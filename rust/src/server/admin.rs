//! 组织管理：工作项、岗位、成员与任职、授权、审计。
//!
//! 每个写操作都先核对权限，再与审计写在同一事务里；页面上没有权限就不画按钮。

use super::pages::{
    API_MEMBER, GRANT_CONTEXT, HUMAN_MEMBER, canonical_uuid, csrf, describe_event, escape_text,
};
use super::people::AccountDisplay;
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
use std::collections::{HashMap, HashSet};

const WORK_ITEM_FORM: &[u8] = b"oams:work-item-form:v1";
const POSITION_FORM: &[u8] = b"oams:position-form:v1";
const MEMBER_FORM: &[u8] = b"oams:member-form:v1";
const GRANT_FORM: &[u8] = b"oams:grant-form:v1";
const ORG_FORM: &[u8] = b"oams:org-form:v1";
const APP_FORM: &[u8] = b"oams:apps-form:v1";
const ORG_ICON_FORM: &[u8] = b"oams:org-icon-form:v1";

struct IconGroup {
    title: &'static str,
    icons: &'static [(&'static str, &'static str)],
}

/// 组织图标内置目录：key 与中文名全局唯一；顺序决定弹窗里的分组与展示顺序。
const ICON_GROUPS: &[IconGroup] = &[
    IconGroup {
        title: "常用",
        icons: &[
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
        ],
    },
    IconGroup {
        title: "生产与供应链",
        icons: &[
            ("factory", "生产"),
            ("warehouse", "仓库"),
            ("package", "物料"),
            ("truck", "物流"),
            ("shopping-cart", "采购"),
            ("store", "门店"),
            ("receipt", "票据"),
            ("badge-check", "质检"),
            ("boxes", "库存"),
        ],
    },
    IconGroup {
        title: "内容与创意",
        icons: &[
            ("camera", "摄影"),
            ("clapperboard", "视频"),
            ("radio", "直播"),
            ("newspaper", "资讯"),
            ("palette", "设计"),
            ("pen-tool", "创作"),
            ("sparkles", "创意"),
        ],
    },
    IconGroup {
        title: "技术与数据",
        icons: &[
            ("code", "研发"),
            ("cpu", "硬件"),
            ("server", "系统"),
            ("database", "数据"),
            ("chart-column", "运营"),
            ("trending-up", "增长"),
            ("key-round", "权限"),
            ("network", "网络"),
        ],
    },
    IconGroup {
        title: "人事与行政",
        icons: &[
            ("user-plus", "招聘"),
            ("id-card", "证卡"),
            ("graduation-cap", "培训"),
            ("building-2", "总务"),
            ("landmark", "行政"),
            ("calendar-days", "日程"),
            ("archive", "档案"),
            ("folder-open", "资料"),
        ],
    },
    IconGroup {
        title: "服务与保障",
        icons: &[
            ("headset", "客服"),
            ("shield", "安全"),
            ("scale", "合规"),
            ("heart-handshake", "关怀"),
            ("utensils", "食堂"),
            ("car", "车辆"),
            ("flag", "党群"),
            ("presentation", "汇报"),
        ],
    },
    IconGroup {
        title: "通用与扩展",
        icons: &[
            ("wrench", "设备"),
            ("zap", "能源"),
            ("leaf", "环保"),
            ("globe", "海外"),
            ("map-pin", "区域"),
            ("lightbulb", "策划"),
        ],
    },
];

fn icon_choices() -> impl Iterator<Item = &'static (&'static str, &'static str)> {
    ICON_GROUPS.iter().flat_map(|group| group.icons.iter())
}

/// 图标 key 是否在内置集合里；保存接口用它拒绝任意值。
pub(super) fn icon_known(key: &str) -> bool {
    icon_choices().any(|(candidate, _)| *candidate == key)
}

/// 用于展示与回显的 key：未知值统一落到内置「文件」，与 icon_label/icon_svg 一致。
pub(super) fn icon_display_key(key: &str) -> &str {
    if icon_known(key) { key } else { "files" }
}

/// 图标 key 对应的中文名；未知 key 按默认文件图标展示。
pub(super) fn icon_label(key: &str) -> &'static str {
    icon_choices()
        .find(|(candidate, _)| *candidate == key)
        .map(|(_, label)| *label)
        .unwrap_or("文件")
}

fn icon_svg_markup(key: &str) -> String {
    format!(
        "<svg viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">{}</svg>",
        super::shell::icon_svg(key)
    )
}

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
        return private(Redirect::to(&member_return_url(
            member_id,
            "status_error=invalid",
        )));
    }
    if reason.is_empty() || reason.chars().count() > 1000 {
        return private(Redirect::to(&member_return_url(
            member_id,
            "status_error=reason",
        )));
    }
    match change_member_status(&pool, Some(&admin.member), member_id, status, reason).await {
        Ok(_) => private(Redirect::to(&member_return_url(
            member_id,
            "status_saved=1",
        ))),
        Err(StatusCode::NOT_FOUND) => private(Redirect::to(&member_return_url(
            member_id,
            "status_error=notfound",
        ))),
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
        return private(Redirect::to(&member_return_url(
            form_value(&pairs, "return_member"),
            "assignment_error=invalid",
        )));
    }
    if reason.is_empty() || reason.chars().count() > 1000 {
        return private(Redirect::to(&member_return_url(
            form_value(&pairs, "return_member"),
            "assignment_error=reason",
        )));
    }
    match end_assignment(&pool, &admin.member, assignment_id, reason).await {
        Ok(_) => private(Redirect::to(&member_return_url(
            form_value(&pairs, "return_member"),
            "assignment_saved=1",
        ))),
        Err(StatusCode::NOT_FOUND) => private(Redirect::to(&member_return_url(
            form_value(&pairs, "return_member"),
            "assignment_error=notfound",
        ))),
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

pub(super) async fn grants_list() -> Response {
    private(Redirect::to("/admin/members?legacy=grants"))
}

fn member_return_url(member_id: &str, suffix: &str) -> String {
    if canonical_uuid(member_id) {
        format!("/admin/members?member={member_id}&{suffix}")
    } else {
        format!("/admin/members?{suffix}")
    }
}

pub(super) async fn grants_create(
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
    if !admin.company && !admin.can("workforce.grants", "manage") {
        return denied("参与授权需要 workforce.grants/manage 权限。");
    }
    if form_value(&pairs, "csrf") != csrf(token, GRANT_FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let member_id = form_value(&pairs, "member_id");
    if !canonical_uuid(member_id) {
        return private(StatusCode::BAD_REQUEST);
    }
    let return_member = form_value(&pairs, "return_member");
    let reason = form_value(&pairs, "reason");
    let scope_type = if form_value(&pairs, "scope_type") == "org_unit" {
        "org_unit"
    } else {
        "all"
    };
    let scope_org = if scope_type == "org_unit" {
        let org = form_value(&pairs, "scope_org");
        if !canonical_uuid(org) {
            return private(Redirect::to(&member_return_url(
                return_member,
                "grant_error=scope",
            )));
        }
        org
    } else {
        ""
    };
    let days: i64 = match form_value(&pairs, "days_preset") {
        "custom" => form_value(&pairs, "days_custom").parse().unwrap_or(0),
        "" => form_value(&pairs, "days").parse().unwrap_or(365),
        preset => preset.parse().unwrap_or(0),
    };
    if !(1..=3650).contains(&days) || reason.is_empty() || reason.chars().count() > 200 {
        return private(Redirect::to(&member_return_url(
            return_member,
            "grant_error=invalid",
        )));
    }
    let advanced_resource = form_value(&pairs, "resource").trim();
    let advanced_action = form_value(&pairs, "action").trim();
    let mut grants: Vec<(String, String)> = Vec::new();
    if !advanced_resource.is_empty() || !advanced_action.is_empty() {
        if advanced_resource.is_empty()
            || advanced_action.is_empty()
            || advanced_resource.chars().count() > 80
            || advanced_action.chars().count() > 40
        {
            return private(Redirect::to(&member_return_url(
                return_member,
                "grant_error=invalid",
            )));
        }
        grants.push((advanced_resource.to_owned(), advanced_action.to_owned()));
    } else {
        for (key, value) in &pairs {
            if key != "items" {
                continue;
            }
            let Some(spec) = super::people::permission_item(value) else {
                continue;
            };
            let pair = (spec.resource.to_owned(), spec.action.to_owned());
            if !grants.contains(&pair) {
                grants.push(pair);
            }
        }
    }
    if grants.is_empty() {
        return private(Redirect::to(&member_return_url(
            return_member,
            "grant_error=empty",
        )));
    }
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    for (resource, action) in &grants {
        let created: Option<String> = sqlx::query_scalar(
            "INSERT INTO oams.permission_grants
                (subject_type, member_id, resource, action, scope_type, scope_org_unit_id,
                 valid_until, reason, created_by)
             SELECT 'member', m.member_id, $2, $3, $4, NULLIF($5, '')::text::uuid,
                    now() + make_interval(days => $8), $6, $7::text::uuid
               FROM oams.workforce_members m
              WHERE m.member_id = $1::text::uuid
                AND ($4 <> 'org_unit' OR EXISTS (
                    SELECT 1 FROM oams.org_units o
                     WHERE o.org_unit_id = $5::text::uuid AND o.status = 'active'))
             RETURNING grant_id::text",
        )
        .bind(member_id)
        .bind(resource)
        .bind(action)
        .bind(scope_type)
        .bind(scope_org)
        .bind(reason)
        .bind(&admin.member)
        .bind(days as i32)
        .fetch_optional(&mut *tx)
        .await
        .unwrap_or(None);
        let Some(created) = created else {
            let _ = tx.rollback().await;
            return private(Redirect::to(&member_return_url(
                return_member,
                "grant_error=invalid",
            )));
        };
        let audited = sqlx::query(
            "INSERT INTO oams.workforce_audit_events (actor_member_id, event_type, subject_type, subject_id, reason) VALUES ($1::text::uuid, 'grant.created', 'permission_grant', $2::text::uuid, $3)",
        )
        .bind(&admin.member)
        .bind(&created)
        .bind(format!("授予了 {resource}/{action}"))
        .execute(&mut *tx)
        .await;
        if audited.is_err() {
            let _ = tx.rollback().await;
            return private(StatusCode::SERVICE_UNAVAILABLE);
        }
    }
    if tx.commit().await.is_err() {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    let target = if canonical_uuid(return_member) {
        return_member
    } else {
        member_id
    };
    private(Redirect::to(&member_return_url(target, "granted=1")))
}

pub(super) async fn grant_revoke(
    State(pool): State<PgPool>,
    axum::extract::Path(grant_id): axum::extract::Path<String>,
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
    if !admin.company && !admin.can("workforce.grants", "manage") {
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
    private(Redirect::to(&member_return_url(
        form_value(&pairs, "return_member"),
        "revoked=1",
    )))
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
    q: Option<String>,
    dept: Option<String>,
    status: Option<String>,
    perm: Option<String>,
    member: Option<String>,
    invite: Option<String>,
    new: Option<String>,
    legacy: Option<String>,
    created: Option<String>,
    error: Option<String>,
    status_saved: Option<String>,
    status_error: Option<String>,
    assignment_saved: Option<String>,
    assignment_error: Option<String>,
    assigned: Option<String>,
    granted: Option<String>,
    revoked: Option<String>,
    invite_revoked: Option<String>,
    invite_error: Option<String>,
    grant_error: Option<String>,
    token_error: Option<String>,
}

/// 只显示一次的内容：密码、应急令牌、邀请链接；生成后直接画进弹层，不进地址栏。
enum OneTime {
    Password {
        member_id: String,
        password: String,
        generated: bool,
    },
    Token {
        member_id: String,
        login: String,
    },
    Invitation {
        link: String,
        code: String,
        days: i64,
    },
}

#[derive(Clone)]
struct MemberAssignment {
    assignment_id: String,
    org_id: String,
    org_name: String,
    title: String,
    assignment_type: String,
    starts: String,
}

#[derive(Clone)]
struct MemberRow {
    member_id: String,
    name: String,
    initial: String,
    account: AccountDisplay,
    status: String,
    joined_at: String,
    last_login_at: String,
    assignments: Vec<MemberAssignment>,
    grants: Vec<super::people::EffectiveGrant>,
    summary: super::people::PermissionSummary,
    default_read_enabled: bool,
    primary_org_name: String,
    dept_extra: usize,
    main_title: String,
    search: String,
}

#[derive(Clone, Copy)]
struct StatusAction {
    target: &'static str,
    label: &'static str,
    warning: &'static str,
    confirm: &'static str,
    placeholder: &'static str,
}

fn member_status_actions(status: &str) -> Vec<StatusAction> {
    let suspend = StatusAction {
        target: "suspended",
        label: "停用",
        warning: "停用后立即吊销其全部登录会话，成员将无法登录；岗位与授权保留，恢复在职后重新生效。",
        confirm: "确认停用",
        placeholder: "例如：暂离岗位",
    };
    let depart = StatusAction {
        target: "departed",
        label: "办理离职",
        warning: "办理离职后立即吊销会话、结束全部任职并收回个人授权，成员将无法登录。",
        confirm: "确认办理离职",
        placeholder: "例如：离职交接完成",
    };
    let restore = StatusAction {
        target: "active",
        label: "恢复在职",
        warning: "恢复在职后成员可以重新登录，保留的岗位与授权重新生效。",
        confirm: "确认恢复在职",
        placeholder: "例如：返岗复职",
    };
    match status {
        "active" => vec![suspend, depart],
        "pending" => vec![
            StatusAction {
                warning: "停用后成员保持待启用状态，不能登录；账号中心激活后仍为停用，需恢复在职才能使用。",
                ..suspend
            },
            depart,
        ],
        "suspended" => vec![restore, depart],
        "departed" => vec![StatusAction {
            warning: "恢复在职后成员可以重新登录；已结束的任职与已收回的个人授权不会自动恢复，需要重新安排。",
            ..restore
        }],
        _ => Vec::new(),
    }
}

fn member_dialog_notice(view: &MemberListView) -> Option<(String, bool)> {
    if view.status_saved.is_some() {
        Some(("成员状态已更新，旧会话已失效。".to_owned(), false))
    } else if view.assignment_saved.is_some() {
        Some((
            "任职已结束或取消，座位已释放，旧会话已失效。".to_owned(),
            false,
        ))
    } else if view.assigned.is_some() {
        Some(("任职已安排，新任职立即生效。".to_owned(), false))
    } else if view.granted.is_some() {
        Some(("权限已添加，立即生效。".to_owned(), false))
    } else if view.revoked.is_some() {
        Some(("权限已收回，立即失效。".to_owned(), false))
    } else if view.status_error.as_deref() == Some("reason") {
        Some(("请填写改动原因。".to_owned(), true))
    } else if view.status_error.as_deref() == Some("notfound") {
        Some(("成员不存在，可能已被删除。".to_owned(), true))
    } else if view.status_error.is_some() {
        Some(("状态或成员编号无效。".to_owned(), true))
    } else if view.assignment_error.as_deref() == Some("reason") {
        Some(("请填写结束任职的原因。".to_owned(), true))
    } else if view.assignment_error.as_deref() == Some("notfound") {
        Some(("任职不存在或已经结束。".to_owned(), true))
    } else if view.assignment_error.is_some() {
        Some(("任职编号无效。".to_owned(), true))
    } else if view.grant_error.is_some() {
        Some((
            "请至少选择一项权限（或填写高级模式），并检查适用范围、有效期与原因。".to_owned(),
            true,
        ))
    } else if view.token_error.is_some() {
        Some(("只能为在职成员签发应急登录令牌。".to_owned(), true))
    } else if view.error.is_some() {
        Some(("账号已存在，请换一个账号名。".to_owned(), true))
    } else {
        None
    }
}

fn account_line(account: &super::people::AccountDisplay, compact: bool) -> String {
    match account {
        super::people::AccountDisplay::Readable(value) => {
            if compact {
                format!(
                    "<span class=\"roster-account\">{}</span>",
                    escape_text(value)
                )
            } else {
                format!("<span class=\"member-code\">{}</span>", escape_text(value))
            }
        }
        super::people::AccountDisplay::External(value) => format!(
            "<span class=\"account-tag{}\">{}</span>",
            if compact { " roster-account-tag" } else { "" },
            escape_text(value)
        ),
        super::people::AccountDisplay::None => {
            if compact {
                String::new()
            } else {
                "<span class=\"member-code\">—</span>".to_owned()
            }
        }
    }
}

fn status_pill_html(status: &str) -> String {
    format!(
        "<span class=\"status-pill is-{}\"><span class=\"status-dot\"></span>{}</span>",
        escape_text(status),
        super::people::status_label(status)
    )
}

fn member_joined_cell(joined_at: &str) -> String {
    if joined_at.is_empty() {
        "<span class=\"meta\">—</span>".to_owned()
    } else {
        format!(
            "<span class=\"member-time\">{}</span>",
            escape_text(joined_at)
        )
    }
}

fn member_login_cell(last_login_at: &str) -> String {
    if last_login_at.is_empty() {
        return "<span class=\"meta\">未登录</span>".to_owned();
    }
    let (date, clock) = last_login_at.split_once(' ').unwrap_or((last_login_at, ""));
    let clock_html = if clock.is_empty() {
        String::new()
    } else {
        format!(
            " <span class=\"member-time-clock\">{}</span>",
            escape_text(clock)
        )
    };
    format!(
        "<span class=\"member-time\"><span class=\"member-time-date\">{}</span>{}</span>",
        escape_text(date),
        clock_html
    )
}

fn flatten_member_orgs(
    orgs: &[(String, String, String, String, String, String)],
) -> Vec<(usize, usize)> {
    let mut children: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, org) in orgs.iter().enumerate() {
        children.entry(org.2.clone()).or_default().push(index);
    }
    fn visit(
        orgs: &[(String, String, String, String, String, String)],
        children: &HashMap<String, Vec<usize>>,
        index: usize,
        depth: usize,
        out: &mut Vec<(usize, usize)>,
        visited: &mut HashSet<usize>,
    ) {
        if !visited.insert(index) {
            return;
        }
        out.push((index, depth));
        if let Some(kids) = children.get(&orgs[index].0) {
            for kid in kids {
                visit(orgs, children, *kid, depth + 1, out, visited);
            }
        }
    }
    let mut out = Vec::new();
    let mut visited = HashSet::new();
    for (index, org) in orgs.iter().enumerate() {
        if org.2.is_empty() {
            visit(orgs, &children, index, 0, &mut out, &mut visited);
        }
    }
    for index in 0..orgs.len() {
        if !visited.contains(&index) {
            visit(orgs, &children, index, 0, &mut out, &mut visited);
        }
    }
    out
}

fn company_root_for(
    orgs: &[(String, String, String, String, String, String)],
    start_org: &str,
) -> Option<String> {
    let mut current = start_org.to_owned();
    let mut guard = 0;
    while !current.is_empty() && guard < 64 {
        guard += 1;
        let Some(org) = orgs.iter().find(|org| org.0 == current) else {
            break;
        };
        if org.5 == "company" {
            return Some(org.0.clone());
        }
        current = org.2.clone();
    }
    orgs.iter()
        .find(|org| org.5 == "company")
        .map(|org| org.0.clone())
}

fn org_select_options(
    orgs: &[(String, String, String, String, String, String)],
    active_only: bool,
    placeholder: &str,
) -> String {
    let flat = flatten_member_orgs(orgs);
    let mut out = format!("<option value=\"\">{}</option>", escape_text(placeholder));
    for (index, depth) in flat {
        let org = &orgs[index];
        if active_only && org.3 != "active" {
            continue;
        }
        let prefix = if depth == 0 {
            String::new()
        } else {
            format!("{}└ ", "　".repeat(depth - 1))
        };
        out.push_str(&format!(
            "<option value=\"{}\">{}{}</option>",
            escape_text(&org.0),
            prefix,
            escape_text(&org.1)
        ));
    }
    out
}

fn push_flash(content: &mut String, class: &str, text: &str) {
    content.push_str(&format!(
        "<div class=\"flash {class}\" role=\"status\">{text}</div>"
    ));
}

async fn render_members_page(
    pool: &PgPool,
    token: &str,
    admin: &Admin,
    view: &MemberListView,
    one_time: Option<OneTime>,
) -> Response {
    let can_read_members = admin.company
        || admin.can("workforce.members", "read")
        || admin.can("workforce.members", "manage");
    let can_manage_members = admin.company || admin.can("workforce.members", "manage");
    let can_manage_assignments = admin.company || admin.can("workforce.assignments", "manage");
    let can_manage_grants = admin.company || admin.can("workforce.grants", "manage");
    let can_invite =
        admin.can("workforce.members", "manage") || admin.can("workforce.assignments", "manage");
    if !can_read_members && !can_manage_grants {
        return denied("查看成员与权限需要 workforce.members/read 权限。");
    }
    let can_manage_any = can_manage_members || can_manage_assignments || can_manage_grants;

    let orgs: Vec<(String, String, String, String, String, String)> = sqlx::query_as(
        "SELECT org_unit_id::text, name, COALESCE(parent_org_unit_id::text, ''),
                status, COALESCE(icon_key, 'files'), unit_type
           FROM oams.org_units
          ORDER BY (unit_type <> 'company'), org_code, name",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    let flat_orgs = flatten_member_orgs(&orgs);

    type MemberSql = (
        String,
        String,
        String,
        String,
        String,
        String,
        bool,
        String,
        String,
        String,
    );
    let member_rows: Vec<MemberSql> = sqlx::query_as(
        "SELECT m.member_id::text, COALESCE(m.username, ''), COALESCE(m.employee_code, ''),
                m.display_name, m.employment_status, COALESCE(ext.provider_name, ''),
                (ext.identity_id IS NOT NULL), COALESCE(m.external_job_title, ''),
                COALESCE(to_char(m.joined_at, 'YYYY-MM-DD'), ''),
                COALESCE(to_char(last_login.issued_at AT TIME ZONE 'Asia/Shanghai', 'YYYY-MM-DD HH24:MI'), '')
           FROM oams.workforce_members m
           LEFT JOIN LATERAL (
             SELECT i.identity_id::text, COALESCE(ip.name, '') AS provider_name
               FROM oams.member_external_identities i
               LEFT JOIN oams.identity_providers ip ON ip.provider_id::text = i.provider
              WHERE i.member_id = m.member_id AND i.status = 'active'
              ORDER BY i.linked_at DESC LIMIT 1
           ) ext ON true
           LEFT JOIN LATERAL (
             SELECT max(s.issued_at) AS issued_at
               FROM oams.workforce_sessions s
              WHERE s.member_id = m.member_id
                AND COALESCE(s.auth_provider, '') NOT LIKE 'connected-app:%'
           ) last_login ON true
          ORDER BY m.display_name",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    type AssignmentSql = (
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
    );
    let assignment_rows: Vec<AssignmentSql> = sqlx::query_as(
        "SELECT a.member_id::text, a.assignment_id::text, o.org_unit_id::text, o.name,
                p.title, a.assignment_type, to_char(a.starts_at, 'YYYY-MM-DD'), a.status
           FROM oams.position_assignments a
           JOIN oams.positions p USING (position_id)
           JOIN oams.org_units o USING (org_unit_id)
          WHERE a.status IN ('active', 'scheduled')
            AND a.starts_at <= now()
            AND (a.ends_at IS NULL OR now() < a.ends_at)
          ORDER BY CASE a.assignment_type WHEN 'primary' THEN 0 WHEN 'concurrent' THEN 1 ELSE 2 END,
                   a.starts_at DESC",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    let mut assignments_by_member: HashMap<String, Vec<MemberAssignment>> = HashMap::new();
    for (member_id, assignment_id, org_id, org_name, title, assignment_type, starts, _status) in
        assignment_rows
    {
        assignments_by_member
            .entry(member_id)
            .or_default()
            .push(MemberAssignment {
                assignment_id,
                org_id,
                org_name,
                title,
                assignment_type,
                starts,
            });
    }

    type GrantSql = (
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
    );
    let grant_rows: Vec<GrantSql> = sqlx::query_as(
        "SELECT m.member_id::text, g.grant_id::text, g.subject_type, COALESCE(p.title, ''),
                g.resource, g.action, g.effect, g.scope_type, COALESCE(o.name, ''),
                g.reason, COALESCE(to_char(g.valid_until AT TIME ZONE 'Asia/Shanghai', 'YYYY-MM-DD'), '')
           FROM oams.workforce_members m
           JOIN oams.permission_grants g
             ON g.revoked_at IS NULL AND g.valid_from <= now()
            AND (g.valid_until IS NULL OR now() < g.valid_until)
            AND ((g.subject_type = 'member' AND g.member_id = m.member_id)
              OR (g.subject_type = 'position' AND g.position_id IN (
                    SELECT a.position_id FROM oams.position_assignments a
                     WHERE a.member_id = m.member_id
                       AND a.status IN ('active', 'scheduled')
                       AND a.starts_at <= now()
                       AND (a.ends_at IS NULL OR now() < a.ends_at))))
           LEFT JOIN oams.positions p ON p.position_id = g.position_id
           LEFT JOIN oams.org_units o ON o.org_unit_id = g.scope_org_unit_id
          ORDER BY g.created_at, g.grant_id",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    let mut grants_by_member: HashMap<String, Vec<super::people::EffectiveGrant>> = HashMap::new();
    for (
        member_id,
        grant_id,
        subject_type,
        position_title,
        resource,
        action,
        effect,
        scope_type,
        scope_name,
        reason,
        valid_until,
    ) in grant_rows
    {
        grants_by_member
            .entry(member_id)
            .or_default()
            .push(super::people::EffectiveGrant {
                grant_id,
                subject_type,
                position_title,
                resource,
                action,
                effect,
                scope_type,
                scope_name,
                reason,
                valid_until: if valid_until.is_empty() {
                    None
                } else {
                    Some(valid_until)
                },
            });
    }

    let policies: HashMap<String, (bool, bool, bool)> =
        sqlx::query_as::<_, (String, bool, bool, bool)>(
            "SELECT org_unit_id::text, default_read, include_descendants, root_pages_readable
           FROM oams.department_page_settings",
        )
        .fetch_all(pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|(id, enabled, descendants, root)| (id, (enabled, descendants, root)))
        .collect();

    let mut counts: HashMap<String, usize> = HashMap::new();
    let total_members = member_rows.len();
    let mut all_rows: Vec<MemberRow> = Vec::with_capacity(total_members);
    for (
        member_id,
        username,
        employee_code,
        name,
        status,
        provider,
        bound,
        external_title,
        joined_at,
        last_login_at,
    ) in member_rows
    {
        *counts.entry(status.clone()).or_default() += 1;
        let account =
            super::people::account_display(&username, &employee_code, &provider, bound, &status);
        let assignments = assignments_by_member.remove(&member_id).unwrap_or_default();
        let grants = grants_by_member.remove(&member_id).unwrap_or_default();
        let primary_org_id = assignments
            .first()
            .map(|assignment| assignment.org_id.clone())
            .unwrap_or_default();
        let primary_org_name = assignments
            .first()
            .map(|assignment| assignment.org_name.clone())
            .unwrap_or_default();
        let main_title = assignments
            .first()
            .map(|assignment| assignment.title.clone())
            .unwrap_or_else(|| {
                if external_title.trim().is_empty() {
                    String::new()
                } else {
                    external_title.clone()
                }
            });
        let distinct_orgs: HashSet<&str> = assignments
            .iter()
            .map(|assignment| assignment.org_id.as_str())
            .collect();
        let dept_extra = distinct_orgs.len().saturating_sub(1);
        let company_root = company_root_for(&orgs, &primary_org_id);
        let default_read_enabled = company_root
            .as_deref()
            .and_then(|root| policies.get(root).copied())
            .map(|policy| policy.0)
            .unwrap_or(true);
        let summary = super::people::permission_summary(&status, &grants, default_read_enabled);
        let mut haystack = vec![
            name.to_lowercase(),
            account.text().to_lowercase(),
            external_title.to_lowercase(),
        ];
        for assignment in &assignments {
            haystack.push(assignment.org_name.to_lowercase());
            haystack.push(assignment.title.to_lowercase());
        }
        let search = haystack.join(" ");
        all_rows.push(MemberRow {
            member_id,
            initial: super::people::first_initial(&name),
            name,
            account,
            status,
            joined_at,
            last_login_at,
            assignments,
            grants,
            summary,
            default_read_enabled,
            primary_org_name,
            dept_extra,
            main_title,
            search,
        });
    }

    let q = view.q.as_deref().unwrap_or("").trim().to_lowercase();
    let dept_filter = view.dept.as_deref().unwrap_or("");
    let status_filter = view.status.as_deref().unwrap_or("");
    let perm_filter = view.perm.as_deref().unwrap_or("");
    let filters_active = !q.is_empty()
        || !dept_filter.is_empty()
        || !status_filter.is_empty()
        || !perm_filter.is_empty();
    let statuses = ["active", "pending", "suspended", "departed"];
    let mut visible_rows: Vec<MemberRow> = all_rows
        .into_iter()
        .filter(|row| {
            (q.is_empty() || row.search.contains(&q))
                && (dept_filter.is_empty()
                    || row
                        .assignments
                        .iter()
                        .any(|assignment| assignment.org_id == dept_filter))
                && (status_filter.is_empty() || row.status == status_filter)
                && (perm_filter.is_empty() || row.summary.key == perm_filter)
        })
        .collect();
    visible_rows.sort_by(|a, b| {
        let org_a = if a.primary_org_name.is_empty() {
            "\u{7f}"
        } else {
            a.primary_org_name.as_str()
        };
        let org_b = if b.primary_org_name.is_empty() {
            "\u{7f}"
        } else {
            b.primary_org_name.as_str()
        };
        (
            super::people::status_rank(&a.status),
            org_a,
            a.name.as_str(),
        )
            .cmp(&(
                super::people::status_rank(&b.status),
                org_b,
                b.name.as_str(),
            ))
    });
    let shown = visible_rows.len();
    let form_token = csrf(token, MEMBER_FORM);
    let grant_token = csrf(token, GRANT_FORM);

    let heading = "<h1>成员与权限</h1>";
    let mut summary_text = format!("{} 名成员", total_members);
    for key in statuses {
        if let Some(count) = counts.get(key) {
            summary_text.push_str(&format!(
                " · {} {}",
                super::people::status_label(key),
                count
            ));
        }
    }
    let mut content = format!(
        "<div class=\"wh-page-head members-head\"><div>{heading}<p class=\"sub members-summary\">{}</p></div><div class=\"wh-page-actions\">",
        escape_text(&summary_text)
    );
    if can_invite {
        content.push_str("<a class=\"btn btn-ghost\" href=\"/admin/members?invite=1\" data-open-dialog=\"invite-drawer\">＋ 邀请成员</a>");
    }
    if can_manage_members {
        content.push_str("<a class=\"btn\" href=\"/admin/members?new=1\" data-open-dialog=\"new-member-drawer\">＋ 新建成员</a>");
    }
    content.push_str("</div></div>");

    // 页面级提示。
    if view.legacy.as_deref() == Some("grants") {
        push_flash(
            &mut content,
            "note",
            "权限管理已并入「成员与权限」：在成员行点「管理」，在弹窗的权限区添加或收回授权。",
        );
    }
    if view.created.is_some() {
        push_flash(&mut content, "", "成员已创建。");
    }
    if view.error.as_deref() == Some("duplicate") {
        content.push_str("<div class=\"flash error flash-inline\" role=\"alert\">账号已存在，请换一个账号名。</div>");
    }
    if view.assigned.is_some() {
        push_flash(&mut content, "", "任职已安排，新任职立即生效。");
    }
    if view.granted.is_some() {
        push_flash(&mut content, "", "权限已添加，立即生效。");
    }
    if view.revoked.is_some() {
        push_flash(&mut content, "", "权限已收回，立即失效。");
    }
    if view.invite_revoked.is_some() {
        push_flash(&mut content, "", "邀请已撤销。");
    }
    if view.invite_error.as_deref() == Some("vacant") {
        content.push_str("<div class=\"flash error flash-inline\" role=\"alert\">这个岗位已经有在职的人，或者不存在。请换一个空缺岗位，或选择不指定岗位。</div>");
    }
    if view.grant_error.is_some() {
        content.push_str("<div class=\"flash error flash-inline\" role=\"alert\">请至少选择一项权限（或填写高级模式），并检查适用范围、有效期与原因。</div>");
    }
    if view.token_error.is_some() {
        content.push_str("<div class=\"flash error flash-inline\" role=\"alert\">只能为在职成员签发应急登录令牌。</div>");
    }
    if view.invite.is_some() && matches!(&one_time, Some(OneTime::Invitation { .. })) {
        // 一次性链接画在邀请抽屉里，不重复一份到页头。
    } else if view.invite.is_some()
        && view.status_error.is_none()
        && view.assignment_error.is_none()
        && view.revoked.is_none()
        && view.member.is_none()
        && view.granted.is_none()
        && view.assigned.is_none()
        && view.created.is_none()
        && view.legacy.is_none()
    {
        // 仅打开抽屉时不额外提示。
    }
    if view.status_saved.is_some() {
        push_flash(&mut content, "", "成员状态已更新，旧会话已失效。");
    }
    if let Some(kind) = view.status_error.as_deref() {
        let message = match kind {
            "reason" => "请填写改动原因。",
            "notfound" => "成员不存在，可能已被删除。",
            _ => "状态或成员编号无效。",
        };
        content.push_str(&format!(
            "<div class=\"flash error flash-inline\" role=\"alert\">{message}</div>"
        ));
    }
    if view.assignment_saved.is_some() {
        push_flash(
            &mut content,
            "",
            "任职已结束或取消，座位已释放，旧会话已失效。",
        );
    }
    if let Some(kind) = view.assignment_error.as_deref() {
        let message = match kind {
            "reason" => "请填写结束任职的原因。",
            "notfound" => "任职不存在或已经结束。",
            _ => "任职编号无效。",
        };
        content.push_str(&format!(
            "<div class=\"flash error flash-inline\" role=\"alert\">{message}</div>"
        ));
    }
    if view.status_error.is_none() && view.error.is_none() {
        if let Some(OneTime::Password {
            generated: false, ..
        }) = &one_time
        {
            push_flash(&mut content, "", "登录密码已更新，成员旧会话已失效。");
        }
        if matches!(&one_time, Some(OneTime::Token { .. })) {
            push_flash(
                &mut content,
                "note",
                "应急登录令牌已签发，只显示一次；8 小时后自动失效。",
            );
        }
    }

    let status_selected = |value: &str| {
        if status_filter == value {
            " selected"
        } else {
            ""
        }
    };
    let perm_selected = |value: &str| {
        if perm_filter == value {
            " selected"
        } else {
            ""
        }
    };
    let mut dept_options = String::from("<option value=\"\">部门：全部</option>");
    for (index, depth) in &flat_orgs {
        let org = &orgs[*index];
        let prefix = if *depth == 0 {
            String::new()
        } else {
            format!("{}└ ", "　".repeat(depth - 1))
        };
        let selected = if dept_filter == org.0 {
            " selected"
        } else {
            ""
        };
        dept_options.push_str(&format!(
            "<option value=\"{}\"{selected}>{}{}</option>",
            escape_text(&org.0),
            prefix,
            escape_text(&org.1)
        ));
    }
    content.push_str(&format!(
        "<form class=\"members-filters\" id=\"members-filters\" method=\"get\" action=\"/admin/members\" data-auto-filter>\
         <input type=\"search\" name=\"q\" id=\"members-q\" value=\"{}\" autocomplete=\"off\" placeholder=\"搜姓名、账号、部门、岗位\" aria-label=\"搜索成员\">\
         <select name=\"dept\" aria-label=\"按部门筛选\">{dept_options}</select>\
         <select name=\"status\" aria-label=\"按状态筛选\"><option value=\"\">状态：全部</option><option value=\"active\"{}>在职</option><option value=\"pending\"{}>待启用</option><option value=\"suspended\"{}>停用</option><option value=\"departed\"{}>离职</option></select>\
         <select name=\"perm\" aria-label=\"按权限筛选\"><option value=\"\">权限：全部</option><option value=\"admin\"{}>管理员</option><option value=\"custom\"{}>自定义授权</option><option value=\"default\"{}>部门只读（默认）</option><option value=\"none\"{}>未启用 / 未授权</option></select>\
         <button type=\"submit\" class=\"ghost\">筛选</button><a class=\"ghost filter-clear\" href=\"/admin/members\">清空</a></form>\
         <p class=\"members-count\" role=\"status\">显示 <strong>{shown}</strong> / {total_members} 人{}</p>",
        escape_text(view.q.as_deref().unwrap_or("")),
        status_selected("active"),
        status_selected("pending"),
        status_selected("suspended"),
        status_selected("departed"),
        perm_selected("admin"),
        perm_selected("custom"),
        perm_selected("default"),
        perm_selected("none"),
        if filters_active { "（已筛选）" } else { "" }
    ));

    let mut selected_member: Option<&MemberRow> = None;
    if can_read_members {
        if visible_rows.is_empty() {
            content.push_str("<div class=\"members-empty\"><strong>没有符合条件的成员</strong><p class=\"sub\">换个关键词，或清空筛选后再看。</p><a class=\"btn btn-ghost\" href=\"/admin/members\">清空筛选</a></div>");
        } else {
            content.push_str("<div class=\"table-wrap\"><table class=\"wh-table members-table members-new\"><thead><tr><th>成员</th><th>部门</th><th>岗位</th><th>状态</th><th>权限</th><th>加入时间</th><th>登录时间</th><th class=\"member-ops-head\">操作</th></tr></thead><tbody>");
            for row in &visible_rows {
                let org_cell = if row.primary_org_name.is_empty() {
                    "<span class=\"meta\">未安排</span>".to_owned()
                } else if row.dept_extra > 0 {
                    format!(
                        "{} <span class=\"dept-more\" title=\"另有 {} 个部门任职\">+{}</span>",
                        escape_text(&row.primary_org_name),
                        row.dept_extra,
                        row.dept_extra
                    )
                } else {
                    escape_text(&row.primary_org_name)
                };
                let title_cell = if row.main_title.is_empty() {
                    "<span class=\"meta\">未安排</span>".to_owned()
                } else {
                    escape_text(&row.main_title)
                };
                let joined_cell = member_joined_cell(&row.joined_at);
                let login_cell = member_login_cell(&row.last_login_at);
                let action_label = if can_manage_any { "管理" } else { "查看" };
                content.push_str(&format!(
                    "<tr class=\"member-row\"><td><div class=\"member-person\"><span class=\"avatar member-avatar\" aria-hidden=\"true\">{}</span><div class=\"member-who\"><strong>{}</strong>{}</div></div></td><td>{org_cell}</td><td>{title_cell}</td><td>{}</td><td><span class=\"perm-summary perm-{}\" title=\"{}\">{}</span></td><td>{joined_cell}</td><td>{login_cell}</td><td class=\"member-ops\"><a class=\"btn-ghost btn-sm member-manage-link\" href=\"/admin/members?member={}\" data-member-link=\"{}\">{action_label}</a></td></tr>",
                    escape_text(&row.initial),
                    escape_text(&row.name),
                    account_line(&row.account, false),
                    status_pill_html(&row.status),
                    escape_text(row.summary.key),
                    escape_text(&row.summary.detail),
                    escape_text(&row.summary.label),
                    escape_text(&row.member_id),
                    escape_text(&row.member_id),
                ));
            }
            content.push_str("</tbody></table></div>");
        }
        if let Some(member_id) = view.member.as_deref().filter(|id| canonical_uuid(id)) {
            selected_member = visible_rows.iter().find(|row| row.member_id == member_id);
        }
    }
    // 当前筛选结果里找不到目标成员时，从完整数据重新加载代价高；改为按 id 再查一次基础数据。
    // 更简单的做法是筛选前保留一份；这里在筛选前已被 move，所以单独查成员弹窗需要的记录。
    let mut fallback_member: Option<MemberRow> = None;
    if selected_member.is_none()
        && can_read_members
        && let Some(member_id) = view.member.as_deref().filter(|id| canonical_uuid(id))
    {
        // 直接在同一个页面重新构建该成员的视图：调用自己太绕，只取必要字段。
        let detail: Option<(String, String, String, String, String)> = sqlx::query_as(
            "SELECT m.member_id::text, m.display_name, m.employment_status, COALESCE(m.username, ''), COALESCE(m.employee_code, '')
               FROM oams.workforce_members m WHERE m.member_id = $1::text::uuid",
        )
        .bind(member_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
        if let Some((id, name, status, username, employee_code)) = detail {
            let assignments: Vec<MemberAssignment> = sqlx::query_as::<
                _,
                (String, String, String, String, String, String),
            >(
                "SELECT a.assignment_id::text, o.org_unit_id::text, o.name, p.title,
                        a.assignment_type, to_char(a.starts_at, 'YYYY-MM-DD')
                   FROM oams.position_assignments a
                   JOIN oams.positions p USING (position_id)
                   JOIN oams.org_units o USING (org_unit_id)
                  WHERE a.member_id = $1::text::uuid
                    AND a.status IN ('active', 'scheduled')
                    AND a.starts_at <= now()
                    AND (a.ends_at IS NULL OR now() < a.ends_at)
                  ORDER BY CASE a.assignment_type WHEN 'primary' THEN 0 WHEN 'concurrent' THEN 1 ELSE 2 END,
                           a.starts_at DESC",
            )
            .bind(&id)
            .fetch_all(pool)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(
                |(assignment_id, org_id, org_name, title, assignment_type, starts)| {
                    MemberAssignment {
                        assignment_id,
                        org_id,
                        org_name,
                        title,
                        assignment_type,
                        starts,
                    }
                },
            )
            .collect();
            let grants: Vec<super::people::EffectiveGrant> = sqlx::query_as::<
                _,
                (String, String, String, String, String, String, String, String, String, String),
            >(
                "SELECT g.grant_id::text, g.subject_type, COALESCE(p.title, ''),
                        g.resource, g.action, g.effect, g.scope_type, COALESCE(o.name, ''),
                        g.reason, COALESCE(to_char(g.valid_until AT TIME ZONE 'Asia/Shanghai', 'YYYY-MM-DD'), '')
                   FROM oams.permission_grants g
                   LEFT JOIN oams.positions p ON p.position_id = g.position_id
                   LEFT JOIN oams.org_units o ON o.org_unit_id = g.scope_org_unit_id
                  WHERE g.revoked_at IS NULL AND g.valid_from <= now()
                    AND (g.valid_until IS NULL OR now() < g.valid_until)
                    AND ((g.subject_type = 'member' AND g.member_id = $1::text::uuid)
                      OR (g.subject_type = 'position' AND g.position_id IN (
                            SELECT a.position_id FROM oams.position_assignments a
                             WHERE a.member_id = $1::text::uuid
                               AND a.status IN ('active', 'scheduled')
                               AND a.starts_at <= now()
                               AND (a.ends_at IS NULL OR now() < a.ends_at))))
                  ORDER BY g.created_at, g.grant_id",
            )
            .bind(&id)
            .fetch_all(pool)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(
                |(
                    grant_id,
                    subject_type,
                    position_title,
                    resource,
                    action,
                    effect,
                    scope_type,
                    scope_name,
                    reason,
                    valid_until,
                )| super::people::EffectiveGrant {
                    grant_id,
                    subject_type,
                    position_title,
                    resource,
                    action,
                    effect,
                    scope_type,
                    scope_name,
                    reason,
                    valid_until: if valid_until.is_empty() {
                        None
                    } else {
                        Some(valid_until)
                    },
                },
            )
            .collect();
            let provider: Option<(String, bool)> = sqlx::query_as(
                "SELECT COALESCE(ip.name, ''), true
                   FROM oams.member_external_identities i
                   LEFT JOIN oams.identity_providers ip ON ip.provider_id::text = i.provider
                  WHERE i.member_id = $1::text::uuid AND i.status = 'active'
                  ORDER BY i.linked_at DESC LIMIT 1",
            )
            .bind(&id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
            let (provider_name, bound) = provider.unwrap_or_default();
            let account = super::people::account_display(
                &username,
                &employee_code,
                &provider_name,
                bound,
                &status,
            );
            let primary_org_id = assignments
                .first()
                .map(|assignment| assignment.org_id.clone())
                .unwrap_or_default();
            let primary_org_name = assignments
                .first()
                .map(|assignment| assignment.org_name.clone())
                .unwrap_or_default();
            let main_title = assignments
                .first()
                .map(|assignment| assignment.title.clone())
                .unwrap_or_default();
            let distinct_orgs: HashSet<&str> = assignments
                .iter()
                .map(|assignment| assignment.org_id.as_str())
                .collect();
            let dept_extra = distinct_orgs.len().saturating_sub(1);
            let company_root = company_root_for(&orgs, &primary_org_id);
            let default_read_enabled = company_root
                .as_deref()
                .and_then(|root| policies.get(root).copied())
                .map(|policy| policy.0)
                .unwrap_or(true);
            let summary = super::people::permission_summary(&status, &grants, default_read_enabled);
            fallback_member = Some(MemberRow {
                member_id: id,
                initial: super::people::first_initial(&name),
                name,
                account,
                status,
                joined_at: String::new(),
                last_login_at: String::new(),
                assignments,
                grants,
                summary,
                default_read_enabled,
                primary_org_name,
                dept_extra,
                main_title,
                search: String::new(),
            });
        }
    }
    let dialog_member = selected_member.or(fallback_member.as_ref());

    if let Some(member) = dialog_member {
        let mut member_dialog = String::new();
        member_dialog.push_str(&format!(
            "<dialog class=\"oams-dialog member-dialog\" id=\"member-dialog\" data-member-dialog data-auto-open=\"true\" data-member-id=\"{}\" aria-labelledby=\"member-dialog-title\">\
             <div class=\"dialog-head member-dialog-head\"><div class=\"member-dialog-person\"><span class=\"avatar member-avatar is-lg\" aria-hidden=\"true\">{}</span><div><h2 id=\"member-dialog-title\">{}</h2><div class=\"member-dialog-account\">{} {}</div></div></div><button type=\"button\" class=\"dialog-x\" data-dialog-close aria-label=\"关闭成员弹窗\">×</button></div>\
             <div class=\"member-dialog-body\">",
            escape_text(&member.member_id),
            escape_text(&member.initial),
            escape_text(&member.name),
            account_line(&member.account, false),
            status_pill_html(&member.status)
        ));
        if let Some((text, is_error)) = member_dialog_notice(view) {
            member_dialog.push_str(&format!(
                "<div class=\"flash {} drawer-flash\" role=\"status\">{}</div>",
                if is_error { "error flash-inline" } else { "" },
                escape_text(&text)
            ));
        }
        if matches!(&one_time, Some(OneTime::Password { member_id, generated: false, .. }) if member_id == &member.member_id)
        {
            member_dialog.push_str("<div class=\"flash drawer-flash\" role=\"status\">登录密码已更新，成员旧会话已失效。</div>");
        }
        if let Some(OneTime::Password {
            member_id,
            password,
            generated: true,
        }) = &one_time
            && member_id == &member.member_id
        {
            member_dialog.push_str(&format!(
                "<section class=\"once-card\" role=\"status\"><h3>登录密码已设置</h3><p class=\"meta\">这串密码只显示这一次，请通过安全渠道交给本人；对方登录后可在账号菜单里修改。</p><div class=\"once-copy-row\"><textarea readonly rows=\"2\" id=\"once-secret\">{}</textarea><button type=\"button\" class=\"ghost\" data-copy-target=\"once-secret\">复制</button><span class=\"meta\" data-copy-status=\"once-secret\" role=\"status\"></span></div></section>",
                escape_text(password)
            ));
        }
        if let Some(OneTime::Token { member_id, login }) = &one_time
            && member_id == &member.member_id
        {
            member_dialog.push_str(&format!(
                "<section class=\"once-card\" role=\"status\"><h3>应急登录令牌已签发</h3><p class=\"meta\">这串令牌只显示这一次，8 小时后失效；日常登录请让成员用密码或账号中心。</p><div class=\"once-copy-row\"><textarea readonly rows=\"2\" id=\"once-secret\">{}</textarea><button type=\"button\" class=\"ghost\" data-copy-target=\"once-secret\">复制</button><span class=\"meta\" data-copy-status=\"once-secret\" role=\"status\"></span></div><p><a href=\"{}\" target=\"_blank\" rel=\"noopener\">打开登录链接</a></p></section>",
                escape_text(login),
                escape_text(login)
            ));
        }

        // 当前部门与岗位摘要。
        let summary_line = if member.assignments.is_empty() {
            "没有生效中的部门任职".to_owned()
        } else {
            member
                .assignments
                .iter()
                .map(|assignment| {
                    format!(
                        "{} · {}{}",
                        assignment.org_name,
                        assignment.title,
                        if assignment.assignment_type == "primary" {
                            "（主岗）"
                        } else {
                            "（兼任）"
                        }
                    )
                })
                .collect::<Vec<_>>()
                .join("；")
        };
        member_dialog.push_str(&format!(
            "<p class=\"member-dialog-summary\">当前：{}</p>",
            escape_text(&summary_line)
        ));
        if !can_read_members {
            member_dialog.push_str("<p class=\"member-hint\">当前账号只有权限管理范围，这里只显示与授权有关的信息。</p>");
        }

        // 1. 任职与部门
        member_dialog.push_str("<section class=\"member-section\"><h3>任职与部门</h3>");
        if member.assignments.is_empty() {
            member_dialog.push_str("<p class=\"meta\">还没有生效中的任职。</p>");
        } else {
            member_dialog.push_str("<ul class=\"assignment-list\">");
            for assignment in &member.assignments {
                let type_label = match assignment.assignment_type.as_str() {
                    "primary" => "主岗",
                    "concurrent" => "兼任",
                    "acting" => "代理",
                    _ => "任职",
                };
                member_dialog.push_str(&format!(
                    "<li class=\"assignment-row\"><div class=\"assignment-main\"><strong>{}</strong><span class=\"assignment-title\">{}</span><span class=\"account-tag assignment-type\">{type_label}</span><span class=\"meta\">{} 起</span></div>",
                    escape_text(&assignment.org_name),
                    escape_text(&assignment.title),
                    escape_text(&assignment.starts)
                ));
                if can_manage_assignments {
                    member_dialog.push_str(&format!(
                        "<details class=\"confirm-inline\"><summary class=\"btn-ghost btn-sm\">结束任职</summary><form method=\"post\" action=\"/admin/members/assignment/end\" class=\"confirm-form\"><input type=\"hidden\" name=\"csrf\" value=\"{form_token}\"><input type=\"hidden\" name=\"assignment_id\" value=\"{}\"><input type=\"hidden\" name=\"return_member\" value=\"{}\"><p class=\"confirm-warn\">结束后该成员失去此岗位及关联授权，并立即退出旧会话。</p><label class=\"field-label\">结束原因<input name=\"reason\" maxlength=\"1000\" required placeholder=\"例如：调岗到财务部\"></label><div class=\"confirm-actions\"><button type=\"button\" class=\"ghost\" data-details-close>取消</button><button type=\"submit\" class=\"danger\">确认结束任职</button></div></form></details>",
                        escape_text(&assignment.assignment_id),
                        escape_text(&member.member_id)
                    ));
                }
                member_dialog.push_str("</li>");
            }
            member_dialog.push_str("</ul>");
        }
        if can_manage_assignments {
            let dept_options = org_select_options(&orgs, true, "全部部门");
            let mut position_options = String::from("<option value=\"\">请选择岗位</option>");
            let positions: Vec<(String, String, String, String)> = sqlx::query_as(
                "SELECT p.position_id::text, p.position_code, p.title, o.org_unit_id::text
                   FROM oams.positions p JOIN oams.org_units o USING (org_unit_id)
                  WHERE p.status = 'active' AND o.status = 'active'
                  ORDER BY o.name, p.position_code, p.title",
            )
            .fetch_all(pool)
            .await
            .unwrap_or_default();
            for (position_id, code, title, org_id) in &positions {
                position_options.push_str(&format!(
                    "<option value=\"{}\" data-org=\"{}\">{} · {}</option>",
                    escape_text(position_id),
                    escape_text(org_id),
                    escape_text(code),
                    escape_text(title)
                ));
            }
            member_dialog.push_str(&format!(
                "<details class=\"inline-add\"><summary class=\"btn-ghost btn-sm\">＋ 安排任职</summary><form method=\"post\" action=\"/admin/assignments\" class=\"inline-form\" data-position-filter><input type=\"hidden\" name=\"csrf\" value=\"{form_token}\"><input type=\"hidden\" name=\"member_id\" value=\"{}\"><label class=\"field-label\">部门<select name=\"org_filter\" data-role=\"org-filter\">{dept_options}</select></label><label class=\"field-label\">岗位<select name=\"position_id\" data-role=\"position-select\" required>{position_options}</select></label><label class=\"field-label\">原因<input name=\"reason\" maxlength=\"120\" placeholder=\"例如：兼任财务部审核\"></label><p class=\"meta\">已有主岗时，新任职按兼任安排；没有主岗时自动成为主岗。</p><div class=\"form-actions\"><button type=\"submit\">安排任职</button></div></form></details>",
                escape_text(&member.member_id)
            ));
        }
        member_dialog.push_str("</section>");

        // 2. 权限
        member_dialog.push_str(&format!(
            "<section class=\"member-section\"><h3>权限</h3><div class=\"perm-effect\"><strong>{}</strong><p>{}</p><p class=\"meta\">部门默认规则：{}</p></div>",
            escape_text(&member.summary.label),
            escape_text(&member.summary.detail),
            if member.default_read_enabled {
                "本部门及下级页面只读（跟随页面设置，不是逐人授权）"
            } else {
                "已关闭（跟随页面设置）"
            }
        ));
        if can_manage_grants {
            member_dialog.push_str(&format!(
                "<h4 class=\"member-subhead\">授权明细（{}）</h4>",
                member.grants.len()
            ));
            if member.grants.is_empty() {
                member_dialog.push_str("<p class=\"meta\">暂无直接或岗位授权。</p>");
            } else {
                member_dialog.push_str("<ul class=\"grant-list\">");
                for grant in &member.grants {
                    let expiry = match grant.valid_until.as_deref() {
                        Some(date) => format!("有效期至 {date}"),
                        None => "长期有效".to_owned(),
                    };
                    let deny = if grant.effect == "deny" {
                        "<span class=\"account-tag\">拒绝</span>"
                    } else {
                        ""
                    };
                    member_dialog.push_str(&format!(
                        "<li class=\"grant-row\"><div class=\"grant-main\"><strong>{} {deny}</strong><span class=\"meta\">{} · {} · {expiry}</span>{}</div>",
                        escape_text(&grant.permission_label()),
                        escape_text(&grant.scope_label()),
                        escape_text(&grant.source_label()),
                        if grant.reason.trim().is_empty() {
                            String::new()
                        } else {
                            format!("<span class=\"meta\">原因：{}</span>", escape_text(&grant.reason))
                        }
                    ));
                    if grant.subject_type == "member" {
                        member_dialog.push_str(&format!(
                            "<details class=\"confirm-inline\"><summary class=\"btn-ghost btn-sm\">收回</summary><form method=\"post\" action=\"/admin/grants/{}/revoke\" class=\"confirm-form\"><input type=\"hidden\" name=\"csrf\" value=\"{grant_token}\"><input type=\"hidden\" name=\"return_member\" value=\"{}\"><p class=\"confirm-warn\">收回后这项权限立即失效；如果用户正依赖它，对方可能马上失去对应入口。</p><div class=\"confirm-actions\"><button type=\"button\" class=\"ghost\" data-details-close>取消</button><button type=\"submit\" class=\"danger\">确认收回</button></div></form></details>",
                            escape_text(&grant.grant_id),
                            escape_text(&member.member_id)
                        ));
                    } else {
                        member_dialog.push_str("<span class=\"meta grant-position-note\">岗位授权 · 请在岗位调整</span>");
                    }
                    member_dialog.push_str("</li>");
                }
                member_dialog.push_str("</ul>");
            }
            let scope_orgs = org_select_options(&orgs, true, "请选择部门");
            let mut preset_options =
                String::from("<option value=\"\">自定义权限项（在下方勾选）</option>");
            for preset in super::people::PRESETS {
                preset_options.push_str(&format!(
                    "<option value=\"{}\" data-items=\"{}\">{} · {}</option>",
                    preset.id,
                    preset.items.join(","),
                    escape_text(preset.label),
                    escape_text(preset.detail)
                ));
            }
            let mut item_html = String::new();
            for item in super::people::PERMISSION_ITEMS {
                item_html.push_str(&format!(
                    "<label class=\"perm-item\"><input type=\"checkbox\" name=\"items\" value=\"{}\"><span><strong>{}</strong><small>{}</small></span></label>",
                    item.id,
                    escape_text(item.label),
                    escape_text(item.detail)
                ));
            }
            member_dialog.push_str(&format!(
                "<details class=\"inline-add\" id=\"grant-add\"><summary class=\"btn-ghost btn-sm\">＋ 添加权限</summary>\
                 <form method=\"post\" action=\"/admin/grants\" class=\"grant-form\" data-grant-form>\
                 <input type=\"hidden\" name=\"csrf\" value=\"{grant_token}\"><input type=\"hidden\" name=\"member_id\" value=\"{}\"><input type=\"hidden\" name=\"return_member\" value=\"{}\">\
                 <div class=\"perm-grid\"><label class=\"field-label\">适用范围<select name=\"scope_type\"><option value=\"all\">全公司</option><option value=\"org_unit\">指定部门</option></select></label><label class=\"field-label\">部门<select name=\"scope_org\">{scope_orgs}</select></label></div>\
                 <label class=\"field-label\">常用组合<select data-preset-select>{preset_options}</select></label>\
                 <p class=\"meta\">选择组合会勾选下面对应的权限项，仍可逐项调整；底层仍写入现有授权并记审计。</p>\
                 <fieldset class=\"perm-items\"><legend>权限项（可多选）</legend>{item_html}</fieldset>\
                 <div class=\"perm-grid\"><label class=\"field-label\">有效期<select name=\"days_preset\" data-days-preset><option value=\"7\">7 天</option><option value=\"30\">30 天</option><option value=\"90\" selected>90 天</option><option value=\"365\">1 年</option><option value=\"custom\">自定义天数</option></select></label><label class=\"field-label\">自定义天数<input type=\"number\" name=\"days_custom\" min=\"1\" max=\"3650\" value=\"30\" disabled data-days-custom></label></div>\
                 <label class=\"field-label\">原因<input name=\"reason\" maxlength=\"200\" required placeholder=\"例如：负责财务部报销审核\"></label>\
                 <details class=\"perm-advanced\"><summary>高级模式：直接填写 resource / action</summary><p class=\"meta\">仅当上面的权限项不够用时使用；填写后优先按原始字段授予一条授权。</p><div class=\"perm-grid\"><label class=\"field-label\">资源<input name=\"resource\" maxlength=\"80\" placeholder=\"workforce.reports\"></label><label class=\"field-label\">动作<input name=\"action\" maxlength=\"40\" placeholder=\"read / submit / manage\"></label></div></details>\
                 <div class=\"form-actions\"><button type=\"submit\">添加权限</button></div></form></details>",
                escape_text(&member.member_id),
                escape_text(&member.member_id)
            ));
        } else if can_read_members {
            member_dialog.push_str("<p class=\"meta\">授权明细需要权限管理权限。</p>");
        }
        member_dialog.push_str("</section>");

        // 3. 账号安全
        member_dialog.push_str("<section class=\"member-section\"><h3>账号安全</h3>");
        if member.status == "active" {
            if can_manage_members {
                member_dialog.push_str(&format!(
                    "<details class=\"security-fold\"><summary>设置登录密码</summary><form method=\"post\" action=\"/admin/members/password\" class=\"inline-form\"><input type=\"hidden\" name=\"csrf\" value=\"{form_token}\"><input type=\"hidden\" name=\"member_id\" value=\"{}\"><label class=\"field-label\">新密码<input type=\"password\" name=\"password\" minlength=\"8\" autocomplete=\"new-password\" placeholder=\"留空则随机生成，只显示一次\"></label><p class=\"meta\">保存后旧会话立即失效；随机生成的密码只显示一次，请通过安全渠道交给本人。</p><div class=\"form-actions\"><button type=\"submit\">设置密码</button></div></form></details>\
                     <details class=\"security-fold\"><summary>签发应急登录令牌（8 小时）</summary><form method=\"post\" action=\"/admin/members/token\" class=\"inline-form\"><input type=\"hidden\" name=\"csrf\" value=\"{form_token}\"><input type=\"hidden\" name=\"member_id\" value=\"{}\"><p class=\"meta\">8 小时内可用链接直接登录此账号，只显示一次；日常请用密码或账号中心登录。</p><div class=\"form-actions\"><button type=\"submit\">签发令牌</button></div></form></details>",
                    escape_text(&member.member_id),
                    escape_text(&member.member_id)
                ));
            } else {
                member_dialog
                    .push_str("<p class=\"meta\">只读查看：账号安全设置需要成员管理权限。</p>");
            }
        } else if member.status == "pending" {
            if matches!(member.account, AccountDisplay::External(_)) {
                member_dialog.push_str("<p class=\"member-hint\">账号中心尚未激活，激活后下次同步自动启用；待启用成员不能设置本地密码，也不能签发应急登录令牌。</p>");
            } else {
                member_dialog.push_str("<p class=\"member-hint\">账号尚未启用，不能设置本地密码或签发应急登录令牌。</p>");
            }
        } else if member.status == "suspended" {
            member_dialog.push_str(
                "<p class=\"meta\">成员已停用，恢复在职后才能设置本地密码或签发应急令牌。</p>",
            );
        } else {
            member_dialog
                .push_str("<p class=\"meta\">成员已离职，不能再设置本地密码或签发应急令牌。</p>");
        }
        member_dialog.push_str("</section>");

        // 4. 状态变更（危险区）
        let actions = member_status_actions(&member.status);
        if can_manage_members && !actions.is_empty() {
            member_dialog
                .push_str("<section class=\"member-section member-danger-zone\"><h3>状态变更</h3>");
            member_dialog.push_str(&format!(
                "<p class=\"meta\">当前状态：{}。以下操作会立即影响登录与会话，请填原因并确认。</p>",
                super::people::status_label(&member.status)
            ));
            for action in actions {
                member_dialog.push_str(&format!(
                    "<details class=\"danger-fold\"><summary class=\"btn-ghost btn-sm danger\">{}</summary><form method=\"post\" action=\"/admin/members/status\" class=\"confirm-form\"><input type=\"hidden\" name=\"csrf\" value=\"{form_token}\"><input type=\"hidden\" name=\"member_id\" value=\"{}\"><input type=\"hidden\" name=\"employment_status\" value=\"{}\"><input type=\"hidden\" name=\"return_member\" value=\"{}\"><p class=\"confirm-warn\">{}</p><label class=\"field-label\">原因<input name=\"reason\" maxlength=\"1000\" required placeholder=\"{}\"></label><div class=\"confirm-actions\"><button type=\"button\" class=\"ghost\" data-details-close>取消</button><button type=\"submit\" class=\"danger\">{}</button></div></form></details>",
                    action.label,
                    escape_text(&member.member_id),
                    action.target,
                    escape_text(&member.member_id),
                    action.warning,
                    action.placeholder,
                    action.confirm
                ));
            }
            member_dialog.push_str("</section>");
        }
        member_dialog.push_str("</div></dialog>");
        content.push_str(&member_dialog);
    }

    // 邀请抽屉（有邀请权限才画）。
    if can_invite {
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
        .fetch_all(pool)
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
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        // 让摘要里的「有效邀请」也有数。
        if let Some(first_line_start) = content.find("<p class=\"sub members-summary\">")
            && let Some(close) = content[first_line_start..].find("</p>")
        {
            let insert_at = first_line_start + close;
            content.insert_str(insert_at, &format!(" · 有效邀请 {}", invitations.len()));
        }
        let auto = if view.invite.as_deref() == Some("1") {
            " data-auto-open=\"true\""
        } else {
            ""
        };
        let mut position_options =
            String::from("<option value=\"\">不指定岗位（先加入成员目录）</option>");
        for (id, code, title) in &vacancies {
            position_options.push_str(&format!(
                "<option value=\"{}\">{} · {}</option>",
                escape_text(id),
                escape_text(code),
                escape_text(title)
            ));
        }
        let mut invite = format!(
            "<dialog class=\"side-drawer invite-drawer\" id=\"invite-drawer\"{auto} aria-labelledby=\"invite-drawer-title\">\
             <div class=\"drawer-head\"><h2 id=\"invite-drawer-title\">邀请成员</h2><button type=\"button\" class=\"dialog-x\" data-dialog-close aria-label=\"关闭邀请抽屉\">×</button></div>\
             <div class=\"drawer-body\">"
        );
        if view.invite_revoked.is_some() {
            invite.push_str("<div class=\"flash drawer-flash\" role=\"status\">邀请已撤销。</div>");
        }
        if view.invite_error.as_deref() == Some("vacant") {
            invite.push_str("<div class=\"flash error flash-inline drawer-flash\" role=\"alert\">这个岗位已经有在职的人，或者不存在。请换一个空缺岗位，或选择不指定岗位。</div>");
        }
        if let Some(OneTime::Invitation { link, code, days }) = &one_time {
            invite.push_str(&format!(
                "<section class=\"once-card\" role=\"status\"><h3>邀请已生成（{days} 天有效）</h3><p class=\"meta\">把链接或邀请码发给对方，只能使用一次。这串内容只显示这一次，请现在复制。</p>\
                 <label class=\"field-label\">邀请链接</label><div class=\"once-copy-row\"><textarea readonly rows=\"2\" id=\"invite-link\">{}</textarea><button type=\"button\" class=\"ghost\" data-copy-target=\"invite-link\">复制链接</button><span class=\"meta\" data-copy-status=\"invite-link\" role=\"status\"></span></div>\
                 <div class=\"invite-code-row\"><span class=\"meta\">邀请码</span><code id=\"invite-code\" class=\"invite-code\">{}</code><button type=\"button\" class=\"ghost btn-sm\" data-copy-target=\"invite-code\">复制邀请码</button><span class=\"meta\" data-copy-status=\"invite-code\" role=\"status\"></span></div></section>",
                escape_text(link),
                escape_text(code)
            ));
        }
        invite.push_str(&format!(
            "<form method=\"post\" action=\"/admin/invitations\" class=\"drawer-form invite-form\"><input type=\"hidden\" name=\"csrf\" value=\"{form_token}\">\
             <p class=\"sub\">生成一次性邀请链接，受邀人自己填账号、姓名和密码加入。指定岗位时部门和权限跟着岗位走；不指定时先加入成员目录，之后再安排岗位。</p>\
             <label class=\"field-label\">岗位（可选）<select name=\"position_id\">{position_options}</select></label>\
             {}\
             <div class=\"invite-row\"><label class=\"field-label\">有效期<select name=\"days\"><option value=\"1\">1 天</option><option value=\"7\" selected>7 天</option><option value=\"30\">30 天</option></select></label><label class=\"field-label\">备注<input name=\"note\" maxlength=\"120\" placeholder=\"例如：财务部新同事\"></label></div>\
             <div class=\"form-actions\"><button type=\"submit\">生成邀请</button></div></form>\
             <div class=\"invite-active\"><h3>有效邀请（{}）</h3>",
            if vacancies.is_empty() {
                "<p class=\"meta\">当前没有空缺岗位，可以直接不指定岗位邀请。</p>"
            } else {
                ""
            },
            invitations.len()
        ));
        if invitations.is_empty() {
            invite.push_str("<div class=\"invite-empty\"><strong>暂无有效邀请</strong><p class=\"meta\">生成后会显示在这里，过期或撤销后消失。</p></div>");
        } else {
            invite.push_str("<ul class=\"invite-list\">");
            for (id, title, org, note, expires) in &invitations {
                invite.push_str(&format!(
                    "<li class=\"invite-item\"><div class=\"invite-item-main\"><strong>{}</strong><span class=\"meta\">{} · 备注：{} · 到期 {}</span></div><form method=\"post\" action=\"/admin/invitations/{}/revoke\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{form_token}\"><button type=\"submit\" class=\"btn-ghost btn-sm\">撤销</button></form></li>",
                    escape_text(if title.is_empty() { "未指定岗位（加入后安排）" } else { title }),
                    escape_text(if org.is_empty() { "—" } else { org }),
                    escape_text(if note.is_empty() { "—" } else { note }),
                    escape_text(expires),
                    escape_text(id)
                ));
            }
            invite.push_str("</ul>");
        }
        invite.push_str("</div></div></dialog>");
        content.push_str(&invite);
    }

    // 新建成员表单（右侧抽屉）。
    if can_manage_members {
        let auto = if view.new.as_deref() == Some("1") {
            " data-auto-open=\"true\""
        } else {
            ""
        };
        content.push_str(&format!(
            "<dialog class=\"side-drawer\" id=\"new-member-drawer\"{auto} aria-labelledby=\"new-member-title\">\
             <div class=\"drawer-head\"><h2 id=\"new-member-title\">新建成员</h2><button type=\"button\" class=\"dialog-x\" data-dialog-close aria-label=\"关闭\">×</button></div>\
             <form method=\"post\" action=\"/admin/members\" class=\"drawer-body drawer-form\">\
             <input type=\"hidden\" name=\"csrf\" value=\"{form_token}\">\
             <p class=\"sub\">本地账号用于密码登录；来自账号中心的成员由组织同步自动创建绑定，不需要在这里重复新建。</p>\
             <label class=\"field-label\">账号<input name=\"username\" maxlength=\"40\" autocomplete=\"off\" required></label>\
             <label class=\"field-label\">姓名<input name=\"display_name\" maxlength=\"80\" required autocomplete=\"off\"></label>\
             <label class=\"field-label\">状态<select name=\"employment_status\"><option value=\"active\">在职</option><option value=\"pending\">待启用</option><option value=\"suspended\">停用</option></select></label>\
             <div class=\"drawer-foot\"><button type=\"button\" class=\"ghost\" data-dialog-close>取消</button><button type=\"submit\">新建成员</button></div></form></dialog>"
        ));
    }

    let caps = super::shell::caps(pool, token).await;
    private(Html(super::shell::page_caps(
        "成员与权限",
        &super::shell::rails("/admin/members"),
        &[],
        &[],
        &content,
        &caps,
    )))
}

pub(super) async fn member_password_one_time_response(
    pool: &PgPool,
    token: &str,
    member_id: &str,
    password: &str,
    generated: bool,
) -> Response {
    let Some(admin) = admin(pool, token).await else {
        return login_redirect("/admin/members");
    };
    let view = MemberListView {
        member: Some(member_id.to_owned()),
        ..MemberListView::default()
    };
    render_members_page(
        pool,
        token,
        &admin,
        &view,
        Some(OneTime::Password {
            member_id: member_id.to_owned(),
            password: password.to_owned(),
            generated,
        }),
    )
    .await
}

pub(super) async fn member_token_one_time_response(
    pool: &PgPool,
    token: &str,
    member_id: &str,
    login: &str,
) -> Response {
    let Some(admin) = admin(pool, token).await else {
        return login_redirect("/admin/members");
    };
    let view = MemberListView {
        member: Some(member_id.to_owned()),
        ..MemberListView::default()
    };
    render_members_page(
        pool,
        token,
        &admin,
        &view,
        Some(OneTime::Token {
            member_id: member_id.to_owned(),
            login: login.to_owned(),
        }),
    )
    .await
}

pub(super) async fn invitation_one_time_response(
    pool: &PgPool,
    token: &str,
    link: &str,
    code: &str,
    days: i64,
) -> Response {
    let Some(admin) = admin(pool, token).await else {
        return login_redirect("/admin/members");
    };
    let view = MemberListView {
        invite: Some("1".to_owned()),
        ..MemberListView::default()
    };
    render_members_page(
        pool,
        token,
        &admin,
        &view,
        Some(OneTime::Invitation {
            link: link.to_owned(),
            code: code.to_owned(),
            days,
        }),
    )
    .await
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
    render_members_page(&pool, token, &admin, &view, None).await
}

/// 旧独立邀请页地址保留兼容：跳到成员页并自动打开同一个邀请抽屉。
pub(super) async fn invitations_page(headers: HeaderMap) -> Response {
    if super::session::cookie(&headers).is_none() {
        return login_redirect("/admin/members?invite=1");
    }
    private(Redirect::to("/admin/members?invite=1"))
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
    if !admin.company && !admin.can("workforce.assignments", "manage") {
        return denied("安排任职需要 workforce.assignments/manage 权限。");
    }
    if form_value(&pairs, "csrf") != csrf(token, MEMBER_FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let member_id = form_value(&pairs, "member_id");
    let position_id = form_value(&pairs, "position_id");
    if !canonical_uuid(member_id) || !canonical_uuid(position_id) {
        return private(StatusCode::BAD_REQUEST);
    }
    let reason = form_value(&pairs, "reason");
    let created: Option<String> = sqlx::query_scalar(
        "INSERT INTO oams.position_assignments
           (member_id, position_id, assignment_type, status, starts_at, reason, created_by)
         SELECT $1::text::uuid, p.position_id,
                CASE WHEN EXISTS (
                    SELECT 1 FROM oams.position_assignments a
                     WHERE a.member_id = $1::text::uuid
                       AND a.assignment_type = 'primary'
                       AND a.status IN ('active', 'scheduled')
                       AND a.starts_at <= now()
                       AND (a.ends_at IS NULL OR now() < a.ends_at)
                ) THEN 'concurrent' ELSE 'primary' END,
                'active', now(), $3, $4::text::uuid
           FROM oams.positions p
           JOIN oams.org_units o USING (org_unit_id)
          WHERE p.position_id = $2::text::uuid
            AND p.status = 'active' AND o.status = 'active'
         RETURNING assignment_id::text",
    )
    .bind(member_id)
    .bind(position_id)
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
    private(Redirect::to(&member_return_url(member_id, "assigned=1")))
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
        return private(Redirect::to(&format!(
            "/admin/members?member={member_id}&token_error=1"
        )));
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
    member_token_one_time_response(pool, token, &member_id, &login).await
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
            return private(Redirect::to("/admin/members?invite=1&invite_error=vacant"));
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
    invitation_one_time_response(&pool, token, &link, &code, days).await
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
    private(Redirect::to("/admin/members?invite=1&invite_revoked=1"))
}

type OrgRow = (
    String,
    String,
    String,
    String,
    Option<String>,
    String,
    String,
    i64,
);

#[derive(Deserialize, Default)]
pub(super) struct SetupView {
    icon: Option<String>,
    changed: Option<String>,
    created: Option<String>,
    new: Option<String>,
    error: Option<String>,
}

pub(super) async fn setup_page(
    State(pool): State<PgPool>,
    Query(view): Query<SetupView>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = super::session::cookie(&headers) else {
        return login_redirect("/setup");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/setup");
    };
    if !admin.can("workforce.org_units", "manage") {
        return denied("管理组织架构需要 workforce.org_units/manage 权限。");
    }
    let orgs: Vec<OrgRow> = sqlx::query_as(
        "SELECT o.org_unit_id::text, o.org_code, o.name, o.unit_type,
                o.parent_org_unit_id::text, o.status, COALESCE(o.icon_key, 'files'),
                (SELECT count(DISTINCT a.member_id)
                   FROM oams.position_assignments a
                   JOIN oams.positions p USING (position_id)
                  WHERE p.org_unit_id = o.org_unit_id
                    AND a.status IN ('active', 'scheduled')
                    AND a.starts_at <= now()
                    AND (a.ends_at IS NULL OR now() < a.ends_at))::bigint
           FROM oams.org_units o
          ORDER BY (o.unit_type <> 'company'), o.org_code, o.name",
    )
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let mut options = String::new();
    for (id, code, name, _, _, status, _, _) in &orgs {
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
    let mut children: HashMap<Option<String>, Vec<usize>> = HashMap::new();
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
    let mut content = format!(
        "<div class=\"wh-page-head\"><div>{heading}<p class=\"sub\">部门按上下级排列，名称旁显示当前图标；点击图标或「换图标」在本页弹窗选择，停用部门保留图标但不能更换。</p></div><div class=\"wh-page-actions\"><button type=\"button\" class=\"btn\" data-open-dialog=\"org-create-drawer\">＋ 新建部门</button></div></div>"
    );
    if view.created.is_some() {
        content.push_str("<div class=\"flash\" role=\"status\">部门已创建。</div>");
    }
    if let Some(code) = view.changed.as_deref() {
        let label = icon_label(code);
        content.push_str(&format!(
            "<div class=\"flash\" role=\"status\">已换为「{}」。</div>",
            escape_text(label)
        ));
    }
    if view.error.as_deref() == Some("duplicate") {
        content.push_str(
            "<div class=\"flash error flash-inline\" role=\"alert\">部门编号已存在，请换一个编号。</div>",
        );
    } else if view.error.as_deref() == Some("icon") {
        content.push_str(
            "<div class=\"flash error flash-inline\" role=\"alert\">图标选项无效，请重新选择。</div>",
        );
    }
    content.push_str(&format!(
        "<div class=\"table-wrap\"><table class=\"wh-table setup-table\"><thead><tr><th>部门</th><th>类型</th><th>状态</th><th>成员人数</th><th>操作</th></tr></thead><tbody>{rows}</tbody></table></div>"
    ));

    // 新建部门抽屉：首屏先给组织列表，点按钮才展开表单。
    let auto_open = if view.new.as_deref() == Some("1") {
        " data-auto-open=\"true\""
    } else {
        ""
    };
    content.push_str(&format!(
        "<dialog class=\"side-drawer\" id=\"org-create-drawer\" aria-labelledby=\"org-create-title\"{auto_open}>\
         <div class=\"drawer-head\"><h2 id=\"org-create-title\">新建部门</h2><button type=\"button\" class=\"dialog-x\" data-dialog-close aria-label=\"关闭\">×</button></div>\
         <form method=\"post\" action=\"/setup/org-units\" class=\"drawer-body drawer-form\">\
         <input type=\"hidden\" name=\"csrf\" value=\"{}\">\
         <p class=\"sub\">新建后到「成员与权限」安排人，到「岗位」添加岗位；新部门会自动适用部门默认页面只读规则。</p>\
         <label class=\"field-label\">部门编号<input name=\"org_code\" maxlength=\"40\" required autocomplete=\"off\"></label>\
         <label class=\"field-label\">名称<input name=\"name\" maxlength=\"80\" required autocomplete=\"off\"></label>\
         <label class=\"field-label\">上级<select name=\"parent_org_unit_id\"><option value=\"\">（无）</option>{options}</select></label>\
         <label class=\"field-label\">类型<select name=\"unit_type\"><option value=\"department\">部门</option><option value=\"team\">小组</option></select></label>\
         <div class=\"drawer-foot\"><button type=\"button\" class=\"ghost\" data-dialog-close>取消</button><button type=\"submit\">新建部门</button></div></form></dialog>",
        csrf(token, ORG_FORM)
    ));

    // 换图标弹窗：旧地址 /setup/icons/{id} 跳到 /setup?icon={id} 后自动打开同一个弹窗。
    if let Some(target) = view.icon.as_deref().and_then(|id| {
        orgs.iter()
            .find(|(org_id, _, _, _, _, status, _, _)| org_id == id && status == "active")
    }) {
        let (id, _, name, _, _, _, current, _) = target;
        let current = icon_display_key(current);
        let current_label = icon_label(current);
        let total_icons: usize = ICON_GROUPS.iter().map(|group| group.icons.len()).sum();
        let mut group_sections = String::new();
        for (group_index, group) in ICON_GROUPS.iter().enumerate() {
            let mut choices = String::new();
            for (key, label) in group.icons {
                let selected = if *key == current { " checked" } else { "" };
                let current_class = if *key == current { " is-current" } else { "" };
                let badge = if *key == current {
                    "<span class=\"icon-choice-badge\">当前</span>"
                } else {
                    ""
                };
                choices.push_str(&format!(
                    "<label class=\"icon-choice{current_class}\" data-icon-choice data-icon-key=\"{key}\" data-icon-label=\"{label}\" title=\"{label}\"><input type=\"radio\" name=\"icon\" value=\"{key}\" aria-label=\"{label}\"{selected}><span class=\"icon-choice-box\">{}</span><span class=\"icon-choice-name\">{label}</span><span class=\"icon-choice-check\" aria-hidden=\"true\">✓</span>{badge}</label>",
                    icon_svg_markup(key)
                ));
            }
            let heading_id = format!("icon-section-title-{group_index}");
            group_sections.push_str(&format!(
                "<section class=\"icon-section\" data-icon-group aria-labelledby=\"{heading_id}\"><h3 class=\"icon-section-title\" id=\"{heading_id}\">{}<span class=\"icon-section-count\" data-group-count data-group-total=\"{}\">{}</span></h3><div class=\"icon-grid\">{choices}</div></section>",
                escape_text(group.title),
                group.icons.len(),
                group.icons.len(),
            ));
        }
        content.push_str(&format!(
            "<dialog class=\"oams-dialog icon-dialog\" id=\"icon-dialog\" data-icon-dialog data-auto-open=\"true\" data-current=\"{}\" data-org=\"{}\" aria-labelledby=\"icon-dialog-title\">\
             <form method=\"post\" action=\"/setup/icons/{}\">\
             <input type=\"hidden\" name=\"csrf\" value=\"{}\">\
             <div class=\"dialog-head\"><div><h2 id=\"icon-dialog-title\">换图标 · {}</h2><p class=\"icon-current-line\">当前：<span class=\"icon-current-pill\"><span class=\"icon-current-svg\">{}</span>{}</span></p></div><button type=\"button\" class=\"dialog-x\" data-dialog-close aria-label=\"关闭\">×</button></div>\
             <div class=\"icon-search-bar\"><div class=\"icon-search-field\"><input type=\"search\" id=\"icon-search-input\" class=\"icon-search-input\" data-icon-search placeholder=\"搜索图标，如：直播、radio\" aria-label=\"搜索图标（中文名或英文名）\" autocomplete=\"off\" spellcheck=\"false\" enterkeyhint=\"search\"></div><span class=\"icon-search-count\" data-icon-count role=\"status\" aria-live=\"polite\">共 {total_icons} 个</span><button type=\"button\" class=\"btn-ghost btn-sm icon-search-clear\" data-icon-search-clear hidden>清空搜索</button></div>\
             <div class=\"icon-catalog\" data-icon-groups>{group_sections}<div class=\"icon-empty\" data-icon-empty hidden><strong>没有找到匹配的图标</strong><span>换个关键词，或清空搜索查看全部图标。</span></div></div>\
             <div class=\"dialog-foot\"><span class=\"meta\">点选只是预览，保存后才生效。</span><button type=\"button\" class=\"ghost\" data-dialog-close>取消</button><button type=\"submit\">保存</button></div>\
             </form></dialog>",
            escape_text(current),
            escape_text(id),
            escape_text(id),
            csrf(token, ORG_ICON_FORM),
            escape_text(name),
            icon_svg_markup(current),
            escape_text(current_label),
        ));
    }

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
    orgs: &[OrgRow],
    children: &HashMap<Option<String>, Vec<usize>>,
    index: usize,
    depth: usize,
    rows: &mut String,
    visited: &mut std::collections::HashSet<usize>,
) {
    if index >= orgs.len() || !visited.insert(index) {
        return;
    }
    let (id, code, name, kind, _, status, icon, members) = &orgs[index];
    let label = match kind.as_str() {
        "company" => "公司",
        "team" | "group" => "小组",
        _ => "部门",
    };
    let active = status == "active";
    let state = if active { "启用中" } else { "已停用" };
    let prefix = if depth == 0 {
        String::new()
    } else {
        format!("{}└ ", "　".repeat(depth - 1))
    };
    let current_label = icon_label(icon);
    let icon_markup = icon_svg_markup(icon);
    let icon_part = if active {
        format!(
            "<a class=\"org-icon-btn\" href=\"/setup?icon={}\" data-org-icon-link title=\"当前图标：{}\" aria-label=\"换图标 · {}（当前图标：{}）\">{icon_markup}</a>",
            escape_text(id),
            escape_text(current_label),
            escape_text(name),
            escape_text(current_label)
        )
    } else {
        format!(
            "<span class=\"org-icon-btn is-inactive\" title=\"当前图标：{}\"><span class=\"sr-only\">当前图标：{}</span>{icon_markup}</span>",
            escape_text(current_label),
            escape_text(current_label)
        )
    };
    let action = if active {
        format!(
            "<a class=\"btn-ghost btn-sm org-icon-change\" href=\"/setup?icon={}\" data-org-icon-link>换图标</a>",
            escape_text(id)
        )
    } else {
        "<span class=\"meta\">不可更换</span>".to_owned()
    };
    rows.push_str(&format!(
        "<tr class=\"org-row{}\"><td><div class=\"org-name-cell\">{icon_part}<div class=\"org-name-text\"><span class=\"org-name-main\">{}{}</span><span class=\"org-code\">{}</span></div></div></td><td>{label}</td><td><span class=\"org-state {}\">{state}</span></td><td>{members}</td><td class=\"org-action-cell\">{action}</td></tr>",
        if active { "" } else { " is-inactive" },
        prefix,
        escape_text(name),
        escape_text(code),
        if active { "is-active" } else { "is-inactive" }
    ));
    if let Some(kids) = children.get(&Some(id.clone())) {
        for kid in kids {
            push_org_tree(orgs, children, *kid, depth + 1, rows, visited);
        }
    }
}

/// 旧独立换图标页地址保留兼容：回组织页并自动打开同一个部门图标弹窗。
pub(super) async fn org_icon_page(
    axum::extract::Path(org): axum::extract::Path<String>,
) -> Response {
    if canonical_uuid(&org) {
        private(Redirect::to(&format!("/setup?icon={org}")))
    } else {
        private(Redirect::to("/setup"))
    }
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
    if !icon_known(icon) {
        return private(Redirect::to(&format!("/setup?icon={org}&error=icon")));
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
    let label = icon_label(icon);
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events (actor_member_id, event_type, subject_type, subject_id, reason) VALUES ($1::text::uuid, 'org_unit.icon_changed', 'org_unit', $2::text::uuid, $3)",
    )
    .bind(&admin.member)
    .bind(&org)
    .bind(format!("把部门图标换成了「{label}」"))
    .execute(&pool)
    .await;
    private(Redirect::to(&format!("/setup?changed={icon}")))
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

#[cfg(test)]
mod tests {
    use super::{
        ICON_GROUPS, icon_display_key, icon_known, icon_label, member_joined_cell,
        member_login_cell, member_status_actions,
    };
    use crate::shell::icon_svg;

    const LEGACY_ICONS: [(&str, &str); 14] = [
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

    #[test]
    fn icon_catalog_has_sixty_unique_keys_and_labels_in_seven_groups() {
        let choices: Vec<(&str, &str)> = ICON_GROUPS
            .iter()
            .flat_map(|group| group.icons.iter().copied())
            .collect();
        assert_eq!(choices.len(), 60);
        let keys: std::collections::HashSet<&str> = choices.iter().map(|(key, _)| *key).collect();
        let labels: std::collections::HashSet<&str> =
            choices.iter().map(|(_, label)| *label).collect();
        assert_eq!(keys.len(), 60, "图标 key 必须唯一");
        assert_eq!(labels.len(), 60, "图标中文名必须唯一");
        assert!(
            choices
                .iter()
                .all(|(key, label)| !key.trim().is_empty() && !label.trim().is_empty())
        );
        let titles: Vec<&str> = ICON_GROUPS.iter().map(|group| group.title).collect();
        assert_eq!(
            titles,
            vec![
                "常用",
                "生产与供应链",
                "内容与创意",
                "技术与数据",
                "人事与行政",
                "服务与保障",
                "通用与扩展",
            ]
        );
        let counts: Vec<usize> = ICON_GROUPS.iter().map(|group| group.icons.len()).collect();
        assert_eq!(counts, vec![14, 9, 7, 8, 8, 8, 6]);
    }

    #[test]
    fn legacy_fourteen_icons_keep_their_keys_and_labels() {
        for (key, label) in LEGACY_ICONS {
            assert!(icon_known(key), "缺少旧图标 {key}");
            assert_eq!(icon_label(key), label);
        }
        assert_eq!(icon_label("monitor"), "信息");
        assert_eq!(icon_label("briefcase"), "公文包");
    }

    #[test]
    fn new_icons_are_accepted_and_have_distinct_svg_shapes() {
        let fallback = icon_svg("not-a-built-in-icon");
        for key in [
            "factory",
            "warehouse",
            "package",
            "truck",
            "shopping-cart",
            "store",
            "receipt",
            "badge-check",
            "boxes",
            "camera",
            "clapperboard",
            "radio",
            "newspaper",
            "palette",
            "pen-tool",
            "sparkles",
            "code",
            "cpu",
            "server",
            "database",
            "chart-column",
            "trending-up",
            "key-round",
            "network",
            "user-plus",
            "id-card",
            "graduation-cap",
            "building-2",
            "landmark",
            "calendar-days",
            "archive",
            "folder-open",
            "headset",
            "shield",
            "scale",
            "heart-handshake",
            "utensils",
            "car",
            "flag",
            "presentation",
            "wrench",
            "zap",
            "leaf",
            "globe",
            "map-pin",
            "lightbulb",
        ] {
            assert!(icon_known(key), "内置目录缺少 {key}");
            assert_ne!(icon_svg(key), fallback, "{key} 没有自己的图形");
            assert!(
                icon_svg(key).starts_with('<') && icon_svg(key).ends_with("/>"),
                "{key} 应输出线性 SVG 片段"
            );
        }
        for (key, _) in ICON_GROUPS.iter().flat_map(|group| group.icons.iter()) {
            assert!(icon_known(key));
        }
        for (key, _) in ICON_GROUPS.iter().flat_map(|group| group.icons.iter()) {
            if *key == "files" {
                continue;
            }
            assert_ne!(icon_svg(key), icon_svg("files"), "{key} 与文件图标重复");
            for (other, _) in ICON_GROUPS.iter().flat_map(|group| group.icons.iter()) {
                if other != key {
                    assert_ne!(
                        icon_svg(key),
                        icon_svg(other),
                        "{key} 与 {other} 的图形重复"
                    );
                }
            }
        }
    }

    #[test]
    fn unknown_icon_falls_back_to_files_everywhere() {
        for unknown in ["unknown", "legacy-icon", ""] {
            assert!(!icon_known(unknown));
            assert_eq!(icon_label(unknown), "文件");
            assert_eq!(icon_svg(unknown), icon_svg("files"));
            assert_eq!(icon_display_key(unknown), "files");
        }
        assert_eq!(icon_display_key("utensils"), "utensils");
    }

    #[test]
    fn icon_submission_accepts_only_builtin_keys() {
        for (key, _) in ICON_GROUPS.iter().flat_map(|group| group.icons.iter()) {
            assert!(icon_known(key), "{key} 应允许提交");
        }
        for invalid in [
            "Factory",
            "files ",
            " factory",
            "custom-logo",
            "../files",
            "<svg><script>alert(1)</script></svg>",
            "https://example.com/icon.svg",
            "",
        ] {
            assert!(!icon_known(invalid), "{invalid:?} 不应被接受");
        }
    }

    #[test]
    fn member_time_cells_format_dates_and_missing_logins_safely() {
        assert_eq!(member_joined_cell(""), "<span class=\"meta\">—</span>");
        assert_eq!(
            member_joined_cell("2026-11-15"),
            "<span class=\"member-time\">2026-11-15</span>"
        );
        assert_eq!(member_login_cell(""), "<span class=\"meta\">未登录</span>");
        let login = member_login_cell("2026-12-20 10:30");
        assert!(login.contains("member-time-date\">2026-12-20</span>"));
        assert!(login.contains("member-time-clock\">10:30</span>"));
        assert!(!member_joined_cell("<b>").contains("<b>"));
        assert!(member_joined_cell("<b>").contains("&lt;b&gt;"));
    }

    #[test]
    fn status_actions_only_offer_state_appropriate_moves() {
        let active: Vec<&str> = member_status_actions("active")
            .iter()
            .map(|action| action.target)
            .collect();
        assert_eq!(active, vec!["suspended", "departed"]);
        let pending: Vec<&str> = member_status_actions("pending")
            .iter()
            .map(|action| action.target)
            .collect();
        assert_eq!(pending, vec!["suspended", "departed"]);
        let suspended: Vec<&str> = member_status_actions("suspended")
            .iter()
            .map(|action| action.target)
            .collect();
        assert_eq!(suspended, vec!["active", "departed"]);
        let departed: Vec<&str> = member_status_actions("departed")
            .iter()
            .map(|action| action.target)
            .collect();
        assert_eq!(departed, vec!["active"]);
    }
}
