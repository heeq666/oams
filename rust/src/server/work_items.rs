use super::{
    pages::{API_MEMBER, GRANT_CONTEXT, canonical_uuid},
    session::{bearer, digest, private},
};
use axum::{
    Json,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;

#[derive(Deserialize)]
pub(super) struct Filters {
    org_unit_id: Option<String>,
    position_id: Option<String>,
    mine: Option<String>,
    open_only: Option<String>,
}

fn boolean(value: Option<&str>) -> Option<bool> {
    match value.map(str::to_ascii_lowercase).as_deref() {
        None | Some("0" | "false" | "f" | "off" | "no" | "n") => Some(false),
        Some("1" | "true" | "t" | "on" | "yes" | "y") => Some(true),
        _ => None,
    }
}

const LIST: &str = "
, read_grants AS (
    SELECT * FROM grants WHERE resource='workforce.work_items' AND action='read'
), readable_departments AS (
    SELECT org_unit_id FROM seats
    UNION
    SELECT scope_org_unit_id FROM read_grants WHERE scope_type='org_unit'
    GROUP BY scope_org_unit_id HAVING NOT bool_or(effect='deny')
    UNION
    SELECT org_unit_id FROM oams.org_units WHERE status='active' AND unit_type<>'company'
      AND NOT EXISTS (SELECT 1 FROM seats)
      AND EXISTS (SELECT 1 FROM read_grants WHERE scope_type='all' AND effect='allow')
), flags AS (
    SELECT EXISTS (SELECT 1 FROM read_grants GROUP BY resource HAVING NOT bool_or(effect='deny')) AS can_read,
           EXISTS (SELECT 1 FROM assignments a JOIN oams.positions p USING (position_id)
                   JOIN oams.org_units o USING (org_unit_id) WHERE o.unit_type='company') AS company_seat,
           $2::text IS NULL OR EXISTS (SELECT 1 FROM company_admin)
             OR EXISTS (SELECT 1 FROM department_scope WHERE org_unit_id=$2::text::uuid) AS valid_scope,
           m.app_id IS NULL OR EXISTS (SELECT 1 FROM oams.app_authorizations g
               WHERE g.app_id=m.app_id AND g.member_id=m.member_id AND g.revoked_at IS NULL
                 AND g.valid_until>now() AND 'work_items:read:dept'=ANY(g.scopes)) AS app_allowed
    FROM member m
)
SELECT f.can_read, f.app_allowed, f.valid_scope, COALESCE((
    SELECT jsonb_agg(to_jsonb(items) ORDER BY CASE items.status WHEN 'blocked' THEN 0 WHEN 'in_progress' THEN 1 ELSE 2 END,
           items.needs_decision DESC, items.updated_at DESC, items.work_item_id)
    FROM (
        SELECT w.work_item_id, w.org_unit_id, w.position_id, w.title, w.kind, w.status,
               w.blocked_reason, w.needs_decision, w.created_at, w.updated_at,
               p.position_code, p.title AS position_title, o.org_code, o.name AS org_name
        FROM oams.work_items w JOIN oams.positions p USING (position_id)
        JOIN oams.org_units o ON o.org_unit_id=w.org_unit_id
        WHERE f.can_read AND f.app_allowed AND f.valid_scope
          AND (f.company_seat OR w.org_unit_id IN (SELECT org_unit_id FROM readable_departments))
          AND ($2::text IS NULL OR w.org_unit_id=$2::text::uuid)
          AND ($3::text IS NULL OR w.position_id=$3::text::uuid)
          AND (NOT $4 OR w.position_id IN (SELECT position_id FROM assignments))
          AND (NOT $5 OR w.status IN ('planned', 'in_progress', 'blocked'))
    ) items
), '[]'::jsonb)::text FROM flags f";

pub(super) async fn list(
    State(pool): State<PgPool>,
    Query(filters): Query<Filters>,
    headers: HeaderMap,
) -> Response {
    let unauthorized = |detail| {
        private((
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"detail": detail})),
        ))
    };
    let error = |status, detail| private((status, Json(json!({"detail": detail}))));
    let Some(token) = bearer(&headers) else {
        return unauthorized("Bearer session required");
    };
    let (Some(mine), Some(open_only)) = (
        boolean(filters.mine.as_deref()),
        boolean(filters.open_only.as_deref()),
    ) else {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "筛选开关必须是布尔值");
    };
    if [&filters.org_unit_id, &filters.position_id]
        .into_iter()
        .flatten()
        .any(|id| !canonical_uuid(id))
    {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "部门或岗位编号无效");
    }
    let sql = format!("{API_MEMBER}{GRANT_CONTEXT}{LIST}");
    match sqlx::query_as::<_, (bool, bool, bool, String)>(&sql)
        .bind(digest(token))
        .bind(filters.org_unit_id)
        .bind(filters.position_id)
        .bind(mine)
        .bind(open_only)
        .fetch_optional(&pool)
        .await
    {
        Ok(Some((true, true, true, raw))) => match serde_json::from_str::<Value>(&raw) {
            Ok(value) => private(Json(value)),
            Err(_) => private(StatusCode::INTERNAL_SERVER_ERROR),
        },
        Ok(Some((false, _, _, _))) => error(StatusCode::FORBIDDEN, "缺少工作项读取权限"),
        Ok(Some((_, false, _, _))) => error(
            StatusCode::FORBIDDEN,
            "该接入方未获授权「读本部门的工作项」",
        ),
        Ok(Some(_)) => error(
            StatusCode::FORBIDDEN,
            "该部门不在授权范围内：本人岗位与被授权部门均不含该部门。",
        ),
        Ok(None) => unauthorized("Invalid or expired session"),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}
