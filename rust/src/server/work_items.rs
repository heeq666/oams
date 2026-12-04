use super::{
    pages::{API_MEMBER, GRANT_CONTEXT, canonical_uuid},
    session::{bearer, digest, private},
};
use axum::{
    Json,
    extract::{Path, Query, State},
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

const REPORT_ACCESS: &str = "
, allowed AS (
    SELECT m.member_id, m.app_id FROM member m
    WHERE EXISTS (SELECT 1 FROM grants WHERE resource='workforce.reports' AND action=$3
                  GROUP BY action HAVING NOT bool_or(effect='deny'))
      AND (m.app_id IS NULL OR EXISTS (SELECT 1 FROM oams.app_authorizations g
           WHERE g.app_id=m.app_id AND g.member_id=m.member_id AND g.revoked_at IS NULL
             AND g.valid_until>now() AND $4::text=ANY(g.scopes)))
)";

const REPORT_WRITE: &str = "
, item AS (
    SELECT w.work_item_id, w.status, a.member_id, a.app_id,
           (w.position_id IN (SELECT position_id FROM assignments) OR EXISTS (
               SELECT 1 FROM grants WHERE resource='workforce.grants' AND action='manage'
               GROUP BY action HAVING NOT bool_or(effect='deny'))) AS assigned
    FROM oams.work_items w CROSS JOIN allowed a WHERE w.work_item_id=$2::text::uuid FOR UPDATE OF w
), inserted AS (
    INSERT INTO oams.work_item_reports (work_item_id, reported_by_member_id, submitted_via, progress_value, note, evidence)
    SELECT work_item_id, member_id, CASE WHEN app_id IS NULL THEN 'human' ELSE 'agent' END, $5, $6, $7
    FROM item WHERE assigned AND status IN ('planned','in_progress','blocked')
    RETURNING report_id, work_item_id, reported_by_member_id, submitted_via, progress_value, note, evidence, status, reported_at
), touched AS (
    UPDATE oams.work_items w SET updated_at=now() FROM inserted r WHERE w.work_item_id=r.work_item_id
    RETURNING w.work_item_id
), audited AS (
    INSERT INTO oams.workforce_audit_events (actor_member_id,event_type,subject_type,subject_id,reason,after_state)
    SELECT r.reported_by_member_id,'work_item_report.created','work_item_report',r.report_id,
           CASE r.submitted_via WHEN 'agent' THEN '通过 AI 助手 提交了进展' ELSE '通过 本人 提交了进展' END,
           to_jsonb(r) FROM inserted r JOIN touched USING (work_item_id) RETURNING subject_id
)
SELECT CASE WHEN NOT EXISTS (SELECT 1 FROM allowed) THEN 403
            WHEN NOT EXISTS (SELECT 1 FROM item) THEN 404
            WHEN EXISTS (SELECT 1 FROM item WHERE status NOT IN ('planned','in_progress','blocked')) THEN 409
            WHEN NOT EXISTS (SELECT 1 FROM audited) THEN 403 ELSE 201 END,
       (SELECT to_jsonb(r)::text FROM inserted r JOIN audited a ON a.subject_id=r.report_id)
FROM member";

const REPORT_READ: &str = "
, item AS (
    SELECT w.work_item_id, EXISTS (SELECT 1 FROM company_admin) OR w.org_unit_id IN (
        SELECT org_unit_id FROM department_scope) AS visible
    FROM oams.work_items w CROSS JOIN allowed WHERE w.work_item_id=$2::text::uuid
)
SELECT CASE WHEN NOT EXISTS (SELECT 1 FROM allowed) THEN 403
            WHEN NOT EXISTS (SELECT 1 FROM item) THEN 404
            WHEN NOT EXISTS (SELECT 1 FROM item WHERE visible) THEN 403 ELSE 200 END,
       (SELECT COALESCE(jsonb_agg(jsonb_build_object(
            'report_id',r.report_id,'reported_by_member_id',r.reported_by_member_id,'reported_by',m.display_name,
            'submitted_via',r.submitted_via,'progress_value',r.progress_value,'note',r.note,'evidence',r.evidence,
            'status',r.status,'retracted_at',r.retracted_at,'reported_at',r.reported_at)
            ORDER BY r.reported_at DESC,r.report_id DESC), '[]'::jsonb)::text
        FROM item i JOIN oams.work_item_reports r USING (work_item_id)
        JOIN oams.workforce_members m ON m.member_id=r.reported_by_member_id WHERE i.visible)
FROM member";

#[derive(Deserialize)]
pub(super) struct Report {
    progress_value: Option<i32>,
    note: Option<String>,
    evidence: String,
}

pub(super) async fn submit_report(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(report): Json<Report>,
) -> Response {
    let Some(token) = bearer(&headers) else {
        return report_error(StatusCode::UNAUTHORIZED, "Bearer session required");
    };
    if !canonical_uuid(&id) {
        return report_error(StatusCode::UNPROCESSABLE_ENTITY, "工作项编号无效");
    }
    if report.evidence.trim().is_empty()
        || report.evidence.chars().count() > 4000
        || report
            .progress_value
            .is_some_and(|progress| !(0..=100).contains(&progress))
    {
        return report_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "evidence is required and progress_value must be between 0 and 100",
        );
    }
    let sql = format!("{API_MEMBER}{GRANT_CONTEXT}{REPORT_ACCESS}{REPORT_WRITE}");
    report_response(
        sqlx::query_as(&sql)
            .bind(digest(token))
            .bind(id)
            .bind("submit")
            .bind("reports:submit")
            .bind(report.progress_value)
            .bind(report.note)
            .bind(report.evidence)
            .fetch_optional(&pool)
            .await,
    )
}

pub(super) async fn reports(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = bearer(&headers) else {
        return report_error(StatusCode::UNAUTHORIZED, "Bearer session required");
    };
    if !canonical_uuid(&id) {
        return report_error(StatusCode::UNPROCESSABLE_ENTITY, "工作项编号无效");
    }
    let sql = format!("{API_MEMBER}{GRANT_CONTEXT}{REPORT_ACCESS}{REPORT_READ}");
    report_response(
        sqlx::query_as(&sql)
            .bind(digest(token))
            .bind(id)
            .bind("read")
            .bind("work_items:read:dept")
            .fetch_optional(&pool)
            .await,
    )
}

fn report_error(status: StatusCode, detail: &str) -> Response {
    let mut response = private((status, Json(json!({"detail":detail}))));
    if status == StatusCode::UNAUTHORIZED {
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            axum::http::HeaderValue::from_static("Bearer"),
        );
    }
    response
}

fn report_response(result: Result<Option<(i32, Option<String>)>, sqlx::Error>) -> Response {
    match result {
        Ok(Some((code @ (200 | 201), Some(raw)))) => match serde_json::from_str::<Value>(&raw) {
            Ok(value) => private((
                if code == 200 {
                    StatusCode::OK
                } else {
                    StatusCode::CREATED
                },
                Json(value),
            )),
            Err(_) => private(StatusCode::INTERNAL_SERVER_ERROR),
        },
        Ok(Some((403, _))) => report_error(StatusCode::FORBIDDEN, "没有此工作项或进展的操作权限"),
        Ok(Some((404, _))) => report_error(StatusCode::NOT_FOUND, "work item not found"),
        Ok(Some((409, _))) => report_error(
            StatusCode::CONFLICT,
            "cannot report progress on a closed work item",
        ),
        Ok(None) => report_error(StatusCode::UNAUTHORIZED, "Invalid or expired session"),
        Ok(Some(_)) => private(StatusCode::INTERNAL_SERVER_ERROR),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

#[derive(Deserialize)]
pub(super) struct RetractReportInput {
    reason: String,
}

/// `POST /v1/reports/{id}/retract`：成员撤回自己提交的进展（包括自己 AI 代笔的）。
/// 标成已撤回，不删记录；撤回后不再进入汇总与看板。
pub(super) async fn retract_report(
    State(pool): State<PgPool>,
    Path(report_id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<RetractReportInput>,
) -> Response {
    let error =
        |status: StatusCode, detail: &str| private((status, Json(json!({"detail": detail}))));
    let Some(token) = bearer(&headers) else {
        return private((
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"detail": "Bearer session required"})),
        ));
    };
    if !canonical_uuid(&report_id) {
        return error(StatusCode::NOT_FOUND, "report not found");
    }
    let reason = input.reason.trim();
    if reason.is_empty() || reason.chars().count() > 1000 {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "reason 必填，最多 1000 字",
        );
    }
    let member_sql = format!(
        "{API_MEMBER}
         SELECT m.member_id::text,
                (m.app_id IS NULL OR EXISTS (
                    SELECT 1 FROM oams.app_authorizations g
                     WHERE g.app_id = m.app_id AND g.member_id = m.member_id
                       AND g.revoked_at IS NULL AND g.valid_until > now()
                       AND 'reports:submit' = ANY(g.scopes)))
           FROM member m"
    );
    let member = match sqlx::query_as::<_, (String, bool)>(&member_sql)
        .bind(digest(token))
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return error(StatusCode::UNAUTHORIZED, "Invalid or expired session"),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    if !member.1 {
        return error(StatusCode::FORBIDDEN, "该接入方未获授权「提交进展」");
    }
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let prior = sqlx::query_as::<_, (String, String)>(
        "SELECT status, reported_by_member_id::text FROM oams.work_item_reports
          WHERE report_id = $1::text::uuid FOR UPDATE",
    )
    .bind(&report_id)
    .fetch_optional(&mut *tx)
    .await;
    let (status, owner) = match prior {
        Ok(Some(row)) => row,
        Ok(None) => return error(StatusCode::NOT_FOUND, "report not found"),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    if status == "retracted" {
        return error(StatusCode::CONFLICT, "report already retracted");
    }
    if owner != member.0 {
        return error(
            StatusCode::FORBIDDEN,
            "members can only retract their own reports",
        );
    }
    let updated = sqlx::query_as::<_, (String, String, String, Option<String>)>(
        "UPDATE oams.work_item_reports
            SET status = 'retracted', retracted_by_member_id = $2::text::uuid, retracted_at = now()
          WHERE report_id = $1::text::uuid
          RETURNING report_id::text, work_item_id::text, status,
                    to_char(retracted_at, 'YYYY-MM-DD HH24:MI')",
    )
    .bind(&report_id)
    .bind(&member.0)
    .fetch_one(&mut *tx)
    .await;
    let updated = match updated {
        Ok(row) => row,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let after = json!({
        "report_id": updated.0,
        "work_item_id": updated.1,
        "status": updated.2,
        "retracted_at": updated.3,
    });
    if sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
         VALUES ($1::text::uuid, 'work_item_report.retracted', 'work_item_report', $2::text::uuid, $3, $4::jsonb)",
    )
    .bind(&member.0)
    .bind(&report_id)
    .bind(reason)
    .bind(after.to_string())
    .execute(&mut *tx)
    .await
    .is_err()
        || tx.commit().await.is_err()
    {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    private(Json(after))
}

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
