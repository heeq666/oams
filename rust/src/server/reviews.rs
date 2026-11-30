use super::{
    pages::{HUMAN_GRANTS, canonical_uuid, csrf},
    session::{cookie, digest, private},
};
use axum::{
    Form,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde::Deserialize;
use sqlx::PgPool;
use subtle::ConstantTimeEq;

const REASONS: &[&str] = &[
    "FIELD_UNMAPPED",
    "STATUS_UNMAPPED",
    "METRIC_UNDEFINED",
    "CAPABILITY_ESCALATION",
    "MODULE_NOT_WHITELISTED",
    "LAYOUT_TOO_DEEP",
    "DATA_RULE_VIOLATION",
];

const REJECT: &str = "
, powers AS (
    SELECT EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.grants' AND action = 'manage' AND scope_type = 'all')
       AND NOT EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.grants' AND action = 'manage' AND scope_type = 'all' AND effect = 'deny') AS admin,
      EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.interfaces' AND action = 'review')
       AND NOT EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.interfaces' AND action = 'review' AND effect = 'deny') AS department,
      EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.interfaces' AND action = 'review_company')
       AND NOT EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.interfaces' AND action = 'review_company' AND effect = 'deny') AS company
), target AS (
    SELECT i.interface_id, m.member_id, i.review_stage,
           CASE WHEN i.review_stage = 'company' THEN 'company'
                WHEN p.department AND i.org_unit_id IN (SELECT org_unit_id FROM seats) THEN 'department'
                ELSE 'company_proxy' END AS acting
    FROM oams.interfaces i CROSS JOIN powers p CROSS JOIN member m
    WHERE i.interface_id = $2::text::uuid AND i.status = 'pending'
      AND (p.admin OR (i.review_stage = 'company' AND p.company)
        OR (i.review_stage = 'department' AND p.department AND (
            i.org_unit_id IN (SELECT org_unit_id FROM seats)
            OR (EXISTS (SELECT 1 FROM grants WHERE scope_type = 'org_unit' AND scope_org_unit_id = i.org_unit_id AND effect = 'allow')
             AND NOT EXISTS (SELECT 1 FROM grants WHERE scope_type = 'org_unit' AND scope_org_unit_id = i.org_unit_id AND effect = 'deny'))
            OR (NOT EXISTS (SELECT 1 FROM seats)
             AND EXISTS (SELECT 1 FROM grants WHERE scope_type = 'all' AND effect = 'allow')
             AND EXISTS (SELECT 1 FROM oams.org_units o WHERE o.org_unit_id=i.org_unit_id AND o.status='active' AND o.unit_type <> 'company')))))
    FOR UPDATE OF i
), rejected AS (
    UPDATE oams.interfaces i SET status='draft', review_stage='department', reviewed_by=t.member_id,
           reviewed_at=now(), review_note=$3, review_code=$4, updated_at=now()
    FROM target t WHERE i.interface_id=t.interface_id
    RETURNING i.interface_id, t.member_id, t.review_stage, t.acting
)
INSERT INTO oams.workforce_audit_events (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
SELECT member_id, 'interface.rejected', 'interface', interface_id, $3,
       jsonb_build_object('to', 'draft', 'review_code', $4::text, 'from_stage', review_stage, 'acting', acting)
FROM rejected";

#[derive(Deserialize)]
pub(super) struct Decision {
    csrf: String,
    note: String,
    reason_code: Option<String>,
}

pub(super) async fn reject(
    State(pool): State<PgPool>,
    Path(page): Path<String>,
    headers: HeaderMap,
    Form(decision): Form<Decision>,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    if !canonical_uuid(&page) {
        return private(StatusCode::NOT_FOUND);
    }
    let expected = csrf(token, b"oams:review-form:v1");
    if !bool::from(expected.as_bytes().ct_eq(decision.csrf.as_bytes())) {
        return private(StatusCode::FORBIDDEN);
    }
    let note = decision.note.trim();
    let code = decision
        .reason_code
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if note.is_empty() || code.is_some_and(|value| !REASONS.contains(&value)) {
        return private(StatusCode::BAD_REQUEST);
    }
    match sqlx::query(&format!("{HUMAN_GRANTS}{REJECT}"))
        .bind(digest(token))
        .bind(page)
        .bind(note)
        .bind(code)
        .execute(&pool)
        .await
    {
        Ok(result) if result.rows_affected() == 1 => private(StatusCode::NO_CONTENT),
        Ok(_) => private(StatusCode::NOT_FOUND),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}
