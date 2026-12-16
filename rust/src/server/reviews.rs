use super::{
    pages::{API_MEMBER, GRANT_CONTEXT, HUMAN_MEMBER, canonical_uuid, csrf, page_api_token},
    session::{cookie, digest, private},
};
use axum::{
    Form, Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{Html, Redirect, Response},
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

const REVIEW_POWERS: &str = "
, powers AS (
    SELECT EXISTS (SELECT 1 FROM company_admin) AS admin,
      EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.interfaces' AND action = 'review')
       AND NOT EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.interfaces' AND action = 'review' AND effect = 'deny') AS department,
      EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.interfaces' AND action = 'review_company')
       AND NOT EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.interfaces' AND action = 'review_company' AND effect = 'deny') AS company
)";

const REVIEW_TARGET: &str = "
, target AS (
    SELECT i.interface_id, m.member_id, i.review_stage, i.version_no, i.descriptor,
           i.org_unit_id, i.slug, i.based_on,
           EXISTS (SELECT 1 FROM oams.interfaces base WHERE base.interface_id = i.based_on
                   AND base.org_unit_id <> i.org_unit_id) AS cross_department,
           CASE WHEN i.review_stage = 'company' THEN 'company'
                WHEN p.department AND i.org_unit_id IN (SELECT org_unit_id FROM seats) THEN 'department'
                ELSE 'company_proxy' END AS acting
    FROM oams.interfaces i CROSS JOIN powers p CROSS JOIN member m
    WHERE i.interface_id = $2::text::uuid AND i.status = 'pending'
      AND (p.admin OR (i.review_stage = 'company' AND p.company)
        OR (i.review_stage = 'department' AND p.department
            AND i.org_unit_id IN (SELECT org_unit_id FROM department_scope)))
    FOR UPDATE OF i
)";

const REVIEW_QUEUE: &str = "
, awaiting AS (
SELECT i.interface_id::text AS id, i.name, o.name AS department, i.review_stage, i.updated_at,
       i.version_no, i.descriptor::text AS definition,
       COALESCE(base.descriptor, live.descriptor)::text AS reference,
       p.admin OR (i.review_stage = 'company' AND p.company)
          OR (i.review_stage = 'department' AND p.department
              AND i.org_unit_id IN (SELECT org_unit_id FROM department_scope)) AS actionable
FROM oams.interfaces i JOIN oams.org_units o USING (org_unit_id)
CROSS JOIN powers p
LEFT JOIN oams.interfaces base ON base.interface_id = i.based_on
LEFT JOIN oams.interfaces live ON live.org_unit_id = i.org_unit_id AND live.slug = i.slug
     AND live.status = 'active'
WHERE i.status = 'pending' AND (p.department OR p.company) AND
      (p.admin OR p.company OR (i.review_stage = 'department' AND p.department
                              AND i.org_unit_id IN (SELECT org_unit_id FROM department_scope)))
)
SELECT p.department OR p.company, COALESCE((
    SELECT jsonb_agg(jsonb_build_array(id, name, department, review_stage, actionable,
        version_no, definition, COALESCE(reference, ''))
      ORDER BY actionable DESC, (review_stage = 'company') DESC, updated_at, id)
    FROM awaiting
), '[]'::jsonb)::text FROM powers p CROSS JOIN member";

pub(super) async fn queue(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(Redirect::to("/login?next=/reviews"));
    };
    let caps = super::shell::caps(&pool, token).await;
    let query = format!("{HUMAN_MEMBER}{GRANT_CONTEXT}{REVIEW_POWERS}{REVIEW_QUEUE}");
    let rows = match sqlx::query_as::<_, (bool, String)>(&query)
        .bind(digest(token))
        .fetch_optional(&pool)
        .await
    {
        Ok(Some((true, rows))) => rows,
        Ok(Some((false, _))) => return private(StatusCode::FORBIDDEN),
        Ok(None) => return private(Redirect::to("/login?next=/reviews")),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    type ReviewRow = (String, String, String, String, bool, i32, String, String);
    let Ok(rows) = serde_json::from_str::<Vec<ReviewRow>>(&rows) else {
        return private(StatusCode::INTERNAL_SERVER_ERROR);
    };
    // 这段样式必须放在 <main> 里：外壳只取 <main> 之间的内容，放外面的 <style> 会被丢掉。
    let mut html = String::from(
        "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><title>待审核 · OAMS</title><main>\
<style>\
.review-grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(320px,420px));justify-content:start;gap:16px}\
.review-card{background:var(--card);border:1px solid var(--line);border-radius:18px;padding:16px;margin:0}\
.review-card h2{font-size:15px;margin:0 0 4px}\
.review-meta{color:var(--muted);font-size:12px;margin:0 0 10px}\
.review-thumb{display:block;position:relative;width:100%;aspect-ratio:1200/760;border:1px solid var(--line);border-radius:12px;background:var(--bg);overflow:hidden;margin:10px 0}\
.review-thumb iframe{position:absolute;inset:0;width:400%;height:400%;border:0;transform:scale(.25);transform-origin:top left;pointer-events:none;background:var(--bg)}\
.review-diff{font-size:13px;margin:8px 0}\
.review-actions{display:flex;gap:8px;align-items:center;margin-top:10px}\
</style><h1>待审核</h1><p class=\"sub\">先看缩略图和改动摘要，再打开整页做决定。</p>",
    );
    if rows.is_empty() {
        html.push_str("<div class=\"card\"><p class=\"empty\">暂无待审核页面。</p></div>");
    } else {
        html.push_str("<div class=\"review-grid\">");
        for (id, name, department, stage, actionable, version, definition, reference) in rows {
            let name = super::pages::escape_text(&name);
            let department = super::pages::escape_text(&department);
            let stage = if stage == "company" {
                "公司终审"
            } else {
                "部门初审"
            };
            let summary = if reference.is_empty() {
                "首版：没有可对比的在线版本，请按整页审核".to_owned()
            } else {
                match (
                    serde_json::from_str::<serde_json::Value>(&reference),
                    serde_json::from_str::<serde_json::Value>(&definition),
                ) {
                    (Ok(old), Ok(new)) => {
                        oams_descriptor::review::summarize_revision(&old, &new).headline()
                    }
                    _ => "改动对比读不出来，请打开整页预览".to_owned(),
                }
            };
            let heading = if actionable {
                format!("<a href=\"/reviews/{id}/preview\">{name}</a>")
            } else {
                format!("<strong>{name}</strong>")
            };
            let thumb = if actionable {
                format!(
                    "<a class=\"review-thumb\" href=\"/reviews/{id}/preview\" aria-label=\"打开整页预览\"><iframe src=\"/reviews/{id}/thumb\" title=\"{name} 预览\" loading=\"lazy\" tabindex=\"-1\"></iframe></a>"
                )
            } else {
                String::new()
            };
            let action = if actionable {
                format!(
                    "<div class=\"review-actions\"><a class=\"btn\" href=\"/reviews/{id}/preview\">打开预览并审核 →</a></div>"
                )
            } else {
                "<div class=\"review-actions\"><span class=\"meta\">只读：不在你的审核范围</span></div>".to_owned()
            };
            html.push_str(&format!(
                "<section class=\"review-card\" data-page=\"{id}\"><h2>{heading}</h2><p class=\"review-meta\">{department} · {stage} · 第 {version} 版</p>{thumb}<p class=\"review-diff\">{}</p>{action}</section>",
                super::pages::escape_text(&summary)
            ));
        }
        html.push_str("</div>");
    }
    html.push_str("</main></html>");
    private(Html(super::shell::upgrade_caps(
        &html, "审核", "/reviews", &caps,
    )))
}

pub(super) async fn decided(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(Redirect::to("/login?next=/reviews/decided"));
    };
    let caps = super::shell::caps(&pool, token).await;
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}{REVIEW_POWERS}
SELECT COALESCE((SELECT jsonb_agg(jsonb_build_array(
    name, department, status, COALESCE(note, ''), COALESCE(code, ''), COALESCE(reviewer, ''), at)
  ORDER BY reviewed_at DESC)
FROM (
  SELECT i.name, o.name AS department, i.status, i.review_note AS note,
         i.review_code AS code, m.display_name AS reviewer, i.reviewed_at,
         to_char(i.reviewed_at AT TIME ZONE 'Asia/Shanghai', 'YYYY-MM-DD HH24:MI') AS at
  FROM oams.interfaces i
  JOIN oams.org_units o USING (org_unit_id)
  LEFT JOIN oams.workforce_members m ON m.member_id = i.reviewed_by
  CROSS JOIN powers p
  WHERE i.reviewed_at IS NOT NULL
    AND (p.admin OR p.company
         OR (p.department AND i.org_unit_id IN (SELECT org_unit_id FROM department_scope)))
  ORDER BY i.reviewed_at DESC
  LIMIT 10
) recent), '[]'::jsonb)::text
FROM powers"
    );
    let rows = match sqlx::query_scalar::<_, String>(&sql)
        .bind(digest(token))
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(rows)) => rows,
        Ok(None) => return private(Redirect::to("/login?next=/reviews/decided")),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    type DecidedRow = (String, String, String, String, String, String, String);
    let rows: Vec<DecidedRow> = serde_json::from_str(&rows).unwrap_or_default();
    let heading = super::shell::back_title("最近决定", "/reviews", "返回页面管理");
    let mut html = format!(
        "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><title>最近决定 · OAMS</title><main>{heading}<p class=\"sub\">最近十次审核的结果、理由和签字人。</p>",
    );
    if rows.is_empty() {
        html.push_str("<div class=\"card\"><p class=\"empty\">还没有审核记录。</p></div>");
    } else {
        html.push_str("<table class=\"wh-table\"><thead><tr><th>页面</th><th>部门</th><th>结果</th><th>理由</th><th>审核人</th><th>时间</th></tr></thead><tbody>");
        for (name, department, status, note, code, reviewer, at) in rows {
            let (result, class) = match status.as_str() {
                "active" => ("通过", "badge"),
                "rejected" => ("退回", "badge blocked"),
                _ => (status.as_str(), "badge"),
            };
            let reason = if note.is_empty() {
                code
            } else if code.is_empty() {
                note
            } else {
                format!("{note}（{code}）")
            };
            html.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td><span class=\"{class}\">{result}</span></td><td>{}</td><td>{}</td><td>{}</td></tr>",
                super::pages::escape_text(&name),
                super::pages::escape_text(&department),
                super::pages::escape_text(&reason),
                super::pages::escape_text(&reviewer),
                super::pages::escape_text(&at)
            ));
        }
        html.push_str("</tbody></table>");
    }
    html.push_str("</main></html>");
    private(Html(super::shell::upgrade_caps(
        &html,
        "最近决定",
        "/reviews/decided",
        &caps,
    )))
}

#[derive(Deserialize)]
pub(super) struct PreviewView {
    tab: Option<String>,
}

pub(super) async fn preview(
    State(pool): State<PgPool>,
    Path(page): Path<String>,
    axum::extract::Query(view): axum::extract::Query<PreviewView>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(Redirect::to("/login?next=/reviews"));
    };
    let caps = super::shell::caps(&pool, token).await;
    if !canonical_uuid(&page) {
        return private(StatusCode::NOT_FOUND);
    }
    let query = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}{REVIEW_POWERS}
         SELECT i.name, i.version_no, i.descriptor::text, i.status = 'pending',
                COALESCE(reference.descriptor, live.descriptor)::text, o.name, i.review_stage
         FROM oams.interfaces i JOIN oams.org_units o USING (org_unit_id)
         CROSS JOIN member CROSS JOIN powers p
         LEFT JOIN oams.interfaces reference ON reference.interface_id = i.based_on AND i.status = 'pending'
         LEFT JOIN oams.interfaces live ON live.org_unit_id = i.org_unit_id AND live.slug = i.slug
             AND live.status = 'active' AND i.status = 'pending'
        WHERE i.interface_id = $2::text::uuid AND i.status IN ('pending', 'active')
          AND (p.admin OR (i.review_stage = 'company' AND p.company)
            OR (i.review_stage = 'department' AND p.department
                AND i.org_unit_id IN (SELECT org_unit_id FROM department_scope)))"
    );
    let (name, version, definition, pending, reference, department, stage) = match sqlx::query_as::<
        _,
        (String, i32, String, bool, Option<String>, String, String),
    >(&query)
    .bind(digest(token))
    .bind(&page)
    .fetch_optional(&pool)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return private(StatusCode::NOT_FOUND),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let Ok(definition) = serde_json::from_str::<serde_json::Value>(&definition) else {
        return private(StatusCode::UNPROCESSABLE_ENTITY);
    };
    let name = super::pages::escape_text(&name);
    let department = super::pages::escape_text(&department);
    let stage = if stage == "company" {
        "公司终审"
    } else {
        "部门初审"
    };
    let modules = super::pages::render_review_modules(
        &definition,
        &format!("/reviews/{page}/preview"),
        view.tab.as_deref().unwrap_or_default(),
    );
    // 字段预览按表格读：字段名、类型、示例各一列，比一串 dt/dd 好扫。
    let mut rows = String::new();
    for field in definition["fields"].as_array().into_iter().flatten() {
        let label = field["label"]
            .as_str()
            .or_else(|| field["key"].as_str())
            .unwrap_or("未命名字段");
        let kind = field["type"].as_str().unwrap_or("text");
        let example = &field["example"];
        let example = match example {
            serde_json::Value::Null => "—".to_owned(),
            serde_json::Value::String(value) => value.clone(),
            value => value.to_string(),
        };
        rows.push_str(&format!(
            "<tr><td>{}</td><td class=\"meta\">{}</td><td>{}</td></tr>",
            super::pages::escape_text(label),
            super::pages::escape_text(kind),
            super::pages::escape_text(&example)
        ));
    }
    let fields = if rows.is_empty() {
        "<p class=\"meta\">这个页面还没有字段。</p>".to_owned()
    } else {
        format!(
            "<table class=\"wh-table\"><thead><tr><th>字段</th><th>类型</th><th>示例</th></tr></thead><tbody>{rows}</tbody></table>"
        )
    };
    let headline = match reference {
        Some(reference) => match serde_json::from_str(&reference) {
            Ok(old) => oams_descriptor::review::summarize_revision(&old, &definition).headline(),
            Err(_) => return private(StatusCode::UNPROCESSABLE_ENTITY),
        },
        None => "首版：没有可对比的在线版本，请按整页审核".to_owned(),
    };
    let headline = super::pages::escape_text(&headline);
    let decision = if pending {
        let form_token = csrf(token, b"oams:review-form:v1");
        format!(
            "<form method=\"post\" action=\"/reviews/{page}/approve\" class=\"review-form\">\
             <input type=\"hidden\" name=\"csrf\" value=\"{form_token}\">\
             <div class=\"field\"><label for=\"review-note\">审核意见</label>\
             <textarea id=\"review-note\" name=\"note\" rows=\"4\" placeholder=\"通过可不填；退回请写清原因。\"></textarea></div>\
             <div class=\"review-actions\">\
             <button type=\"submit\" formnovalidate>通过</button>\
             <button type=\"submit\" class=\"ghost\" id=\"review-reject\" formaction=\"/reviews/{page}/reject\">退回</button>\
             </div></form>\
             <script>(function(){{var t=document.getElementById('review-note');var r=document.getElementById('review-reject');\
             if(!t||!r)return;\
             r.addEventListener('click',function(e){{if(!t.value.trim()){{e.preventDefault();t.setCustomValidity('退回请写清原因');t.reportValidity();}}}});\
             t.addEventListener('input',function(){{t.setCustomValidity('');}});}})();</script>"
        )
    } else {
        "<p class=\"notice\">这个页面已经启用，没有待处理的决定。</p>".to_owned()
    };
    let heading = super::shell::back_title(&name, "/reviews", "返回待审核");
    let content = format!(
        "<div class=\"pagehead\"><div>{heading}\
         <p class=\"sub\">{department} · {stage} · 第 {version} 版</p></div>\
         <span class=\"pill {pill}\">{pill_text}</span></div>\
         <div class=\"grid-12 review-layout\">\
         <section class=\"card span-8 review-preview-card\"><div class=\"row1\"><h2>页面预览</h2>\
         <a class=\"pos meta\" href=\"/reviews/{page}/thumb\" target=\"_blank\" rel=\"noopener\">打开整页</a></div>\
         <div class=\"review-canvas\"><div class=\"review-canvas-head\"><strong>{name}</strong>\
         <span class=\"pill neutral\">示例数据</span></div>{modules}{form}</div></section>\
         <section class=\"card span-8 review-fields-card\"><div class=\"row1\"><h2>字段</h2>\
         <span class=\"pos meta\">{field_count} 个</span></div>{fields}</section>\
         <aside class=\"span-4 review-aside\"><section class=\"card review-panel\">\
         <h2>审核</h2>\
         <div class=\"review-summary\"><span class=\"meta\">变更摘要</span>\
         <p>{headline}</p></div>{decision}</section></aside></div>",
        pill = if pending { "warning" } else { "success" },
        pill_text = if pending { "待审核" } else { "已启用" },
        form = super::pages::preview_fields(&definition),
        field_count = definition["fields"]
            .as_array()
            .map(|rows| rows.len())
            .unwrap_or(0),
    );
    private(Html(super::shell::page_at(
        "/reviews",
        "页面审核",
        &super::shell::rails("/reviews"),
        &[],
        &[],
        &content,
        &caps,
    )))
}

/// 审核列表的缩略图：只画页面本身（写入模块），不套顶栏、侧栏和底栏。
pub(super) async fn thumb(
    State(pool): State<PgPool>,
    Path(page): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    if !canonical_uuid(&page) {
        return private(StatusCode::NOT_FOUND);
    }
    let query = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}{REVIEW_POWERS}
         SELECT i.name, i.version_no, i.descriptor::text
         FROM oams.interfaces i CROSS JOIN member CROSS JOIN powers p
         WHERE i.interface_id = $2::text::uuid AND i.status IN ('pending', 'active')
           AND (p.admin OR (i.review_stage = 'company' AND p.company)
             OR (i.review_stage = 'department' AND p.department
                 AND i.org_unit_id IN (SELECT org_unit_id FROM department_scope)))"
    );
    let (name, version, definition) = match sqlx::query_as::<_, (String, i32, String)>(&query)
        .bind(digest(token))
        .bind(&page)
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return private(StatusCode::NOT_FOUND),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let Ok(definition) = serde_json::from_str::<serde_json::Value>(&definition) else {
        return private(StatusCode::UNPROCESSABLE_ENTITY);
    };
    let modules =
        super::pages::render_review_modules(&definition, &format!("/reviews/{page}/preview"), "");
    private(Html(format!(
        "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><title>{} · 预览</title>\
         <link rel=\"stylesheet\" href=\"/static/oams-modules.css?v=13\">\
         <link rel=\"stylesheet\" href=\"/static/oams-shell.css?v=31\">\
         <body class=\"review-thumb-body\"><main class=\"review-thumb-canvas\">\
         <p class=\"sub\">第 {version} 版 · 页面预览</p>{modules}</main></body></html>",
        super::pages::escape_text(&name),
    )))
}

const REJECT: &str = "
, rejected AS (
    UPDATE oams.interfaces i SET status='draft', review_stage='department', reviewed_by=t.member_id,
           reviewed_at=now(), review_note=$3, review_code=$4, updated_at=now()
    FROM target t WHERE i.interface_id=t.interface_id
    RETURNING i.interface_id, t.member_id, t.review_stage, t.acting
)
INSERT INTO oams.workforce_audit_events (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
SELECT member_id, 'interface.rejected', 'interface', interface_id, $3,
       jsonb_build_object('to', 'draft', 'review_code', $4::text, 'from_stage', review_stage, 'acting', acting)
FROM rejected";

const REQUEST_TRANSITION: &str = "
, changed AS (
    UPDATE oams.interfaces i SET status = $5, review_stage = 'department',
           review_note = CASE WHEN $5 = 'pending' THEN NULL ELSE i.review_note END,
           updated_at = now()
    FROM member m, oams.org_units o
    WHERE i.interface_id = $2::text::uuid AND i.org_unit_id = $3::text::uuid
      AND i.status = $4 AND o.org_unit_id = i.org_unit_id AND o.status = 'active'
      AND (CASE WHEN $5 = 'pending' THEN i.created_by IS NULL OR i.created_by = m.member_id
                ELSE i.reviewed_at IS NULL END)
      AND EXISTS (SELECT 1 FROM report_writer)
      AND (EXISTS (SELECT 1 FROM company_admin) OR i.org_unit_id IN (SELECT org_unit_id FROM department_scope))
    RETURNING i.interface_id, m.member_id
)
INSERT INTO oams.workforce_audit_events (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
SELECT member_id, $6, 'interface', interface_id, $7, jsonb_build_object('from', $4::text, 'to', $5::text)
FROM changed";

const DRAFT_FOR_VALIDATION: &str = "
SELECT i.descriptor::text,
       ARRAY(SELECT org_code FROM oams.org_units WHERE status = 'active'),
       ARRAY(SELECT position_code FROM oams.positions WHERE status = 'active'),
       ARRAY(SELECT slug FROM oams.interfaces WHERE status = 'active' AND org_unit_id = i.org_unit_id)
FROM oams.interfaces i JOIN oams.org_units o USING (org_unit_id) CROSS JOIN member m
WHERE i.interface_id = $2::text::uuid AND i.org_unit_id = $3::text::uuid
  AND i.status = 'draft' AND o.status = 'active'
  AND (i.created_by IS NULL OR i.created_by = m.member_id)
  AND EXISTS (SELECT 1 FROM report_writer)
  AND (EXISTS (SELECT 1 FROM company_admin) OR i.org_unit_id IN (SELECT org_unit_id FROM department_scope))
FOR UPDATE OF i";

#[derive(Deserialize)]
pub(super) struct NewDraft {
    csrf: String,
    slug: String,
    name: String,
    descriptor_text: String,
    #[serde(default)]
    position_id: String,
    #[serde(default)]
    based_on: String,
}

pub(super) async fn new_draft_form(
    State(pool): State<PgPool>,
    Path(org): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(Redirect::to("/login?next=/departments"));
    };
    if !canonical_uuid(&org) {
        return private(StatusCode::NOT_FOUND);
    }
    let query = format!("{HUMAN_MEMBER}{GRANT_CONTEXT} SELECT o.name FROM oams.org_units o CROSS JOIN member
        WHERE o.org_unit_id=$2::text::uuid AND o.status='active' AND EXISTS (SELECT 1 FROM report_writer)
        AND (EXISTS (SELECT 1 FROM company_admin) OR o.org_unit_id IN (SELECT org_unit_id FROM department_scope))");
    let department = match sqlx::query_scalar::<_, String>(&query)
        .bind(digest(token))
        .bind(&org)
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(name)) => super::pages::escape_text(&name),
        Ok(None) => return private(StatusCode::NOT_FOUND),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let csrf = csrf(token, b"oams:page-form:v1");
    let caps = super::shell::caps(&pool, token).await;
    let rails = super::shell::main_rails(&pool, token, &format!("/departments/{org}")).await;
    let tabs = super::pages::department_tabs(&pool, token, &org, "").await;
    private(Html(new_draft_page(
        &department,
        &csrf,
        "",
        "",
        "",
        None,
        &[],
        &rails,
        &tabs,
        &caps,
    )))
}

/// 新建页面表单：和站内其他页同一套外壳与表单样式；创建失败时带着原内容重画。
#[allow(clippy::too_many_arguments)]
fn new_draft_page(
    department: &str,
    csrf: &str,
    name: &str,
    slug: &str,
    descriptor: &str,
    error: Option<&str>,
    problems: &[String],
    rails: &[(String, String, bool)],
    tabs: &[(String, String, bool)],
    caps: &super::shell::Caps,
) -> String {
    let error_block = error
        .map(|message| {
            format!(
                "<p class=\"auth-error\" role=\"alert\">{}</p>",
                super::pages::escape_text(message)
            )
        })
        .unwrap_or_default();
    let problems_block = if problems.is_empty() {
        String::new()
    } else {
        let items: String = problems
            .iter()
            .map(|problem| {
                format!(
                    "<li>{}</li>",
                    super::pages::escape_text(problem.trim_start_matches("- "))
                )
            })
            .collect();
        format!(
            "<section class=\"card\"><h2>页面定义还有这些问题</h2><ul class=\"sub\">{items}</ul></section>"
        )
    };
    let heading = super::shell::back_title(
        &format!("{} · 新建页面", super::pages::escape_text(department)),
        "/departments",
        "返回部门",
    );
    let content = format!(
        "{heading}<p class=\"sub\">先建草稿，再试填、送审。</p>{error_block}{problems_block}<form method=\"post\" class=\"card\"><input type=\"hidden\" name=\"csrf\" value=\"{csrf}\"><div class=\"form-row\"><div class=\"field\"><label for=\"name\">页面名称</label><input id=\"name\" name=\"name\" maxlength=\"120\" value=\"{name}\" required></div><div class=\"field\"><label for=\"slug\">页面标识</label><input id=\"slug\" name=\"slug\" maxlength=\"64\" pattern=\"[a-z0-9_\\-]+\" value=\"{slug}\" required><p class=\"field-help\">小写字母、数字、- 或 _，创建后不随名称变化。</p></div></div><div class=\"field\"><label for=\"descriptor_text\">页面定义（JSON）</label><textarea id=\"descriptor_text\" name=\"descriptor_text\" rows=\"14\" spellcheck=\"false\" required>{descriptor}</textarea></div><button type=\"submit\">创建草稿</button></form>",
        csrf = super::pages::escape_text(csrf),
        name = super::pages::escape_text(name),
        slug = super::pages::escape_text(slug),
        descriptor = super::pages::escape_text(descriptor),
    );
    super::shell::page_caps("新建页面", rails, tabs, &[], &content, caps)
}

/// 创建失败时，按当前权限重新取部门名，带着已填内容把表单画回来。
#[allow(clippy::too_many_arguments)]
async fn new_draft_retry(
    pool: &PgPool,
    token: &str,
    org: &str,
    name: &str,
    slug: &str,
    descriptor: &str,
    error: Option<&str>,
    problems: &[String],
) -> Response {
    let query = format!("{HUMAN_MEMBER}{GRANT_CONTEXT} SELECT o.name FROM oams.org_units o CROSS JOIN member
        WHERE o.org_unit_id=$2::text::uuid AND o.status='active' AND EXISTS (SELECT 1 FROM report_writer)
        AND (EXISTS (SELECT 1 FROM company_admin) OR o.org_unit_id IN (SELECT org_unit_id FROM department_scope))");
    let department = match sqlx::query_scalar::<_, String>(&query)
        .bind(digest(token))
        .bind(org)
        .fetch_optional(pool)
        .await
    {
        Ok(Some(name)) => name,
        Ok(None) => return private(StatusCode::NOT_FOUND),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let caps = super::shell::caps(pool, token).await;
    let csrf = csrf(token, b"oams:page-form:v1");
    let rails = super::shell::main_rails(pool, token, &format!("/departments/{org}")).await;
    let tabs = super::pages::department_tabs(pool, token, org, "").await;
    private(Html(new_draft_page(
        &department,
        &csrf,
        name,
        slug,
        descriptor,
        error,
        problems,
        &rails,
        &tabs,
        &caps,
    )))
}

pub(super) async fn draft_page(
    State(pool): State<PgPool>,
    Path((org, page)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(Redirect::to("/login?next=/departments"));
    };
    if !canonical_uuid(&org) || !canonical_uuid(&page) {
        return private(StatusCode::NOT_FOUND);
    }
    let query = format!("{HUMAN_MEMBER}{GRANT_CONTEXT} SELECT i.name, i.status, i.version_no,
           i.created_by IS NULL OR i.created_by = m.member_id, i.reviewed_at IS NULL
        FROM oams.interfaces i JOIN oams.org_units o USING (org_unit_id) CROSS JOIN member m
        WHERE i.interface_id=$2::text::uuid AND i.org_unit_id=$3::text::uuid AND o.status='active'
          AND i.status IN ('draft', 'pending') AND EXISTS (SELECT 1 FROM report_writer)
          AND (EXISTS (SELECT 1 FROM company_admin) OR i.org_unit_id IN (SELECT org_unit_id FROM department_scope))");
    let (name, status, version, author, undecided) =
        match sqlx::query_as::<_, (String, String, i32, bool, bool)>(&query)
            .bind(digest(token))
            .bind(&page)
            .bind(&org)
            .fetch_optional(&pool)
            .await
        {
            Ok(Some(row)) => row,
            Ok(None) => return private(StatusCode::NOT_FOUND),
            Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
        };
    let (state, action) = if status == "draft" {
        ("草稿", author.then_some(("submit-review", "提交审核")))
    } else {
        (
            "待审核",
            undecided.then_some(("withdraw-review", "撤回送审")),
        )
    };
    let name = super::pages::escape_text(&name);
    let csrf = csrf(token, b"oams:page-form:v1");
    let form = action.map_or_else(String::new, |(path, button)| format!("<form action=\"/departments/{org}/{page}/{path}\" method=\"post\"><input type=\"hidden\" name=\"review_csrf\" value=\"{csrf}\"><button>{button}</button></form>"));
    // 草稿可以删掉；送审中的先撤回再删。归档而不是物理删除，审计里还查得到。
    let form = if status == "draft" && author {
        format!(
            "{form} <form action=\"/departments/{org}/{page}/archive-draft\" method=\"post\" class=\"inline\" onsubmit=\"return confirm('删除后这张草稿会归档，列表里不再显示，审计仍可查。确定删除？')\"><input type=\"hidden\" name=\"review_csrf\" value=\"{csrf}\"><button class=\"ghost\" type=\"submit\">删除草稿</button></form>"
        )
    } else {
        form
    };
    let caps = super::shell::caps(&pool, token).await;
    let rails = super::shell::main_rails(&pool, token, &format!("/departments/{org}")).await;
    let tabs = super::pages::department_tabs(&pool, token, &org, &page).await;
    let heading = super::shell::back_title(&name, &format!("/departments/{org}"), "返回部门");
    let content = format!("{heading}<p class=\"sub\">第 {version} 版 · {state}</p>{form}");
    private(Html(super::shell::page_caps(
        "页面草稿",
        &rails,
        &tabs,
        &[],
        &content,
        &caps,
    )))
}

pub(super) async fn create_draft(
    State(pool): State<PgPool>,
    Path(org): Path<String>,
    headers: HeaderMap,
    Form(input): Form<NewDraft>,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    if !canonical_uuid(&org) {
        return private(StatusCode::NOT_FOUND);
    }
    if !bool::from(
        csrf(token, b"oams:page-form:v1")
            .as_bytes()
            .ct_eq(input.csrf.as_bytes()),
    ) {
        return private(StatusCode::FORBIDDEN);
    }
    let slug = input.slug.trim();
    let name = input.name.trim();
    let position = Some(input.position_id.trim()).filter(|value| !value.is_empty());
    let basis = Some(input.based_on.trim()).filter(|value| !value.is_empty());
    if slug.is_empty()
        || slug.len() > 64
        || !slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
        || name.is_empty()
        || name.contains('\0')
        || name.chars().count() > 120
        || position.is_some_and(|id| !canonical_uuid(id))
        || basis.is_some_and(|id| !canonical_uuid(id))
    {
        return new_draft_retry(
            &pool,
            token,
            &org,
            name,
            slug,
            &input.descriptor_text,
            Some("页面名称或标识不符合要求。标识只能用小写字母、数字、- 或 _。"),
            &[],
        )
        .await;
    }
    let Ok(definition) = serde_json::from_str(&input.descriptor_text) else {
        return new_draft_retry(
            &pool,
            token,
            &org,
            name,
            slug,
            &input.descriptor_text,
            Some("页面定义不是有效的 JSON，请检查括号、引号和逗号。"),
            &[],
        )
        .await;
    };
    let Ok(mut tx) = pool.begin().await else {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    };
    let digest = digest(token);
    let query = format!("{HUMAN_MEMBER}{GRANT_CONTEXT}
        SELECT ARRAY(SELECT org_code FROM oams.org_units WHERE status='active'),
               ARRAY(SELECT position_code FROM oams.positions WHERE status='active'),
               ARRAY(SELECT slug FROM oams.interfaces WHERE status='active' AND org_unit_id=o.org_unit_id)
          FROM oams.org_units o CROSS JOIN member
         WHERE o.org_unit_id=$2::text::uuid AND o.status='active' AND EXISTS (SELECT 1 FROM report_writer)
           AND (EXISTS (SELECT 1 FROM company_admin) OR o.org_unit_id IN (SELECT org_unit_id FROM department_scope))");
    let (departments, positions, pages) =
        match sqlx::query_as::<_, (Vec<String>, Vec<String>, Vec<String>)>(&query)
            .bind(&digest)
            .bind(&org)
            .fetch_optional(&mut *tx)
            .await
        {
            Ok(Some(row)) => row,
            Ok(None) => return private(StatusCode::NOT_FOUND),
            Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
        };
    let problems = draft_problem_list(&definition, &departments, &positions, &pages);
    if !problems.is_empty() {
        drop(tx);
        return new_draft_retry(
            &pool,
            token,
            &org,
            name,
            slug,
            &input.descriptor_text,
            None,
            &problems,
        )
        .await;
    }
    let query = format!("{HUMAN_MEMBER}{GRANT_CONTEXT}
        , candidate AS (
            SELECT o.org_unit_id, m.member_id, COALESCE($7::text::uuid, live.interface_id) AS basis,
                   (SELECT coalesce(max(i.version_no), 0) + 1 FROM oams.interfaces i
                    WHERE i.org_unit_id=o.org_unit_id AND i.slug=$3) AS version
            FROM oams.org_units o CROSS JOIN member m
            LEFT JOIN oams.interfaces live ON live.org_unit_id=o.org_unit_id AND live.slug=$3 AND live.status='active'
            WHERE o.org_unit_id=$2::text::uuid AND o.status='active' AND EXISTS (SELECT 1 FROM report_writer)
              AND (EXISTS (SELECT 1 FROM company_admin) OR o.org_unit_id IN (SELECT org_unit_id FROM department_scope))
              AND ($6::text IS NULL OR EXISTS (SELECT 1 FROM oams.positions p
                   WHERE p.position_id=$6::text::uuid AND p.org_unit_id=o.org_unit_id AND p.status='active'))
              AND ($7::text IS NULL OR EXISTS (SELECT 1 FROM oams.interfaces src
                   WHERE src.interface_id=$7::text::uuid AND src.status='active' AND src.org_unit_id<>o.org_unit_id
                   AND (src.visibility='public' OR EXISTS (SELECT 1 FROM company_admin)
                     OR src.org_unit_id IN (SELECT org_unit_id FROM department_scope)
                     OR EXISTS (SELECT 1 FROM oams.interface_access a WHERE a.owner_org_unit_id=src.org_unit_id
                          AND a.slug=src.slug AND a.can_base AND a.org_unit_id IN (SELECT org_unit_id FROM ancestors)))))
        ), created AS (
            INSERT INTO oams.interfaces (org_unit_id, slug, name, schema_version, descriptor, position_id,
                                         version_no, based_on, created_by, updated_by)
            SELECT org_unit_id, $3, $4, ($5::text::jsonb)->>'schema_version', $5::text::jsonb,
                   $6::text::uuid, version, basis, member_id, member_id FROM candidate
            RETURNING interface_id, created_by, based_on, version_no
        ), audited AS (
            INSERT INTO oams.workforce_audit_events (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
            SELECT created_by, 'interface.created', 'interface', interface_id, '在部门工作台新建了页面草稿「' || $4 || '」',
                   jsonb_build_object('slug', $3::text, 'version_no', version_no, 'based_on', based_on) FROM created
        ) SELECT interface_id::text FROM created");
    match sqlx::query_scalar::<_, String>(&query)
        .bind(digest)
        .bind(&org)
        .bind(slug)
        .bind(name)
        .bind(definition.to_string())
        .bind(position)
        .bind(basis)
        .fetch_optional(&mut *tx)
        .await
    {
        Ok(Some(page)) => match tx.commit().await {
            Ok(())
                if headers
                    .get(axum::http::header::ACCEPT)
                    .and_then(|value| value.to_str().ok())
                    .is_some_and(|value| {
                        value
                            .split(',')
                            .any(|part| part.trim().starts_with("text/html"))
                    }) =>
            {
                private(Redirect::to(&format!("/departments/{org}/{page}/draft")))
            }
            Ok(()) => private((
                StatusCode::CREATED,
                axum::Json(serde_json::json!({"interface_id": page})),
            )),
            Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
        },
        Ok(None) => private(StatusCode::NOT_FOUND),
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
            private(StatusCode::CONFLICT)
        }
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

fn raw_draft_problems(
    definition: &serde_json::Value,
    departments: &[String],
    positions: &[String],
    pages: &[String],
) -> Vec<serde_json::Value> {
    let departments = departments.iter().map(String::as_str).collect();
    let positions = positions.iter().map(String::as_str).collect();
    let pages = pages.iter().map(String::as_str).collect();
    oams_descriptor::check_structure_with_context(
        definition,
        oams_descriptor::ValidationContext {
            departments: Some(&departments),
            positions: Some(&positions),
            pages: Some(&pages),
            ..Default::default()
        },
    )
}

fn problem_text(problem: &serde_json::Value) -> String {
    let field = problem
        .as_array()
        .and_then(|items| items.get(1))
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let code = problem
        .as_array()
        .and_then(|items| items.first())
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let label = match code {
        "DATA_RULE_VIOLATION" => "定义不符合页面规则",
        "STATUS_UNMAPPED" => "状态没有映射",
        "UNKNOWN_DEPARTMENT" => "引用了不存在的部门",
        "UNKNOWN_POSITION" => "引用了不存在的岗位",
        "UNKNOWN_PAGE" => "引用了不存在的页面",
        "" => "页面定义未通过校验",
        other => other,
    };
    if field.is_empty() {
        label.to_owned()
    } else {
        format!("{label}：{field}")
    }
}

fn draft_problem_list(
    definition: &serde_json::Value,
    departments: &[String],
    positions: &[String],
    pages: &[String],
) -> Vec<String> {
    raw_draft_problems(definition, departments, positions, pages)
        .iter()
        .map(problem_text)
        .collect()
}

fn draft_problems(
    definition: &serde_json::Value,
    departments: &[String],
    positions: &[String],
    pages: &[String],
) -> Option<Response> {
    let problems = raw_draft_problems(definition, departments, positions, pages);
    (!problems.is_empty()).then(|| {
        private((
            StatusCode::UNPROCESSABLE_ENTITY,
            axum::Json(serde_json::json!({"error": "页面定义未通过校验", "problems": problems})),
        ))
    })
}

#[derive(Deserialize)]
pub(super) struct CreateInput {
    slug: Option<String>,
    name: Option<String>,
    descriptor: Option<serde_json::Value>,
    position_id: Option<String>,
    org_unit_id: Option<String>,
    org_unit_code: Option<String>,
}

/// 应用建一张草稿页：和页面里「新建页面」同一个校验，只是出口换成 JSON。
/// 部门线索的取法：请求体显式给的 > descriptor 顶层 > descriptor.meta。
pub(super) async fn api_create_interface(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    Json(input): Json<CreateInput>,
) -> Response {
    use axum::Json;
    use serde_json::{Value, json};
    let error = |status, detail| private((status, Json(json!({"error":detail}))));
    let Some(token) = page_api_token(&headers) else {
        return private((
            StatusCode::UNAUTHORIZED,
            [(axum::http::header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"detail":"需要会话令牌"})),
        ));
    };
    let slug = input.slug.unwrap_or_default().trim().to_owned();
    let name = input.name.unwrap_or_default().trim().to_owned();
    if slug.is_empty() || name.is_empty() {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "slug 和 name 都是必填的");
    }
    let descriptor = match input.descriptor {
        Some(Value::String(text)) => match serde_json::from_str::<Value>(&text) {
            Ok(value) => value,
            Err(_) => {
                return error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "descriptor 不是合法的 JSON",
                );
            }
        },
        Some(value) => value,
        None => {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "descriptor 要是一个 JSON 对象",
            );
        }
    };
    if !descriptor.is_object() {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "descriptor 要是一个 JSON 对象",
        );
    }
    let position = input.position_id.unwrap_or_default().trim().to_owned();
    let position = (!position.is_empty()).then_some(position);
    if position.as_ref().is_some_and(|id| !canonical_uuid(id)) {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "position_id 不是合法的编号",
        );
    }
    let sql = format!("{API_MEMBER}{GRANT_CONTEXT} SELECT m.member_id::text,m.display_name,m.app_id::text,m.app_name,
        EXISTS(SELECT 1 FROM grants WHERE resource='workforce.reports' AND action='read' GROUP BY resource HAVING NOT bool_or(effect='deny')),
        EXISTS(SELECT 1 FROM grants WHERE resource='workforce.reports' AND action='submit' GROUP BY resource HAVING NOT bool_or(effect='deny')),
        m.app_id IS NULL OR EXISTS(SELECT 1 FROM oams.app_authorizations g WHERE g.app_id=m.app_id AND g.member_id=m.member_id
            AND g.revoked_at IS NULL AND g.valid_until>now() AND 'interfaces:draft'=ANY(g.scopes))
        FROM member m");
    type Access = (
        String,
        String,
        Option<String>,
        Option<String>,
        bool,
        bool,
        bool,
    );
    let access = match sqlx::query_as::<_, Access>(&sql)
        .bind(digest(token))
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return private(StatusCode::UNAUTHORIZED),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let (member, display, app_id, app_name, can_read, can_submit, app_allowed) = access;
    if !can_read || !can_submit {
        return error(
            StatusCode::FORBIDDEN,
            "建页面需要 workforce.reports 读写权限",
        );
    }
    if !app_allowed {
        return error(
            StatusCode::FORBIDDEN,
            "该接入方未获授权「新建草稿页面并送审」",
        );
    }
    let hint = input
        .org_unit_id
        .filter(|value| !value.trim().is_empty())
        .or(input.org_unit_code.filter(|value| !value.trim().is_empty()))
        .or(descriptor
            .get("org_unit_code")
            .and_then(Value::as_str)
            .map(str::to_owned))
        .or(descriptor
            .get("meta")
            .and_then(|meta| meta.get("org_unit_code"))
            .and_then(Value::as_str)
            .map(str::to_owned))
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    let Some(hint) = hint else {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "未指明页面所属部门：请在请求体提供 org_unit_code（或 org_unit_id），或写进 descriptor 的顶层 org_unit_code。",
        );
    };
    let org = match sqlx::query_as::<_, (String,)>(
        "SELECT org_unit_id::text FROM oams.org_units WHERE org_code=$1 AND status='active'",
    )
    .bind(&hint)
    .fetch_optional(&pool)
    .await
    {
        Ok(Some(row)) => row.0,
        Ok(None) => {
            if !canonical_uuid(&hint) {
                let message =
                    format!("部门不存在：{hint}——请提供部门的 org_code（如 IT）或 org_unit_id");
                return error(StatusCode::UNPROCESSABLE_ENTITY, &message);
            }
            match sqlx::query_as::<_, (String,)>(
                "SELECT org_unit_id::text FROM oams.org_units WHERE org_unit_id=$1::text::uuid AND status='active'",
            )
            .bind(&hint)
            .fetch_optional(&pool)
            .await
            {
                Ok(Some(row)) => row.0,
                Ok(None) => {
                    let message = format!("部门不存在：{hint}——请提供部门的 org_code（如 IT）或 org_unit_id");
                    return error(StatusCode::UNPROCESSABLE_ENTITY, &message);
                }
                Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
            }
        }
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let inside = match sqlx::query_as::<_, (bool,)>(
        &format!("{API_MEMBER}{GRANT_CONTEXT} SELECT $2::text::uuid IN (SELECT org_unit_id FROM department_scope) OR EXISTS (SELECT 1 FROM company_admin)"),
    )
    .bind(digest(token))
    .bind(&org)
    .fetch_optional(&pool)
    .await
    {
        Ok(Some(row)) => row.0,
        Ok(None) => return private(StatusCode::UNAUTHORIZED),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    if !inside {
        return error(StatusCode::FORBIDDEN, "不在该部门范围内");
    }
    let (departments, positions, pages) = match sqlx::query_as::<_, (Vec<String>, Vec<String>, Vec<String>)>(
        "SELECT ARRAY(SELECT org_code FROM oams.org_units WHERE status='active'),
                ARRAY(SELECT position_code FROM oams.positions WHERE status='active'),
                ARRAY(SELECT slug FROM oams.interfaces WHERE status='active' AND org_unit_id=$1::text::uuid)",
    )
    .bind(&org)
    .fetch_one(&pool)
    .await
    {
        Ok(row) => row,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let departments = departments.iter().map(String::as_str).collect();
    let positions = positions.iter().map(String::as_str).collect();
    let pages = pages.iter().map(String::as_str).collect();
    let problems = oams_descriptor::check_structure_with_context(
        &descriptor,
        oams_descriptor::ValidationContext {
            departments: Some(&departments),
            positions: Some(&positions),
            pages: Some(&pages),
            ..Default::default()
        },
    );
    if !problems.is_empty() {
        return private((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"error": "描述符没通过校验", "problems": problems})),
        ));
    }
    if let Some(id) = &position {
        let owned = sqlx::query_as::<_, (bool,)>(
            "SELECT EXISTS(SELECT 1 FROM oams.positions WHERE position_id=$1::text::uuid AND org_unit_id=$2::text::uuid AND status='active')",
        )
        .bind(id)
        .bind(&org)
        .fetch_one(&pool)
        .await
        .unwrap_or((false,));
        if !owned.0 {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "position_id 不是该部门在用的岗位",
            );
        }
    }
    let open = sqlx::query_as::<_, (String,)>(
        "SELECT interface_id::text FROM oams.interfaces WHERE org_unit_id=$1::text::uuid AND slug=$2 AND status IN ('draft','pending') ORDER BY version_no DESC LIMIT 1",
    )
    .bind(&org)
    .bind(&slug)
    .fetch_optional(&pool)
    .await;
    match open {
        Ok(Some(row)) => {
            return private((
                StatusCode::CONFLICT,
                Json(json!({"error": "该页面已有一版在修改或待审核", "interface_id": row.0})),
            ));
        }
        Ok(None) => {}
        Err(error) => {
            eprintln!("Rust open version check failed: {error}");
            return private(StatusCode::SERVICE_UNAVAILABLE);
        }
    }
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let created = async {
        let row = sqlx::query_as::<_, (String, i32)>(
            "WITH live AS (SELECT interface_id FROM oams.interfaces WHERE org_unit_id=$1::text::uuid AND slug=$2 AND status='active'),
             created AS (INSERT INTO oams.interfaces (org_unit_id,slug,name,status,visibility,schema_version,descriptor,position_id,version_no,based_on,created_by,updated_by)
                 VALUES ($1::text::uuid,$2,$3,'draft','department',$4,$5::text::jsonb,$6::text::uuid,
                         (SELECT COALESCE(max(version_no),0)+1 FROM oams.interfaces WHERE org_unit_id=$1::text::uuid AND slug=$2),
                         (SELECT interface_id FROM live),$7::text::uuid,$7::text::uuid)
                 RETURNING interface_id, version_no)
             , audited AS (INSERT INTO oams.workforce_audit_events (actor_member_id,event_type,subject_type,subject_id,reason,after_state,metadata)
                 SELECT $7::text::uuid,'interface.created','interface',c.interface_id,
                        '通过 ' || $8 || ' 代表 ' || $9 || ' 新建了页面草稿「' || $3 || '」',
                        jsonb_build_object('slug',$2,'version_no',c.version_no,'app_id',$10::text),
                        jsonb_build_object('app_id',$10::text,'slug',$2) FROM created c)
             SELECT c.interface_id::text, c.version_no FROM created c")
            .bind(&org).bind(&slug).bind(&name)
            .bind(descriptor.get("schema_version").and_then(Value::as_str).unwrap_or("0.1"))
            .bind(descriptor.to_string())
            .bind(position.as_deref())
            .bind(&member)
            .bind(app_name.unwrap_or_else(|| "接入方".to_owned()))
            .bind(if display.is_empty() { "该成员".to_owned() } else { display })
            .bind(app_id)
            .fetch_one(&mut *tx).await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(row)
    }
    .await;
    match created {
        Ok((interface_id, version)) => private((
            StatusCode::CREATED,
            Json(json!({
                "interface_id":interface_id,"org_unit_id":org,"slug":slug,"name":name,
                "status":"draft","version_no":version,
                "url":format!("/departments/{org}/{interface_id}")
            })),
        )),
        Err(error) => {
            eprintln!("Rust draft creation failed: {error}");
            private(StatusCode::SERVICE_UNAVAILABLE)
        }
    }
}

#[derive(Deserialize)]
pub(super) struct ReviseInput {
    name: Option<String>,
    descriptor: Option<serde_json::Value>,
}

/// `POST /v1/interfaces/{id}/revisions`：对一张已启用页面提交改版草稿，走同一条送审链路。
/// 版本号自动加一，`based_on` 指向当前在线版本；同一 slug 已有草稿或待审核时返回 409。
pub(super) async fn api_revise_interface(
    State(pool): State<PgPool>,
    Path(page): Path<String>,
    headers: HeaderMap,
    Json(input): Json<ReviseInput>,
) -> Response {
    use axum::Json;
    use serde_json::json;
    let error = |status, detail| private((status, Json(json!({"error": detail}))));
    let Some(token) = page_api_token(&headers) else {
        return private((
            StatusCode::UNAUTHORIZED,
            [(axum::http::header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"detail": "需要会话令牌"})),
        ));
    };
    if !canonical_uuid(&page) {
        return error(StatusCode::NOT_FOUND, "页面不存在");
    }
    let access_sql = format!(
        "{API_MEMBER}{GRANT_CONTEXT} SELECT m.member_id::text, m.display_name, m.app_id::text, m.app_name,
            EXISTS(SELECT 1 FROM grants WHERE resource='workforce.reports' AND action='read' GROUP BY resource HAVING NOT bool_or(effect='deny')),
            EXISTS(SELECT 1 FROM grants WHERE resource='workforce.reports' AND action='submit' GROUP BY resource HAVING NOT bool_or(effect='deny')),
            (m.app_id IS NULL OR EXISTS(SELECT 1 FROM oams.app_authorizations g WHERE g.app_id=m.app_id AND g.member_id=m.member_id
                AND g.revoked_at IS NULL AND g.valid_until>now() AND 'interfaces:draft'=ANY(g.scopes)))
         FROM member m"
    );
    type Access = (
        String,
        String,
        Option<String>,
        Option<String>,
        bool,
        bool,
        bool,
    );
    let access = match sqlx::query_as::<_, Access>(&access_sql)
        .bind(digest(token))
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return error(StatusCode::UNAUTHORIZED, "票无效或已失效"),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let (member, display, app_id, app_name, can_read, can_submit, app_allowed) = access;
    if !can_read || !can_submit {
        return error(StatusCode::FORBIDDEN, "改版需要 workforce.reports 读写权限");
    }
    if !app_allowed {
        return error(
            StatusCode::FORBIDDEN,
            "该接入方未获授权「新建草稿页面并送审」",
        );
    }
    let target = match sqlx::query_as::<_, (String, String, String, String, Option<String>, String)>(
        "SELECT org_unit_id::text, slug, name, status, position_id::text, descriptor::text FROM oams.interfaces WHERE interface_id=$1::text::uuid",
    )
    .bind(&page)
    .fetch_optional(&pool)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return error(StatusCode::NOT_FOUND, "页面不存在"),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let (org, slug, current_name, status, position, current_descriptor) = target;
    if status != "active" {
        let word = match status.as_str() {
            "draft" => "草稿",
            "pending" => "待审核",
            "archived" => "已归档",
            other => other,
        };
        return error(
            StatusCode::CONFLICT,
            &format!("只有已启用的页面可以改版，当前状态为 {word}"),
        );
    }
    let Some(descriptor) = input.descriptor else {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "descriptor 要是一个 JSON 对象",
        );
    };
    if !descriptor.is_object() {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "descriptor 要是一个 JSON 对象",
        );
    }
    let inside = match sqlx::query_as::<_, (bool,)>(
        &format!("{API_MEMBER}{GRANT_CONTEXT} SELECT $2::text::uuid IN (SELECT org_unit_id FROM department_scope) OR EXISTS (SELECT 1 FROM company_admin)"),
    )
    .bind(digest(token))
    .bind(&org)
    .fetch_optional(&pool)
    .await
    {
        Ok(Some(row)) => row.0,
        Ok(None) => return error(StatusCode::UNAUTHORIZED, "票无效或已失效"),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    if !inside {
        return error(StatusCode::FORBIDDEN, "不在该部门范围内");
    }
    let (departments, positions, pages) = match sqlx::query_as::<_, (Vec<String>, Vec<String>, Vec<String>)>(
        "SELECT ARRAY(SELECT org_code FROM oams.org_units WHERE status='active'),
                ARRAY(SELECT position_code FROM oams.positions WHERE status='active'),
                ARRAY(SELECT slug FROM oams.interfaces WHERE status='active' AND org_unit_id=$1::text::uuid AND slug<>$2)",
    )
    .bind(&org)
    .bind(&slug)
    .fetch_one(&pool)
    .await
    {
        Ok(row) => row,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let departments = departments.iter().map(String::as_str).collect();
    let positions = positions.iter().map(String::as_str).collect();
    let pages = pages.iter().map(String::as_str).collect();
    let problems = oams_descriptor::check_structure_with_context(
        &descriptor,
        oams_descriptor::ValidationContext {
            departments: Some(&departments),
            positions: Some(&positions),
            pages: Some(&pages),
            ..Default::default()
        },
    );
    if !problems.is_empty() {
        return private((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"error": "描述符没通过校验", "problems": problems})),
        ));
    }
    let open = sqlx::query_as::<_, (String,)>(
        "SELECT interface_id::text FROM oams.interfaces WHERE org_unit_id=$1::text::uuid AND slug=$2 AND status IN ('draft','pending') ORDER BY version_no DESC LIMIT 1",
    )
    .bind(&org)
    .bind(&slug)
    .fetch_optional(&pool)
    .await;
    match open {
        Ok(Some(row)) => {
            return private((
                StatusCode::CONFLICT,
                Json(json!({"error": "该页面已有一版在修改或待审核", "interface_id": row.0})),
            ));
        }
        Ok(None) => {}
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    }
    let name = input
        .name
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or(current_name);
    let created: Result<(String, i32), sqlx::Error> = sqlx::query_as(
        "INSERT INTO oams.interfaces
             (org_unit_id, slug, name, status, visibility, schema_version, descriptor,
              position_id, version_no, based_on, created_by, updated_by)
         VALUES ($1::text::uuid, $2, $3, 'draft', 'department', $4, $5::text::jsonb,
                 $6::text::uuid,
                 (SELECT COALESCE(max(version_no),0)+1 FROM oams.interfaces WHERE org_unit_id=$1::text::uuid AND slug=$2),
                 $7::text::uuid, $8::text::uuid, $8::text::uuid)
         RETURNING interface_id::text, version_no",
    )
    .bind(&org)
    .bind(&slug)
    .bind(&name)
    .bind(
        descriptor
            .get("schema_version")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("0.1"),
    )
    .bind(descriptor.to_string())
    .bind(position.as_deref())
    .bind(&page)
    .bind(&member)
    .fetch_one(&pool)
    .await;
    let _ = current_descriptor;
    let (interface_id, version) = match created {
        Ok((interface_id, version)) => (interface_id, version),
        Err(error) => {
            eprintln!("Rust interface revision failed: {error}");
            return private(StatusCode::SERVICE_UNAVAILABLE);
        }
    };
    let reason = format!(
        "通过 {} 代表 {} 提交了改版草稿「{name}」",
        app_name.unwrap_or_else(|| "接入方".to_owned()),
        display
    );
    if let Err(error) = sqlx::query(
        "INSERT INTO oams.workforce_audit_events
             (actor_member_id, event_type, subject_type, subject_id, reason, after_state, metadata)
         VALUES ($1::text::uuid, 'interface.created', 'interface', $2::text::uuid, $3,
                 jsonb_build_object('slug', $4, 'version_no', $5, 'based_on', $6::text, 'app_id', $7::text),
                 jsonb_build_object('app_id', $7::text, 'slug', $4, 'based_on', $6::text))",
    )
    .bind(&member)
    .bind(&interface_id)
    .bind(&reason)
    .bind(&slug)
    .bind(version)
    .bind(&page)
    .bind(app_id.as_deref())
    .execute(&pool)
    .await
    {
        eprintln!("Rust interface revision audit failed: {error}");
    }
    private((
        StatusCode::CREATED,
        Json(json!({
            "interface_id": interface_id,
            "org_unit_id": org,
            "slug": slug,
            "name": name,
            "status": "draft",
            "version_no": version,
            "based_on": page,
            "url": format!("/departments/{org}/{interface_id}")
        })),
    ))
}

#[derive(Deserialize)]
pub(super) struct ReviewSubmission {
    review_csrf: String,
}

const SUBMIT_TRANSITION: &str = "
, changed AS (
    UPDATE oams.interfaces i SET status = 'pending', review_stage = 'department',
           review_note = NULL, updated_at = now()
    FROM member m, oams.org_units o
    WHERE i.interface_id = $2::text::uuid AND i.org_unit_id = $3::text::uuid
      AND i.status = 'draft' AND o.org_unit_id = i.org_unit_id AND o.status = 'active'
      AND (i.created_by IS NULL OR i.created_by = m.member_id)
      AND EXISTS (SELECT 1 FROM report_writer)
      AND (EXISTS (SELECT 1 FROM company_admin) OR i.org_unit_id IN (SELECT org_unit_id FROM department_scope))
    RETURNING i.interface_id, m.member_id, i.slug, m.app_id
)
INSERT INTO oams.workforce_audit_events (actor_member_id, event_type, subject_type, subject_id, reason, after_state, metadata)
SELECT member_id, 'interface.review_requested', 'interface', interface_id, $4,
       jsonb_build_object('from', 'draft', 'to', 'pending'),
       jsonb_build_object('app_id', app_id::text, 'slug', slug)
FROM changed";

const SUBMIT_PAGE: &str = "
SELECT i.interface_id::text, i.org_unit_id::text, i.slug, i.name, i.status, i.version_no,
       (i.created_by IS NULL OR i.created_by = m.member_id),
       EXISTS(SELECT 1 FROM grants WHERE resource='workforce.reports' AND action='read'
             GROUP BY resource HAVING NOT bool_or(effect='deny')),
       EXISTS(SELECT 1 FROM grants WHERE resource='workforce.reports' AND action='submit'
             GROUP BY resource HAVING NOT bool_or(effect='deny')),
       (m.app_id IS NULL OR EXISTS(SELECT 1 FROM oams.app_authorizations g WHERE g.app_id=m.app_id
            AND g.member_id=m.member_id AND g.revoked_at IS NULL AND g.valid_until>now()
            AND 'interfaces:draft'=ANY(g.scopes))),
       (EXISTS(SELECT 1 FROM company_admin) OR i.org_unit_id IN (SELECT org_unit_id FROM department_scope)),
       m.app_name, m.display_name, (i.created_by)::text
FROM member m JOIN oams.interfaces i ON i.interface_id = $2::text::uuid";

const REVIEW_DECISION: &str = "
, powers AS (
    SELECT EXISTS (SELECT 1 FROM company_admin) AS admin,
      EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.interfaces' AND action = 'review')
       AND NOT EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.interfaces' AND action = 'review' AND effect = 'deny') AS department,
      EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.interfaces' AND action = 'review_company')
       AND NOT EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.interfaces' AND action = 'review_company' AND effect = 'deny') AS company
)
SELECT m.member_id::text, m.app_id::text, p.admin, p.department, p.company,
       (m.app_id IS NULL OR EXISTS(SELECT 1 FROM oams.app_authorizations g WHERE g.app_id=m.app_id
            AND g.member_id=m.member_id AND g.revoked_at IS NULL AND g.valid_until>now()
            AND 'interfaces:review'=ANY(g.scopes))),
       COALESCE((SELECT ARRAY(SELECT org_unit_id::text FROM department_scope)), ARRAY[]::text[]),
       COALESCE((SELECT ARRAY(SELECT DISTINCT org_unit_id::text FROM seats)), ARRAY[]::text[]),
       i.status, i.review_stage, i.org_unit_id::text, i.version_no, i.slug, i.name
FROM member m CROSS JOIN powers p JOIN oams.interfaces i ON i.interface_id = $2::text::uuid";

#[derive(Deserialize)]
pub(super) struct ReviewDecision {
    decision: String,
    #[serde(default)]
    note: String,
    reason_code: Option<String>,
}

/// 应用把一张草稿送审：和网页「提交送审」同一判据，出口换成 JSON。
/// 送审不认作者之外的身份，但认作者：非作者不能代提。
pub(super) async fn api_submit_interface(
    State(pool): State<PgPool>,
    Path(page): Path<String>,
    headers: HeaderMap,
) -> Response {
    use axum::Json;
    use serde_json::json;
    let error = |status, detail: &str| private((status, Json(json!({"error": detail}))));
    let Some(token) = page_api_token(&headers) else {
        return private((
            StatusCode::UNAUTHORIZED,
            [(axum::http::header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"detail":"需要会话令牌"})),
        ));
    };
    if !canonical_uuid(&page) {
        return error(StatusCode::NOT_FOUND, "页面不存在");
    }
    type Page = (
        String,
        String,
        String,
        String,
        String,
        i32,
        bool,
        bool,
        bool,
        bool,
        bool,
        Option<String>,
        String,
        Option<String>,
    );
    let query = format!("{API_MEMBER}{GRANT_CONTEXT}{SUBMIT_PAGE}");
    let Some(row) = sqlx::query_as::<_, Page>(&query)
        .bind(digest(token))
        .bind(&page)
        .fetch_optional(&pool)
        .await
        .unwrap_or(None)
    else {
        return error(StatusCode::NOT_FOUND, "页面不存在");
    };
    let (
        id,
        org,
        slug,
        name,
        status,
        version,
        author,
        can_read,
        can_submit,
        app_allowed,
        inside,
        app_name,
        display,
        author_id,
    ) = row;
    if !can_read || !can_submit {
        return error(StatusCode::FORBIDDEN, "送审需要 workforce.reports 读写权限");
    }
    if !app_allowed {
        return error(
            StatusCode::FORBIDDEN,
            "该接入方未获授权「新建草稿页面并送审」",
        );
    }
    if !inside {
        return error(StatusCode::FORBIDDEN, "不在该部门范围内");
    }
    match status.as_str() {
        "pending" => return error(StatusCode::CONFLICT, "该页面已提交，正在等待审核"),
        "active" => {
            let message = format!(
                "该页面已启用，无须再次提交。要改版请先 POST /v1/interfaces/{page}/revisions，再对返回的新版本 id 提交"
            );
            return error(StatusCode::CONFLICT, &message);
        }
        "archived" => {
            let current = sqlx::query_as::<_, (Option<String>,)>(
                "SELECT interface_id::text FROM oams.interfaces WHERE org_unit_id=$1::text::uuid AND slug=$2 AND status='active' ORDER BY version_no DESC LIMIT 1",
            )
            .bind(&org)
            .bind(&slug)
            .fetch_optional(&pool)
            .await
            .unwrap_or(None);
            return private((
                StatusCode::CONFLICT,
                Json(json!({
                    "error": "这一版已归档，不能送审。要改就改现在的版本。",
                    "current_interface_id": current.map(|row| row.0)
                })),
            ));
        }
        _ => {}
    }
    if !author {
        return error(
            StatusCode::FORBIDDEN,
            "该页面非本人创建，不可代为提交审核：须由作者提交。",
        );
    }
    let reason = match app_name {
        Some(name) => format!(
            "通过 {} 代表 {} 提交了页面送审，等公司审",
            name,
            if display.is_empty() {
                "该成员"
            } else {
                &display
            }
        ),
        None => "提交了页面送审，等待公司审核".to_owned(),
    };
    let query = format!("{API_MEMBER}{GRANT_CONTEXT}{SUBMIT_TRANSITION}");
    match sqlx::query(&query)
        .bind(digest(token))
        .bind(&page)
        .bind(&org)
        .bind(&reason)
        .execute(&pool)
        .await
    {
        Ok(result) if result.rows_affected() == 1 => {}
        Ok(_) => return error(StatusCode::CONFLICT, "该页面已不在草稿状态"),
        Err(error) => {
            eprintln!("Rust submit transition failed: {error}");
            return private(StatusCode::SERVICE_UNAVAILABLE);
        }
    }
    private((
        StatusCode::OK,
        Json(json!({
            "interface_id":id,"org_unit_id":org,"slug":slug,"name":name,
            "status":"pending","review_stage":"department","version_no":version,
            "author_member_id":author_id,
            "url":format!("/reviews/{id}/preview"),
            "page_url":format!("/departments/{org}/{slug}")
        })),
    ))
}

/// 接入方替人签一版：和网页那两颗按钮同一判据，出口换成 JSON。
pub(super) async fn api_review_interface(
    State(pool): State<PgPool>,
    Path(page): Path<String>,
    headers: HeaderMap,
    Json(input): Json<ReviewDecision>,
) -> Response {
    use axum::Json;
    use serde_json::json;
    let error = |status, detail: &str| private((status, Json(json!({"error": detail}))));
    let Some(token) = page_api_token(&headers) else {
        return private((
            StatusCode::UNAUTHORIZED,
            [(axum::http::header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"detail":"需要会话令牌"})),
        ));
    };
    if !canonical_uuid(&page) {
        return error(StatusCode::NOT_FOUND, "页面不存在");
    }
    let decision = input.decision.trim().to_lowercase();
    if decision != "approve" && decision != "reject" {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "decision 只能是 approve 或 reject",
        );
    }
    let note = input.note.trim().to_owned();
    let code = input
        .reason_code
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    if decision == "reject" && note.is_empty() {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "退回必须写明原因");
    }
    if code
        .as_ref()
        .is_some_and(|value| !REASONS.contains(&value.as_str()))
    {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "未知的退回原因类型");
    }
    type Powers = (
        String,
        Option<String>,
        bool,
        bool,
        bool,
        bool,
        Vec<String>,
        Vec<String>,
        String,
        String,
        String,
        i32,
        String,
        String,
    );
    let query = format!("{API_MEMBER}{GRANT_CONTEXT}{REVIEW_DECISION}");
    let Some(row) = sqlx::query_as::<_, Powers>(&query)
        .bind(digest(token))
        .bind(&page)
        .fetch_optional(&pool)
        .await
        .unwrap_or(None)
    else {
        return error(StatusCode::NOT_FOUND, "页面不存在");
    };
    let (
        _member,
        app_id,
        admin,
        department,
        company,
        app_review,
        units,
        seats,
        status,
        stage,
        org,
        version,
        _slug,
        _name,
    ) = row;
    let refusal = if status != "pending" {
        Some("该页面不在待审核状态")
    } else if app_id.is_some() && !app_review {
        Some("接入方不可代为审核：仅成员本人可操作，当前应用未获授权「代为签署页面审核」")
    } else if app_id.is_some() && !(admin || department || company) {
        Some("接入方不可代为审核：本人无审核权限")
    } else if admin {
        None
    } else if stage == "company" {
        if company {
            None
        } else {
            Some("公司终审需要 workforce.interfaces/review_company 权限")
        }
    } else if department && units.contains(&org) {
        None
    } else if department {
        Some("该页面不在所属部门范围内")
    } else {
        Some("初审需要 workforce.interfaces/review 权限")
    };
    if let Some(detail) = refusal {
        return error(StatusCode::FORBIDDEN, detail);
    }
    let acting = if stage == "company" {
        "company"
    } else if department && seats.contains(&org) {
        "department"
    } else {
        "company_proxy"
    };
    if decision == "reject" {
        let query = format!("{API_MEMBER}{GRANT_CONTEXT}{REVIEW_POWERS}{REVIEW_TARGET}{REJECT}");
        match sqlx::query(&query)
            .bind(digest(token))
            .bind(&page)
            .bind(&note)
            .bind(code)
            .execute(&pool)
            .await
        {
            Ok(result) if result.rows_affected() == 1 => {}
            Ok(_) => return error(StatusCode::CONFLICT, "该页面已不在待审核状态"),
            Err(error) => {
                eprintln!("Rust review reject failed: {error}");
                return private(StatusCode::SERVICE_UNAVAILABLE);
            }
        }
        return private((
            StatusCode::OK,
            Json(json!({
                "interface_id":page,"decision":"reject","saved":null,
                "status":"draft","review_stage":"department","version_no":version,
                "acting":acting,"url":format!("/departments/{org}/{page}")
            })),
        ));
    }
    match activate(&pool, token, &page, &note, API_MEMBER).await {
        Ok(StatusCode::NO_CONTENT) => {
            let saved = "approved";
            private((
                StatusCode::OK,
                Json(json!({
                    "interface_id":page,"decision":"approve","saved":saved,
                    "status":"active","review_stage":stage,"version_no":version,
                    "acting":acting,"url":format!("/departments/{org}/{page}")
                })),
            ))
        }
        Ok(StatusCode::ACCEPTED) => private((
            StatusCode::OK,
            Json(json!({
                "interface_id":page,"decision":"approve","saved":"passed",
                "status":"pending","review_stage":"company","version_no":version,
                "acting":acting,"url":format!("/departments/{org}/{page}")
            })),
        )),
        Ok(StatusCode::NOT_FOUND) => error(StatusCode::NOT_FOUND, "页面不存在"),
        Ok(status) => private(status),
        Err(error) => {
            eprintln!("Rust review approve failed: {error}");
            private(StatusCode::SERVICE_UNAVAILABLE)
        }
    }
}

pub(super) async fn submit_review(
    State(pool): State<PgPool>,
    Path((org, page)): Path<(String, String)>,
    headers: HeaderMap,
    Form(input): Form<ReviewSubmission>,
) -> Response {
    change_request(pool, org, page, headers, input, false).await
}

pub(super) async fn withdraw_review(
    State(pool): State<PgPool>,
    Path((org, page)): Path<(String, String)>,
    headers: HeaderMap,
    Form(input): Form<ReviewSubmission>,
) -> Response {
    change_request(pool, org, page, headers, input, true).await
}

async fn change_request(
    pool: PgPool,
    org: String,
    page: String,
    headers: HeaderMap,
    input: ReviewSubmission,
    withdraw: bool,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    if !canonical_uuid(&page) || !canonical_uuid(&org) {
        return private(StatusCode::NOT_FOUND);
    }
    if !bool::from(
        csrf(token, b"oams:page-form:v1")
            .as_bytes()
            .ct_eq(input.review_csrf.as_bytes()),
    ) {
        return private(StatusCode::FORBIDDEN);
    }
    let (from, to, event, reason) = if withdraw {
        (
            "pending",
            "draft",
            "interface.review_withdrawn",
            "撤回了送审，页面回到草稿",
        )
    } else {
        (
            "draft",
            "pending",
            "interface.review_requested",
            "提交了页面送审，等待公司审核",
        )
    };
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let token_digest = digest(token);
    if !withdraw {
        type Draft = (String, Vec<String>, Vec<String>, Vec<String>);
        let query = format!("{HUMAN_MEMBER}{GRANT_CONTEXT}{DRAFT_FOR_VALIDATION}");
        let (definition, departments, positions, pages) = match sqlx::query_as::<_, Draft>(&query)
            .bind(&token_digest)
            .bind(&page)
            .bind(&org)
            .fetch_optional(&mut *tx)
            .await
        {
            Ok(Some(row)) => row,
            Ok(None) => return private(StatusCode::NOT_FOUND),
            Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
        };
        let Ok(definition) = serde_json::from_str(&definition) else {
            return private(StatusCode::UNPROCESSABLE_ENTITY);
        };
        if let Some(error) = draft_problems(&definition, &departments, &positions, &pages) {
            return error;
        }
    }
    let query = format!("{HUMAN_MEMBER}{GRANT_CONTEXT}{REQUEST_TRANSITION}");
    match sqlx::query(&query)
        .bind(token_digest)
        .bind(&page)
        .bind(&org)
        .bind(from)
        .bind(to)
        .bind(event)
        .bind(reason)
        .execute(&mut *tx)
        .await
    {
        Ok(result) if result.rows_affected() == 1 => match tx.commit().await {
            Ok(()) => private(Redirect::to(&format!("/departments/{org}/{page}/draft"))),
            Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
        },
        Ok(_) => private(StatusCode::NOT_FOUND),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

const ARCHIVE_DRAFT: &str = "
, archived AS (
    UPDATE oams.interfaces i SET status='archived', updated_at=now()
    FROM oams.workforce_members m, oams.org_units o
    WHERE i.interface_id=$2::text::uuid AND i.org_unit_id=$3::text::uuid
      AND o.org_unit_id=i.org_unit_id AND o.status='active'
      AND i.status='draft' AND (i.created_by IS NULL OR i.created_by=m.member_id)
      AND EXISTS (SELECT 1 FROM report_writer)
      AND (EXISTS (SELECT 1 FROM company_admin)
           OR i.org_unit_id IN (SELECT org_unit_id FROM department_scope))
    RETURNING i.interface_id, i.name, i.slug, m.member_id
)
INSERT INTO oams.workforce_audit_events (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
SELECT member_id, 'interface.archived', 'interface', interface_id, '删除了页面草稿「' || name || '」',
       jsonb_build_object('slug', slug, 'from', 'draft', 'to', 'archived')
FROM archived";

/// 删除（归档）自己的草稿：列表和底栏不再显示，审计保留。
pub(super) async fn archive_draft(
    State(pool): State<PgPool>,
    Path((org, page)): Path<(String, String)>,
    headers: HeaderMap,
    Form(input): Form<ReviewSubmission>,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(Redirect::to("/login?next=/departments"));
    };
    if !canonical_uuid(&org) || !canonical_uuid(&page) {
        return private(StatusCode::NOT_FOUND);
    }
    if !bool::from(
        csrf(token, b"oams:page-form:v1")
            .as_bytes()
            .ct_eq(input.review_csrf.as_bytes()),
    ) {
        return private(StatusCode::FORBIDDEN);
    }
    let query = format!("{HUMAN_MEMBER}{GRANT_CONTEXT}{ARCHIVE_DRAFT}");
    match sqlx::query(&query)
        .bind(digest(token))
        .bind(&page)
        .bind(&org)
        .execute(&pool)
        .await
    {
        Ok(result) if result.rows_affected() == 1 => {
            private(Redirect::to(&format!("/departments/{org}")))
        }
        Ok(_) => private(StatusCode::NOT_FOUND),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

/// `DELETE /v1/interfaces/{id}`：只归档调用方自己创建的草稿。已送审、已启用或已归档的页面
/// 一律拒绝，返回当前状态；别人的草稿返回 403。删除是归档，审计里仍查得到。
pub(super) async fn api_delete_interface(
    State(pool): State<PgPool>,
    Path(page): Path<String>,
    headers: HeaderMap,
) -> Response {
    use axum::Json;
    use serde_json::json;
    let error = |status, detail| private((status, Json(json!({"error": detail}))));
    let Some(token) = page_api_token(&headers) else {
        return private((
            StatusCode::UNAUTHORIZED,
            [(axum::http::header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"detail": "需要会话令牌"})),
        ));
    };
    if !canonical_uuid(&page) {
        return error(StatusCode::NOT_FOUND, "页面不存在");
    }
    let sql = format!(
        "{API_MEMBER}{GRANT_CONTEXT}
         SELECT m.member_id::text, m.app_id::text, i.name, i.slug, i.status,
                (i.created_by IS NULL OR i.created_by = m.member_id),
                EXISTS (SELECT 1 FROM report_writer),
                (EXISTS (SELECT 1 FROM company_admin)
                 OR i.org_unit_id IN (SELECT org_unit_id FROM department_scope)),
                (m.app_id IS NULL OR EXISTS (
                    SELECT 1 FROM oams.app_authorizations g
                    WHERE g.app_id = m.app_id AND g.member_id = m.member_id
                      AND g.revoked_at IS NULL AND g.valid_until > now()
                      AND 'interfaces:draft' = ANY(g.scopes)))
           FROM member m JOIN oams.interfaces i ON i.interface_id = $2::text::uuid"
    );
    type Target = (
        String,
        Option<String>,
        String,
        String,
        String,
        bool,
        bool,
        bool,
        bool,
    );
    let row = match sqlx::query_as::<_, Target>(&sql)
        .bind(digest(token))
        .bind(&page)
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => {
            // 分清「票不认」和「页面不存在」：前者让客户端重新连接，后者是地址写错。
            let known: Option<(String,)> = sqlx::query_as(&format!(
                "{API_MEMBER} SELECT m.member_id::text FROM member m LIMIT 1"
            ))
            .bind(digest(token))
            .fetch_optional(&pool)
            .await
            .unwrap_or(None);
            if known.is_none() {
                return error(StatusCode::UNAUTHORIZED, "票无效或已失效");
            }
            return error(StatusCode::NOT_FOUND, "页面不存在");
        }
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let (member, app_id, name, slug, status, author, writer, in_scope, app_allowed) = row;
    if !writer {
        return error(
            StatusCode::FORBIDDEN,
            "删除草稿需要 workforce.reports 读写权限",
        );
    }
    if !app_allowed {
        return error(
            StatusCode::FORBIDDEN,
            "该接入方未获授权「新建草稿页面并送审」",
        );
    }
    if !author {
        return error(StatusCode::FORBIDDEN, "只能删除自己创建的页面");
    }
    if !in_scope {
        return error(StatusCode::FORBIDDEN, "没有删除该部门页面的权限");
    }
    if !matches!(status.as_str(), "draft" | "pending") {
        let current = match status.as_str() {
            "active" => "已启用",
            "archived" => "已归档",
            other => other,
        };
        let message = format!("只有草稿或待审核的页面可以删除，当前状态为 {current}");
        return error(StatusCode::CONFLICT, &message);
    }
    let from = status.clone();
    let reason = if status == "pending" {
        "通过 API 撤回了送审并删除了页面".to_owned()
    } else {
        "通过 API 删除了页面草稿".to_owned()
    };
    let query = format!(
        "WITH archived AS (
             UPDATE oams.interfaces SET status='archived', updated_at=now()
             WHERE interface_id=$1::text::uuid AND status IN ('draft','pending')
               AND (created_by IS NULL OR created_by=$2::text::uuid)
             RETURNING interface_id, name, slug
         )
         INSERT INTO oams.workforce_audit_events
             (actor_member_id, event_type, subject_type, subject_id, reason, after_state, metadata)
         SELECT $2::text::uuid, 'interface.archived', 'interface', interface_id,
                $4 || '「' || name || '」',
                jsonb_build_object('slug', slug, 'from', $5, 'to', 'archived'),
                jsonb_build_object('app_id', $3::text, 'slug', slug)
         FROM archived"
    );
    match sqlx::query(&query)
        .bind(&page)
        .bind(&member)
        .bind(app_id.as_deref())
        .bind(&reason)
        .bind(&from)
        .execute(&pool)
        .await
    {
        Ok(result) if result.rows_affected() == 1 => private((
            StatusCode::OK,
            Json(json!({
                "interface_id": page,
                "slug": slug,
                "name": name,
                "status": "archived"
            })),
        )),
        Ok(_) => error(StatusCode::CONFLICT, "页面状态已变化，请刷新后再试"),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

/// `POST /v1/interfaces/{id}/withdraw`：作者把待审核页面撤回成草稿，之后可改可删。
pub(super) async fn api_withdraw_interface(
    State(pool): State<PgPool>,
    Path(page): Path<String>,
    headers: HeaderMap,
) -> Response {
    use axum::Json;
    use serde_json::json;
    let error = |status, detail| private((status, Json(json!({"error": detail}))));
    let Some(token) = page_api_token(&headers) else {
        return private((
            StatusCode::UNAUTHORIZED,
            [(axum::http::header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"detail": "需要会话令牌"})),
        ));
    };
    if !canonical_uuid(&page) {
        return error(StatusCode::NOT_FOUND, "页面不存在");
    }
    let sql = format!(
        "{API_MEMBER}{GRANT_CONTEXT}
         SELECT m.member_id::text, m.app_id::text, i.name, i.slug, i.status,
                (i.created_by IS NULL OR i.created_by = m.member_id),
                EXISTS (SELECT 1 FROM report_writer),
                (EXISTS (SELECT 1 FROM company_admin)
                 OR i.org_unit_id IN (SELECT org_unit_id FROM department_scope)),
                (m.app_id IS NULL OR EXISTS (
                    SELECT 1 FROM oams.app_authorizations g
                    WHERE g.app_id = m.app_id AND g.member_id = m.member_id
                      AND g.revoked_at IS NULL AND g.valid_until > now()
                      AND 'interfaces:draft' = ANY(g.scopes)))
           FROM member m JOIN oams.interfaces i ON i.interface_id = $2::text::uuid"
    );
    type Target = (
        String,
        Option<String>,
        String,
        String,
        String,
        bool,
        bool,
        bool,
        bool,
    );
    let row = match sqlx::query_as::<_, Target>(&sql)
        .bind(digest(token))
        .bind(&page)
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return error(StatusCode::NOT_FOUND, "页面不存在"),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let (member, app_id, name, slug, status, author, writer, in_scope, app_allowed) = row;
    if !writer || !in_scope {
        return error(StatusCode::FORBIDDEN, "没有撤回该部门页面的权限");
    }
    if !app_allowed {
        return error(
            StatusCode::FORBIDDEN,
            "该接入方未获授权「新建草稿页面并送审」",
        );
    }
    if !author {
        return error(StatusCode::FORBIDDEN, "只能撤回自己提交的页面");
    }
    if status != "pending" {
        return error(StatusCode::CONFLICT, "只有待审核的页面可以撤回");
    }
    let reason = format!("通过 API 撤回了页面「{name}」的送审");
    let query = format!(
        "WITH withdrawn AS (
             UPDATE oams.interfaces SET status='draft', updated_at=now()
             WHERE interface_id=$1::text::uuid AND status='pending'
               AND (created_by IS NULL OR created_by=$2::text::uuid)
             RETURNING interface_id, slug
         )
         INSERT INTO oams.workforce_audit_events
             (actor_member_id, event_type, subject_type, subject_id, reason, after_state, metadata)
         SELECT $2::text::uuid, 'interface.review_withdrawn', 'interface', interface_id, $3,
                jsonb_build_object('from', 'pending', 'to', 'draft'),
                jsonb_build_object('app_id', $4::text, 'slug', slug)
         FROM withdrawn"
    );
    match sqlx::query(&query)
        .bind(&page)
        .bind(&member)
        .bind(&reason)
        .bind(app_id.as_deref())
        .execute(&pool)
        .await
    {
        Ok(result) if result.rows_affected() == 1 => private((
            StatusCode::OK,
            Json(json!({
                "interface_id": page,
                "slug": slug,
                "name": name,
                "status": "draft"
            })),
        )),
        Ok(_) => error(StatusCode::CONFLICT, "页面状态已变化，请刷新后再试"),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

const APPROVE_BROWSER: &str = "
SELECT t.member_id::text, w.employee_code, t.review_stage, t.org_unit_id::text, t.descriptor::text,
       t.cross_department, t.acting, live.interface_id::text,
       COALESCE(reference.descriptor, live.descriptor)::text
FROM target t JOIN oams.workforce_members w USING (member_id)
LEFT JOIN LATERAL (
    SELECT i.interface_id, i.descriptor FROM oams.interfaces i
    WHERE i.org_unit_id = t.org_unit_id AND i.slug = t.slug AND i.status = 'active'
    FOR UPDATE
) live ON true
LEFT JOIN oams.interfaces reference ON reference.interface_id = t.based_on";

const ACTIVATE: &str = "
WITH activated AS (
    UPDATE oams.interfaces SET status = 'active', reviewed_by = $2::text::uuid,
        reviewed_at = now(), review_note = NULLIF($3, ''), updated_at = now(),
        visibility = COALESCE($4, visibility),
        descriptor = jsonb_set(descriptor, '{meta}',
            (CASE WHEN jsonb_typeof(descriptor->'meta') = 'object' THEN descriptor->'meta' ELSE '{}'::jsonb END)
            || jsonb_build_object('review', jsonb_build_object('status', 'approved',
                'reviewed_by', $5::text, 'reviewed_at', to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'),
                'stage', review_stage, 'version_no', version_no)))
    WHERE interface_id = $1::text::uuid
    RETURNING interface_id, version_no, review_stage
)
INSERT INTO oams.workforce_audit_events (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
SELECT $2::text::uuid, 'interface.approved', 'interface', interface_id,
    COALESCE(NULLIF($3, ''), '审核通过') || '｜' || $7::text,
    jsonb_build_object('to', 'active', 'version_no', version_no,
                       'stage', review_stage, 'acting', $6::text, 'changes', $8::bigint)
FROM activated";

#[derive(Deserialize)]
pub(super) struct Decision {
    csrf: String,
    #[serde(default)]
    note: String,
    reason_code: Option<String>,
}

pub(super) async fn approve_browser(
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
    if !bool::from(
        csrf(token, b"oams:review-form:v1")
            .as_bytes()
            .ct_eq(decision.csrf.as_bytes()),
    ) {
        return private(StatusCode::FORBIDDEN);
    }
    match activate(&pool, token, &page, decision.note.trim(), HUMAN_MEMBER).await {
        Ok(StatusCode::NO_CONTENT) => {
            private(axum::response::Redirect::to("/reviews?saved=approved"))
        }
        Ok(StatusCode::ACCEPTED) => private(axum::response::Redirect::to("/reviews?saved=passed")),
        Ok(status) => private(status),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

async fn activate(
    pool: &PgPool,
    token: &str,
    page: &str,
    note: &str,
    member: &str,
) -> Result<StatusCode, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let query = format!("{member}{GRANT_CONTEXT}{REVIEW_POWERS}{REVIEW_TARGET}{APPROVE_BROWSER}");
    type Approval = (
        String,
        Option<String>,
        String,
        String,
        String,
        bool,
        String,
        Option<String>,
        Option<String>,
    );
    let Some((
        member,
        signer,
        stage,
        org,
        descriptor,
        cross_department,
        acting,
        old_id,
        old_descriptor,
    )) = sqlx::query_as::<_, Approval>(&query)
        .bind(digest(token))
        .bind(page)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(StatusCode::NOT_FOUND);
    };
    let Ok(descriptor) = serde_json::from_str::<serde_json::Value>(&descriptor) else {
        return Ok(StatusCode::UNPROCESSABLE_ENTITY);
    };
    if !descriptor.is_object() {
        return Ok(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let company_review = if stage == "department" {
        sqlx::query_scalar::<_, bool>(
            "SELECT company_review FROM oams.review_settings WHERE org_unit_id = $1::text::uuid",
        )
        .bind(&org)
        .fetch_optional(&mut *tx)
        .await?
        .unwrap_or(true)
    } else {
        true
    };
    if stage == "department"
        && company_review
        && oams_descriptor::review::needs_company_review(&descriptor, cross_department)
    {
        record_escalation(&mut tx, page, &member, note, &acting).await?;
        tx.commit().await?;
        return Ok(StatusCode::ACCEPTED);
    }
    let Some(signer) = signer.filter(|signer| !signer.is_empty()) else {
        return Ok(StatusCode::UNPROCESSABLE_ENTITY);
    };
    let visibility = descriptor["meta"]["visibility"]
        .as_str()
        .or_else(|| {
            descriptor["meta"]["visibility"]
                .is_null()
                .then(|| descriptor["visibility"].as_str())
                .flatten()
        })
        .filter(|value| matches!(*value, "department" | "public"));
    let (headline, changes) = if let Some(old_descriptor) = old_descriptor {
        let Ok(old) = serde_json::from_str::<serde_json::Value>(&old_descriptor) else {
            return Ok(StatusCode::UNPROCESSABLE_ENTITY);
        };
        if !old.is_object() {
            return Ok(StatusCode::UNPROCESSABLE_ENTITY);
        }
        let summary = oams_descriptor::review::summarize_revision(&old, &descriptor);
        (summary.headline(), summary.total() as i64)
    } else {
        ("首版：没有可对比的在线版本，请按整页审核".to_owned(), 0)
    };
    if let Some(old_id) = old_id {
        sqlx::query(
            "UPDATE oams.interfaces SET status='archived', updated_at=now()
                     WHERE interface_id=$1::text::uuid AND status='active'",
        )
        .bind(old_id)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(ACTIVATE)
        .bind(page)
        .bind(member)
        .bind(note)
        .bind(visibility)
        .bind(signer)
        .bind(acting)
        .bind(headline)
        .bind(changes)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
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
    match sqlx::query(&format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}{REVIEW_POWERS}{REVIEW_TARGET}{REJECT}"
    ))
    .bind(digest(token))
    .bind(page)
    .bind(note)
    .bind(code)
    .execute(&pool)
    .await
    {
        Ok(result) if result.rows_affected() == 1 => {
            private(Redirect::to("/reviews?saved=rejected"))
        }
        Ok(_) => private(StatusCode::NOT_FOUND),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

async fn record_escalation(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    page: &str,
    member: &str,
    note: &str,
    acting: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE oams.interfaces SET review_stage = 'company', updated_at = now()
                 WHERE interface_id = $1::text::uuid",
    )
    .bind(page)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO oams.workforce_audit_events
        (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
        SELECT $1::text::uuid, 'interface.review_stage_passed', 'interface', interface_id, $3,
                jsonb_build_object('from', 'department', 'to', 'company', 'stage', 'department',
                                   'version_no', version_no, 'acting', $4::text)
        FROM oams.interfaces WHERE interface_id = $2::text::uuid",
    )
    .bind(member)
    .bind(page)
    .bind(if note.is_empty() {
        "部门一审通过，转公司审"
    } else {
        note
    })
    .bind(acting)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
