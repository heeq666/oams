use super::session::{bearer, cookie, digest, private};
use axum::{
    Form, Json,
    body::Bytes,
    extract::{Multipart, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::Sha256;
use sqlx::PgPool;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use subtle::ConstantTimeEq;

// 一次查询内核对会话、有效岗位、授权和页面可见性，减少分步查询时状态变化的窗口。
pub(super) const HUMAN_MEMBER: &str = "
WITH RECURSIVE member AS (
    SELECT m.member_id FROM oams.workforce_sessions s
    JOIN oams.workforce_members m USING (member_id)
    WHERE s.token_digest = $1 AND s.revoked_at IS NULL AND s.expires_at > now()
      AND m.employment_status = 'active' AND m.token_version = s.token_version
      AND s.auth_provider NOT LIKE 'connected-app:%'
)";

pub(super) const GRANT_CONTEXT: &str = "
, assignments AS (
    SELECT a.position_id FROM oams.position_assignments a JOIN member m USING (member_id)
    WHERE a.status IN ('active','scheduled') AND a.starts_at <= now()
      AND (a.ends_at IS NULL OR now() < a.ends_at)
), seats AS (
    SELECT DISTINCT p.org_unit_id FROM assignments a JOIN oams.positions p USING (position_id)
    WHERE p.status = 'active'
), ancestors(org_unit_id) AS (
    SELECT org_unit_id FROM seats
    UNION
    SELECT o.parent_org_unit_id FROM oams.org_units o JOIN ancestors a USING (org_unit_id)
    WHERE o.parent_org_unit_id IS NOT NULL
), grants AS (
    SELECT g.resource, g.action, g.effect, g.scope_type, g.scope_org_unit_id
    FROM oams.permission_grants g CROSS JOIN member m
    WHERE g.revoked_at IS NULL AND g.valid_from <= now()
      AND (g.valid_until IS NULL OR now() < g.valid_until)
      AND ((g.subject_type = 'member' AND g.member_id = m.member_id)
        OR (g.subject_type = 'position' AND g.position_id IN (SELECT position_id FROM assignments)))
), company_admin AS (
    SELECT 1 FROM grants WHERE resource = 'workforce.grants' AND action = 'manage' AND scope_type = 'all'
    GROUP BY resource HAVING NOT bool_or(effect = 'deny')
), department_scope AS (
    SELECT org_unit_id FROM seats
    UNION
    SELECT scope_org_unit_id FROM grants WHERE scope_type = 'org_unit' AND scope_org_unit_id IS NOT NULL
    GROUP BY scope_org_unit_id HAVING NOT bool_or(effect = 'deny')
    UNION
    SELECT org_unit_id FROM oams.org_units WHERE status = 'active' AND unit_type <> 'company'
      AND NOT EXISTS (SELECT 1 FROM seats)
      AND EXISTS (SELECT 1 FROM grants WHERE scope_type = 'all' AND effect = 'allow')
), report_writer AS (
    SELECT 1 FROM grants WHERE resource = 'workforce.reports' AND action IN ('read','submit')
    HAVING count(DISTINCT action) = 2 AND NOT bool_or(effect = 'deny')
)";

const PAGE_COLUMNS: &str =
    "i.name, i.descriptor::text, m.member_id::text, rights.can_write, i.interface_id::text";
const PUBLISHED_SCOPE: &str = "
FROM oams.interfaces i JOIN oams.org_units o ON o.org_unit_id = i.org_unit_id
CROSS JOIN member m
CROSS JOIN LATERAL (SELECT (
    EXISTS (SELECT 1 FROM company_admin) OR i.org_unit_id IN (SELECT org_unit_id FROM department_scope)
    ) AS inside, COALESCE((SELECT bool_or(a.can_write) FROM oams.interface_access a
      WHERE a.owner_org_unit_id = i.org_unit_id AND a.slug = i.slug AND a.org_unit_id IN (SELECT org_unit_id FROM ancestors)), false) AS shared_write
) scope
CROSS JOIN LATERAL (SELECT scope.inside OR scope.shared_write AS can_write) rights
WHERE i.status = 'active' AND o.status = 'active'
  AND EXISTS (SELECT 1 FROM report_writer)
  AND (
    rights.can_write
    OR EXISTS (SELECT 1 FROM oams.interface_access a WHERE a.owner_org_unit_id = i.org_unit_id
               AND a.slug = i.slug AND a.can_read AND a.org_unit_id IN (SELECT org_unit_id FROM ancestors))
  )";

/// 根地址按当前账号权限落到首页，不再固定走旧的部门入口。
pub(super) async fn home(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(Redirect::to("/login"));
    };
    let sql = format!("{HUMAN_MEMBER} SELECT 1 FROM member LIMIT 1");
    let signed_in: Option<i32> = sqlx::query_scalar(&sql)
        .bind(digest(token))
        .fetch_optional(&pool)
        .await
        .ok()
        .flatten();
    if signed_in.is_none() {
        return private(Redirect::to("/login"));
    }
    let caps = super::shell::caps(&pool, &token).await;
    private(Redirect::to(super::shell::home_path(&caps)))
}

pub(super) async fn directory(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(Redirect::to("/login?next=/departments"));
    };
    // 部门现在是侧栏里的二级项：/departments 只当旧入口，直接进第一个部门。
    if let Some(org) = super::shell::first_department(&pool, token).await {
        return private(Redirect::to(&format!("/departments/{org}")));
    }
    let query = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}, visible AS (
            SELECT o.name AS department, i.name, o.org_unit_id::text AS org, i.interface_id::text AS page, 'active' AS status,
                   COALESCE(o.icon_key, 'files') AS icon
            {PUBLISHED_SCOPE}
        ), writable AS (
            SELECT o.org_unit_id, o.name, COALESCE(o.icon_key, 'files') AS icon FROM oams.org_units o
            WHERE o.status = 'active' AND EXISTS (SELECT 1 FROM report_writer)
              AND (EXISTS (SELECT 1 FROM company_admin) OR o.org_unit_id IN (SELECT org_unit_id FROM department_scope))
        ), directory AS (
            SELECT department, name, org, page, status, icon FROM visible
            UNION ALL
            SELECT w.name, i.name, w.org_unit_id::text, i.interface_id::text, i.status, w.icon
            FROM writable w JOIN oams.interfaces i USING (org_unit_id) CROSS JOIN member m
            WHERE i.status IN ('draft', 'pending') AND (i.created_by IS NULL OR i.created_by = m.member_id)
            UNION ALL
            SELECT w.name, '新建页面', w.org_unit_id::text, '', 'new', w.icon FROM writable w
        ) SELECT COALESCE((SELECT jsonb_agg(jsonb_build_array(department, name, org, page, status, icon)
                  ORDER BY department, status, name, page) FROM directory), '[]'::jsonb)::text FROM member"
    );
    let rows = match sqlx::query_scalar::<_, String>(&query)
        .bind(digest(token))
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(rows)) => rows,
        Ok(None) => return private(Redirect::to("/login?next=/departments")),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    type DirectoryRow = (String, String, String, String, String, String);
    let Ok(rows) = serde_json::from_str::<Vec<DirectoryRow>>(&rows) else {
        return private(StatusCode::INTERNAL_SERVER_ERROR);
    };
    let heading = super::shell::back_title("部门页面", "/", "返回首页");
    let caps = super::shell::caps(&pool, token).await;
    let mut content = heading;
    if rows.is_empty() && !caps.has_access() {
        // 通过邀请加入但还没安排岗位、也没被直接授权的成员，先看到该做什么，而不是一句空列表。
        content.push_str("<section class=\"card\"><h2>账号已加入</h2><p class=\"sub\">管理员还没有为你安排岗位或授予权限，所以暂时没有可访问的页面。请联系管理员在「成员」里安排岗位，或在「权限」里直接授权。</p></section>");
    } else if rows.is_empty() {
        content.push_str(
            "<section class=\"card\"><p class=\"sub\">暂无可访问的发布页。</p></section>",
        );
    } else {
        content.push_str("<p class=\"sub\">选择部门里的页面开始填报、查看或新建。</p>");
        // 先按部门分组，再画成卡片：同一个部门下面的页面排在一起。
        let mut order: Vec<(String, String)> = Vec::new();
        let mut groups: HashMap<String, Vec<(String, String, String)>> = HashMap::new();
        for (department, name, org, page, status, icon) in rows {
            let (path, state) = match status.as_str() {
                "new" => (format!("/departments/{org}/new"), ""),
                "draft" => (format!("/departments/{org}/{page}/draft"), "草稿"),
                "pending" => (format!("/departments/{org}/{page}/draft"), "待审核"),
                _ => (format!("/departments/{org}/{page}"), ""),
            };
            if !groups.contains_key(&department) {
                order.push((department.clone(), icon));
            }
            groups
                .entry(department)
                .or_default()
                .push((path, name, state.to_owned()));
        }
        content.push_str("<div class=\"dept-cards\">");
        for (department, icon) in order {
            content.push_str(&format!(
                "<section class=\"card\"><h2><svg class=\"rail-ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.6\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">{}</svg> {}</h2><div class=\"page-links\">",
                super::shell::icon_svg(&icon),
                escape_text(&department)
            ));
            for (path, name, state) in groups.remove(&department).unwrap_or_default() {
                let tag = if state.is_empty() {
                    String::new()
                } else {
                    format!("<span class=\"page-tag\">{state}</span>")
                };
                content.push_str(&format!(
                    "<a class=\"page-link\" href=\"{}\">{}{tag}</a>",
                    escape_text(&path),
                    escape_text(&name)
                ));
            }
            content.push_str("</div></section>");
        }
        content.push_str("</div>");
    }
    let rails = super::shell::main_rails(&pool, token, "/departments").await;
    private(Html(super::shell::page_caps(
        "部门页面",
        &rails,
        &[],
        &[],
        &content,
        &caps,
    )))
}

pub(super) async fn department_entry(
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
    match super::shell::first_department_path(&pool, token, &org).await {
        Some(path) => private(Redirect::to(&path)),
        None => private(Redirect::to(&format!("/departments/{org}/new"))),
    }
}

#[derive(Deserialize)]
pub(super) struct PageView {
    tab: Option<String>,
}

pub(super) async fn by_slug(
    State(pool): State<PgPool>,
    Path((org_code, slug)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let segment = |value: &str| {
        url::form_urlencoded::byte_serialize(value.as_bytes())
            .collect::<String>()
            .replace('+', "%20")
    };
    let login = || {
        let path = format!("/pages/{}/{}", segment(&org_code), segment(&slug));
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("next", &path)
            .finish();
        private(Redirect::to(&format!("/login?{query}")))
    };
    let Some(token) = cookie(&headers) else {
        return login();
    };
    let query = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}, target AS (
        SELECT i.org_unit_id::text AS org, i.interface_id::text AS id, false AS draft
        {PUBLISHED_SCOPE} AND o.org_code = $2 AND i.slug = $3
        UNION ALL
        SELECT i.org_unit_id::text, i.interface_id::text, true
        FROM oams.interfaces i JOIN oams.org_units o USING (org_unit_id) CROSS JOIN member m
        WHERE o.org_code = $2 AND i.slug = $3 AND o.status = 'active'
          AND i.status IN ('draft', 'pending')
          AND (i.created_by IS NULL OR i.created_by = m.member_id)
          AND EXISTS (SELECT 1 FROM report_writer)
          AND (EXISTS (SELECT 1 FROM company_admin)
               OR i.org_unit_id IN (SELECT org_unit_id FROM department_scope))
          AND NOT EXISTS (SELECT 1 FROM oams.interfaces live WHERE live.org_unit_id = i.org_unit_id
                          AND live.slug = i.slug AND live.status = 'active')
     ) SELECT target.org, target.id, target.draft FROM member LEFT JOIN target ON true"
    );
    match sqlx::query_as::<_, (Option<String>, Option<String>, Option<bool>)>(&query)
        .bind(digest(token))
        .bind(&org_code)
        .bind(&slug)
        .fetch_optional(&pool)
        .await
    {
        Ok(Some((Some(org), Some(id), Some(draft)))) => {
            let suffix = if draft { "/draft" } else { "" };
            private(Redirect::to(&format!("/departments/{org}/{id}{suffix}")))
        }
        Ok(Some(_)) => private(StatusCode::NOT_FOUND),
        Ok(None) => login(),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

#[derive(Deserialize)]
pub(super) struct DepartmentPagesQuery {
    #[serde(default)]
    org_code: String,
}

pub(super) const API_MEMBER: &str = "
WITH RECURSIVE member AS (
    SELECT m.member_id, m.display_name, a.app_id, a.name AS app_name
    FROM oams.workforce_sessions s JOIN oams.workforce_members m USING (member_id)
    LEFT JOIN oams.connected_apps a ON a.status = 'active' AND s.auth_provider = 'connected-app:' || a.app_id::text
    WHERE s.token_digest = $1 AND s.revoked_at IS NULL AND s.expires_at > now()
      AND m.employment_status = 'active' AND m.token_version = s.token_version
      AND (s.auth_provider NOT LIKE 'connected-app:%' OR a.app_id IS NOT NULL)
)";

const PAGE_API_SCOPE: &str = "
, authorized AS (
    SELECT m.member_id FROM member m WHERE m.app_id IS NULL OR EXISTS (
        SELECT 1 FROM oams.app_authorizations g
        WHERE g.app_id = m.app_id AND g.member_id = m.member_id AND g.revoked_at IS NULL
          AND g.valid_until > now() AND g.scopes && ARRAY['interfaces:draft', 'entries:read:dept']::text[]
    )
)";

const PAGE_ENTRIES_SCOPE: &str = "
, authorized AS (
    SELECT m.member_id FROM member m
    WHERE EXISTS (SELECT 1 FROM grants WHERE resource='workforce.reports' AND action='read'
                  GROUP BY resource HAVING NOT bool_or(effect='deny'))
      AND (m.app_id IS NULL OR EXISTS (
        SELECT 1 FROM oams.app_authorizations g
        WHERE g.app_id=m.app_id AND g.member_id=m.member_id AND g.revoked_at IS NULL
          AND g.valid_until>now() AND 'entries:read:dept'=ANY(g.scopes)
      ))
)";

pub(super) async fn api_me(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    use axum::Json;
    use serde_json::json;

    let unauthorized = |detail| {
        private((
            StatusCode::UNAUTHORIZED,
            [(axum::http::header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"detail": detail})),
        ))
    };
    let Some(token) = super::session::bearer(&headers) else {
        return unauthorized("Bearer session required");
    };
    let sql = format!("{API_MEMBER}{GRANT_CONTEXT}, writable AS (
        SELECT o.org_unit_id, o.org_code, o.name,
            COALESCE((SELECT jsonb_agg(jsonb_build_object('position_code', p.position_code, 'title', p.title)
                             ORDER BY p.position_code) FROM oams.positions p
                      WHERE p.org_unit_id=o.org_unit_id AND p.status='active'), '[]'::jsonb) AS positions
        FROM oams.org_units o WHERE o.status='active' AND EXISTS (SELECT 1 FROM report_writer)
          AND (EXISTS (SELECT 1 FROM company_admin) OR o.org_unit_id IN (SELECT org_unit_id FROM department_scope))
    ) SELECT jsonb_build_object(
        'member_id', m.member_id, 'display_name', m.display_name,
        'assignments', COALESCE((SELECT jsonb_agg(jsonb_build_object('assignment_id', a.assignment_id,
            'position_id', a.position_id, 'position_code', p.position_code, 'title', p.title,
            'assignment_type', a.assignment_type, 'starts_at', a.starts_at, 'ends_at', a.ends_at) ORDER BY a.starts_at)
            FROM oams.position_assignments a JOIN oams.positions p USING (position_id)
            WHERE a.member_id=m.member_id AND a.status IN ('active','scheduled') AND a.starts_at <= now()
              AND (a.ends_at IS NULL OR now() < a.ends_at)), '[]'::jsonb),
        'writable_org_units', COALESCE((SELECT jsonb_agg(to_jsonb(w) ORDER BY org_code) FROM writable w), '[]'::jsonb),
        'writable_all', EXISTS (SELECT 1 FROM company_admin) AND EXISTS (SELECT 1 FROM report_writer),
        'writable_note', CASE
            WHEN NOT EXISTS (SELECT 1 FROM report_writer) THEN '缺少 workforce.reports 的读与提交权限：无法在任何部门建页'
            WHEN NOT EXISTS (SELECT 1 FROM writable) THEN '不在任何在用部门内，无法建页：请管理员先指派岗位'
            WHEN EXISTS (SELECT 1 FROM company_admin) THEN '公司级管理员可在任何在用部门建页'
            WHEN NOT EXISTS (SELECT 1 FROM seats) AND EXISTS (SELECT 1 FROM grants WHERE resource='workforce.reports'
                AND action='read' AND scope_type='all' AND effect='allow') THEN '授权覆盖所有在用部门，均可在其中建页'
            ELSE '仅可在以下部门建页：' || (SELECT string_agg(org_code, '、' ORDER BY org_code) FROM writable) END,
        'reference_pages', COALESCE((SELECT jsonb_agg(jsonb_build_object('interface_id', i.interface_id,
            'slug', i.slug, 'name', i.name, 'from_org_unit_id', i.org_unit_id, 'from_org_code', o.org_code,
            'from_org_name', o.name, 'can_read', a.can_read, 'can_write', a.can_write, 'can_base', a.can_base)
            ORDER BY o.org_code, i.slug) FROM oams.interface_access a
            JOIN oams.interfaces i ON i.org_unit_id=a.owner_org_unit_id AND i.slug=a.slug AND i.status='active'
            JOIN oams.org_units o ON o.org_unit_id=i.org_unit_id
            WHERE a.org_unit_id IN (SELECT org_unit_id FROM ancestors) AND (a.can_base OR a.can_read)), '[]'::jsonb),
        'app', (SELECT jsonb_build_object('app_id', m.app_id, 'app_name', m.app_name,
            'authorization_id', g.authorization_id, 'scopes', COALESCE(g.scopes, ARRAY[]::text[]), 'valid_until', g.valid_until)
            FROM oams.app_authorizations g WHERE g.app_id=m.app_id AND g.member_id=m.member_id
                AND g.revoked_at IS NULL AND g.valid_until > now() LIMIT 1)
    )::text FROM member m");
    match sqlx::query_scalar::<_, String>(&sql)
        .bind(digest(token))
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(raw)) => {
            let Ok(mut result) = serde_json::from_str::<Value>(&raw) else {
                return private(StatusCode::INTERNAL_SERVER_ERROR);
            };
            if let Some(app) = result.get_mut("app").filter(|app| app.is_object()) {
                let labels: serde_json::Map<_, _> = app["scopes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|scope| (scope.to_owned(), json!(scope_label(scope))))
                    .collect();
                app["scope_labels"] = Value::Object(labels);
            }
            private(Json(result))
        }
        Ok(None) => unauthorized("Invalid or expired session"),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

fn scope_label(scope: &str) -> &str {
    match scope {
        "entries:read:dept" => "读本部门的填报条目",
        "interfaces:draft" => "新建草稿页面并送审",
        "entries:write" => "往本部门页面里填报条目",
        "interfaces:review" => "代为签署页面审核",
        "work_items:read:dept" => "读本部门的工作项",
        "reports:submit" => "代为申报进度",
        "collab:read" => "读协作室",
        "collab:post" => "代为发言",
        "queries:execute" => "执行页面已声明的只读查询",
        _ => scope,
    }
}

pub(super) fn page_api_token(headers: &HeaderMap) -> Option<&str> {
    if headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.get(..7))
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("bearer "))
    {
        super::session::bearer(headers)
    } else {
        cookie(headers)
    }
}

pub(super) async fn api_department_pages(
    State(pool): State<PgPool>,
    Query(query): Query<DepartmentPagesQuery>,
    headers: HeaderMap,
) -> Response {
    use axum::Json;
    use serde_json::json;

    let error = |status, detail| private((status, Json(json!({"detail": detail}))));
    let Some(token) = page_api_token(&headers) else {
        return error(StatusCode::UNAUTHORIZED, "需要有效会话令牌");
    };
    let sql = format!("{API_MEMBER}{GRANT_CONTEXT}{PAGE_API_SCOPE}, target AS (
            SELECT org_unit_id, org_code, name FROM oams.org_units
            WHERE upper(org_code) = upper($2) AND status = 'active'
            ORDER BY org_code LIMIT 1
        ), allowed AS (
            SELECT t.* FROM target t CROSS JOIN authorized
            WHERE EXISTS (SELECT 1 FROM company_admin) OR t.org_unit_id IN (SELECT org_unit_id FROM department_scope)
        ), listed AS (
            SELECT jsonb_build_object('interface_id', i.interface_id, 'slug', i.slug,
                'name', i.name, 'status', i.status, 'version_no', i.version_no,
                'url', '/departments/' || i.org_unit_id || '/' || i.interface_id,
                'entry_count', (SELECT count(*) FROM oams.interface_entries e
                                WHERE e.interface_id = i.interface_id AND e.status_entry = 'active')) AS page,
                i.status, i.name, i.interface_id
            FROM allowed t JOIN oams.interfaces i USING (org_unit_id) WHERE i.status <> 'archived'
        ) SELECT EXISTS (SELECT 1 FROM target), (
            SELECT jsonb_build_object('org_unit_code', t.org_code, 'name', t.name,
                'count', count(l.page), 'pages', COALESCE(jsonb_agg(l.page ORDER BY (l.status='active') DESC, l.name, l.interface_id)
                FILTER (WHERE l.page IS NOT NULL), '[]'::jsonb))::text
            FROM allowed t LEFT JOIN listed l ON true GROUP BY t.org_code, t.name
        ) FROM member");
    match sqlx::query_as::<_, (bool, Option<String>)>(&sql)
        .bind(digest(token))
        .bind(query.org_code.trim())
        .fetch_optional(&pool)
        .await
    {
        Ok(Some((_, Some(raw)))) => match serde_json::from_str::<Value>(&raw) {
            Ok(value) => private(Json(value)),
            Err(_) => private(StatusCode::INTERNAL_SERVER_ERROR),
        },
        Ok(Some((false, _))) => private((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({
                "error": format!("部门不存在：{}——部门码取自 /v1/me 的 writable_org_units 里取", query.org_code)
            })),
        )),
        Ok(Some((true, _))) => error(StatusCode::FORBIDDEN, "不在应用授权或成员的部门范围内"),
        Ok(None) => error(StatusCode::UNAUTHORIZED, "令牌无效、已过期或已被吊销"),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

pub(super) async fn api_definition(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    use axum::Json;
    use serde_json::json;
    let error = |status, detail| private((status, Json(json!({"detail": detail}))));
    let Some(token) = page_api_token(&headers) else {
        return error(StatusCode::UNAUTHORIZED, "需要有效会话令牌");
    };
    if !canonical_uuid(&id) {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "页面编号无效");
    }
    let sql = format!("{API_MEMBER}{GRANT_CONTEXT}{PAGE_API_SCOPE}, target AS (
        SELECT i.interface_id, i.org_unit_id, i.slug, i.name, i.status, i.review_stage, i.version_no,
               i.created_by, i.updated_at, i.descriptor,
               EXISTS (SELECT 1 FROM company_admin) OR i.org_unit_id IN (SELECT org_unit_id FROM department_scope) AS inside,
               COALESCE(shared.can_read, false) AS shared_read, COALESCE(shared.can_base, false) AS shared_base
        FROM oams.interfaces i LEFT JOIN LATERAL (
            SELECT bool_or(a.can_read) AS can_read, bool_or(a.can_base) AS can_base
            FROM oams.interface_access a
            WHERE a.owner_org_unit_id = i.org_unit_id AND a.slug = i.slug
              AND a.org_unit_id IN (SELECT org_unit_id FROM ancestors)
        ) shared ON true
        WHERE i.interface_id = $2::text::uuid
    ) SELECT EXISTS (SELECT 1 FROM target), (
        SELECT jsonb_build_object('interface_id', t.interface_id, 'org_unit_id', t.org_unit_id,
            'slug', t.slug, 'name', t.name, 'status', t.status, 'review_stage', t.review_stage,
            'version_no', t.version_no, 'author_member_id', t.created_by,
            'updated_at', (to_jsonb(t.updated_at AT TIME ZONE 'UTC') #>> '{{}}') || '+00:00',
            'versions', (SELECT jsonb_agg(jsonb_build_object('interface_id', v.interface_id,
                'version_no', v.version_no, 'status', v.status) ORDER BY v.version_no DESC)
                FROM oams.interfaces v WHERE v.org_unit_id=t.org_unit_id AND v.slug=t.slug),
            'descriptor', t.descriptor, 'can_read', t.inside OR t.shared_read,
            'can_base', t.inside OR t.shared_base,
            'url', '/departments/' || t.org_unit_id || '/' || t.interface_id)::text
        FROM target t CROSS JOIN authorized WHERE t.inside OR t.shared_read OR t.shared_base
    ) FROM member");
    match sqlx::query_as::<_, (bool, Option<String>)>(&sql)
        .bind(digest(token))
        .bind(&id)
        .fetch_optional(&pool)
        .await
    {
        Ok(Some((_, Some(raw)))) => match serde_json::from_str::<Value>(&raw) {
            Ok(value) => private(Json(value)),
            Err(_) => private(StatusCode::INTERNAL_SERVER_ERROR),
        },
        Ok(Some((false, _))) => error(StatusCode::NOT_FOUND, "页面不存在"),
        Ok(Some((true, _))) => error(StatusCode::FORBIDDEN, "不在应用授权或成员的页面范围内"),
        Ok(None) => error(StatusCode::UNAUTHORIZED, "令牌无效、已过期或已被吊销"),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

#[derive(Deserialize)]
pub(super) struct EntryQuery {
    limit: Option<i64>,
}

#[derive(Deserialize)]
pub(super) struct EntryInput {
    values: Option<HashMap<String, Value>>,
    #[serde(flatten)]
    flat: HashMap<String, Value>,
}

pub(super) async fn api_create_entry(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<EntryInput>,
) -> Response {
    use axum::Json;
    let error = |status, detail| private((status, Json(serde_json::json!({"error":detail}))));
    let Some(token) = page_api_token(&headers) else {
        return private((
            StatusCode::UNAUTHORIZED,
            [(axum::http::header::WWW_AUTHENTICATE, "Bearer")],
            Json(serde_json::json!({"detail":"需要会话令牌"})),
        ));
    };
    if !canonical_uuid(&id) {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "页面编号无效");
    }
    let parent = input
        .flat
        .get("parent_entry_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| canonical_uuid(value))
        .map(str::to_owned);
    let values = input.values.unwrap_or(input.flat);
    let sql = format!("{API_MEMBER}{GRANT_CONTEXT}, scope AS (
        SELECT i.*, m.member_id,
            EXISTS(SELECT 1 FROM company_admin) OR i.org_unit_id IN (SELECT org_unit_id FROM department_scope) AS inside,
            COALESCE(shared.can_write,false) AS shared_write
        FROM oams.interfaces i CROSS JOIN member m LEFT JOIN LATERAL (
            SELECT bool_or(a.can_write) AS can_write FROM oams.interface_access a
            WHERE a.owner_org_unit_id=i.org_unit_id AND a.slug=i.slug AND a.org_unit_id IN (SELECT org_unit_id FROM ancestors)
        ) shared ON true WHERE i.interface_id=$2::text::uuid
    ) SELECT i.interface_id::text,i.org_unit_id::text,i.status,i.slug,i.descriptor::text,i.member_id::text,
        i.inside OR i.shared_write,
        EXISTS(SELECT 1 FROM grants WHERE resource='workforce.reports' AND action='read' GROUP BY resource HAVING NOT bool_or(effect='deny')),
        EXISTS(SELECT 1 FROM grants WHERE resource='workforce.reports' AND action='submit' GROUP BY resource HAVING NOT bool_or(effect='deny')),
        m.app_id IS NULL OR EXISTS(SELECT 1 FROM oams.app_authorizations g WHERE g.app_id=m.app_id AND g.member_id=m.member_id
            AND g.revoked_at IS NULL AND g.valid_until>now() AND 'entries:write'=ANY(g.scopes))
        FROM scope i CROSS JOIN member m");
    type Access = (
        String,
        String,
        String,
        String,
        String,
        String,
        bool,
        bool,
        bool,
        bool,
    );
    let access = match sqlx::query_as::<_, Access>(&sql)
        .bind(digest(token))
        .bind(&id)
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return error(StatusCode::NOT_FOUND, "页面不存在"),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let (
        page,
        org,
        page_status,
        slug,
        definition,
        member,
        can_write,
        can_read,
        can_submit,
        app_allowed,
    ) = access;
    if !can_read || !can_submit || !can_write || !app_allowed {
        return error(
            StatusCode::FORBIDDEN,
            "需要本部门填报、提交权限及 entries:write 授权",
        );
    }
    if page_status == "archived" {
        return error(StatusCode::CONFLICT, "该版本已归档，不可继续填写");
    }
    let Ok(definition) = serde_json::from_str::<Value>(&definition) else {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "页面定义无效");
    };
    let fields = definition["fields"].as_array().cloned().unwrap_or_default();
    let status_map = definition["status_map"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    let mut columns = HashMap::<String, Value>::new();
    let mut extra = serde_json::Map::new();
    for field in fields.iter().filter(|field| field["key"].is_string()) {
        let key = field["key"].as_str().unwrap();
        let Some(value) = values.get(key) else {
            continue;
        };
        let raw = value
            .as_str()
            .map(str::trim)
            .map(str::to_owned)
            .unwrap_or_else(|| value.to_string());
        let map_to = field["map_to"].as_str().unwrap_or_default();
        match map_to {
            "title" | "evidence" | "blocked_reason" | "note" => {
                columns.insert(map_to.to_owned(), Value::String(raw));
            }
            "status" => {
                let Some(target) = status_map.get(&raw).and_then(Value::as_str) else {
                    return error(StatusCode::UNPROCESSABLE_ENTITY, "状态不在页面声明范围内");
                };
                columns.insert("status".into(), Value::String(target.into()));
                extra.insert(key.into(), Value::String(raw));
            }
            "progress_value" => {
                let Ok(number) = raw.parse::<i32>() else {
                    return error(StatusCode::UNPROCESSABLE_ENTITY, "完成百分比须为整数");
                };
                if !(0..=100).contains(&number) {
                    return error(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "完成百分比须在 0 到 100 之间",
                    );
                }
                columns.insert("progress_value".into(), Value::Number(number.into()));
            }
            "needs_decision" => {
                let Some(flag) = value.as_bool() else {
                    return error(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "needs_decision 须为布尔值",
                    );
                };
                columns.insert("needs_decision".into(), Value::Bool(flag));
            }
            "display_only" => {
                extra.insert(key.into(), Value::String(raw));
            }
            _ => {
                extra.insert(key.into(), value.clone());
            }
        }
    }
    let title = columns
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let evidence = columns
        .get("evidence")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if title.is_empty() || evidence.is_empty() {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "标题和依据不能为空");
    }
    let status = columns
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("planned");
    let blocked = columns
        .get("blocked_reason")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if status == "blocked" && blocked.trim().is_empty() {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "阻塞状态必须填写原因");
    }
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let write = async {
        let mode = if page_status == "active" { "live" } else { "draft" };
        let row = sqlx::query_as::<_, (String, String, String, String, i32)>(
            "INSERT INTO oams.interface_entries(interface_id,title,status,blocked_reason,progress_value,note,needs_decision,evidence,extra,reported_by,submitted_via,entry_mode,parent_entry_id) VALUES($1::uuid,$2,$3,NULLIF($4,''),$5,$6,$7,$8,$9::jsonb,$10::uuid,CASE WHEN EXISTS(SELECT 1 FROM oams.workforce_sessions s JOIN oams.connected_apps a ON s.auth_provider='connected-app:' || a.app_id::text WHERE s.token_digest=$11 AND a.status='active') THEN 'agent' ELSE 'human' END,$12,$13::uuid) RETURNING entry_id::text,title,status,coalesce(evidence,''),revision")
            .bind(&page).bind(title).bind(status).bind(blocked)
            .bind(columns.get("progress_value").and_then(Value::as_i64).map(|n|n as i32))
            .bind(columns.get("note").and_then(Value::as_str)).bind(columns.get("needs_decision").and_then(Value::as_bool).unwrap_or(false))
            .bind(evidence).bind(Value::Object(extra.clone()).to_string()).bind(&member).bind(digest(token)).bind(mode).bind(&parent)
            .fetch_one(&mut *tx).await?;
        sqlx::query("INSERT INTO oams.workforce_audit_events(actor_member_id,event_type,subject_type,subject_id,reason,after_state,metadata) VALUES($1::uuid,'interface_entry.created','interface_entry',$2::uuid,$3,to_jsonb($4::text),jsonb_build_object('app_id',$5::text))")
            .bind(&member).bind(&row.0).bind(format!("通过接口记录了「{}」", row.1)).bind(&row.1)
            .bind(sqlx::query_scalar::<_, Option<String>>("SELECT a.app_id::text FROM oams.workforce_sessions s JOIN oams.connected_apps a ON s.auth_provider='connected-app:' || a.app_id::text WHERE s.token_digest=$1 AND a.status='active'").bind(digest(token)).fetch_optional(&mut *tx).await?.flatten())
            .execute(&mut *tx).await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(row)
    }.await;
    match write {
        Ok((entry_id, title, status, evidence, revision)) => private((
            StatusCode::CREATED,
            Json(serde_json::json!({
                "entry_id":entry_id,"interface_id":page,"slug":slug,"org_unit_id":org,"title":title,"status":status,"evidence":evidence,
                "entry_mode":if page_status=="active"{"live"}else{"draft"},"status_entry":"active","revision":revision,"extra":extra
            })),
        )),
        Err(error) => {
            eprintln!("Rust page entry write failed: {error}");
            private(StatusCode::SERVICE_UNAVAILABLE)
        }
    }
}

#[derive(Deserialize)]
pub(super) struct ActionInput {
    action: Option<String>,
    note: Option<String>,
}

/// 按一下页面自己声明的动作。判据与网页那颗按钮同一份规则：
/// 动作在不在、对当前状态成不成立、落成哪个标准态，都由页面定义决定。
pub(super) async fn api_entry_action(
    State(pool): State<PgPool>,
    Path((id, entry)): Path<(String, String)>,
    headers: HeaderMap,
    Json(input): Json<ActionInput>,
) -> Response {
    use axum::Json;
    use serde_json::json;
    let error = |status, detail| private((status, Json(json!({"error":detail}))));
    let Some(token) = page_api_token(&headers) else {
        return private((
            StatusCode::UNAUTHORIZED,
            [(axum::http::header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"detail":"需要会话令牌"})),
        ));
    };
    if !canonical_uuid(&id) || !canonical_uuid(&entry) {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "页面或记录编号无效");
    }
    let action = input.action.unwrap_or_default().trim().to_owned();
    let note = input.note.unwrap_or_default().trim().to_owned();
    if action.is_empty() {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "action 是必填的：这一页有哪些动作从 oams_page_definition 取",
        );
    }
    let sql = format!("{API_MEMBER}{GRANT_CONTEXT}, scope AS (
        SELECT i.interface_id, i.org_unit_id, i.slug, i.status, i.descriptor, m.member_id,
            EXISTS(SELECT 1 FROM company_admin) OR i.org_unit_id IN (SELECT org_unit_id FROM department_scope) AS inside,
            COALESCE(shared.can_write,false) AS shared_write
        FROM oams.interfaces i CROSS JOIN member m LEFT JOIN LATERAL (
            SELECT bool_or(a.can_write) AS can_write FROM oams.interface_access a
            WHERE a.owner_org_unit_id=i.org_unit_id AND a.slug=i.slug AND a.org_unit_id IN (SELECT org_unit_id FROM ancestors)
        ) shared ON true WHERE i.interface_id=$2::text::uuid
    ) SELECT i.interface_id::text,i.org_unit_id::text,i.slug,i.status,i.descriptor::text,i.member_id::text,
        i.inside OR i.shared_write,
        EXISTS(SELECT 1 FROM grants WHERE resource='workforce.reports' AND action='read' GROUP BY resource HAVING NOT bool_or(effect='deny')),
        EXISTS(SELECT 1 FROM grants WHERE resource='workforce.reports' AND action='submit' GROUP BY resource HAVING NOT bool_or(effect='deny')),
        m.app_id IS NULL OR EXISTS(SELECT 1 FROM oams.app_authorizations g WHERE g.app_id=m.app_id AND g.member_id=m.member_id
            AND g.revoked_at IS NULL AND g.valid_until>now() AND 'entries:write'=ANY(g.scopes)),
        e.entry_id::text,e.title,e.status,e.extra::text
        FROM scope i CROSS JOIN member m LEFT JOIN LATERAL (
            SELECT x.entry_id,x.title,x.status,x.extra FROM oams.interface_entries x
            WHERE x.entry_id=$3::text::uuid AND x.interface_id=i.interface_id AND x.status_entry='active'
        ) e ON true");
    type Access = (
        String,
        String,
        String,
        String,
        String,
        String,
        bool,
        bool,
        bool,
        bool,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let access = match sqlx::query_as::<_, Access>(&sql)
        .bind(digest(token))
        .bind(&id)
        .bind(&entry)
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return error(StatusCode::NOT_FOUND, "页面不存在"),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let (
        page,
        org,
        slug,
        page_status,
        definition,
        member,
        can_write,
        can_read,
        can_submit,
        app_allowed,
        entry_id,
        title,
        status,
        extra,
    ) = access;
    if !can_read || !can_submit || !can_write || !app_allowed {
        return error(
            StatusCode::FORBIDDEN,
            "改记录状态需要本部门填报、提交权限及 entries:write 授权",
        );
    }
    if page_status == "archived" {
        return error(
            StatusCode::CONFLICT,
            "该版本已归档，不可修改记录：请先打开该页面当前版本。",
        );
    }
    let (Some(entry_id), Some(title), Some(status)) = (entry_id, title, status) else {
        return error(
            StatusCode::NOT_FOUND,
            "这条记录不在这里：条目编号要来自这一版的条目清单",
        );
    };
    let Ok(definition) = serde_json::from_str::<Value>(&definition) else {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "页面定义无效");
    };
    let fields = definition["fields"].as_array().cloned().unwrap_or_default();
    let status_map = definition["status_map"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    let status_field = fields
        .iter()
        .find(|field| field["map_to"].as_str() == Some("status") && field["key"].is_string());
    let status_field = status_field.and_then(|field| field["key"].as_str().map(str::to_owned));
    let extra = serde_json::from_str::<Value>(&extra.unwrap_or_else(|| "{}".to_owned()))
        .unwrap_or(Value::Null);
    let word = status_field
        .as_ref()
        .and_then(|key| extra.get(key).and_then(Value::as_str))
        .map(str::to_owned)
        .or_else(|| {
            status_map
                .iter()
                .find(|(_, state)| state.as_str() == Some(status.as_str()))
                .map(|(word, _)| word.to_owned())
        })
        .unwrap_or(status.clone());
    let declared = definition["actions"].as_array().and_then(|actions| {
        actions.iter().find(|candidate| {
            candidate["key"].as_str() == Some(action.as_str()) && candidate["from"].is_array()
        })
    });
    let Some(declared) = declared.cloned() else {
        return error(StatusCode::CONFLICT, "该页面没有此动作。");
    };
    if !declared["from"]
        .as_array()
        .map(|from| {
            from.iter()
                .any(|state| state.as_str() == Some(word.as_str()))
        })
        .unwrap_or(false)
    {
        return error(StatusCode::CONFLICT, "该记录当前状态不可执行此动作。");
    }
    let target_word = declared["to"].as_str().unwrap_or_default().to_owned();
    let Some(target_status) = status_map.get(&target_word).and_then(Value::as_str) else {
        return error(StatusCode::CONFLICT, "该页面没有此动作。");
    };
    let target_status = target_status.to_owned();
    if declared["note"].as_bool().unwrap_or(false) && note.is_empty() {
        return error(
            StatusCode::CONFLICT,
            "驳回须填写原因：便于查看者了解需修改之处。",
        );
    }
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let write = async {
        let blocked = (target_status == "blocked").then(|| note.clone());
        let clear = target_status != "blocked" && status == "blocked";
        let mut changed = vec![json!("status")];
        if let Some(key) = &status_field {
            sqlx::query(
                "UPDATE oams.interface_entries SET status=$1, extra=jsonb_set(COALESCE(extra,'{}'::jsonb), ARRAY[$2]::text[], to_jsonb($3::text), true), blocked_reason=COALESCE($4, CASE WHEN $5 THEN NULL ELSE blocked_reason END) WHERE entry_id=$6::text::uuid AND interface_id=$7::text::uuid AND status_entry='active'")
                .bind(&target_status).bind(key).bind(&target_word).bind(blocked).bind(clear)
                .bind(&entry_id).bind(&page).execute(&mut *tx).await?;
            changed.push(json!(key));
        } else {
            sqlx::query(
                "UPDATE oams.interface_entries SET status=$1, blocked_reason=COALESCE($2, CASE WHEN $3 THEN NULL ELSE blocked_reason END) WHERE entry_id=$4::text::uuid AND interface_id=$5::text::uuid AND status_entry='active'")
                .bind(&target_status).bind(blocked).bind(clear)
                .bind(&entry_id).bind(&page).execute(&mut *tx).await?;
        }
        let changed = json!(changed);
        sqlx::query("INSERT INTO oams.workforce_audit_events(actor_member_id,event_type,subject_type,subject_id,reason,after_state,metadata) VALUES($1::uuid,'interface_entry.transitioned','interface_entry',$2::uuid,$3,$4::jsonb,$5::jsonb)")
            .bind(&member).bind(&entry_id)
            .bind(if note.is_empty() {
                format!("把「{}」从「{}」改成「{}」", title, word, target_word)
            } else {
                format!("把「{}」从「{}」改成「{}」｜{note}", title, word, target_word)
            })
            .bind(json!({"from":word,"to":target_word,"action":action,"changed_fields":changed}).to_string())
            .bind(json!({"interface_id":page,"changed_fields":changed}).to_string())
            .execute(&mut *tx).await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(changed)
    }.await;
    match write {
        Ok(changed_fields) => private((
            StatusCode::OK,
            Json(json!({
                "entry_id":entry_id,"action":action,"from_word":word,"to_word":target_word,
                "status":target_status,"note":if note.is_empty(){Value::Null}else{Value::String(note.clone())},
                "changed":true,
                "result":{"kind":"transitioned","action":action,"from_word":word,"to_word":target_word,
                    "status":target_status,"changed_fields":changed_fields},
                "audit":{"event_type":"interface_entry.transitioned","subject_type":"interface_entry","subject_id":entry_id},
                "interface_id":page,"slug":slug,"url":format!("/departments/{org}/{page}")
            })),
        )),
        Err(error) => {
            eprintln!("Rust entry action write failed: {error}");
            private(StatusCode::SERVICE_UNAVAILABLE)
        }
    }
}

const ENTRY_ACTION_PURPOSE: &[u8] = b"oams:entry-action:v1";

#[derive(Deserialize)]
pub(super) struct TransitionInput {
    csrf: String,
    action: String,
    #[serde(default)]
    note: String,
}

#[derive(Deserialize)]
pub(super) struct TransitionQuery {
    #[serde(default)]
    next: Option<String>,
}

fn return_to(raw: Option<String>, fallback: &str) -> String {
    let text = raw.unwrap_or_default().trim().to_owned();
    if !text.starts_with("/departments/")
        || text.starts_with("//")
        || text.contains("://")
        || text.contains('\\')
        || text
            .chars()
            .any(|letter| matches!(letter, '\n' | '\r' | '\t'))
    {
        return fallback.to_owned();
    }
    text
}

fn with_query(url: &str, key: &str, value: &str) -> String {
    let mut pair = url::form_urlencoded::Serializer::new(String::new());
    pair.append_pair(key, value);
    match url.split_once('?') {
        Some((path, query)) => format!("{path}?{query}&{}", pair.finish()),
        None => format!("{url}?{}", pair.finish()),
    }
}

/// 网页上那颗动作按钮：和 API 那条同一份判据，出口是回原地的跳转。
pub(super) async fn entry_transition(
    State(pool): State<PgPool>,
    Path((org, page, entry)): Path<(String, String, String)>,
    Query(view): Query<TransitionQuery>,
    headers: HeaderMap,
    Form(input): Form<TransitionInput>,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    if !(canonical_uuid(&org) && canonical_uuid(&page) && canonical_uuid(&entry)) {
        return private(StatusCode::NOT_FOUND);
    }
    if !bool::from(subtle::ConstantTimeEq::ct_eq(
        csrf(token, ENTRY_ACTION_PURPOSE).as_bytes(),
        input.csrf.as_bytes(),
    )) {
        return private(StatusCode::FORBIDDEN);
    }
    let base = format!("/departments/{org}/{page}");
    let target = return_to(view.next, &base);
    type Row = (
        String,
        String,
        String,
        String,
        String,
        bool,
        bool,
        String,
        String,
        String,
        String,
        Option<String>,
    );
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
         SELECT i.interface_id::text, i.slug, i.name, i.status, i.descriptor::text,
                EXISTS(SELECT 1 FROM company_admin) OR i.org_unit_id IN (SELECT org_unit_id FROM department_scope),
                EXISTS(SELECT 1 FROM grants WHERE resource='workforce.reports' AND action='read'
                      GROUP BY resource HAVING NOT bool_or(effect='deny'))
                AND EXISTS(SELECT 1 FROM grants WHERE resource='workforce.reports' AND action='submit'
                      GROUP BY resource HAVING NOT bool_or(effect='deny')),
                m.member_id::text, e.entry_id::text, e.title, e.status, e.extra::text
         FROM member m
         JOIN oams.interfaces requested ON requested.interface_id = $2::text::uuid
             AND requested.org_unit_id = $3::text::uuid AND requested.status IN ('active','archived')
         JOIN oams.interfaces i ON i.org_unit_id = requested.org_unit_id AND i.slug = requested.slug
         JOIN oams.interface_entries e ON e.interface_id = i.interface_id AND e.entry_id = $4::text::uuid
         WHERE e.status_entry = 'active'"
    );
    let row = match sqlx::query_as::<_, Row>(&sql)
        .bind(digest(token))
        .bind(&page)
        .bind(&org)
        .bind(&entry)
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return private(StatusCode::NOT_FOUND),
        Err(error) => {
            eprintln!("Rust transition lookup failed: {error}");
            return private(StatusCode::SERVICE_UNAVAILABLE);
        }
    };
    let (
        version,
        _slug,
        _name,
        status,
        definition,
        inside,
        can_fill,
        member,
        entry_id,
        title,
        entry_status,
        extra,
    ) = row;
    if !inside {
        return private((
            StatusCode::FORBIDDEN,
            axum::Json(json!({"detail": "不在该部门范围内"})),
        ));
    }
    if !can_fill {
        return private((
            StatusCode::FORBIDDEN,
            axum::Json(json!({"detail": "改记录状态需要 workforce.reports 读写权限"})),
        ));
    }
    if status == "archived" {
        return private((
            StatusCode::CONFLICT,
            axum::Json(json!({"detail": "该版本已归档，不可继续填写"})),
        ));
    }
    let Ok(definition) = serde_json::from_str::<Value>(&definition) else {
        return private(StatusCode::UNPROCESSABLE_ENTITY);
    };
    let fields = definition["fields"].as_array().cloned().unwrap_or_default();
    let status_map = definition["status_map"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    let status_field = fields
        .iter()
        .find(|field| field["map_to"].as_str() == Some("status") && field["key"].is_string())
        .and_then(|field| field["key"].as_str().map(str::to_owned));
    let extra = serde_json::from_str::<Value>(&extra.unwrap_or_else(|| "{}".to_owned()))
        .unwrap_or(Value::Null);
    let word = status_field
        .as_ref()
        .and_then(|key| extra.get(key).and_then(Value::as_str))
        .map(str::to_owned)
        .or_else(|| {
            status_map
                .iter()
                .find(|(_, state)| state.as_str() == Some(entry_status.as_str()))
                .map(|(word, _)| word.to_owned())
        })
        .unwrap_or(entry_status.clone());
    let note = input.note.trim().to_owned();
    let declared = definition["actions"]
        .as_array()
        .and_then(|actions| {
            actions.iter().find(|candidate| {
                candidate["key"].as_str() == Some(input.action.as_str())
                    && candidate["from"].is_array()
            })
        })
        .cloned();
    let refused = |message: &str| {
        private(axum::response::Redirect::to(&with_query(
            &target, "error", message,
        )))
    };
    let Some(declared) = declared else {
        return refused("该页面没有此动作。");
    };
    if !declared["from"]
        .as_array()
        .map(|from| {
            from.iter()
                .any(|state| state.as_str() == Some(word.as_str()))
        })
        .unwrap_or(false)
    {
        return refused("该记录当前状态不可执行此动作。");
    }
    let target_word = declared["to"].as_str().unwrap_or_default().to_owned();
    let Some(target_status) = status_map.get(&target_word).and_then(Value::as_str) else {
        return refused("该页面没有此动作。");
    };
    let target_status = target_status.to_owned();
    if declared["note"].as_bool().unwrap_or(false) && note.is_empty() {
        return refused("驳回须填写原因：便于查看者了解需修改之处。");
    }
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let write = async {
        let blocked = (target_status == "blocked").then(|| note.clone());
        let clear = target_status != "blocked" && entry_status == "blocked";
        if let Some(key) = &status_field {
            sqlx::query(
                "UPDATE oams.interface_entries SET status=$1, extra=jsonb_set(COALESCE(extra,'{}'::jsonb), ARRAY[$2]::text[], to_jsonb($3::text), true), blocked_reason=COALESCE($4, CASE WHEN $5 THEN NULL ELSE blocked_reason END) WHERE entry_id=$6::text::uuid AND interface_id=$7::text::uuid AND status_entry='active'",
            )
            .bind(&target_status)
            .bind(key)
            .bind(&target_word)
            .bind(blocked)
            .bind(clear)
            .bind(&entry_id)
            .bind(&version)
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query(
                "UPDATE oams.interface_entries SET status=$1, blocked_reason=COALESCE($2, CASE WHEN $3 THEN NULL ELSE blocked_reason END) WHERE entry_id=$4::text::uuid AND interface_id=$5::text::uuid AND status_entry='active'",
            )
            .bind(&target_status)
            .bind(blocked)
            .bind(clear)
            .bind(&entry_id)
            .bind(&version)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            "INSERT INTO oams.workforce_audit_events(actor_member_id,event_type,subject_type,subject_id,reason,after_state,metadata)
             VALUES($1::uuid,'interface_entry.transitioned','interface_entry',$2::uuid,$3,$4::jsonb,$5::jsonb)",
        )
        .bind(&member)
        .bind(&entry_id)
        .bind(if note.is_empty() {
            format!("把「{}」从「{}」改成「{}」", title, word, target_word)
        } else {
            format!("把「{}」从「{}」改成「{}」｜{note}", title, word, target_word)
        })
        .bind(json!({"from":word,"to":target_word,"action":input.action}).to_string())
        .bind(json!({"interface_id":version}).to_string())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(())
    }
    .await;
    match write {
        Ok(()) => private(axum::response::Redirect::to(&with_query(
            &target,
            "saved",
            "transitioned",
        ))),
        Err(error) => {
            eprintln!("Rust transition write failed: {error}");
            private(StatusCode::SERVICE_UNAVAILABLE)
        }
    }
}

const ENTRY_EDIT_PURPOSE: &[u8] = b"oams:entry-edit:v1";

struct EditTarget {
    member: String,
    descriptor: Value,
    revision: i32,
    title: String,
    note: Option<String>,
    evidence: Option<String>,
    blocked_reason: Option<String>,
    needs_decision: bool,
    progress_value: Option<i32>,
    extra: serde_json::Map<String, Value>,
    allowed: bool,
}

async fn load_edit_target(
    pool: &PgPool,
    token: &str,
    org: &str,
    page: &str,
    entry: &str,
) -> Result<EditTarget, StatusCode> {
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
         SELECT m.member_id::text, i.descriptor::text, e.revision, e.title, e.note, e.evidence,
                e.blocked_reason, e.needs_decision, e.progress_value, e.extra::text,
                (EXISTS (SELECT 1 FROM company_admin) OR e.reported_by = m.member_id
                 OR (EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.reports' AND action = 'read'
                             GROUP BY resource HAVING NOT bool_or(effect = 'deny'))
                     AND EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.reports' AND action = 'submit'
                                 GROUP BY resource HAVING NOT bool_or(effect = 'deny'))
                     AND i.org_unit_id IN (SELECT org_unit_id FROM department_scope)))
           FROM member m
           JOIN oams.interfaces i ON i.interface_id = $2::text::uuid
                AND i.org_unit_id = $3::text::uuid AND i.status = 'active'
           JOIN oams.interface_entries e ON e.interface_id = i.interface_id
                AND e.entry_id = $4::text::uuid AND e.status_entry = 'active'"
    );
    let row = sqlx::query_as::<
        _,
        (
            String,
            String,
            i32,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            bool,
            Option<i32>,
            Option<String>,
            bool,
        ),
    >(&sql)
    .bind(digest(token))
    .bind(page)
    .bind(org)
    .bind(entry)
    .fetch_optional(pool)
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let Some((
        member,
        descriptor,
        revision,
        title,
        note,
        evidence,
        blocked_reason,
        needs_decision,
        progress_value,
        extra,
        allowed,
    )) = row
    else {
        return Err(StatusCode::NOT_FOUND);
    };
    let descriptor = serde_json::from_str(&descriptor).unwrap_or(Value::Null);
    let extra = extra
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    Ok(EditTarget {
        member,
        descriptor,
        revision,
        title,
        note,
        evidence,
        blocked_reason,
        needs_decision,
        progress_value,
        extra,
        allowed,
    })
}

/// 这条记录允许改哪些字段。
///
/// 页面显式声明 `entry_edit.fields` 时以它为准；没有声明时，默认把这张页面里所有
/// 可写字段都开放（状态、只读展示字段除外）。早期页面和 AI 现写的页面往往没有
/// `entry_edit`，如果按「没声明 = 不允许改」处理，页面上就永远看不到行内编辑。
pub(crate) fn editable_field_keys(descriptor: &Value) -> HashSet<&str> {
    let explicit = descriptor["entry_edit"]["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<HashSet<_>>();
    if !explicit.is_empty() {
        return explicit;
    }
    descriptor["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|field| field["key"].as_str().is_some_and(|key| !key.is_empty()))
        .filter(|field| {
            !matches!(
                field["map_to"].as_str().unwrap_or(""),
                "status" | "display_only" | "sample_status" | "approval_status"
            ) && field["type"].as_str() != Some("file")
        })
        .filter_map(|field| field["key"].as_str())
        .collect()
}

fn edit_fields(target: &EditTarget) -> Vec<&Value> {
    let keys = editable_field_keys(&target.descriptor);
    target.descriptor["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|field| field["key"].as_str().is_some_and(|key| keys.contains(key)))
        .collect()
}

fn edit_current(target: &EditTarget, field: &Value) -> String {
    let key = field["key"].as_str().unwrap_or_default();
    let value = match field["map_to"].as_str().unwrap_or("") {
        "title" => json!(target.title),
        "note" => json!(target.note),
        "evidence" => json!(target.evidence),
        "blocked_reason" => json!(target.blocked_reason),
        "needs_decision" => json!(target.needs_decision),
        "progress_value" => json!(target.progress_value),
        _ => target.extra.get(key).cloned().unwrap_or(Value::Null),
    };
    match value {
        Value::Null => String::new(),
        Value::String(text) => text,
        Value::Bool(true) => "true".to_owned(),
        Value::Bool(false) => "false".to_owned(),
        other => other.to_string(),
    }
}

fn edit_form_fields(target: &EditTarget) -> String {
    let mut html = String::new();
    for field in edit_fields(target) {
        let key = field["key"].as_str().unwrap_or_default();
        let label = field["label"].as_str().unwrap_or(key);
        let current = escape_text(&edit_current(target, field));
        let name = format!("value_{}", escape_text(key));
        let map_to = field["map_to"].as_str().unwrap_or("");
        let input = if map_to == "needs_decision" {
            format!(
                "<select id=\"edit-{name}\" name=\"{name}\"><option value=\"false\"{}>否</option><option value=\"true\"{}>是</option></select>",
                if current == "true" { "" } else { " selected" },
                if current == "true" { " selected" } else { "" }
            )
        } else if map_to == "progress_value" {
            format!(
                "<input id=\"edit-{name}\" name=\"{name}\" type=\"number\" min=\"0\" max=\"100\" value=\"{current}\">"
            )
        } else if matches!(field["type"].as_str(), Some("text") | Some("long_text"))
            && matches!(map_to, "note" | "evidence" | "blocked_reason")
        {
            format!(
                "<textarea id=\"edit-{name}\" name=\"{name}\" rows=\"2\" maxlength=\"4000\">{current}</textarea>"
            )
        } else {
            format!(
                "<input id=\"edit-{name}\" name=\"{name}\" type=\"text\" value=\"{current}\" maxlength=\"4000\">"
            )
        };
        html.push_str(&format!(
            "<div class=\"field\"><label for=\"edit-{name}\">{}</label>{input}</div>",
            escape_text(label)
        ));
    }
    html
}

pub(super) async fn entry_edit_form(
    State(pool): State<PgPool>,
    Path((org, page, entry)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(Redirect::to(&format!(
            "/login?next=/departments/{org}/{page}"
        )));
    };
    if !(canonical_uuid(&org) && canonical_uuid(&page) && canonical_uuid(&entry)) {
        return private(StatusCode::NOT_FOUND);
    }
    let target = match load_edit_target(&pool, token, &org, &page, &entry).await {
        Ok(target) => target,
        Err(status) => return private(status),
    };
    if !target.allowed {
        return private(StatusCode::FORBIDDEN);
    }
    let fields = edit_fields(&target);
    if fields.is_empty() {
        let caps = super::shell::caps(&pool, token).await;
        let heading = super::shell::back_title("无法编辑这条记录", "/departments", "回到部门");
        let rails = super::shell::main_rails(&pool, token, &format!("/departments/{org}")).await;
        let content = format!(
            "<div class=\"pagehead\"><div>{heading}<p class=\"sub\">这个页面没有开放记录修改。</p></div></div>"
        );
        return private((
            StatusCode::BAD_REQUEST,
            Html(super::shell::page_caps(
                "编辑记录",
                &rails,
                &[],
                &[],
                &content,
                &caps,
            )),
        ));
    }
    let caps = super::shell::caps(&pool, token).await;
    let heading = super::shell::back_title(
        "编辑记录",
        &format!("/departments/{org}/{page}"),
        "返回页面",
    );
    let content = format!(
        "<div class=\"pagehead\"><div>{heading}<p class=\"sub\">只改这张页面允许修改的字段；保存会写审计并递增版本号。</p></div></div>\
         <form method=\"post\" action=\"/departments/{org}/{page}/entries/{entry}/edit\" class=\"card\">\
         <input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"revision\" value=\"{}\">\
         <div class=\"form-row\">{}</div>\
         <div class=\"field wide\"><label for=\"edit-reason\">修改原因（必填）</label><input id=\"edit-reason\" name=\"reason\" maxlength=\"1000\" required placeholder=\"例如：金额录错，按发票更正\"></div>\
         <p class=\"sub\">保存后记录版本号会 +1；其他人若已先改过，本次会提示刷新重试。</p>\
         <button type=\"submit\">保存修改</button></form>",
        csrf(token, ENTRY_EDIT_PURPOSE),
        target.revision,
        edit_form_fields(&target)
    );
    let rails = super::shell::main_rails(&pool, token, &format!("/departments/{org}")).await;
    let tabs = shell_tabs(&pool, token, &org, &page).await;
    private(Html(super::shell::page_caps(
        "编辑记录",
        &rails,
        &tabs,
        &[],
        &content,
        &caps,
    )))
}

pub(super) async fn entry_edit_submit(
    State(pool): State<PgPool>,
    Path((org, page, entry)): Path<(String, String, String)>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    if !(canonical_uuid(&org) && canonical_uuid(&page) && canonical_uuid(&entry)) {
        return private(StatusCode::NOT_FOUND);
    }
    let value = |name: &str| {
        pairs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
            .unwrap_or("")
    };
    if value("csrf") != csrf(token, ENTRY_EDIT_PURPOSE) {
        return private(StatusCode::FORBIDDEN);
    }
    let base = format!("/departments/{org}/{page}");
    let reason = value("reason").trim();
    if reason.is_empty() {
        return private(Redirect::to(&format!("{base}?error=edit-reason")));
    }
    let revision: i32 = match value("revision").parse() {
        Ok(revision) => revision,
        Err(_) => return private(Redirect::to(&format!("{base}?error=edit-invalid"))),
    };
    let target = match load_edit_target(&pool, token, &org, &page, &entry).await {
        Ok(target) => target,
        Err(status) => return private(status),
    };
    if !target.allowed {
        return private(StatusCode::FORBIDDEN);
    }
    if target.revision != revision {
        return private(Redirect::to(&format!("{base}?error=edit-conflict")));
    }
    let fields = edit_fields(&target);
    if fields.is_empty() {
        return private(Redirect::to(&format!("{base}?error=edit-closed")));
    }
    let mut extra = target.extra.clone();
    let mut extra_changed = false;
    let mut sets: Vec<String> = Vec::new();
    let mut binds: Vec<String> = Vec::new();
    for field in fields {
        let key = field["key"].as_str().unwrap_or_default();
        let raw = value(&format!("value_{key}")).trim();
        let map_to = field["map_to"].as_str().unwrap_or("");
        let (old, new) = match map_to {
            "title" | "evidence" => {
                if raw.is_empty() {
                    return private(Redirect::to(&format!("{base}?error=edit-required")));
                }
                (
                    if map_to == "title" {
                        json!(target.title)
                    } else {
                        json!(target.evidence)
                    },
                    json!(raw),
                )
            }
            "note" | "blocked_reason" => {
                let new = if raw.is_empty() {
                    Value::Null
                } else {
                    json!(raw)
                };
                if map_to == "blocked_reason" && new.is_null() && target.needs_decision {
                    // 阻塞原因只在该页状态词为阻塞时必填；这里没有状态字段就不强判。
                }
                (
                    if map_to == "note" {
                        json!(target.note)
                    } else {
                        json!(target.blocked_reason)
                    },
                    new,
                )
            }
            "needs_decision" => {
                let new = raw == "true";
                (json!(target.needs_decision), json!(new))
            }
            "progress_value" => {
                let parsed: i32 = match raw.parse() {
                    Ok(parsed) if (0..=100).contains(&parsed) => parsed,
                    _ => return private(Redirect::to(&format!("{base}?error=edit-invalid"))),
                };
                (json!(target.progress_value), json!(parsed))
            }
            _ => {
                let old = extra.get(key).cloned().unwrap_or(Value::Null);
                let new = if raw.is_empty() {
                    Value::Null
                } else {
                    json!(raw)
                };
                if old != new {
                    if new.is_null() {
                        extra.remove(key);
                    } else {
                        extra.insert(key.to_owned(), new.clone());
                    }
                    extra_changed = true;
                }
                continue;
            }
        };
        if old == new {
            continue;
        }
        let cast = match map_to {
            "needs_decision" => "::boolean",
            "progress_value" => "::smallint",
            _ => "::text",
        };
        let stored = match &new {
            Value::Null => String::new(),
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        let index = binds.len() + 1;
        sets.push(format!("{map_to} = ${index}{cast}"));
        binds.push(stored);
    }
    if extra_changed {
        let index = binds.len() + 1;
        sets.push(format!("extra = ${index}::jsonb"));
        binds.push(Value::Object(extra.clone()).to_string());
    }
    if sets.is_empty() {
        return private(Redirect::to(&format!("{base}?error=edit-nochange")));
    }
    let mut assignments = sets;
    assignments.push("revision = revision + 1".to_owned());
    let entry_index = binds.len() + 1;
    let interface_index = binds.len() + 2;
    let revision_index = binds.len() + 3;
    let sql = format!(
        "UPDATE oams.interface_entries SET {} WHERE entry_id = ${entry_index}::text::uuid \
         AND interface_id = ${interface_index}::text::uuid AND revision = ${revision_index} \
         AND status_entry = 'active'",
        assignments.join(", ")
    );
    let mut query = sqlx::query(&sql);
    for bind in &binds {
        query = query.bind(bind);
    }
    let updated = query
        .bind(&entry)
        .bind(&page)
        .bind(revision)
        .execute(&pool)
        .await;
    if updated.map(|done| done.rows_affected()).unwrap_or(0) != 1 {
        return private(Redirect::to(&format!("{base}?error=edit-conflict")));
    }
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason)
         VALUES ($1::text::uuid, 'interface_entry.edited', 'interface_entry', $2::text::uuid, $3)",
    )
    .bind(&target.member)
    .bind(&entry)
    .bind(reason)
    .execute(&pool)
    .await;
    private(Redirect::to(&format!("{base}?saved=edited")))
}

#[derive(Deserialize)]
pub(super) struct LinkInput {
    csrf: String,
    #[serde(default)]
    work_item_id: String,
}

/// 把一条记录挂到工作项上：这是它进入公司汇总的唯一开关。空值表示摘下来，
/// 是更正而不是隐藏；两种都写审计。
pub(super) async fn entry_link(
    State(pool): State<PgPool>,
    Path((org, page, entry)): Path<(String, String, String)>,
    headers: HeaderMap,
    Form(input): Form<LinkInput>,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    if !(canonical_uuid(&org) && canonical_uuid(&page) && canonical_uuid(&entry)) {
        return private(StatusCode::NOT_FOUND);
    }
    if !bool::from(subtle::ConstantTimeEq::ct_eq(
        csrf(token, ENTRY_ACTION_PURPOSE).as_bytes(),
        input.csrf.as_bytes(),
    )) {
        return private(StatusCode::FORBIDDEN);
    }
    let target = input.work_item_id.trim();
    if !target.is_empty() && !canonical_uuid(target) {
        return private(Redirect::to(&format!(
            "/departments/{org}/{page}?error=work-item-invalid"
        )));
    }
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
         SELECT m.member_id::text, e.title,
                (EXISTS (SELECT 1 FROM company_admin)
                 OR (i.org_unit_id IN (SELECT org_unit_id FROM department_scope)
                     AND EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.reports' AND action = 'read'
                                 GROUP BY resource HAVING NOT bool_or(effect = 'deny'))
                     AND EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.reports' AND action = 'submit'
                                 GROUP BY resource HAVING NOT bool_or(effect = 'deny')))) AS allowed
           FROM member m
           JOIN oams.interfaces i ON i.interface_id = $2::text::uuid AND i.org_unit_id = $3::text::uuid
           JOIN oams.interface_entries e ON e.interface_id = i.interface_id AND e.entry_id = $4::text::uuid
          WHERE e.status_entry = 'active'"
    );
    let row = sqlx::query_as::<_, (String, String, bool)>(&sql)
        .bind(digest(token))
        .bind(&page)
        .bind(&org)
        .bind(&entry)
        .fetch_optional(&pool)
        .await;
    let (member, title, allowed) = match row {
        Ok(Some(row)) => row,
        Ok(None) => return private(StatusCode::NOT_FOUND),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    if !allowed {
        return private(StatusCode::FORBIDDEN);
    }
    if !target.is_empty() {
        let belongs = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM oams.work_items
               WHERE work_item_id = $1::text::uuid AND org_unit_id = $2::text::uuid)",
        )
        .bind(target)
        .bind(&org)
        .fetch_one(&pool)
        .await
        .unwrap_or(false);
        if !belongs {
            return private(Redirect::to(&format!(
                "/departments/{org}/{page}?error=work-item-invalid"
            )));
        }
    }
    let value = if target.is_empty() {
        None
    } else {
        Some(target.to_owned())
    };
    if sqlx::query("UPDATE oams.interface_entries SET work_item_id = $1::text::uuid WHERE entry_id = $2::text::uuid")
        .bind(value.as_deref())
        .bind(&entry)
        .execute(&pool)
        .await
        .is_err()
    {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    let (event, reason) = if target.is_empty() {
        (
            "interface_entry.unlinked",
            format!("把条目「{title}」从工作项上摘了下来"),
        )
    } else {
        (
            "interface_entry.linked",
            format!("把条目「{title}」挂到了工作项 {target}"),
        )
    };
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason)
         VALUES ($1::text::uuid, $2, 'interface_entry', $3::text::uuid, $4)",
    )
    .bind(&member)
    .bind(event)
    .bind(&entry)
    .bind(reason)
    .execute(&pool)
    .await;
    private(Redirect::to(&format!(
        "/departments/{org}/{page}?saved=linked"
    )))
}

#[derive(Deserialize)]
pub(super) struct RetractInput {
    csrf: String,
    #[serde(default)]
    reason: String,
}

/// 撤回一条已存记录：标成已撤回、退出汇总，记录本身留着，审计写清谁为什么撤。
/// 只允许本部门管理员；共享进来能填的人也不能撤别人的数。
pub(super) async fn entry_retract(
    State(pool): State<PgPool>,
    Path((org, page, entry)): Path<(String, String, String)>,
    headers: HeaderMap,
    Form(input): Form<RetractInput>,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    if !(canonical_uuid(&org) && canonical_uuid(&page) && canonical_uuid(&entry)) {
        return private(StatusCode::NOT_FOUND);
    }
    if !bool::from(subtle::ConstantTimeEq::ct_eq(
        csrf(token, ENTRY_ACTION_PURPOSE).as_bytes(),
        input.csrf.as_bytes(),
    )) {
        return private(StatusCode::FORBIDDEN);
    }
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT},
         target AS (
             SELECT e.entry_id, e.title, e.status_entry, i.org_unit_id
               FROM oams.interface_entries e
               JOIN oams.interfaces i ON i.interface_id = e.interface_id
              WHERE e.entry_id = $3::text::uuid AND i.interface_id = $2::text::uuid
                AND i.org_unit_id = $4::text::uuid
         )
         SELECT m.member_id::text, t.title, t.status_entry,
                (EXISTS (SELECT 1 FROM company_admin)
                 OR (EXISTS (SELECT 1 FROM grants WHERE action = 'manage' AND resource IN
                        ('workforce.members', 'workforce.positions', 'workforce.interfaces',
                         'workforce.assignments', 'workforce.org_units', 'workforce.grants')
                        GROUP BY resource HAVING NOT bool_or(effect = 'deny'))
                     AND t.org_unit_id IN (SELECT org_unit_id FROM department_scope)))
           FROM target t CROSS JOIN member m"
    );
    let row = match sqlx::query_as::<_, (String, String, String, bool)>(&sql)
        .bind(digest(token))
        .bind(&page)
        .bind(&entry)
        .bind(&org)
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return private(StatusCode::NOT_FOUND),
        Err(error) => {
            eprintln!("Rust retract lookup failed: {error}");
            return private(StatusCode::SERVICE_UNAVAILABLE);
        }
    };
    let (member, title, status_entry, admin) = row;
    if !admin {
        return private(StatusCode::FORBIDDEN);
    }
    let base = format!("/departments/{org}/{page}");
    if status_entry != "active" {
        return private(Redirect::to(&format!("{base}?saved=retracted")));
    }
    let reason = input.reason.trim();
    let reason = if reason.is_empty() {
        format!("撤回了「{title}」这条记录")
    } else {
        reason.to_owned()
    };
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let updated = sqlx::query(
        "UPDATE oams.interface_entries
            SET status_entry = 'retracted', retracted_by = $2::text::uuid, retracted_at = now()
          WHERE entry_id = $1::text::uuid AND status_entry = 'active'",
    )
    .bind(&entry)
    .bind(&member)
    .execute(&mut *tx)
    .await;
    if updated.map(|done| done.rows_affected()).unwrap_or(0) != 1 {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    let after = json!({"status_entry": "retracted", "retracted_by": member, "reason": reason});
    if sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
         VALUES ($1::text::uuid, 'interface_entry.retracted', 'interface_entry', $2::text::uuid, $3, $4::jsonb)",
    )
    .bind(&member)
    .bind(&entry)
    .bind(&reason)
    .bind(after.to_string())
    .execute(&mut *tx)
    .await
    .is_err()
        || tx.commit().await.is_err()
    {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    private(Redirect::to(&format!("{base}?saved=retracted")))
}

#[derive(Deserialize)]
pub(super) struct EditEntryInput {
    revision: i32,
    reason: String,
    values: serde_json::Map<String, Value>,
}

/// `PATCH /v1/interfaces/{id}/entries/{entry}`：只改描述符 `entry_edit.fields`
/// 声明的字段，带 revision 乐观锁和修改原因；标题、依据、进度、状态等标准列
/// 走各自类型校验，其余字段落 `extra`。
pub(super) async fn api_edit_entry(
    State(pool): State<PgPool>,
    Path((interface_id, entry_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(input): Json<EditEntryInput>,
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
    if !(canonical_uuid(&interface_id) && canonical_uuid(&entry_id)) {
        return error(StatusCode::NOT_FOUND, "entry not found");
    }
    let member_sql = format!(
        "{API_MEMBER}
         SELECT m.member_id::text, COALESCE(m.app_id::text, '') FROM member m"
    );
    let member = match sqlx::query_as::<_, (String, String)>(&member_sql)
        .bind(digest(token))
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return error(StatusCode::UNAUTHORIZED, "Invalid or expired session"),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    if !member.1.is_empty() {
        let app_allowed = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM oams.app_authorizations g
               WHERE g.app_id = $1::text::uuid AND g.member_id = $2::text::uuid
                 AND g.revoked_at IS NULL AND g.valid_until > now()
                 AND 'entries:write' = ANY(g.scopes))",
        )
        .bind(&member.1)
        .bind(&member.0)
        .fetch_one(&pool)
        .await
        .unwrap_or(false);
        if !app_allowed {
            return error(StatusCode::FORBIDDEN, "该接入方未获授权「修改记录」");
        }
    }
    let reason = input.reason.trim();
    if reason.is_empty() || reason.chars().count() > 1000 {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "reason 必填，最多 1000 字",
        );
    }
    let sql = format!(
        "{API_MEMBER}{GRANT_CONTEXT}
         SELECT i.descriptor::text, e.revision, e.status_entry, e.title, e.note, e.evidence,
                e.blocked_reason, e.needs_decision, e.progress_value, e.extra::text,
                (EXISTS (SELECT 1 FROM company_admin) OR e.reported_by = $3::text::uuid
                 OR (EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.reports' AND action = 'read'
                             GROUP BY resource HAVING NOT bool_or(effect = 'deny'))
                     AND EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.reports' AND action = 'submit'
                                 GROUP BY resource HAVING NOT bool_or(effect = 'deny'))
                     AND i.org_unit_id IN (SELECT org_unit_id FROM department_scope))) AS allowed
           FROM oams.interfaces i JOIN oams.interface_entries e USING (interface_id)
           CROSS JOIN member m
          WHERE i.interface_id = $2::text::uuid AND e.entry_id = $4::text::uuid
            AND i.status = 'active' AND e.status_entry = 'active'
          FOR UPDATE OF e"
    );
    let row = match sqlx::query_as::<
        _,
        (
            String,
            i32,
            String,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<bool>,
            Option<i32>,
            Option<String>,
            bool,
        ),
    >(&sql)
    .bind(digest(token))
    .bind(&interface_id)
    .bind(&member.0)
    .bind(&entry_id)
    .fetch_optional(&pool)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return error(StatusCode::NOT_FOUND, "entry not found"),
        Err(error) => {
            eprintln!("Rust entry edit lookup failed: {error}");
            return private(StatusCode::SERVICE_UNAVAILABLE);
        }
    };
    let (
        descriptor_raw,
        revision,
        status_entry,
        title,
        note,
        evidence,
        blocked_reason,
        needs_decision,
        progress_value,
        extra_raw,
        allowed,
    ) = row;
    if status_entry != "active" {
        return error(StatusCode::NOT_FOUND, "entry not found");
    }
    if !allowed {
        return error(StatusCode::FORBIDDEN, "你没有修改这条记录的权限");
    }
    if revision != input.revision {
        return error(StatusCode::CONFLICT, "记录已被其他人修改，请刷新后重试");
    }
    let descriptor: Value = serde_json::from_str(&descriptor_raw).unwrap_or(Value::Null);
    let edit_keys: HashSet<String> = editable_field_keys(&descriptor)
        .into_iter()
        .map(str::to_owned)
        .collect();
    if edit_keys.is_empty() {
        return error(StatusCode::FORBIDDEN, "此页面未开放记录修改");
    }
    if input.values.is_empty() {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "没有需要保存的修改");
    }
    for key in input.values.keys() {
        if !edit_keys.contains(key) {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                &format!("不能修改未声明的字段：{key}"),
            );
        }
    }
    let fields: Vec<&Value> = descriptor["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|field| {
            field["key"]
                .as_str()
                .is_some_and(|key| edit_keys.contains(key))
        })
        .collect();
    let mut extra: serde_json::Map<String, Value> = extra_raw
        .as_deref()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_default();
    let mut standard: Vec<(String, String, String)> = Vec::new(); // column, cast, value
    let mut before = serde_json::Map::new();
    let mut after = serde_json::Map::new();
    let mut extra_changed = false;
    for field in fields {
        let Some(key) = field["key"].as_str() else {
            continue;
        };
        if !input.values.contains_key(key) {
            continue;
        }
        let raw = &input.values[key];
        let map_to = field["map_to"].as_str().unwrap_or("");
        if matches!(
            map_to,
            "title" | "note" | "evidence" | "blocked_reason" | "needs_decision" | "progress_value"
        ) {
            let (old, new) = match map_to {
                "title" | "evidence" => {
                    let text = raw.as_str().unwrap_or_default().trim();
                    if text.is_empty() {
                        return error(
                            StatusCode::UNPROCESSABLE_ENTITY,
                            if map_to == "title" {
                                "标题不能为空"
                            } else {
                                "依据不能为空"
                            },
                        );
                    }
                    (
                        if map_to == "title" {
                            json!(title)
                        } else {
                            json!(evidence)
                        },
                        json!(text),
                    )
                }
                "note" | "blocked_reason" => {
                    let text = raw.as_str().unwrap_or_default().trim();
                    let value = if text.is_empty() {
                        Value::Null
                    } else {
                        json!(text)
                    };
                    if map_to == "blocked_reason" && value.is_null() && status_entry == "blocked" {
                        return error(
                            StatusCode::UNPROCESSABLE_ENTITY,
                            "记录处于阻塞状态，修改原因不能为空",
                        );
                    }
                    (
                        if map_to == "note" {
                            json!(note)
                        } else {
                            json!(blocked_reason)
                        },
                        value,
                    )
                }
                "needs_decision" => {
                    let value = match raw {
                        Value::Bool(value) => *value,
                        Value::String(text) if text.eq_ignore_ascii_case("true") => true,
                        Value::String(text) if text.eq_ignore_ascii_case("false") => false,
                        _ => {
                            return error(
                                StatusCode::UNPROCESSABLE_ENTITY,
                                "需要拍板要写 true 或 false",
                            );
                        }
                    };
                    (json!(needs_decision), json!(value))
                }
                _ => {
                    let value = raw.as_i64().unwrap_or(-1);
                    if !(0..=100).contains(&value) {
                        return error(StatusCode::UNPROCESSABLE_ENTITY, "进度要在 0 到 100 之间");
                    }
                    (json!(progress_value), json!(value))
                }
            };
            if old == new {
                continue;
            }
            let cast = match map_to {
                "needs_decision" => "::boolean",
                "progress_value" => "::smallint",
                _ => "::text",
            };
            let stored = match &new {
                Value::Null => String::new(),
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            standard.push((map_to.to_owned(), cast.to_owned(), stored));
            before.insert(key.to_owned(), old);
            after.insert(key.to_owned(), new);
        } else {
            let old = extra.get(key).cloned().unwrap_or(Value::Null);
            let new = match raw {
                Value::Null => Value::Null,
                Value::String(text) => json!(text.trim()),
                other @ (Value::Object(_) | Value::Array(_)) => other.clone(),
                other => json!(other.to_string()),
            };
            if old == new {
                continue;
            }
            if new.is_null() {
                extra.remove(key);
            } else {
                extra.insert(key.to_owned(), new.clone());
            }
            extra_changed = true;
            before.insert(key.to_owned(), old);
            after.insert(key.to_owned(), new);
        }
    }
    if standard.is_empty() && !extra_changed {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "没有需要保存的修改");
    }
    let mut sets = Vec::new();
    let mut binds: Vec<String> = Vec::new();
    for (column, cast, value) in &standard {
        let index = binds.len() + 1;
        sets.push(format!("{column} = ${index}{cast}"));
        binds.push(value.clone());
    }
    if extra_changed {
        let index = binds.len() + 1;
        sets.push(format!("extra = ${index}::jsonb"));
        binds.push(Value::Object(extra).to_string());
    }
    sets.push("revision = revision + 1".to_owned());
    let entry_index = binds.len() + 1;
    let interface_index = binds.len() + 2;
    let revision_index = binds.len() + 3;
    let update_sql = format!(
        "UPDATE oams.interface_entries SET {}
          WHERE entry_id = ${entry_index}::text::uuid
            AND interface_id = ${interface_index}::text::uuid
            AND revision = ${revision_index}
            AND status_entry = 'active'
          RETURNING revision, title, status, blocked_reason, needs_decision, progress_value, note, evidence, extra::text",
        sets.join(", ")
    );
    let mut query = sqlx::query_as::<
        _,
        (
            i32,
            String,
            String,
            Option<String>,
            Option<bool>,
            Option<i32>,
            Option<String>,
            Option<String>,
            Option<String>,
        ),
    >(&update_sql);
    for value in &binds {
        query = query.bind(value);
    }
    let updated = query
        .bind(&entry_id)
        .bind(&interface_id)
        .bind(input.revision)
        .fetch_optional(&pool)
        .await;
    let updated = match updated {
        Ok(Some(row)) => row,
        Ok(None) => {
            return error(StatusCode::CONFLICT, "记录已被其他人修改，请刷新后重试");
        }
        Err(error) => {
            eprintln!("Rust entry edit write failed: {error}");
            return private(StatusCode::SERVICE_UNAVAILABLE);
        }
    };
    let after_state =
        json!({"revision": updated.0, "changed_fields": after.keys().cloned().collect::<Vec<_>>()});
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
         VALUES ($1::text::uuid, 'interface_entry.edited', 'interface_entry', $2::text::uuid, $3, $4::jsonb)",
    )
    .bind(&member.0)
    .bind(&entry_id)
    .bind(reason)
    .bind(after_state.to_string())
    .execute(&pool)
    .await;
    private(Json(json!({
        "entry_id": entry_id,
        "revision": updated.0,
        "title": updated.1,
        "status": updated.2,
        "blocked_reason": updated.3,
        "needs_decision": updated.4,
        "progress_value": updated.5,
        "note": updated.6,
        "evidence": updated.7,
        "extra": updated.8.and_then(|raw| serde_json::from_str::<Value>(&raw).ok()).unwrap_or_else(|| json!({})),
        "changed_fields": after.keys().cloned().collect::<Vec<_>>(),
        "before": before,
        "after": after,
    })))
}

#[derive(Deserialize)]
pub(super) struct FileInput {
    filename: Option<String>,
    content_base64: Option<String>,
}

/// 只认内容特征，不认客户端报的类型；文本类再按扩展名细分。
fn sniff_type(bytes: &[u8], filename: &str) -> Option<&'static str> {
    let extension = filename
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.get(0..4) == Some(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else if bytes.starts_with(b"%PDF-") {
        Some("application/pdf")
    } else if bytes.starts_with(b"PK\x03\x04") {
        match extension.as_str() {
            "docx" => {
                Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document")
            }
            "xlsx" => Some("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
            "zip" => Some("application/zip"),
            _ => None,
        }
    } else if !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok() {
        match extension.as_str() {
            "txt" | "log" => Some("text/plain"),
            "csv" => Some("text/csv"),
            "md" | "markdown" => Some("text/markdown"),
            "json" => Some("application/json"),
            _ => None,
        }
    } else {
        None
    }
}

/// 同名凭证的新版本号，以及它替代的那一份。
async fn next_file_version(pool: &PgPool, entry: &str, filename: &str) -> (i32, Option<String>) {
    sqlx::query_as::<_, (i32, Option<String>)>(
        "SELECT COALESCE(max(version_no), 0) + 1,
                (SELECT file_id::text FROM oams.entry_files
                  WHERE entry_id = $1::text::uuid AND filename = $2 AND status_entry = 'active'
                  ORDER BY version_no DESC, uploaded_at DESC LIMIT 1)
           FROM oams.entry_files
          WHERE entry_id = $1::text::uuid AND filename = $2 AND status_entry = 'active'",
    )
    .bind(entry)
    .bind(filename)
    .fetch_one(pool)
    .await
    .unwrap_or((1, None))
}

/// 文件名只用来显示：去路径、去控制字符，空的话给一个通用名。
fn clean_name(raw: &str, content_type: &str) -> String {
    let last = raw
        .trim()
        .replace('\\', "/")
        .split('/')
        .next_back()
        .unwrap_or_default()
        .to_owned();
    let kept: String = last
        .chars()
        .filter(|ch| {
            ch.is_alphanumeric()
                || ch.is_ascii_whitespace()
                || matches!(ch, '_' | '.' | '-' | '（' | '）' | '(' | ')' | '【' | '】')
                || ('\u{4e00}'..='\u{9fff}').contains(ch)
        })
        .collect();
    let name = kept.trim_matches([' ', '.']).to_owned();
    if name.is_empty() {
        return if content_type == "application/pdf" {
            "凭证.pdf".to_owned()
        } else {
            "凭证".to_owned()
        };
    }
    name.chars().take(120).collect()
}

/// 给一条记录挂一份凭证。票要有 `entries:write`：挂凭证就是在往这条记录里补东西。
/// 文件落在站点本机目录，库里只记一行；记账失败就把盘上那份删掉，
/// 留着的是谁也查不到的孤儿文件。
pub(super) async fn api_attach_file(
    State(pool): State<PgPool>,
    Path((id, entry)): Path<(String, String)>,
    headers: HeaderMap,
    Json(input): Json<FileInput>,
) -> Response {
    use axum::Json;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde_json::json;
    use sha2::Digest;
    use tokio::io::AsyncWriteExt;
    const LIMIT: usize = 8 * 1024 * 1024;
    let error = |status, detail| private((status, Json(json!({"error":detail}))));
    let Some(token) = page_api_token(&headers) else {
        return private((
            StatusCode::UNAUTHORIZED,
            [(axum::http::header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"detail":"需要会话令牌"})),
        ));
    };
    if !canonical_uuid(&id) || !canonical_uuid(&entry) {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "页面或记录编号无效");
    }
    let sql = format!("{API_MEMBER}{GRANT_CONTEXT}, scope AS (
        SELECT i.interface_id, i.org_unit_id, i.status, m.member_id, m.app_id, m.app_name,
            EXISTS(SELECT 1 FROM company_admin) OR i.org_unit_id IN (SELECT org_unit_id FROM department_scope) AS inside,
            COALESCE(shared.can_write,false) AS shared_write
        FROM oams.interfaces i CROSS JOIN member m LEFT JOIN LATERAL (
            SELECT bool_or(a.can_write) AS can_write FROM oams.interface_access a
            WHERE a.owner_org_unit_id=i.org_unit_id AND a.slug=i.slug AND a.org_unit_id IN (SELECT org_unit_id FROM ancestors)
        ) shared ON true WHERE i.interface_id=$2::text::uuid
    ) SELECT i.interface_id::text,i.org_unit_id::text,i.status,i.member_id::text,
        i.app_id::text,i.app_name,
        i.inside OR i.shared_write,
        EXISTS(SELECT 1 FROM grants WHERE resource='workforce.reports' AND action='read' GROUP BY resource HAVING NOT bool_or(effect='deny')),
        EXISTS(SELECT 1 FROM grants WHERE resource='workforce.reports' AND action='submit' GROUP BY resource HAVING NOT bool_or(effect='deny')),
        m.app_id IS NULL OR EXISTS(SELECT 1 FROM oams.app_authorizations g WHERE g.app_id=m.app_id AND g.member_id=m.member_id
            AND g.revoked_at IS NULL AND g.valid_until>now() AND 'entries:write'=ANY(g.scopes)),
        e.entry_id::text,e.title
        FROM scope i CROSS JOIN member m LEFT JOIN LATERAL (
            SELECT x.entry_id,x.title FROM oams.interface_entries x
            WHERE x.entry_id=$3::text::uuid AND x.interface_id=i.interface_id AND x.status_entry='active'
        ) e ON true");
    type Access = (
        String,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        bool,
        bool,
        bool,
        bool,
        Option<String>,
        Option<String>,
    );
    let access = match sqlx::query_as::<_, Access>(&sql)
        .bind(digest(token))
        .bind(&id)
        .bind(&entry)
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return error(StatusCode::NOT_FOUND, "页面不存在"),
        Err(error) => {
            eprintln!("Rust evidence access failed: {error}");
            return private(StatusCode::SERVICE_UNAVAILABLE);
        }
    };
    let (
        page,
        org,
        page_status,
        member,
        app_id,
        app_name,
        can_write,
        can_read,
        can_submit,
        app_allowed,
        entry_id,
        title,
    ) = access;
    if !can_read || !can_submit || !can_write || !app_allowed {
        return error(
            StatusCode::FORBIDDEN,
            "挂凭证需要本部门填报、提交权限及 entries:write 授权",
        );
    }
    if page_status == "archived" {
        return error(
            StatusCode::CONFLICT,
            "该版本已归档，不可上传凭证：请先打开该页面当前版本。",
        );
    }
    let (Some(entry_id), Some(title)) = (entry_id, title) else {
        return error(
            StatusCode::NOT_FOUND,
            "这条记录不在这里：条目编号要来自这一版的条目清单",
        );
    };
    let Ok(bytes) = STANDARD.decode(input.content_base64.unwrap_or_default()) else {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "只收图片（PNG/JPG/WebP）和 PDF：这份文件的格式认不出来。",
        );
    };
    if bytes.is_empty() {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "这份文件是空的，换一份。");
    }
    if bytes.len() > LIMIT {
        let message = format!(
            "这份文件 {:.1} MB，超过 8 MB 上限；手机照片先压一下，或者只截要的那一页。",
            bytes.len() as f64 / 1024.0 / 1024.0
        );
        return error(StatusCode::UNPROCESSABLE_ENTITY, &message);
    }
    let Some(content_type) = sniff_type(&bytes, &input.filename.clone().unwrap_or_default()) else {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "只收图片（PNG/JPG/WebP）和 PDF：这份文件的格式认不出来。",
        );
    };
    let filename = clean_name(&input.filename.unwrap_or_default(), content_type);
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    let (version, supersedes) = next_file_version(&pool, &entry_id, &filename).await;
    let file_id = match sqlx::query_as::<_, (String,)>("SELECT gen_random_uuid()::text")
        .fetch_one(&pool)
        .await
    {
        Ok(row) => row.0,
        Err(error) => {
            eprintln!("Rust evidence id failed: {error}");
            return private(StatusCode::SERVICE_UNAVAILABLE);
        }
    };
    let directory = super::collab::upload_directory();
    if let Err(error) = tokio::fs::create_dir_all(&directory).await {
        eprintln!("Rust evidence directory failed: {error}");
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    let target = directory.join(&file_id);
    let temp = directory.join(format!(".incoming-{file_id}"));
    let stored = async {
        let mut handle = tokio::fs::File::create(&temp).await?;
        handle.write_all(&bytes).await?;
        handle.flush().await?;
        drop(handle);
        tokio::fs::rename(&temp, &target).await?;
        Ok::<_, std::io::Error>(())
    }
    .await;
    if let Err(error) = stored {
        eprintln!("Rust evidence write failed: {error}");
        let _ = tokio::fs::remove_file(&temp).await;
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(error) => {
            eprintln!("Rust evidence transaction failed: {error}");
            let _ = tokio::fs::remove_file(&target).await;
            return private(StatusCode::SERVICE_UNAVAILABLE);
        }
    };
    let write = async {
        sqlx::query("INSERT INTO oams.entry_files (file_id,entry_id,interface_id,org_unit_id,filename,content_type,byte_size,sha256,uploaded_by,uploaded_via,version_no,supersedes) VALUES($1::text::uuid,$2::text::uuid,$3::text::uuid,$4::text::uuid,$5,$6,$7,$8,$9::text::uuid,$10,$11,$12::text::uuid)")
            .bind(&file_id).bind(&entry_id).bind(&page).bind(&org)
            .bind(&filename).bind(content_type).bind(bytes.len() as i32)
            .bind(&sha256).bind(&member).bind(if app_id.is_some() {"agent"} else {"human"})
            .bind(version).bind(supersedes)
            .execute(&mut *tx).await?;
        sqlx::query("INSERT INTO oams.workforce_audit_events(actor_member_id,event_type,subject_type,subject_id,reason,after_state,metadata) VALUES($1::uuid,'interface_entry.file_attached','interface_entry',$2::uuid,$3,$4::jsonb,$5::jsonb)")
            .bind(&member).bind(&entry_id)
            .bind(format!("通过 {} 给「{}」挂了一份凭证「{}」", app_name.unwrap_or_else(|| "接入方".to_owned()), title, filename))
            .bind(json!({"file_id":file_id,"filename":filename,"content_type":content_type,"byte_size":bytes.len(),"sha256":sha256}).to_string())
            .bind(json!({"app_id":app_id}).to_string())
            .execute(&mut *tx).await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(())
    }
    .await;
    if let Err(error) = write {
        eprintln!("Rust evidence audit failed: {error}");
        let _ = tokio::fs::remove_file(&target).await;
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    private((
        StatusCode::CREATED,
        Json(json!({
            "file_id":file_id,"entry_id":entry_id,"interface_id":page,
            "filename":filename,"content_type":content_type,
            "byte_size":bytes.len(),"sha256":sha256,"version_no":version,"url":format!("/files/{file_id}")
        })),
    ))
}

/// 浏览器表单上传凭证：与 API 版共用同一张表和审计，只是身份来自会话 Cookie。
pub(super) async fn browser_attach_file(
    State(pool): State<PgPool>,
    Path((org, page, entry)): Path<(String, String, String)>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Response {
    use sha2::Digest;
    use tokio::io::AsyncWriteExt;
    const LIMIT: usize = 8 * 1024 * 1024;
    let Some(token) = cookie(&headers) else {
        return private(Redirect::to("/login"));
    };
    if !canonical_uuid(&page) || !canonical_uuid(&entry) {
        return private(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
SELECT m.member_id::text, i.org_unit_id::text, o.org_code, i.slug,
       ((EXISTS (SELECT 1 FROM company_admin)
         OR i.org_unit_id IN (SELECT org_unit_id FROM department_scope))
        OR COALESCE((SELECT bool_or(a.can_write) FROM oams.interface_access a
             WHERE a.owner_org_unit_id=i.org_unit_id AND a.slug=i.slug
               AND a.org_unit_id IN (SELECT org_unit_id FROM ancestors)), false)),
       EXISTS (SELECT 1 FROM oams.interface_entries e WHERE e.entry_id=$3::text::uuid
               AND e.interface_id=i.interface_id AND e.status_entry='active'),
       EXISTS (SELECT 1 FROM grants WHERE resource='workforce.reports' AND action='read'
               GROUP BY resource HAVING NOT bool_or(effect='deny')),
       EXISTS (SELECT 1 FROM grants WHERE resource='workforce.reports' AND action='submit'
               GROUP BY resource HAVING NOT bool_or(effect='deny'))
FROM oams.interfaces i CROSS JOIN member m JOIN oams.org_units o USING (org_unit_id)
WHERE i.interface_id=$2::text::uuid AND i.status='active'"
    );
    let access =
        sqlx::query_as::<_, (String, String, String, String, bool, bool, bool, bool)>(&sql)
            .bind(digest(token))
            .bind(&page)
            .bind(&entry)
            .fetch_optional(&pool)
            .await;
    let (member, org_id, _org_code, _slug, can_write, has_entry, can_read, can_submit) =
        match access {
            Ok(Some(row)) => row,
            Ok(None) => return private(StatusCode::NOT_FOUND),
            Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
        };
    if !can_write || !has_entry || !can_read || !can_submit {
        return private(StatusCode::FORBIDDEN);
    }
    let mut csrf_value = String::new();
    let mut file = None;
    while let Some(part) = match multipart.next_field().await {
        Ok(part) => part,
        Err(_) => return private(StatusCode::BAD_REQUEST),
    } {
        match part.name().unwrap_or_default() {
            "csrf" => csrf_value = part.text().await.unwrap_or_default(),
            "file" => {
                let filename = part.file_name().unwrap_or_default().to_owned();
                let bytes = match part.bytes().await {
                    Ok(bytes) => bytes,
                    Err(_) => return private(StatusCode::BAD_REQUEST),
                };
                if !filename.is_empty() && !bytes.is_empty() {
                    file = Some((filename, bytes.to_vec()));
                }
            }
            _ => {}
        }
    }
    let expected = csrf(token, b"oams:interface-form:v1");
    if !bool::from(expected.as_bytes().ct_eq(csrf_value.as_bytes())) {
        return private(StatusCode::FORBIDDEN);
    }
    let Some((filename, bytes)) = file else {
        return private(Redirect::to(&format!(
            "/departments/{org}/{page}?record={entry}&upload_error=empty"
        )));
    };
    if bytes.len() > LIMIT {
        return private(Redirect::to(&format!(
            "/departments/{org}/{page}?record={entry}&upload_error=large"
        )));
    }
    let Some(content_type) = sniff_type(&bytes, &filename) else {
        return private(Redirect::to(&format!(
            "/departments/{org}/{page}?record={entry}&upload_error=type"
        )));
    };
    let filename = clean_name(&filename, content_type);
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    let (version, supersedes) = next_file_version(&pool, &entry, &filename).await;
    let file_id = match sqlx::query_scalar::<_, String>("SELECT gen_random_uuid()::text")
        .fetch_one(&pool)
        .await
    {
        Ok(id) => id,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let directory = super::collab::upload_directory();
    if tokio::fs::create_dir_all(&directory).await.is_err() {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    let target = directory.join(&file_id);
    let temp = directory.join(format!(".incoming-{file_id}"));
    let stored = async {
        let mut handle = tokio::fs::File::create(&temp).await?;
        handle.write_all(&bytes).await?;
        handle.flush().await?;
        drop(handle);
        tokio::fs::rename(&temp, &target).await?;
        Ok::<_, std::io::Error>(())
    }
    .await;
    if stored.is_err() {
        let _ = tokio::fs::remove_file(&temp).await;
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let write = async {
        sqlx::query("INSERT INTO oams.entry_files (file_id,entry_id,interface_id,org_unit_id,filename,content_type,byte_size,sha256,uploaded_by,uploaded_via,version_no,supersedes) VALUES($1::text::uuid,$2::text::uuid,$3::text::uuid,$4::text::uuid,$5,$6,$7,$8,$9::text::uuid,'human',$10,$11::text::uuid)")
            .bind(&file_id).bind(&entry).bind(&page).bind(&org_id)
            .bind(&filename).bind(content_type).bind(bytes.len() as i32)
            .bind(&sha256).bind(&member)
            .bind(version).bind(supersedes)
            .execute(&mut *tx).await?;
        sqlx::query("INSERT INTO oams.workforce_audit_events(actor_member_id,event_type,subject_type,subject_id,reason,after_state) VALUES($1::uuid,'interface_entry.file_attached','interface_entry',$2::uuid,$3,$4)")
            .bind(&member).bind(&entry)
            .bind(format!("通过 本人 给一条记录挂了一份凭证「{filename}」"))
            .bind(json!({"file_id":file_id,"filename":filename,"content_type":content_type,"byte_size":bytes.len(),"sha256":sha256}))
            .execute(&mut *tx).await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(())
    }
    .await;
    if write.is_err() {
        let _ = tokio::fs::remove_file(&target).await;
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    let _ = org;
    private(Redirect::to(&format!(
        "/departments/{org}/{page}?record={entry}&uploaded=1"
    )))
}

/// 凭证下载：只发给此刻能看这一页的人；文件落在上传目录，库里只存编号。
pub(super) async fn download_file(
    State(pool): State<PgPool>,
    Path(file): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    if !canonical_uuid(&file) {
        return private(StatusCode::NOT_FOUND);
    }
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
SELECT f.filename, f.content_type, i.slug, o.org_code
FROM oams.entry_files f
JOIN oams.interfaces i ON i.interface_id=f.interface_id
JOIN oams.org_units o ON o.org_unit_id=i.org_unit_id
CROSS JOIN member m
CROSS JOIN LATERAL (SELECT (
    EXISTS (SELECT 1 FROM company_admin) OR i.org_unit_id IN (SELECT org_unit_id FROM department_scope)
) AS inside) scope
WHERE f.file_id=$2::text::uuid AND f.status_entry='active'
  AND i.status='active' AND o.status='active'
  AND EXISTS (SELECT 1 FROM report_writer)
  AND (scope.inside
       OR EXISTS (SELECT 1 FROM oams.interface_access a WHERE a.owner_org_unit_id=i.org_unit_id
                  AND a.slug=i.slug AND (a.can_read OR a.can_write)
                  AND a.org_unit_id IN (SELECT org_unit_id FROM ancestors)))"
    );
    let found = sqlx::query_as::<_, (String, String, String, String)>(&sql)
        .bind(digest(token))
        .bind(&file)
        .fetch_optional(&pool)
        .await;
    let (filename, content_type, _slug, _org) = match found {
        Ok(Some(row)) => row,
        Ok(None) => return private(StatusCode::NOT_FOUND),
        Err(error) => {
            eprintln!("Rust file access query failed: {error}");
            return private(StatusCode::SERVICE_UNAVAILABLE);
        }
    };
    let path = super::collab::upload_directory().join(&file);
    let bytes = match tokio::fs::read(path).await {
        Ok(bytes) => bytes,
        Err(_) => return private(StatusCode::NOT_FOUND),
    };
    let encoded: String = url::form_urlencoded::byte_serialize(filename.as_bytes())
        .collect::<String>()
        .replace('+', "%20");
    let disposition = format!("inline; filename*=UTF-8''{encoded}");
    (
        [
            (axum::http::header::CONTENT_TYPE, content_type.as_str()),
            (
                axum::http::header::CONTENT_DISPOSITION,
                disposition.as_str(),
            ),
            (axum::http::header::CACHE_CONTROL, "private, max-age=300"),
        ],
        bytes,
    )
        .into_response()
}

const RECORD_SORTS: [(&str, &str); 3] = [
    ("reported_at_desc", "e.reported_at DESC, e.entry_id DESC"),
    ("reported_at_asc", "e.reported_at ASC, e.entry_id ASC"),
    ("title_asc", "e.title ASC NULLS LAST, e.entry_id DESC"),
];

const VALUE_COLUMNS: [(&str, &str); 6] = [
    ("title", "title"),
    ("status", "status"),
    ("blocked_reason", "blocked_reason"),
    ("progress_value", "progress_value"),
    ("note", "note"),
    ("evidence", "evidence"),
];

fn find_node(descriptor: &Value, key: &str) -> Option<Value> {
    use std::collections::VecDeque;
    let mut pending: VecDeque<Value> = descriptor
        .get("modules")
        .and_then(Value::as_array)
        .map(|items| items.iter().cloned().collect())
        .unwrap_or_default();
    while let Some(candidate) = pending.pop_front() {
        if candidate.get("key").and_then(Value::as_str) == Some(key)
            && matches!(
                candidate.get("type").and_then(Value::as_str),
                Some("external_lookup") | Some("record_list") | Some("record_table")
            )
        {
            return Some(candidate);
        }
        if let Some(children) = candidate.get("children").and_then(Value::as_array) {
            pending.extend(children.iter().cloned());
        }
    }
    None
}

fn find_record_list(descriptor: &Value) -> Option<Value> {
    find_module(descriptor, "record_list").or_else(|| find_module(descriptor, "record_table"))
}

/// 铺满页：正文正好只有一块嵌入系统时，内容区整块让给对方。
///
/// 见 docs/architecture/p0-interface-contract.md 的「铺满页」：作者靠增减模块决定形态，
/// 多摆一块（说明、清单、表格）就还是普通页面。
fn bare_page(descriptor: &Value) -> bool {
    // 单子节点的容器（rows / stack 之类）只是排版，拆开看里面真正摆的是什么。
    fn only_embed(node: &Value) -> bool {
        if node.get("type").and_then(Value::as_str) == Some("embed_frame") {
            return true;
        }
        match node
            .get("children")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
        {
            Some([child]) => only_embed(child),
            _ => false,
        }
    }
    match descriptor
        .get("modules")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
    {
        Some([module]) => only_embed(module),
        _ => false,
    }
}

/// 页面级区块的显示开关，写在描述符顶层的 `display` 里。
///
/// 不写就全显示，旧页面不变；作者写 `false` 才收掉。铺满页四项全关。
struct Display {
    views: bool,
    summary: bool,
    metrics: bool,
    recent: bool,
}

impl Display {
    fn from_descriptor(descriptor: &Value) -> Self {
        let flag = |key: &str| {
            descriptor
                .get("display")
                .and_then(|display| display.get(key))
                .and_then(Value::as_bool)
                .unwrap_or(true)
        };
        Self {
            views: flag("views"),
            summary: flag("summary"),
            metrics: flag("metrics"),
            recent: flag("recent"),
        }
    }

    fn bare() -> Self {
        Self {
            views: false,
            summary: false,
            metrics: false,
            recent: false,
        }
    }
}

fn find_module(descriptor: &Value, kind: &str) -> Option<Value> {
    use std::collections::VecDeque;
    let mut pending: VecDeque<Value> = descriptor
        .get("modules")
        .and_then(Value::as_array)
        .map(|items| items.iter().cloned().collect())
        .unwrap_or_default();
    while let Some(candidate) = pending.pop_front() {
        if candidate.get("type").and_then(Value::as_str) == Some(kind) {
            return Some(candidate);
        }
        if let Some(children) = candidate.get("children").and_then(Value::as_array) {
            pending.extend(children.iter().cloned());
        }
    }
    None
}

fn like_escape(text: &str) -> String {
    text.chars().fold(String::new(), |mut escaped, letter| {
        if matches!(letter, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(letter);
        escaped
    })
}

/// 跑一页里声明过的只读查询：`record_list` 走条目表，`external_lookup` 要管理员配过来源。
pub(super) async fn api_declared_query(
    State(pool): State<PgPool>,
    Path((id, module_key)): Path<(String, String)>,
    headers: HeaderMap,
    Json(input): Json<Value>,
) -> Response {
    use axum::Json;
    let error = |status, detail: &str| private((status, Json(json!({"detail": detail}))));
    let Some(token) = page_api_token(&headers) else {
        return error(StatusCode::UNAUTHORIZED, "需要有效会话令牌");
    };
    if !canonical_uuid(&id) {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "页面编号无效");
    }
    let allowed = ["query", "filters", "sort", "page", "page_size"];
    let Some(object) = input.as_object() else {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "只能提供查询词和页面声明的筛选条件",
        );
    };
    if object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "只能提供查询词和页面声明的筛选条件",
        );
    }
    let wanted = object
        .get("query")
        .map(|value| value.as_str().unwrap_or_default())
        .unwrap_or_default();
    if wanted.chars().count() > 200 {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "查询词须为不超过 200 字的文本",
        );
    }
    let empty = Map::new();
    let raw_filters = match object
        .get("filters")
        .map(|value| value.as_object())
        .unwrap_or(Some(&empty))
    {
        Some(map) => map,
        None => return error(StatusCode::UNPROCESSABLE_ENTITY, "filters 必须是对象"),
    };
    if raw_filters.values().any(|value| {
        !(value.is_string()
            || value.is_i64()
            || value.is_u64()
            || value.is_f64()
            || value.is_boolean())
    }) {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "筛选值必须是文本或数字");
    }
    let sort_wanted = object
        .get("sort")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let page_wanted = object.get("page").and_then(Value::as_i64);
    let size_wanted = object.get("page_size").and_then(Value::as_i64);
    let sql = format!(
        "{API_MEMBER}{GRANT_CONTEXT}{PAGE_ENTRIES_SCOPE}, target AS (
            SELECT i.interface_id, i.org_unit_id::text, i.slug, i.descriptor::text,
                   EXISTS(SELECT 1 FROM company_admin) OR i.org_unit_id IN (SELECT org_unit_id FROM department_scope) AS inside,
                   COALESCE(shared.can_read, false) AS shared_read,
                   (SELECT i2.interface_id::text FROM oams.interfaces i2
                       WHERE i2.org_unit_id = i.org_unit_id AND i2.slug = i.slug AND i2.status = 'active') AS active_id
            FROM oams.interfaces i LEFT JOIN LATERAL (
                SELECT bool_or(a.can_read) AS can_read FROM oams.interface_access a
                WHERE a.owner_org_unit_id = i.org_unit_id AND a.slug = i.slug
                  AND a.org_unit_id IN (SELECT org_unit_id FROM ancestors)
            ) shared ON true WHERE i.interface_id = $2::text::uuid
        )
        SELECT EXISTS(SELECT 1 FROM target), EXISTS(SELECT 1 FROM authorized),
               (SELECT inside OR shared_read FROM target),
               (SELECT descriptor::text FROM target),
               (SELECT active_id FROM target),
               (SELECT org_unit_id FROM target),
               (SELECT slug FROM target),
               (SELECT member_id::text FROM member)
        FROM member"
    );
    type Target = (
        bool,
        bool,
        bool,
        String,
        Option<String>,
        String,
        String,
        String,
    );
    let row = match sqlx::query_as::<_, Target>(&sql)
        .bind(digest(token))
        .bind(&id)
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return error(StatusCode::UNAUTHORIZED, "需要有效会话令牌"),
        Err(error) => {
            eprintln!("Rust declared query target failed: {error}");
            return private(StatusCode::SERVICE_UNAVAILABLE);
        }
    };
    let (known, authorized, visible, definition, active, _org, _slug, member) = row;
    if !known {
        return error(StatusCode::NOT_FOUND, "页面不存在");
    }
    if !authorized {
        return error(StatusCode::FORBIDDEN, "该接入方未获授权读取页面条目");
    }
    if !visible {
        return error(StatusCode::FORBIDDEN, "没有查看此页面的权限");
    }
    if active.as_deref() != Some(id.as_str()) {
        return error(StatusCode::NOT_FOUND, "页面没有已启用版本");
    }
    let Ok(descriptor) = serde_json::from_str::<Value>(&definition) else {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    };
    let Some(node) = find_node(&descriptor, &module_key) else {
        return error(StatusCode::NOT_FOUND, "页面没有这项已声明查询");
    };
    if node["type"] != "record_list" {
        return error(StatusCode::FORBIDDEN, "此页面查询来源未获配置");
    }
    let params = node.get("params").cloned().unwrap_or(json!({}));
    let query_key = params
        .get("query_key")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let declared = if query_key.is_empty() {
        json!({})
    } else {
        descriptor
            .get("queries")
            .and_then(|queries| queries.get(&query_key))
            .cloned()
            .unwrap_or(json!({}))
    };
    let mut effective = Map::new();
    if let Some(map) = params.as_object() {
        effective.extend(map.clone());
    }
    if let Some(map) = declared.as_object() {
        effective.extend(map.clone());
    }
    let fields: Vec<Value> = descriptor
        .get("fields")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|field| {
                    field
                        .get("key")
                        .and_then(Value::as_str)
                        .is_some_and(|key| !key.is_empty())
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let by_key: std::collections::HashMap<&str, &Value> = fields
        .iter()
        .map(|field| (field["key"].as_str().unwrap_or_default(), field))
        .collect();
    let search_on = effective
        .get("search")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut allowed_filters: Vec<&str> = effective
        .get("filter")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str())
                .filter(|key| by_key.contains_key(key))
                .collect()
        })
        .unwrap_or_default();
    if search_on && by_key.contains_key("title") {
        allowed_filters.push("title");
    }
    let mut filters = Map::new();
    for (key, value) in raw_filters {
        if !allowed_filters.contains(&key.as_str()) {
            continue;
        }
        let text = match value {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            Value::Bool(flag) => flag.to_string(),
            _ => return error(StatusCode::UNPROCESSABLE_ENTITY, "筛选值必须是文本或数字"),
        };
        if !text.trim().is_empty() {
            filters.insert(key.clone(), json!(text.trim()));
        }
    }
    let search = if search_on {
        wanted.chars().take(200).collect::<String>()
    } else {
        String::new()
    };
    let declared_sort = effective
        .get("sort")
        .and_then(Value::as_str)
        .unwrap_or("reported_at_desc");
    let mut sort = sort_wanted
        .clone()
        .unwrap_or_else(|| declared_sort.to_owned());
    if !RECORD_SORTS.iter().any(|(name, _)| *name == sort.as_str()) {
        sort = RECORD_SORTS
            .iter()
            .map(|(name, _)| *name)
            .find(|name| *name == declared_sort)
            .unwrap_or("reported_at_desc")
            .to_owned();
    } else if sort_wanted.is_some() && sort != declared_sort {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "排序方式须按页面声明使用");
    }
    let declared_size = effective
        .get("page_size")
        .and_then(Value::as_i64)
        .unwrap_or(10);
    let wanted_size = size_wanted.unwrap_or(declared_size);
    if !(5..=50).contains(&declared_size) || wanted_size > declared_size {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "每页数量不能超过页面声明");
    }
    let page_size = declared_size.min(wanted_size.max(5));
    let mut page_no = page_wanted.unwrap_or(1).max(1);
    let mut where_sql = String::from(
        " WHERE e.interface_id=$1::text::uuid AND e.status_entry='active' AND e.entry_mode='live'",
    );
    let show_mine = effective
        .get("show_mine")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut bound: Vec<String> = vec![id.clone()];
    if show_mine {
        where_sql.push_str(" AND e.reported_by = ");
        where_sql.push_str(&format!("${}::text::uuid", bound.len() + 1));
        bound.push(member.clone());
    }
    if !search.is_empty() {
        where_sql.push_str(" AND e.title ILIKE ");
        where_sql.push_str(&format!("${}", bound.len() + 1));
        bound.push(format!("%{}%", like_escape(&search)));
    }
    for (key, value) in &filters {
        let field = by_key[key.as_str()];
        let map_to = field
            .get("map_to")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if map_to == "status" {
            where_sql.push_str(&format!(
                " AND COALESCE(NULLIF(e.extra->>${}, ''), e.status) = ${}",
                bound.len() + 1,
                bound.len() + 2
            ));
            bound.push(key.clone());
            bound.push(value.as_str().unwrap_or_default().to_owned());
        } else {
            let column = VALUE_COLUMNS
                .iter()
                .find(|(name, _)| *name == map_to)
                .map(|(_, column)| *column);
            match column {
                Some(column) => {
                    where_sql.push_str(&format!(" AND e.{column} = ${}", bound.len() + 1));
                    bound.push(value.as_str().unwrap_or_default().to_owned());
                }
                None => {
                    where_sql.push_str(&format!(
                        " AND e.extra->>${} = ${}",
                        bound.len() + 1,
                        bound.len() + 2
                    ));
                    bound.push(key.clone());
                    bound.push(value.as_str().unwrap_or_default().to_owned());
                }
            }
        }
    }
    let projection: Vec<Value> = match effective.get("fields").and_then(Value::as_array) {
        Some(list) if !list.is_empty() => list
            .iter()
            .filter_map(|item| item.as_str())
            .filter_map(|key| by_key.get(key).map(|value| (*value).clone()))
            .collect(),
        _ => fields.clone(),
    };
    let order = RECORD_SORTS
        .iter()
        .find(|(name, _)| *name == sort.as_str())
        .map(|(_, clause)| *clause)
        .unwrap_or(RECORD_SORTS[0].1);
    let total_sql = format!("SELECT count(*) FROM oams.interface_entries e{where_sql}");
    let mut total_query = sqlx::query_as::<_, (i64,)>(&total_sql);
    for value in &bound {
        total_query = total_query.bind(value);
    }
    let total = match total_query.fetch_one(&pool).await {
        Ok(row) => row.0,
        Err(error) => {
            eprintln!("Rust declared query count failed: {error}");
            return private(StatusCode::SERVICE_UNAVAILABLE);
        }
    };
    let pages = (total.max(1) + page_size - 1) / page_size;
    page_no = page_no.min(pages);
    let rows_sql = format!(
        "SELECT e.entry_id::text, e.title, e.status, to_char(e.reported_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'),
                COALESCE((SELECT jsonb_object_agg(f->>'key', COALESCE(
                    CASE f->>'map_to' WHEN 'title' THEN e.title WHEN 'status' THEN
                        COALESCE(e.extra->>(f->>'key'), e.status)
                        WHEN 'blocked_reason' THEN e.blocked_reason WHEN 'needs_decision' THEN e.needs_decision::text
                        WHEN 'progress_value' THEN e.progress_value::text WHEN 'note' THEN e.note WHEN 'evidence' THEN e.evidence END,
                    e.extra->>(f->>'key')))
                    FROM jsonb_array_elements(${}::jsonb) f WHERE f ? 'key'), '{{}}'::jsonb) AS values
         FROM oams.interface_entries e{where_sql}
         ORDER BY {order} LIMIT {} OFFSET {}",
        bound.len() + 1,
        page_size,
        (page_no - 1) * page_size
    );
    let mut rows_query = sqlx::query_as::<_, (String, String, String, String, Value)>(&rows_sql);
    for value in &bound {
        rows_query = rows_query.bind(value);
    }
    rows_query = rows_query.bind(serde_json::to_string(&projection).unwrap_or_default());
    let rows = match rows_query.fetch_all(&pool).await {
        Ok(rows) => rows,
        Err(error) => {
            eprintln!("Rust declared query rows failed: {error}");
            return private(StatusCode::SERVICE_UNAVAILABLE);
        }
    };
    let entries: Vec<Value> = rows
        .into_iter()
        .map(|(entry_id, title, status, reported_at, values)| {
            json!({"entry_id":entry_id,"title":title,"status":status,
                   "reported_at":reported_at,"values":values})
        })
        .collect();
    private((
        StatusCode::OK,
        Json(json!({
            "interface_id":id,"module_key":module_key,"query_type":"entries",
            "state": if entries.is_empty() {"empty"} else {"ready"},
            "count":entries.len(),"total":total,"page":page_no,"page_size":page_size,
            "pages":pages,"sort":sort,"filters":filters,"q":search,"entries":entries
        })),
    ))
}

pub(super) async fn api_entries(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    Query(query): Query<EntryQuery>,
    headers: HeaderMap,
) -> Response {
    use axum::Json;
    use serde_json::json;
    let error = |status, detail| private((status, Json(json!({"detail":detail}))));
    let Some(token) = page_api_token(&headers) else {
        return error(StatusCode::UNAUTHORIZED, "需要有效会话令牌");
    };
    if !canonical_uuid(&id) {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "页面编号无效");
    }
    let limit = query.limit.unwrap_or(200).clamp(1, 500);
    let sql = format!("{API_MEMBER}{GRANT_CONTEXT}{PAGE_ENTRIES_SCOPE}, target AS (
        SELECT i.interface_id, i.org_unit_id, i.slug, i.descriptor,
               EXISTS(SELECT 1 FROM company_admin) OR i.org_unit_id IN (SELECT org_unit_id FROM department_scope) AS inside,
               COALESCE(shared.can_read,false) AS shared_read
        FROM oams.interfaces i LEFT JOIN LATERAL (
            SELECT bool_or(a.can_read) AS can_read FROM oams.interface_access a
            WHERE a.owner_org_unit_id=i.org_unit_id AND a.slug=i.slug AND a.org_unit_id IN (SELECT org_unit_id FROM ancestors)
        ) shared ON true WHERE i.interface_id=$2::text::uuid
    ), visible AS (
        SELECT t.* FROM target t CROSS JOIN authorized
        WHERE t.inside OR t.shared_read
    ), active AS (
        SELECT i.interface_id, i.descriptor FROM visible t
        JOIN oams.interfaces i ON i.org_unit_id=t.org_unit_id AND i.slug=t.slug AND i.status='active'
    ), entries AS (
        SELECT jsonb_build_object('entry_id',e.entry_id,'interface_id',e.interface_id,
            'title',e.title,'status',e.status,'reported_at',e.reported_at,
            'revision',e.revision,'entry_mode',e.entry_mode,'status_entry',e.status_entry,
            'values',COALESCE((SELECT jsonb_object_agg(f->>'key', COALESCE(
                CASE f->>'map_to' WHEN 'title' THEN e.title WHEN 'status' THEN
                    COALESCE(e.extra->>(f->>'key'),e.status)
                    WHEN 'blocked_reason' THEN e.blocked_reason WHEN 'needs_decision' THEN e.needs_decision::text
                    WHEN 'progress_value' THEN e.progress_value::text WHEN 'note' THEN e.note WHEN 'evidence' THEN e.evidence END,
                e.extra->>(f->>'key')))
                FROM jsonb_array_elements(active.descriptor->'fields') f
                WHERE f ? 'key'), '{{}}'::jsonb)) AS row
        FROM active JOIN oams.interface_entries e ON e.interface_id=active.interface_id AND e.status_entry='active'
        ORDER BY e.reported_at DESC,e.entry_id DESC LIMIT $3
    ) SELECT EXISTS(SELECT 1 FROM target), EXISTS(SELECT 1 FROM authorized),
        EXISTS(SELECT 1 FROM target WHERE inside OR shared_read),
        COALESCE((SELECT jsonb_agg(row) FROM entries),'[]'::jsonb)::text FROM member");
    match sqlx::query_as::<_, (bool, bool, bool, String)>(&sql)
        .bind(digest(token))
        .bind(&id)
        .bind(limit)
        .fetch_optional(&pool)
        .await
    {
        Ok(Some((false, _, _, _))) => error(StatusCode::NOT_FOUND, "页面不存在"),
        Ok(Some((true, false, _, _))) => {
            error(StatusCode::FORBIDDEN, "该接入方未获授权读取页面条目")
        }
        Ok(Some((true, true, false, _))) => {
            error(StatusCode::FORBIDDEN, "不在该页面的部门或共享范围内")
        }
        Ok(Some((true, true, true, raw))) => match serde_json::from_str::<Value>(&raw) {
            Ok(value) => private(Json(
                json!({"interface_id":id,"slug":id,"count":value.as_array().map_or(0, Vec::len),
                "total":value.as_array().map_or(0, Vec::len),"page":1,"pages":1,"entries":value,"detail":null}),
            )),
            Err(_) => private(StatusCode::INTERNAL_SERVER_ERROR),
        },
        Ok(None) => error(StatusCode::UNAUTHORIZED, "令牌无效、已过期或已被吊销"),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

pub(super) async fn published(
    State(pool): State<PgPool>,
    Path((org, page)): Path<(String, String)>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let tab = params.get("tab").cloned().unwrap_or_default();
    let saved = params.get("saved").cloned().unwrap_or_default();
    let archived = params.get("archived").cloned().unwrap_or_default();
    if !canonical_uuid(&org) || !canonical_uuid(&page) {
        return private(StatusCode::NOT_FOUND);
    }
    let Some(token) = cookie(&headers) else {
        return private(Redirect::to(&format!(
            "/login?next=/departments/{org}/{page}"
        )));
    };
    let query = format!("{HUMAN_MEMBER}{GRANT_CONTEXT}, published(name, descriptor, member_id, can_write, page_id) AS (
        SELECT {PAGE_COLUMNS} {PUBLISHED_SCOPE} AND i.org_unit_id = $2::text::uuid AND i.slug = (SELECT requested.slug FROM oams.interfaces requested
            WHERE requested.interface_id = $3::text::uuid AND requested.org_unit_id = $2::text::uuid
               AND requested.status IN ('active', 'archived'))), record_groups AS (
         SELECT e.status, CASE WHEN jsonb_typeof(e.extra -> field.key) = 'string' THEN e.extra ->> field.key END AS word,
                count(*) FILTER (WHERE e.status_entry = 'active' AND e.entry_mode = 'live' AND e.work_item_id IS NOT NULL) AS linked,
                count(*) FILTER (WHERE e.status_entry = 'active' AND e.entry_mode = 'live' AND e.work_item_id IS NULL) AS unlinked,
                count(*) FILTER (WHERE e.status_entry = 'active' AND e.entry_mode <> 'live') AS drafts,
                count(*) FILTER (WHERE e.status_entry <> 'active') AS retracted
         FROM published p JOIN oams.interfaces current_page ON current_page.interface_id = $3::text::uuid
         JOIN oams.interfaces version USING (org_unit_id, slug)
         JOIN oams.interface_entries e ON e.interface_id = version.interface_id
         LEFT JOIN LATERAL (
             SELECT f->>'key' AS key FROM jsonb_array_elements(
                 CASE WHEN jsonb_typeof(current_page.descriptor->'fields') = 'array'
                      THEN current_page.descriptor->'fields' ELSE '[]'::jsonb END
             ) f WHERE f->>'map_to' = 'status' LIMIT 1
         ) field ON true
         WHERE p.page_id = ($3::text::uuid)::text
         GROUP BY e.status, word
        ), record_stats AS (
         SELECT jsonb_build_object(
                    'counted', COALESCE(sum(linked), 0),
                    'counted_unlinked', COALESCE(sum(unlinked), 0),
                    'draft', COALESCE(sum(drafts), 0),
                    'retracted', COALESCE(sum(retracted), 0)
                )::text AS counts,
                COALESCE(sum(linked + unlinked), 0) AS total,
                jsonb_object_agg(status, linked + unlinked) FILTER (WHERE status IS NOT NULL) AS by_status
         FROM (
              SELECT status, sum(linked) AS linked, sum(unlinked) AS unlinked,
                     sum(drafts) AS drafts, sum(retracted) AS retracted
              FROM record_groups GROUP BY status
         ) states
        )
        SELECT p.name, p.descriptor, p.can_write, p.page_id, p.member_id::text, CASE WHEN p.page_id = ($3::text::uuid)::text THEN COALESCE((
            SELECT jsonb_agg(to_jsonb(entry) ORDER BY entry.reported_at DESC, entry.entry_id DESC)
            FROM (SELECT e.entry_id, e.work_item_id::text, e.reported_at, e.title, COALESCE(e.extra->>status_field.key, e.extra->>'status', e.status) AS status, e.evidence, e.blocked_reason, e.progress_value, e.note
                  FROM oams.interface_entries e
                  JOIN oams.interfaces version ON version.interface_id = e.interface_id
                  LEFT JOIN LATERAL (
                      SELECT field->>'key' AS key FROM jsonb_array_elements(
                          CASE WHEN jsonb_typeof(version.descriptor->'fields') = 'array'
                               THEN version.descriptor->'fields' ELSE '[]'::jsonb END
                      ) field WHERE field->>'map_to' = 'status' LIMIT 1
                  ) status_field ON true
                  JOIN oams.interfaces current_page ON current_page.interface_id = $3::text::uuid
                     AND current_page.org_unit_id = version.org_unit_id AND current_page.slug = version.slug
                  WHERE e.status_entry = 'active' AND e.entry_mode = 'live'
                  ORDER BY e.reported_at DESC, e.entry_id DESC LIMIT 12) entry
        ), '[]'::jsonb)::text ELSE '[]' END,
         totals.counts,
         COALESCE((SELECT jsonb_agg(jsonb_build_array(status, word, linked + unlinked))
                   FROM record_groups WHERE linked + unlinked > 0), '[]'::jsonb)::text,
        CASE WHEN p.page_id = ($3::text::uuid)::text THEN COALESCE((
            SELECT jsonb_agg(jsonb_build_array(
                binding->>'metric_key',
                COALESCE(NULLIF(btrim(binding->>'label'), ''), NULLIF(field->>'label', ''), binding->>'metric_key'),
                COALESCE(btrim(binding->>'unit'), ''),
                (CASE WHEN binding->>'agg' = 'count' THEN
                    CASE WHEN NULLIF(binding->>'where_status', '') IS NULL THEN totals.total
                         ELSE COALESCE((totals.by_status->>(binding->>'where_status'))::bigint, 0) END::numeric
                ELSE trim_scale(computed.value) END)::text
            ) ORDER BY ordinal)
            FROM oams.interfaces current_page
            CROSS JOIN LATERAL jsonb_array_elements(CASE WHEN jsonb_typeof(current_page.descriptor->'metrics') = 'array'
                THEN current_page.descriptor->'metrics' ELSE '[]'::jsonb END) WITH ORDINALITY AS bindings(binding, ordinal)
            LEFT JOIN LATERAL (SELECT item AS field FROM jsonb_array_elements(
                CASE WHEN jsonb_typeof(current_page.descriptor->'fields') = 'array'
                     THEN current_page.descriptor->'fields' ELSE '[]'::jsonb END) AS fields(item)
                WHERE item->>'key' = binding->>'from_field' LIMIT 1) mapped ON true
            LEFT JOIN LATERAL (
                SELECT CASE binding->>'agg'
                    WHEN 'count_distinct' THEN count(DISTINCT raw)::numeric
                    WHEN 'sum' THEN sum(number)
                    WHEN 'avg' THEN avg(number)
                END AS value
                FROM (
                    SELECT raw, CASE WHEN length(btrim(raw)) <= 128 AND btrim(raw) ~ '^[+-]?([0-9]+([.][0-9]*)?|[.][0-9]+)([eE][+-]?[0-9]{{1,3}})?$'
                                THEN btrim(raw)::numeric END AS number
                    FROM (
                        SELECT COALESCE(CASE field->>'map_to'
                            WHEN 'title' THEN e.title WHEN 'status' THEN e.status
                            WHEN 'blocked_reason' THEN e.blocked_reason WHEN 'progress_value' THEN e.progress_value::text
                            WHEN 'note' THEN e.note WHEN 'evidence' THEN e.evidence
                            WHEN 'amount' THEN e.extra->>'amount'
                        END, e.extra->>(field->>'map_to')) AS raw
                        FROM oams.interface_entries e JOIN oams.interfaces version ON version.interface_id = e.interface_id
                        WHERE binding->>'agg' <> 'count' AND version.org_unit_id = current_page.org_unit_id
                          AND version.slug = current_page.slug AND e.status_entry = 'active' AND e.entry_mode = 'live'
                          AND (NULLIF(binding->>'where_status', '') IS NULL OR e.status = binding->>'where_status')
                    ) raw_values
                ) numbers
            ) computed ON true
            WHERE current_page.interface_id = $3::text::uuid AND current_page.org_unit_id = $2::text::uuid
              AND binding->>'mode' = 'emit' AND binding->>'agg' IN ('count', 'count_distinct', 'sum', 'avg')
              AND jsonb_typeof(binding->'metric_key') = 'string' AND btrim(binding->>'metric_key') <> ''
        ), '[]'::jsonb)::text ELSE '[]' END FROM published p CROSS JOIN record_stats totals");
    type PublishedPage = (
        String,
        String,
        bool,
        String,
        String,
        String,
        String,
        String,
        String,
    );
    match sqlx::query_as::<_, PublishedPage>(&query)
        .bind(digest(token))
        .bind(&org)
        .bind(&page)
        .fetch_optional(&pool)
        .await
    {
        Ok(Some((
            name,
            descriptor,
            can_write,
            current,
            member,
            records,
            counts,
            distribution,
            metrics,
        ))) => {
            if !current.eq_ignore_ascii_case(&page) {
                return private(Redirect::to(&format!(
                    "/departments/{org}/{current}?archived=1"
                )));
            }
            let Ok(records) = serde_json::from_str::<Vec<RecentRecord>>(&records) else {
                return private(StatusCode::INTERNAL_SERVER_ERROR);
            };
            let Ok(counts) = serde_json::from_str::<RecordCounts>(&counts) else {
                return private(StatusCode::INTERNAL_SERVER_ERROR);
            };
            let Ok(mut metrics) = serde_json::from_str::<Vec<PageMetric>>(&metrics) else {
                return private(StatusCode::INTERNAL_SERVER_ERROR);
            };
            let can_retract_sql = format!(
                "{HUMAN_MEMBER}{GRANT_CONTEXT}
                 SELECT (EXISTS (SELECT 1 FROM company_admin)
                   OR (EXISTS (SELECT 1 FROM grants WHERE action = 'manage' AND resource IN
                          ('workforce.members', 'workforce.positions', 'workforce.interfaces',
                           'workforce.assignments', 'workforce.org_units', 'workforce.grants')
                          GROUP BY resource HAVING NOT bool_or(effect = 'deny'))
                       AND $2::text::uuid IN (SELECT org_unit_id FROM department_scope)))"
            );
            let can_retract = sqlx::query_scalar::<_, bool>(&can_retract_sql)
                .bind(digest(token))
                .bind(&org)
                .fetch_optional(&pool)
                .await
                .ok()
                .flatten()
                .unwrap_or(false);
            let linkable_items: Vec<(String, String)> = sqlx::query_as(
                "SELECT work_item_id::text, title FROM oams.work_items
                  WHERE org_unit_id = $1::text::uuid
                    AND status IN ('planned', 'in_progress', 'blocked')
                  ORDER BY title",
            )
            .bind(&org)
            .fetch_all(&pool)
            .await
            .unwrap_or_default();
            let Ok(descriptor) = serde_json::from_str::<Value>(&descriptor) else {
                return private(StatusCode::INTERNAL_SERVER_ERROR);
            };
            let bare = bare_page(&descriptor);
            // 铺满页什么都不画；普通页按描述符的 display 开关，不写就照旧全显示。
            let display = if bare {
                Display::bare()
            } else {
                Display::from_descriptor(&descriptor)
            };
            if display.metrics {
                metrics =
                    resolve_display_metrics(&pool, &digest(token), &descriptor, metrics).await;
            }
            let Ok(distribution) = serde_json::from_str::<Vec<StatusGroup>>(&distribution) else {
                return private(StatusCode::INTERNAL_SERVER_ERROR);
            };
            let can_edit = can_write && !editable_field_keys(&descriptor).is_empty();
            let values = load_page_values(&pool, &page, &descriptor).await;
            let lookup_result = match params.get("lookup") {
                Some(query) => load_lookup(&pool, &page, &descriptor, query).await,
                None => String::new(),
            };
            // 查件框的局部刷新：只把结果那一块交回去，整页不动。
            if headers
                .get("hx-request")
                .and_then(|value| value.to_str().ok())
                == Some("true")
            {
                return private(Html(if lookup_result.is_empty() {
                    "<p class=\"wh-empty\">输入单号后在这里看结果。</p>".to_owned()
                } else {
                    lookup_result
                }));
            }
            let prefill =
                |key: &str| escape_text(values.get(key).map(String::as_str).unwrap_or(""));
            let extra_inputs = has_extra_inputs(&descriptor);
            let uses_progress_form =
                can_write && !extra_inputs && progress_form(&descriptor).is_some();
            let generic_form = can_write && !uses_progress_form && has_input_producers(&descriptor);
            let mut form = String::new();
            if uses_progress_form && let Some(fields) = progress_form(&descriptor) {
                form = format!(
                    "<form method=\"post\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><label>标题 <input name=\"{}\" value=\"{}\" required></label><label>状态 <select name=\"{}\">",
                    csrf(token, b"oams:interface-form:v1"),
                    fields.title,
                    prefill(fields.title),
                    fields.status
                );
                let chosen = values.get(fields.status).cloned().unwrap_or_default();
                for status in fields.ordered_options {
                    let text = escape_text(status);
                    let selected = if *status == chosen { " selected" } else { "" };
                    form.push_str(&format!("<option{selected}>{text}</option>"));
                }
                form.push_str(&format!(
                    "</select></label><label>依据 <input name=\"{}\" value=\"{}\" required></label>",
                    fields.evidence,
                    prefill(fields.evidence)
                ));
                if let Some(key) = fields.blocked_reason {
                    form.push_str(&format!(
                        "<label>阻塞原因 <input name=\"{key}\" value=\"{}\"></label>",
                        prefill(key)
                    ));
                }
                if let Some(key) = fields.progress {
                    form.push_str(&format!("<label>完成进度（%） <input name=\"{key}\" type=\"number\" min=\"0\" max=\"100\" step=\"1\" value=\"{}\"></label>", prefill(key)));
                }
                if let Some(key) = fields.note {
                    form.push_str(&format!(
                        "<label>备注 <textarea name=\"{key}\">{}</textarea></label>",
                        prefill(key)
                    ));
                }
                form.push_str("<button>提交</button></form>");
            }
            let path = format!("/departments/{org}/{page}");
            let list_params = find_record_list(&descriptor)
                .map(|node| node["params"].clone())
                .unwrap_or(Value::Null);
            let choices = load_choices(&pool, &org, &descriptor).await;
            let list_data = load_records(
                &pool,
                &page,
                &member,
                &descriptor,
                &ListRequest {
                    params: &params,
                    list_params: &list_params,
                    token,
                    can_retract,
                },
                &choices,
            )
            .await;
            let board = match find_module(&descriptor, "board") {
                Some(node) => load_board(&pool, &page, &descriptor, &node, &choices).await,
                None => None,
            };
            let detail = match find_module(&descriptor, "record_detail") {
                Some(node) => Some(
                    load_detail(
                        &pool,
                        &page,
                        &descriptor,
                        &node,
                        params.get("record").map(String::as_str),
                        &choices,
                    )
                    .await,
                ),
                None => None,
            };
            let show_mine = list_data
                .as_ref()
                .map(|data| data.show_mine)
                .unwrap_or(false);
            let notices = load_notices(&pool, &page, &descriptor, &member, show_mine).await;
            let activities = load_activities(&pool, &page).await;
            let external = external_states(&pool, &page, &descriptor, &params).await;
            let host = headers
                .get("host")
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            let embed_urls: Vec<String> = embed_endpoints(&descriptor, host.as_deref())
                .into_iter()
                .map(|(url, _)| url)
                .collect();
            let embeds = probe_embeds(embed_targets(&descriptor, host.as_deref())).await;
            let embed_tokens =
                super::embed::tokens_for(&pool, &embed_urls, &member, &page, &org).await;
            let context = RenderContext {
                org: &org,
                page: &page,
                token,
                can_write,
                query: params.clone(),
                path: &path,
                tab: &tab,
                metrics: metrics
                    .iter()
                    .rev()
                    .map(|metric| (metric.0.as_str(), metric))
                    .collect(),
                nav_counter: Cell::new(0),
                statuses: status_rows(&descriptor, &distribution, false),
                sample: false,
                records: list_data,
                board,
                detail,
                descriptor: Some(&descriptor),
                values,
                notices,
                host,
                choices,
                form_active: generic_form,
                uid: Cell::new(0),
                seen: RefCell::new(HashSet::new()),
                lookup_result,
                activities,
                embeds,
                external,
                embed_tokens,
                embed_member: member.clone(),
                embed_org: org.clone(),
                embed_page: page.clone(),
            };
            let modules = render_modules(
                descriptor["modules"].as_array().map_or(&[], Vec::as_slice),
                &form,
                0,
                false,
                &context,
            );
            let modules = if generic_form {
                let extra = unshown_fields(&context);
                format!(
                    "<form method=\"post\" action=\"{path}\"><input type=\"hidden\" name=\"csrf\" value=\"{}\">{modules}{extra}<button class=\"wh-btn\" type=\"submit\">提交</button></form>",
                    csrf(token, b"oams:interface-form:v1")
                )
            } else {
                modules
            };
            let uploaded = params.get("uploaded").map(String::as_str) == Some("1");
            let upload_error = params.get("upload_error").map(String::as_str).unwrap_or("");
            let notice = if uploaded {
                "<p role=\"status\">凭证已上传</p>"
            } else if upload_error == "large" {
                "<p role=\"status\">凭证超过 8 MB，未上传</p>"
            } else if upload_error == "type" {
                "<p role=\"status\">只收 PNG/JPG/WebP 图片或 PDF</p>"
            } else if upload_error == "empty" {
                "<p role=\"status\">没有选择文件</p>"
            } else if saved == "1" {
                "<p role=\"status\">已保存 1 条记录</p>"
            } else if saved == "retracted" {
                "<p role=\"status\">这条记录已撤回：它不再计入部门数字，记录本身还留着，审计里能查到谁在什么时候撤的。</p>"
            } else if saved == "linked" {
                "<p role=\"status\">工作项关联已保存。</p>"
            } else if saved == "edited" {
                "<p role=\"status\">记录已保存，版本号已 +1。</p>"
            } else if params.get("error").map(String::as_str) == Some("edit-conflict") {
                "<p role=\"status\">记录已被其他人修改，请刷新后重试。</p>"
            } else if matches!(
                params.get("error").map(String::as_str),
                Some(
                    "edit-nochange"
                        | "edit-required"
                        | "edit-invalid"
                        | "edit-reason"
                        | "edit-closed"
                )
            ) {
                "<p role=\"status\">没有保存：请检查修改原因、字段值，或确认页面仍开放修改。</p>"
            } else if archived == "1" {
                "<p role=\"status\">已打开当前发布版本</p>"
            } else {
                ""
            };
            let tabs = shell_tabs(&pool, token, &org, &page).await;
            let actions: Vec<(String, String)> = if can_write {
                vec![(format!("/departments/{org}/new"), "＋ 新页面".to_owned())]
            } else {
                Vec::new()
            };
            let views = if display.views {
                saved_views(&pool, &token, &page, &path, &params).await
            } else {
                String::new()
            };
            let caps = super::shell::caps(&pool, token).await;
            let rails =
                super::shell::main_rails(&pool, token, &format!("/departments/{org}")).await;
            let summary = if display.summary {
                counts.render()
            } else {
                String::new()
            };
            let metric_sections = if display.metrics {
                render_metrics(&metrics)
            } else {
                String::new()
            };
            let recent = if display.recent {
                render_recent_records(
                    &records,
                    &descriptor,
                    token,
                    &org,
                    &page,
                    Some(tab.as_str()),
                    can_retract,
                    can_write,
                    can_edit,
                    &linkable_items,
                )
            } else {
                String::new()
            };
            // 铺满页：外壳照旧，内容区只有那一块嵌入系统，页名、视图筛选与三段统计都不画。
            let content = if bare {
                format!(
                    "<div class=\"card is-bare\"><div class=\"wh-interface\"><div class=\"wh-interface-body\">{modules}</div></div></div>"
                )
            } else {
                format!(
                    "<h1>{}</h1>{notice}{views}<div class=\"wh-interface\"><div class=\"wh-interface-body\">{modules}</div></div>{summary}{metric_sections}{recent}",
                    escape_text(&name),
                )
            };
            let html = if bare {
                super::shell::page_caps_bare(&name, &rails, &tabs, &actions, &content, &caps)
            } else {
                super::shell::page_caps(&name, &rails, &tabs, &actions, &content, &caps)
            };
            private(Html(html))
        }
        Ok(None) => private(StatusCode::NOT_FOUND),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

#[derive(Deserialize)]
struct PageMetric(String, String, String, Option<String>);
/// 跨部门只读汇总：把 `dept.<部门代码>.<指标键>` 的 display 绑定解析成来源页算出的值。
/// 只算调用方有权看的部门；来源页不存在或无权看时留空，页面显示「—」。
async fn resolve_display_metrics(
    pool: &PgPool,
    token_digest: &[u8],
    descriptor: &Value,
    mut metrics: Vec<PageMetric>,
) -> Vec<PageMetric> {
    let bindings: Vec<(String, String)> = descriptor["metrics"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|binding| binding["mode"] == "display")
        .filter_map(|binding| {
            let key = binding["metric_key"].as_str()?.trim().to_owned();
            (!key.is_empty() && !metrics.iter().any(|metric| metric.0 == key))
                .then_some((key, binding["label"].as_str().unwrap_or("").to_owned()))
        })
        .collect();
    for (key, fallback_label) in bindings {
        let mut parts = key.split('.');
        if parts.next() != Some("dept") {
            continue;
        }
        let Some(code) = parts.next().filter(|code| !code.is_empty()) else {
            continue;
        };
        let Some(name) = parts.next().filter(|name| !name.is_empty()) else {
            continue;
        };
        let source_sql = format!(
            "{HUMAN_MEMBER}{GRANT_CONTEXT}
             SELECT i.interface_id::text, i.descriptor::text
               FROM oams.interfaces i JOIN oams.org_units o USING (org_unit_id) CROSS JOIN member
              WHERE i.status = 'active'
                AND (EXISTS (SELECT 1 FROM company_admin)
                     OR i.org_unit_id IN (SELECT org_unit_id FROM department_scope))
                AND EXISTS (SELECT 1 FROM jsonb_array_elements(
                      CASE WHEN jsonb_typeof(i.descriptor->'metrics') = 'array'
                           THEN i.descriptor->'metrics' ELSE '[]'::jsonb END) b
                     WHERE b->>'metric_key' = $3 AND b->>'mode' = 'emit')
              ORDER BY (o.org_code = $2) DESC, i.updated_at DESC LIMIT 1"
        );
        let Ok(Some((interface_id, source_descriptor))) =
            sqlx::query_as::<_, (String, String)>(&source_sql)
                .bind(token_digest)
                .bind(code)
                .bind(&key)
                .fetch_optional(pool)
                .await
        else {
            metrics.push(PageMetric(
                key,
                fallback_label,
                String::new(),
                Some("—".to_owned()),
            ));
            continue;
        };
        let source: Value = serde_json::from_str(&source_descriptor).unwrap_or(Value::Null);
        let Some(binding) = source["metrics"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|binding| {
                binding["mode"] == "emit" && binding["metric_key"].as_str() == Some(key.as_str())
            })
        else {
            metrics.push(PageMetric(
                key,
                fallback_label,
                String::new(),
                Some("—".to_owned()),
            ));
            continue;
        };
        let field_key = binding["from_field"].as_str().unwrap_or_default();
        let field = source["fields"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|field| field["key"].as_str() == Some(field_key));
        let label = (!fallback_label.trim().is_empty())
            .then_some(fallback_label.trim().to_owned())
            .or_else(|| {
                binding["label"]
                    .as_str()
                    .filter(|label| !label.trim().is_empty())
                    .map(str::to_owned)
            })
            .or_else(|| {
                field
                    .and_then(|field| field["label"].as_str())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| name.to_owned());
        let unit = binding["unit"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_owned();
        let agg = binding["agg"].as_str().unwrap_or("count");
        let expr = match field
            .and_then(|field| field["map_to"].as_str())
            .unwrap_or("")
        {
            "title" => "e.title",
            "status" => "COALESCE(e.extra->>$4, e.status)",
            "blocked_reason" => "e.blocked_reason",
            "note" => "e.note",
            "evidence" => "e.evidence",
            "progress_value" => "e.progress_value::text",
            _ => "e.extra->>$4",
        };
        let aggregate = match agg {
            "count_distinct" => "count(DISTINCT raw)::numeric",
            "sum" => "sum(num)",
            "avg" => "avg(num)",
            _ => "count(*)::numeric",
        };
        let value_sql = format!(
            "{HUMAN_MEMBER}
             SELECT ({aggregate})::text FROM (
                 SELECT {expr} AS raw,
                        CASE WHEN length(btrim({expr})) <= 128
                                  AND btrim({expr}) ~ '^[+-]?([0-9]+([.][0-9]*)?|[.][0-9]+)([eE][+-]?[0-9]{{1,3}})?$'
                             THEN btrim({expr})::numeric END AS num
                   FROM oams.interface_entries e
                  WHERE e.interface_id = $2::text::uuid
                    AND e.status_entry = 'active' AND e.entry_mode = 'live'
                    AND ($3::text IS NULL OR e.status = $3)
             ) s"
        );
        let status = binding["where_status"]
            .as_str()
            .filter(|status| !status.is_empty());
        let value = sqlx::query_scalar::<_, Option<String>>(&value_sql)
            .bind(token_digest)
            .bind(&interface_id)
            .bind(status)
            .bind(field_key)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()
            .flatten();
        metrics.push(PageMetric(key, label, unit, value));
    }
    metrics
}

fn render_metrics(metrics: &[PageMetric]) -> String {
    if metrics.is_empty() {
        return String::new();
    }
    let mut html = String::from("<section><h2>页面指标</h2><dl>");
    for PageMetric(metric_key, label, unit, value) in metrics {
        let suffix = if unit.is_empty() || value.is_none() {
            String::new()
        } else {
            format!(" {}", escape_text(unit))
        };
        let value = match value.as_deref() {
            Some(raw) => escape_text(&format!("{}{suffix}", format_metric_value(metric_key, raw))),
            None => "<span class=\"wh-num-empty\">暂无记录</span>".to_owned(),
        };
        html.push_str(&format!(
            "<dt>{}</dt><dd>{}</dd>",
            escape_text(label),
            value
        ));
    }
    html.push_str("</dl></section>");
    html
}

#[derive(Deserialize)]
struct RecordCounts {
    counted: u64,
    counted_unlinked: u64,
    draft: u64,
    retracted: u64,
}

impl RecordCounts {
    fn render(&self) -> String {
        format!(
            "<section><h2>部门记录汇总</h2><dl><dt>正式记录</dt><dd>{}</dd><dt>其中未关联工作项</dt><dd>{}</dd><dt>草稿</dt><dd>{}</dd><dt>已撤回</dt><dd>{}</dd></dl></section>",
            self.counted + self.counted_unlinked,
            self.counted_unlinked,
            self.draft,
            self.retracted,
        )
    }
}

#[derive(Deserialize)]
struct RecentRecord {
    entry_id: Option<String>,
    work_item_id: Option<String>,
    title: Option<String>,
    status: Option<String>,
    evidence: Option<String>,
    blocked_reason: Option<String>,
    progress_value: Option<i32>,
    note: Option<String>,
}

fn row_actions(descriptor: &Value, word: &str) -> Vec<(String, String)> {
    descriptor["actions"]
        .as_array()
        .map(|actions| {
            actions
                .iter()
                .filter(|action| {
                    action["from"]
                        .as_array()
                        .map(|from| from.iter().any(|state| state.as_str() == Some(word)))
                        .unwrap_or(false)
                })
                .filter_map(|action| {
                    let key = action["key"].as_str()?.to_owned();
                    let label = action
                        .get("label")
                        .and_then(Value::as_str)
                        .unwrap_or(&key)
                        .to_owned();
                    Some((key, label))
                })
                .collect()
        })
        .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
fn render_recent_records(
    records: &[RecentRecord],
    descriptor: &Value,
    token: &str,
    org: &str,
    page: &str,
    tab: Option<&str>,
    can_retract: bool,
    can_link: bool,
    can_edit: bool,
    work_items: &[(String, String)],
) -> String {
    if records.is_empty() {
        return "<section><h2>最近记录</h2><p>暂无正式记录</p></section>".into();
    }
    let token = csrf(token, ENTRY_ACTION_PURPOSE);
    let mut next = format!("/departments/{org}/{page}");
    if let Some(tab) = tab.filter(|tab| !tab.is_empty()) {
        next = format!("{next}?tab={tab}");
    }
    let mut html = String::from(
        "<section><h2>最近记录</h2><table><thead><tr><th scope=\"col\">标题</th><th scope=\"col\">状态</th><th scope=\"col\">依据</th><th scope=\"col\">操作</th></tr></thead><tbody>",
    );
    for record in records {
        html.push_str("<tr>");
        html.push_str("<td>");
        html.push_str(&escape_text(record.title.as_deref().unwrap_or("—")));
        html.push_str("</td><td>");
        html.push_str(&escape_text(record.status.as_deref().unwrap_or("—")));
        if let Some(progress) = record.progress_value {
            html.push_str(&format!("<br>完成进度：{progress}%"));
        }
        if let Some(reason) = record
            .blocked_reason
            .as_deref()
            .filter(|reason| !reason.is_empty())
        {
            html.push_str("<br>阻塞原因：");
            html.push_str(&escape_text(reason));
        }
        html.push_str("</td><td>");
        html.push_str(&escape_text(record.evidence.as_deref().unwrap_or("—")));
        if let Some(note) = record.note.as_deref().filter(|note| !note.is_empty()) {
            html.push_str("<br>备注：");
            html.push_str(&escape_text(note));
        }
        html.push_str("</td><td>");
        let word = record.status.as_deref().unwrap_or("");
        let mut buttons = String::new();
        for (key, label) in row_actions(descriptor, word) {
            let href = format!(
                "/departments/{org}/{page}/entries/{}/transition?next={}",
                record.entry_id.as_deref().unwrap_or(""),
                url::form_urlencoded::byte_serialize(next.as_bytes()).collect::<String>()
            );
            buttons.push_str(&format!(
                "<form method=\"post\" action=\"{href}\"><input type=\"hidden\" name=\"csrf\" value=\"{token}\"><input type=\"hidden\" name=\"action\" value=\"{key}\"><button class=\"wh-btn-sm\" type=\"submit\">{}</button></form>",
                escape_text(&label)
            ));
        }
        if can_retract {
            buttons.push_str(&format!(
                "<form method=\"post\" action=\"/departments/{org}/{page}/entries/{}/retract\" class=\"wh-inline\" onsubmit=\"return confirm('撤回后这条记录会退出部门汇总，但记录本身和审计会保留。确定撤回？')\"><input type=\"hidden\" name=\"csrf\" value=\"{token}\"><input name=\"reason\" maxlength=\"120\" placeholder=\"撤回原因（可留空）\" aria-label=\"撤回原因\"><button class=\"wh-btn-sm\" type=\"submit\">撤回这条</button></form>",
                record.entry_id.as_deref().unwrap_or("")
            ));
        }
        if can_edit && record.entry_id.is_some() {
            buttons.push_str(&format!(
                "<a class=\"wh-btn-sm\" href=\"/departments/{org}/{page}/entries/{}/edit\">编辑</a>",
                record.entry_id.as_deref().unwrap_or("")
            ));
        }
        if can_link && record.entry_id.is_some() {
            let current = record.work_item_id.as_deref().unwrap_or("");
            let mut options = String::from("<option value=\"\">— 不关联 —</option>");
            for (id, title) in work_items {
                options.push_str(&format!(
                    "<option value=\"{}\"{}>{}</option>",
                    escape_text(id),
                    if id == current { " selected" } else { "" },
                    escape_text(title)
                ));
            }
            buttons.push_str(&format!(
                "<form method=\"post\" action=\"/departments/{org}/{page}/entries/{}/link\" class=\"wh-inline\"><input type=\"hidden\" name=\"csrf\" value=\"{token}\"><select name=\"work_item_id\" aria-label=\"关联到工作项\">{options}</select><button class=\"wh-btn-sm\" type=\"submit\">保存关联</button></form>",
                record.entry_id.as_deref().unwrap_or("")
            ));
        }
        html.push_str(&if buttons.is_empty() {
            "—".into()
        } else {
            buttons
        });
        html.push_str("</td></tr>");
    }
    html.push_str("</tbody></table></section>");
    html
}

struct ProgressForm<'a> {
    title: &'a str,
    status: &'a str,
    evidence: &'a str,
    blocked_reason: Option<&'a str>,
    progress: Option<&'a str>,
    note: Option<&'a str>,
    options: &'a serde_json::Map<String, Value>,
    ordered_options: Vec<&'a str>,
}

fn progress_form(descriptor: &Value) -> Option<ProgressForm<'_>> {
    // 只接管已有定义中这个可验证的子集，其余页面继续由 Python 渲染和写入。
    let fields = descriptor.get("fields")?.as_array()?;
    if descriptor.get("schema_version")?.as_str()? != "0.2" {
        return None;
    }
    if progress_count(descriptor.get("modules")?, 0)? != 1 {
        return None;
    }
    let mut mapped = HashMap::new();
    let mut keys = HashSet::new();
    for field in fields {
        let key = field.get("key")?.as_str()?;
        let target = field.get("map_to")?.as_str()?;
        if key.is_empty()
            || key == "csrf"
            || !key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            || !keys.insert(key)
            || !matches!(
                (target, field.get("type")?.as_str()?),
                ("title" | "evidence" | "blocked_reason" | "note", "text")
                    | ("status", "enum")
                    | ("progress_value", "number" | "percent")
            )
            || mapped.insert(target, field).is_some()
        {
            return None;
        }
    }
    let key = |target| mapped.get(target).and_then(|field| field["key"].as_str());
    let blocked_reason = key("blocked_reason");
    let options = descriptor.get("status_map")?.as_object()?;
    let field = mapped.get("status")?;
    let declared = field.get("options")?.as_array()?;
    let mut seen = HashSet::new();
    let ordered_options = declared
        .iter()
        .filter_map(Value::as_str)
        .filter(|label| options.contains_key(*label) && seen.insert(*label))
        .collect();
    if options.is_empty()
        || !options.iter().all(|(label, target)| {
            declared.iter().any(|value| value == label.as_str())
                && (matches!(target.as_str(), Some("planned" | "in_progress" | "done"))
                    || (blocked_reason.is_some() && target.as_str() == Some("blocked")))
        })
    {
        return None;
    }
    Some(ProgressForm {
        title: key("title")?,
        status: key("status")?,
        evidence: key("evidence")?,
        blocked_reason,
        progress: key("progress_value"),
        note: key("note"),
        options,
        ordered_options,
    })
}

fn progress_count(modules: &Value, depth: usize) -> Option<usize> {
    if depth >= 8 {
        return None;
    }
    modules.as_array()?.iter().try_fold(0, |count, module| {
        let children = module
            .get("children")
            .filter(|children| !children.is_null());
        match module["type"].as_str()? {
            "card" | "columns" | "rows" | "grid" | "tabs" | "page_nav" => {
                Some(count + progress_count(children?, depth + 1)?)
            }
            kind if children.is_none_or(|values| values.as_array().is_some_and(Vec::is_empty)) => {
                match kind {
                    "progress_row" => Some(count + 1),
                    "note_block" | "divider" | "spacer" | "steps" | "metric_card"
                    | "metric_grid" | "status_chart" | "flow_strip" => Some(count),
                    _ => None,
                }
            }
            _ => None,
        }
    })
}

#[derive(Default)]
struct RenderContext<'a> {
    path: &'a str,
    tab: &'a str,
    org: &'a str,
    page: &'a str,
    token: &'a str,
    can_write: bool,
    query: HashMap<String, String>,
    metrics: HashMap<&'a str, &'a PageMetric>,
    nav_counter: Cell<usize>,
    statuses: Vec<StatusRow>,
    sample: bool,
    records: Option<RecordData>,
    board: Option<BoardData>,
    detail: Option<DetailState>,
    descriptor: Option<&'a Value>,
    values: HashMap<String, String>,
    notices: Vec<NoticeData>,
    host: Option<String>,
    choices: FieldChoices,
    form_active: bool,
    uid: Cell<usize>,
    seen: RefCell<HashSet<String>>,
    lookup_result: String,
    activities: Vec<(String, String, String)>,
    embeds: HashMap<String, bool>,
    external: HashMap<String, Value>,
    embed_tokens: HashMap<String, String>,
    embed_member: String,
    embed_org: String,
    embed_page: String,
}

type StatusGroup = (Option<String>, Option<String>, u64);

struct StatusRow {
    label: String,
    standard: String,
    count: u64,
}

fn status_rows(descriptor: &Value, groups: &[StatusGroup], sample: bool) -> Vec<StatusRow> {
    let Some(mapping) = descriptor["status_map"].as_object() else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    let mut indexes = HashMap::new();
    let mut by_standard = HashMap::new();
    let enum_options = descriptor["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|field| field["map_to"] == "status")
        .and_then(|field| field["options"].as_array());
    let ordered_words = enum_options
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .chain(mapping.keys().map(String::as_str));
    for word in ordered_words {
        let Some(standard) = mapping.get(word).and_then(Value::as_str) else {
            continue;
        };
        if indexes.contains_key(word) {
            continue;
        }
        let index = rows.len();
        indexes.insert(word, index);
        by_standard
            .entry(standard)
            .and_modify(|entry| *entry = None)
            .or_insert(Some(index));
        rows.push(StatusRow {
            label: word.to_owned(),
            standard: standard.to_owned(),
            count: if sample { 12 + index as u64 * 7 } else { 0 },
        });
    }
    for (standard, word, count) in groups {
        let index = word
            .as_deref()
            .and_then(|word| indexes.get(word).copied())
            .or_else(|| by_standard.get(standard.as_deref()?).copied().flatten());
        if let Some(index) = index {
            rows[index].count += count;
        }
    }
    rows
}

fn render_status_chart(params: &Value, context: &RenderContext<'_>) -> String {
    let mut html = String::from(
        "<section class=\"wh-m wh-display wh-status-chart\" data-type=\"status_chart\">",
    );
    if let Some(title) = params["title"].as_str().filter(|title| !title.is_empty()) {
        html.push_str(&format!(
            "<h4 class=\"wh-module-title\">{}</h4>",
            escape_text(title)
        ));
    }
    if context.sample {
        html.push_str("<p class=\"wh-meta\">示例数据</p>");
    }
    let total: u64 = context.statuses.iter().map(|row| row.count).sum();
    if total == 0 {
        html.push_str("<p class=\"wh-empty\">还没有状态数据。</p>");
    } else {
        for row in &context.statuses {
            let tone = match row.standard.as_str() {
                "planned" => "planned",
                "in_progress" => "in_progress",
                "blocked" => "blocked",
                "done" => "done",
                _ => "plain",
            };
            let bucket = (row.count as f64 / total as f64 * 10.0).round() as u8 * 10;
            html.push_str(&format!("<div class=\"wh-status-row\"><span class=\"wh-status-label\">{}</span><span class=\"wh-track\"><span class=\"wh-fill wh-fill-{tone} wh-bar-p{bucket}\"></span></span><span class=\"wh-status-value\">{}</span></div>", escape_text(&row.label), row.count));
        }
    }
    html.push_str("</section>");
    html
}

fn render_modules(
    nodes: &[Value],
    form: &str,
    depth: usize,
    cells: bool,
    context: &RenderContext<'_>,
) -> String {
    if depth >= 8 {
        return String::new();
    }
    let mut nodes: Vec<_> = nodes.iter().collect();
    if depth == 0 {
        nodes.sort_by_key(|node| node["order"].as_i64().unwrap_or_default());
    }
    let mut rendered: Vec<_> = nodes.into_iter().filter_map(|node| {
        let kind = node["type"].as_str()?;
        let params = &node["params"];
        let html = match kind {
            "progress_row" if !form.is_empty() => format!("<section class=\"wh-m\" data-type=\"progress_row\">{form}</section>"),
            "note_block" => {
                let text = params["text"].as_str().filter(|text| !text.is_empty())?;
                format!("<section class=\"wh-m wh-display wh-note-block\" data-type=\"note_block\"><p class=\"wh-note-text\">{}</p></section>", escape_text(text))
            }
            "divider" => {
                if let Some(label) = params["label"].as_str().filter(|label| !label.is_empty()) {
                    format!("<div class=\"wh-m wh-container wh-divider wh-divider-titled\" data-type=\"divider\"><span class=\"wh-divider-label\">{}</span></div>", escape_text(label))
                } else {
                    "<div class=\"wh-m wh-container wh-divider\" data-type=\"divider\"><hr class=\"wh-hr\"></div>".into()
                }
            }
            "spacer" => {
                let size = params["size"].as_str().filter(|s| matches!(*s, "sm" | "md" | "lg")).unwrap_or("md");
                format!("<div class=\"wh-m wh-container wh-spacer wh-spacer-{size}\" data-type=\"spacer\" aria-hidden=\"true\"></div>")
            }
            "card" | "rows" | "columns" | "grid" => {
                let children = render_modules(node["children"].as_array()?, form, depth + 1, matches!(kind, "columns" | "grid"), context);
                if children.is_empty() { return None; }
                let gap = params["gap"].as_str().filter(|s| matches!(*s, "none" | "sm" | "md" | "lg")).unwrap_or("md");
                if kind == "card" {
                    let title = params["title"].as_str().filter(|title| !title.is_empty())
                        .map(|title| format!("<h3 class=\"wh-card-title\">{}</h3>", escape_text(title))).unwrap_or_default();
                    format!("<section class=\"wh-m wh-container wh-card\" data-type=\"card\">{title}<div class=\"wh-card-body\">{children}</div></section>")
                } else {
                    let columns = if kind == "rows" { String::new() } else {
                        let default = if kind == "columns" { 2 } else { 3 };
                        let n = params["columns"].as_u64().filter(|n| (1..=6).contains(n)).unwrap_or(default);
                        format!(" wh-columns-{n}")
                    };
                    format!("<div class=\"wh-m wh-container wh-{kind}{columns} wh-gap-{gap}\" data-type=\"{kind}\">{children}</div>")
                }
            }
            "record_list" if context.records.is_some() => {
                render_record_list(context.records.as_ref().unwrap(), params, context)
            }
            "record_table" if context.records.is_some() => {
                render_record_table(context.records.as_ref().unwrap(), params, context)
            }
            "record_list" if context.sample => render_empty_record_list(params),
            "record_table" if context.sample => render_empty_record_table(params),
            "board" if context.board.is_some() => {
                render_board(params, context.board.as_ref().unwrap(), context)
            }
            "board" if context.sample => {
                let board = context.descriptor.map_or(
                    BoardData {
                        columns: Vec::new(),
                        total: 0,
                        limit: BOARD_LIMIT,
                        truncated: false,
                    },
                    |descriptor| sample_board(descriptor, params),
                );
                render_board(params, &board, context)
            }
            "record_detail" if context.detail.is_some() => {
                render_record_detail(params, context.detail.as_ref().unwrap(), context)
            }
            "record_detail" if context.sample => {
                render_record_detail(params, &DetailState::Empty, context)
            }
            "notice_rule" => {
                // 同一页有几块提醒时按 key 取自己那一块；只有一块时不用给 key。
                let notice = match node["key"].as_str() {
                    Some(key) => context
                        .notices
                        .iter()
                        .find(|notice| notice.key.as_deref() == Some(key)),
                    None => context.notices.first(),
                };
                match notice {
                    Some(notice) => render_notice(params, notice, context),
                    // 预览没有库可查：画一条形状，数量写「若干」。
                    None if context.sample => render_sample_notice(params),
                    None => return None,
                }
            }
            "sub_list" => render_sub_list(params, context),
            "table" => render_table_module(params, context),
            "timeline" => render_timeline(params, context),
            "rank_list" => render_rank_list(params, context),
            "embed_frame" => render_embed(params, context),
            "image_block" => render_image_block(params, context),
            "evidence_gallery" => render_evidence_gallery(params, context),
            "lookup_box" => render_lookup_box(params, context),
            "external_lookup" => render_external_lookup(node, context),
            "activity_feed" => render_activity_feed(params, context),
            "blocker_list" => render_blocker_list(params, context),
            "metric_input" => render_metric_input(params, context),
            "tabs" => render_tabs(node, form, depth + 1, context)?,
            "page_nav" => render_page_nav(node, form, depth + 1, context)?,
            "steps" => render_steps(params)?,
            "metric_card" | "metric_grid" => render_metric_module(kind, params, context)?,
            "status_chart" => render_status_chart(params, context),
            "flow_strip" => render_flow_strip(params, context),
            _ => return None,
        };
        Some((kind, html))
    }).collect();
    if depth > 0 {
        while rendered.last().is_some_and(|(kind, _)| *kind == "spacer") {
            rendered.pop();
        }
        let start = rendered
            .iter()
            .take_while(|(kind, _)| *kind == "spacer")
            .count();
        rendered.drain(..start);
    }
    rendered
        .into_iter()
        .map(|(_, html)| {
            if cells {
                format!("<div class=\"wh-cell\">{html}</div>")
            } else {
                html
            }
        })
        .collect()
}

fn render_metric_module(kind: &str, params: &Value, context: &RenderContext<'_>) -> Option<String> {
    let metric_content = |key| {
        let PageMetric(_, label, unit, value) = context.metrics.get(key)?;
        let unit = if unit.is_empty() || value.is_none() {
            String::new()
        } else {
            format!(
                "<span class=\"wh-metric-unit\">{}</span>",
                escape_text(unit)
            )
        };
        let shown = match value.as_deref() {
            Some(raw) => format_metric_value(key, raw),
            None => "—".to_owned(),
        };
        Some(format!(
            "<span class=\"wh-metric-label\">{}</span><span class=\"wh-metric-line\"><span class=\"wh-metric-value\">{}</span>{unit}</span>",
            escape_text(label),
            escape_text(&shown)
        ))
    };
    if kind == "metric_card" {
        let key = params["metric_key"].as_str()?;
        let content = metric_content(key)?;
        let span = params["span"].as_i64().unwrap_or(1).clamp(1, 4);
        return Some(format!(
            "<article class=\"wh-m wh-display wh-metric-card wh-span-{span}\" data-type=\"metric_card\" data-metric=\"{}\">{content}</article>",
            escape_text(key)
        ));
    }
    let mut cells = String::new();
    for key in params["metric_keys"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
    {
        if let Some(content) = metric_content(key) {
            cells.push_str(&format!(
                "<div class=\"wh-metric-cell\" data-metric=\"{}\">{content}</div>",
                escape_text(key)
            ));
        }
    }
    let columns = params["columns"]
        .as_i64()
        .filter(|n| (1..=6).contains(n))
        .unwrap_or(3);
    Some(format!(
        "<section class=\"wh-m wh-display wh-metric-grid wh-columns-{columns} wh-gap-md\" data-type=\"metric_grid\">{cells}</section>"
    ))
}

fn render_flow_strip(params: &Value, context: &RenderContext<'_>) -> String {
    let labels = params["labels"].as_array().map_or(&[][..], Vec::as_slice);
    let keys = params["metrics"].as_array().map_or(&[][..], Vec::as_slice);
    let stages = labels.len().max(keys.len());
    let mut html =
        String::from("<section class=\"wh-m wh-display wh-flow-strip\" data-type=\"flow_strip\">");
    if let Some(title) = params["title"].as_str().filter(|title| !title.is_empty()) {
        html.push_str(&format!(
            "<h4 class=\"wh-module-title\">{}</h4>",
            escape_text(title)
        ));
    }
    if stages == 0 {
        html.push_str("<p class=\"wh-empty\">还没有绑定流程指标。</p>");
    }
    for index in 0..stages {
        if index > 0 {
            html.push_str("<svg class=\"wh-icon wh-icon-arrow\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\"><path d=\"M5 12h14\"/><path d=\"m12 5 7 7-7 7\"/></svg>");
        }
        let key = keys
            .get(index)
            .and_then(Value::as_str)
            .filter(|key| !key.is_empty());
        let metric = key.and_then(|key| context.metrics.get(key));
        let label = labels
            .get(index)
            .and_then(Value::as_str)
            .or_else(|| metric.map(|metric| metric.1.as_str()))
            .unwrap_or_default();
        let value = metric.and_then(|metric| metric.3.as_deref());
        let unit = metric
            .filter(|_| value.is_some())
            .map(|metric| metric.2.as_str())
            .unwrap_or_default();
        let attribute = key
            .map(|key| format!(" data-metric=\"{}\"", escape_text(key)))
            .unwrap_or_default();
        let suffix = if unit.is_empty() {
            String::new()
        } else {
            format!(" {}", escape_text(unit))
        };
        html.push_str(&format!("<span class=\"wh-stage\"{attribute}><span class=\"wh-stage-label\">{}</span><span class=\"wh-stage-value\">{}{suffix}</span></span>", escape_text(label), escape_text(value.unwrap_or("—"))));
    }
    html.push_str("</section>");
    html
}

fn render_steps(params: &Value) -> Option<String> {
    let labels = params["steps"]
        .as_array()
        .filter(|labels| !labels.is_empty())?;
    let current = params["current"]
        .as_i64()
        .unwrap_or(1)
        .clamp(1, labels.len() as i64) as usize;
    let mut html = String::from(
        "<section class=\"wh-m wh-display\" data-type=\"steps\"><ol class=\"wh-steps\">",
    );
    for (index, label) in labels.iter().enumerate() {
        let (state, attribute) = match (index + 1).cmp(&current) {
            std::cmp::Ordering::Less => ("done", ""),
            std::cmp::Ordering::Equal => ("current", " aria-current=\"step\""),
            std::cmp::Ordering::Greater => ("todo", ""),
        };
        html.push_str(&format!("<li class=\"wh-step is-{state}\"{attribute}><span class=\"wh-step-dot\" aria-hidden=\"true\"></span><span class=\"wh-step-name\">{}</span></li>", escape_text(label.as_str().unwrap_or_default())));
    }
    html.push_str("</ol></section>");
    Some(html)
}

fn render_page_nav(
    node: &Value,
    form: &str,
    depth: usize,
    context: &RenderContext<'_>,
) -> Option<String> {
    let number = context.nav_counter.get() + 1;
    context.nav_counter.set(number);
    let mut links = String::new();
    let mut panes = String::new();
    for (index, child) in node["children"].as_array()?.iter().enumerate() {
        if child["type"] != "card" {
            continue;
        }
        let html = render_modules(std::slice::from_ref(child), form, depth, false, context);
        if html.is_empty() {
            continue;
        }
        let id = format!("pn-{number}-{}", index + 1);
        let title = escape_text(child["params"]["title"].as_str().unwrap_or_default());
        links.push_str(&format!(
            "<a class=\"wh-pagenav-item\" href=\"#{id}\">{title}</a>"
        ));
        panes.push_str(&format!(
            "<div class=\"wh-pagenav-pane\" id=\"{id}\">{html}</div>"
        ));
    }
    if panes.is_empty() {
        return None;
    }
    Some(format!(
        "<div class=\"wh-m wh-container wh-pagenav\" data-type=\"page_nav\"><nav class=\"wh-pagenav-items\" aria-label=\"本页导航\">{links}</nav><div class=\"wh-pagenav-panes\">{panes}</div></div>"
    ))
}

fn render_tabs(
    node: &Value,
    form: &str,
    depth: usize,
    context: &RenderContext<'_>,
) -> Option<String> {
    let labels = node["params"]["labels"].as_array()?;
    let children = node["children"].as_array()?;
    if children.is_empty() || labels.is_empty() {
        return None;
    }
    let keys: Vec<_> = (0..labels.len())
        .map(|index| {
            node["params"]["keys"][index]
                .as_str()
                .map(str::trim)
                .filter(|key| !key.is_empty())
                .map_or_else(|| (index + 1).to_string(), str::to_owned)
        })
        .collect();
    let path = context.path;
    let tab = context.tab.trim();
    let active = keys
        .iter()
        .position(|key| key == tab)
        .or_else(|| {
            let index = tab.parse::<usize>().ok()?.checked_sub(1)?;
            (index < labels.len()).then_some(index)
        })
        .unwrap_or_default();
    let pane = children.get(active).map_or_else(String::new, |child| {
        render_modules(std::slice::from_ref(child), form, depth, false, context)
    });
    if pane.is_empty() && labels.len() == 1 {
        return None;
    }
    let mut html = String::from("<div class=\"wh-m wh-container wh-tabs\" data-type=\"tabs\">");
    if labels.len() > 1 {
        html.push_str("<nav class=\"wh-tabbar\" aria-label=\"子页\">");
        for (index, (label, key)) in labels.iter().zip(&keys).enumerate() {
            let label = escape_text(label.as_str().unwrap_or_default());
            if index == active {
                html.push_str(&format!(
                    "<span class=\"wh-tab is-on\" aria-current=\"page\">{label}</span>"
                ));
            } else {
                if path.is_empty() {
                    html.push_str(&format!("<span class=\"wh-tab\">{label}</span>"));
                    continue;
                }
                let suffix = if index == 0 {
                    String::new()
                } else {
                    format!(
                        "?{}",
                        url::form_urlencoded::Serializer::new(String::new())
                            .append_pair("tab", key)
                            .finish()
                    )
                };
                html.push_str(&format!(
                    "<a class=\"wh-tab\" href=\"{path}{suffix}\">{label}</a>"
                ));
            }
        }
        html.push_str("</nav>");
    }
    if !pane.is_empty() {
        html.push_str(&format!("<div class=\"wh-tabpanel\">{pane}</div>"));
    }
    html.push_str("</div>");
    Some(html)
}

/// 审核预览用的真实表单：控件形状与录入一致，值只放示例占位符。
pub(super) fn preview_fields(descriptor: &Value) -> String {
    let Some(fields) = descriptor["fields"]
        .as_array()
        .filter(|fields| !fields.is_empty())
    else {
        return String::new();
    };
    let mut html = String::from(
        "<fieldset class=\"wh-preview-form\" disabled><legend>表单预览（示例值）</legend><div class=\"wh-preview-grid\">",
    );
    for field in fields {
        let Some(key) = field["key"].as_str() else {
            continue;
        };
        let label = escape_text(field["label"].as_str().unwrap_or(key));
        let example = match &field["example"] {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            _ => String::new(),
        };
        let placeholder = if example.is_empty() {
            String::new()
        } else {
            format!(" placeholder=\"示例：{}\"", escape_text(&example))
        };
        let map_to = field["map_to"].as_str().unwrap_or("");
        let control = if map_to == "status" {
            let options = field["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|option| format!("<option>{}</option>", escape_text(option)))
                .collect::<Vec<_>>()
                .join("");
            format!("<select><option value=\"\">请选择</option>{options}</select>")
        } else if field["type"].as_str() == Some("date") {
            format!("<input type=\"date\">")
        } else if matches!(field["type"].as_str(), Some("number" | "money")) {
            format!("<input type=\"number\"{placeholder} value=\"\">")
        } else if matches!(field["type"].as_str(), Some("long_text"))
            || matches!(map_to, "note" | "evidence" | "blocked_reason")
        {
            format!("<textarea rows=\"2\"{placeholder}></textarea>")
        } else {
            format!("<input type=\"text\"{placeholder} value=\"\">")
        };
        html.push_str(&format!("<label>{label}{control}</label>"));
    }
    html.push_str("</div></fieldset>");
    html
}

pub(super) fn render_review_modules(descriptor: &Value, path: &str, tab: &str) -> String {
    let sample = render_progress_sample(descriptor);
    let field_labels: HashMap<_, _> = descriptor["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .filter_map(|field| Some((field["key"].as_str()?, field["label"].as_str()?)))
        .collect();
    let metrics: Vec<_> = descriptor["metrics"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|binding| matches!(binding["mode"].as_str(), Some("emit" | "display")))
        .filter_map(|binding| {
            let key = binding["metric_key"].as_str()?.trim();
            if key.is_empty() {
                return None;
            }
            let label = binding["label"]
                .as_str()
                .map(str::trim)
                .filter(|label| !label.is_empty())
                .or_else(|| {
                    binding["from_field"]
                        .as_str()
                        .and_then(|field| field_labels.get(field).copied())
                })
                .filter(|label| !label.is_empty())
                .unwrap_or(key);
            let label = format!("{label}（示例）");
            let unit = binding["unit"].as_str().unwrap_or_default().trim();
            Some(PageMetric(
                key.to_owned(),
                label.to_owned(),
                unit.to_owned(),
                Some("128".to_owned()),
            ))
        })
        .collect();
    let context = RenderContext {
        path,
        tab,
        statuses: status_rows(descriptor, &[], true),
        sample: true,
        metrics: metrics
            .iter()
            .rev()
            .map(|metric| (metric.0.as_str(), metric))
            .collect(),
        ..RenderContext::default()
    };
    let modules: &[Value] = descriptor["modules"].as_array().map_or(&[], Vec::as_slice);
    let content = render_modules(modules, &sample, 0, false, &context);
    if content.is_empty() {
        return content;
    }
    format!("<div class=\"wh-interface\"><div class=\"wh-interface-body\">{content}</div></div>")
}

fn render_progress_sample(descriptor: &Value) -> String {
    if progress_form(descriptor).is_none() {
        return String::new();
    }
    let mut html = String::from(
        "<fieldset disabled><legend>填报示例</legend><p class=\"wh-meta\">控件形状按真实表单画；里面的数字和文字都是示例，不是已保存的数据。</p>",
    );
    for field in descriptor["fields"].as_array().into_iter().flatten() {
        let target = field["map_to"].as_str().unwrap_or_default();
        let default_label = match target {
            "title" => "标题",
            "status" => "状态",
            "evidence" => "依据",
            "blocked_reason" => "阻塞原因",
            "progress_value" => "完成进度（%）",
            "note" => "备注",
            _ => continue,
        };
        let label = field["label"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(default_label);
        let example = match &field["example"] {
            Value::String(value) => value.clone(),
            Value::Number(value) => value.to_string(),
            _ if target == "progress_value" => "45".to_owned(),
            _ => "示例内容".to_owned(),
        };
        html.push_str(&format!("<label>{} ", escape_text(label)));
        match target {
            "status" => {
                html.push_str("<select>");
                for option in field["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    html.push_str(&format!("<option>{}</option>", escape_text(option)));
                }
                html.push_str("</select>");
            }
            "note" => html.push_str(&format!(
                "<textarea placeholder=\"示例：{}\"></textarea>",
                escape_text(&example)
            )),
            "progress_value" => html.push_str(&format!(
                "<input type=\"number\" min=\"0\" max=\"100\" placeholder=\"示例：{}\" value=\"\">",
                escape_text(&example)
            )),
            _ => html.push_str(&format!(
                "<input placeholder=\"示例：{}\" value=\"\">",
                escape_text(&example)
            )),
        }
        html.push_str("</label>");
    }
    html.push_str("</fieldset>");
    html
}

pub(super) fn csrf(token: &str, purpose: &[u8]) -> String {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(token.as_bytes()).expect("HMAC accepts all key lengths");
    mac.update(purpose);
    format!("{:x}", mac.finalize().into_bytes())
}

pub(super) async fn submit(
    State(pool): State<PgPool>,
    Path((org, page)): Path<(String, String)>,
    Query(view): Query<PageView>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    if !canonical_uuid(&org) || !canonical_uuid(&page) {
        return private(StatusCode::NOT_FOUND);
    }
    // 同名键要全留着：开关会发一个 false 一个 true，表格每行各有一套。
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let posted = |name: &str| {
        pairs
            .iter()
            .find(|(key, value)| key == name && !value.trim().is_empty())
            .map(|(_, value)| value.as_str())
            .unwrap_or("")
    };
    // 固定长度摘要用常量时间比较。
    let expected = csrf(token, b"oams:interface-form:v1");
    if !bool::from(subtle::ConstantTimeEq::ct_eq(
        expected.as_bytes(),
        posted("csrf").as_bytes(),
    )) {
        return private(StatusCode::FORBIDDEN);
    }
    let descriptor: Option<(String,)> = sqlx::query_as(
        "SELECT descriptor::text FROM oams.interfaces WHERE interface_id = $1::text::uuid AND status = 'active'",
    )
    .bind(&page)
    .fetch_optional(&pool)
    .await
    .unwrap_or(None);
    let Some((descriptor_text,)) = descriptor else {
        return private(StatusCode::NOT_FOUND);
    };
    let descriptor: Value = serde_json::from_str(&descriptor_text).unwrap_or(Value::Null);
    let generic = progress_form(&descriptor).is_none() || has_extra_inputs(&descriptor);
    let result = if generic {
        save_generic(&pool, token, &org, &page, &pairs).await
    } else {
        save(
            &pool,
            token,
            &org,
            &page,
            pairs
                .iter()
                .filter(|(_, value)| !value.trim().is_empty())
                .fold(HashMap::new(), |mut map, (key, value)| {
                    map.entry(key.clone()).or_insert_with(|| value.clone());
                    map
                }),
        )
        .await
        .map(|status| {
            if status == StatusCode::SEE_OTHER {
                SaveOutcome::Saved(1)
            } else {
                SaveOutcome::Status(status)
            }
        })
    };
    match result {
        Ok(SaveOutcome::Saved(count)) => {
            let mut query = url::form_urlencoded::Serializer::new(String::new());
            query.append_pair("saved", &count.to_string());
            if let Some(tab) = view.tab.as_deref().filter(|tab| !tab.is_empty()) {
                query.append_pair("tab", tab);
            }
            private(Redirect::to(&format!(
                "/departments/{org}/{page}?{}",
                query.finish()
            )))
        }
        Ok(SaveOutcome::Status(status)) => private(status),
        Ok(SaveOutcome::Refused(message)) => {
            let heading = super::shell::back_title(
                "没有交上",
                &format!("/departments/{org}/{page}"),
                "回到页面",
            );
            let card = format!(
                "<div class=\"auth-wrap\"><div class=\"auth-col\"><div class=\"auth-card\">{heading}<section class=\"card\"><p>{}</p></section></div></div></div>",
                escape_text(&message)
            );
            private((
                StatusCode::BAD_REQUEST,
                Html(super::shell::auth_page_titled("保存未完成", &card)),
            ))
        }
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

/// 一次提交的结果：存了几条、被拒的原因（给人看的一句话）、或直接回某个状态码。
enum SaveOutcome {
    Saved(usize),
    Refused(String),
    Status(StatusCode),
}

/// 一行格子的读取结果：标准列 + 部门自己的列。
struct PostedRecord {
    title: Option<String>,
    status: Option<String>,
    blocked_reason: Option<String>,
    progress_value: Option<i32>,
    note: Option<String>,
    evidence: Option<String>,
    extra: Map<String, Value>,
}

fn posted_non_empty(values: &[String]) -> String {
    values
        .iter()
        .map(|value| value.trim())
        .find(|value| !value.is_empty())
        .unwrap_or("")
        .to_owned()
}

/// 子表声明的列（store_key → 列定义）。
fn sub_list_specs(descriptor: &Value) -> HashMap<String, Value> {
    let mut specs = HashMap::new();
    let mut pending: Vec<&Value> = descriptor["modules"]
        .as_array()
        .map(|items| items.iter().collect())
        .unwrap_or_default();
    while let Some(node) = pending.pop() {
        if node["type"].as_str() == Some("sub_list")
            && let Some(key) = node["params"]["store_key"]
                .as_str()
                .filter(|key| !key.is_empty())
        {
            specs.insert(key.to_owned(), node["params"].clone());
        }
        if let Some(children) = node["children"].as_array() {
            pending.extend(children.iter());
        }
    }
    specs
}

fn money_ok(raw: &str) -> bool {
    let (whole, fraction) = match raw.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (raw, None),
    };
    if whole.is_empty() || !whole.bytes().all(|byte| byte.is_ascii_digit()) || whole.len() > 15 {
        return false;
    }
    if whole.len() > 1 && whole.starts_with('0') {
        return false;
    }
    match fraction {
        Some(fraction) => {
            !fraction.is_empty()
                && fraction.len() <= 2
                && fraction.bytes().all(|byte| byte.is_ascii_digit())
        }
        None => true,
    }
}

/// 把一组格子读成一条记录；返回给人看的那句话表示没通过。
fn read_one_record(
    fields: &[Value],
    status_map: &Map<String, Value>,
    posted: &HashMap<String, Vec<String>>,
) -> Result<PostedRecord, String> {
    let mut record = PostedRecord {
        title: None,
        status: None,
        blocked_reason: None,
        progress_value: None,
        note: None,
        evidence: None,
        extra: Map::new(),
    };
    for field in fields {
        let Some(key) = field["key"].as_str() else {
            continue;
        };
        let raw = match posted.get(key) {
            Some(values) => posted_non_empty(values),
            None => String::new(),
        };
        let label = field_label(field);
        let map_to = field["map_to"].as_str().unwrap_or("");
        if raw.is_empty() {
            if field["required"].as_bool().unwrap_or(false) && map_to == "title" {
                return Err(format!("「{label}」必填"));
            }
            continue;
        }
        match field["type"].as_str().unwrap_or("text") {
            "money" if !money_ok(&raw) => {
                return Err(format!("「{label}」要写成金额：不能是负数，最多两位小数"));
            }
            "bool" if !matches!(raw.as_str(), "true" | "false") => {
                return Err(format!("「{label}」只能填是或否"));
            }
            "multi_enum" => {
                let allowed: Vec<&str> = field["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                if let Some(wrong) = raw
                    .split(',')
                    .map(str::trim)
                    .find(|part| !part.is_empty() && !allowed.contains(part))
                {
                    return Err(format!("「{label}」里有不在选项里的值：{wrong}"));
                }
            }
            _ => {}
        }
        match map_to {
            "status" => {
                let Some(standard) = status_map.get(&raw).and_then(Value::as_str) else {
                    return Err(format!(
                        "状态「{raw}」未映射，请联系本部门页面维护者补充映射"
                    ));
                };
                record.status = Some(standard.to_owned());
                record.extra.insert(key.to_owned(), Value::String(raw));
            }
            "progress_value" => {
                let Ok(number) = raw.parse::<i32>() else {
                    return Err("完成进度必须是数字".to_owned());
                };
                if !(0..=100).contains(&number) {
                    return Err("完成进度必须在 0 到 100 之间".to_owned());
                }
                record.progress_value = Some(number);
            }
            "title" => record.title = Some(raw),
            "blocked_reason" => record.blocked_reason = Some(raw),
            "note" => record.note = Some(raw),
            "evidence" => record.evidence = Some(raw),
            _ => {
                record.extra.insert(key.to_owned(), Value::String(raw));
            }
        }
    }
    if record.status.as_deref() == Some("blocked")
        && record
            .blocked_reason
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
    {
        return Err("标记为阻塞时必须写明卡在哪、在等谁".to_owned());
    }
    Ok(record)
}

/// 子表格子 → 这一条记录要存的明细行。
fn read_sub_lists(
    specs: &HashMap<String, Value>,
    cells: &std::collections::BTreeMap<String, Vec<(usize, String, String)>>,
) -> Result<Map<String, Value>, String> {
    let mut stored = Map::new();
    for (store_key, params) in specs {
        let columns: Vec<&Value> = params["fields"].as_array().into_iter().flatten().collect();
        let max_rows = params["max_rows"].as_u64().unwrap_or(20) as usize;
        let Some(raw_cells) = cells.get(store_key) else {
            continue;
        };
        let mut rows: std::collections::BTreeMap<usize, HashMap<String, String>> =
            std::collections::BTreeMap::new();
        for (child, column, value) in raw_cells {
            rows.entry(*child)
                .or_default()
                .insert(column.clone(), value.trim().to_owned());
        }
        if rows.len() > max_rows {
            return Err(format!("子表最多填写 {max_rows} 行"));
        }
        let mut saved = Vec::new();
        for (_, row) in rows {
            if row.values().all(|value| value.is_empty()) {
                continue;
            }
            let mut clean = Map::new();
            for column in &columns {
                let key = column["key"].as_str().unwrap_or_default();
                let label = field_label(column);
                let raw = row.get(key).map(String::as_str).unwrap_or("").trim();
                if raw.is_empty() {
                    return Err(format!("「{label}」必填"));
                }
                match column["type"].as_str() {
                    Some("number" | "money") if raw.parse::<f64>().is_err() => {
                        return Err(format!("「{label}」要写成数字"));
                    }
                    Some("enum")
                        if !column["options"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .any(|option| option.as_str() == Some(raw)) =>
                    {
                        return Err(format!("「{label}」要从给出的选项中选择"));
                    }
                    _ => {}
                }
                clean.insert(key.to_owned(), Value::String(raw.to_owned()));
            }
            saved.push(Value::Object(clean));
        }
        stored.insert(store_key.clone(), Value::Array(saved));
    }
    Ok(stored)
}

/// 通用填报：表格一行一条记录，其余控件并进同一条；子表挂在每条记录上。
async fn save_generic(
    pool: &PgPool,
    token: &str,
    org: &str,
    page: &str,
    pairs: &[(String, String)],
) -> Result<SaveOutcome, sqlx::Error> {
    let parent = pairs
        .iter()
        .find(|(key, _)| key == "parent_entry_id")
        .map(|(_, value)| value.trim())
        .filter(|value| canonical_uuid(value))
        .map(str::to_owned);
    let mut tx = pool.begin().await?;
    let query = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT} SELECT {PAGE_COLUMNS} {PUBLISHED_SCOPE} AND i.org_unit_id = $2::text::uuid AND i.interface_id = $3::text::uuid FOR UPDATE OF i"
    );
    let Some((_, descriptor, member, can_write, _)) =
        sqlx::query_as::<_, (String, String, String, bool, String)>(&query)
            .bind(digest(token))
            .bind(org)
            .bind(page)
            .fetch_optional(&mut *tx)
            .await?
    else {
        return Ok(SaveOutcome::Status(StatusCode::NOT_FOUND));
    };
    if !can_write {
        return Ok(SaveOutcome::Status(StatusCode::FORBIDDEN));
    }
    let Ok(descriptor) = serde_json::from_str::<Value>(&descriptor) else {
        return Ok(SaveOutcome::Status(StatusCode::UNPROCESSABLE_ENTITY));
    };
    let fields: Vec<Value> = descriptor["fields"].as_array().cloned().unwrap_or_default();
    let status_map = descriptor["status_map"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    let specs = sub_list_specs(&descriptor);
    // 带 @行号 的格子按行归组；子表格子另放一处。
    let mut rows: std::collections::BTreeMap<Option<usize>, HashMap<String, Vec<String>>> =
        std::collections::BTreeMap::new();
    let mut cells: std::collections::BTreeMap<String, Vec<(usize, String, String)>> =
        std::collections::BTreeMap::new();
    for (name, value) in pairs {
        if name == "csrf" || name == "lookup" || name == "tab" {
            continue;
        }
        let (base, slot) = match name.rsplit_once('@') {
            Some((before, index)) if !before.is_empty() && index.parse::<usize>().is_ok() => {
                (before.to_owned(), index.parse::<usize>().ok())
            }
            _ => (name.clone(), None),
        };
        let mut parts = base.splitn(3, '.');
        if let (Some(marker), Some(child), Some(column)) =
            (parts.next(), parts.next(), parts.next())
            && specs.contains_key(marker)
            && let Ok(child) = child.parse::<usize>()
            && !column.is_empty()
        {
            cells.entry(marker.to_owned()).or_default().push((
                child,
                column.to_owned(),
                value.clone(),
            ));
            continue;
        }
        if !fields
            .iter()
            .any(|field| field["key"].as_str() == Some(base.as_str()))
        {
            continue;
        }
        rows.entry(slot)
            .or_default()
            .entry(base)
            .or_default()
            .push(value.clone());
    }
    let has_content = |values: &HashMap<String, Vec<String>>| {
        values
            .values()
            .any(|group| group.iter().any(|value| !value.trim().is_empty()))
    };
    let shared = rows.remove(&None).unwrap_or_default();
    let numbered: Vec<(usize, HashMap<String, Vec<String>>)> = rows
        .into_iter()
        .filter_map(|(slot, values)| slot.map(|slot| (slot, values)))
        .filter(|(_, values)| has_content(values))
        .collect();
    let mut solid: Vec<HashMap<String, Vec<String>>> = Vec::new();
    if numbered.is_empty() {
        if has_content(&shared) {
            solid.push(shared);
        }
    } else {
        for (_, mut values) in numbered {
            for (key, group) in &shared {
                values.entry(key.clone()).or_insert_with(|| group.clone());
            }
            solid.push(values);
        }
    }
    if solid.is_empty() {
        return Ok(SaveOutcome::Refused(
            "一格都没填：填一条再提交。".to_owned(),
        ));
    }
    // 先把每一行都判完，再动手写：一行有问题就整次不落库。
    let mut planned = Vec::new();
    for posted in solid {
        match read_one_record(&fields, &status_map, &posted) {
            Ok(mut record) => {
                match read_sub_lists(&specs, &cells) {
                    Ok(stored) => {
                        for (key, value) in stored {
                            record.extra.insert(key, value);
                        }
                    }
                    Err(problem) => return Ok(SaveOutcome::Refused(problem)),
                }
                planned.push(record);
            }
            Err(problem) => return Ok(SaveOutcome::Refused(problem)),
        }
    }
    let mut created = 0usize;
    for record in planned {
        let entry: (String, Option<String>) = sqlx::query_as(
            "INSERT INTO oams.interface_entries
               (interface_id, title, status, blocked_reason, needs_decision, progress_value,
                note, evidence, extra, reported_by, entry_mode, parent_entry_id)
             VALUES ($1::text::uuid, $2, $3, $4, false, $5, $6, $7, $8::jsonb, $9::text::uuid, 'live', $10::text::uuid)
             RETURNING entry_id::text, title",
        )
        .bind(page)
        .bind(&record.title)
        .bind(&record.status)
        .bind(&record.blocked_reason)
        .bind(record.progress_value)
        .bind(&record.note)
        .bind(&record.evidence)
        .bind(Value::Object(record.extra).to_string())
        .bind(&member)
        .bind(&parent)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO oams.workforce_audit_events
               (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
             VALUES ($1::text::uuid, 'interface_entry.created', 'interface_entry', $2::text::uuid, $3, $4::jsonb)",
        )
        .bind(&member)
        .bind(&entry.0)
        .bind(format!(
            "在部门页面填了一条「{}」（正式）",
            entry.1.as_deref().unwrap_or("")
        ))
        .bind(json!({"entry_id": entry.0, "title": entry.1}).to_string())
        .execute(&mut *tx)
        .await?;
        created += 1;
    }
    tx.commit().await?;
    Ok(SaveOutcome::Saved(created))
}

async fn save(
    pool: &PgPool,
    token: &str,
    org: &str,
    page: &str,
    input: HashMap<String, String>,
) -> Result<StatusCode, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let query = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT} SELECT {PAGE_COLUMNS} {PUBLISHED_SCOPE} AND i.org_unit_id = $2::text::uuid AND i.interface_id = $3::text::uuid FOR UPDATE OF i"
    );
    let Some((_, descriptor, member, can_write, _)) =
        sqlx::query_as::<_, (String, String, String, bool, String)>(&query)
            .bind(digest(token))
            .bind(org)
            .bind(page)
            .fetch_optional(&mut *tx)
            .await?
    else {
        return Ok(StatusCode::NOT_FOUND);
    };
    if !can_write {
        return Ok(StatusCode::FORBIDDEN);
    }
    let Ok(descriptor) = serde_json::from_str(&descriptor) else {
        return Ok(StatusCode::UNPROCESSABLE_ENTITY);
    };
    let Some(fields) = progress_form(&descriptor) else {
        return Ok(StatusCode::UNPROCESSABLE_ENTITY);
    };
    let value = |key| input.get(key).map_or("", |value| value.trim());
    let (title, evidence) = (value(fields.title), value(fields.evidence));
    let department_status = value(fields.status);
    let Some(status) = fields
        .options
        .get(department_status)
        .and_then(Value::as_str)
    else {
        return Ok(StatusCode::BAD_REQUEST);
    };
    let blocked_reason = fields
        .blocked_reason
        .map(value)
        .filter(|reason| !reason.is_empty());
    if title.is_empty() || evidence.is_empty() || (status == "blocked" && blocked_reason.is_none())
    {
        return Ok(StatusCode::BAD_REQUEST);
    }
    let progress = fields
        .progress
        .map(value)
        .filter(|progress| !progress.is_empty());
    let progress = if let Some(progress) = progress {
        match progress.parse::<i32>() {
            Ok(value @ 0..=100) => Some(value),
            _ => return Ok(StatusCode::BAD_REQUEST),
        }
    } else {
        None
    };
    let note = fields.note.map(value).filter(|note| !note.is_empty());
    let parent = value("parent_entry_id");
    let parent = canonical_uuid(parent).then_some(parent);
    if [Some(title), Some(evidence), blocked_reason, note]
        .into_iter()
        .flatten()
        .any(|text| text.contains('\0'))
    {
        return Ok(StatusCode::BAD_REQUEST);
    }
    sqlx::query("WITH entry AS (
        INSERT INTO oams.interface_entries (interface_id, title, status, evidence, reported_by, extra, blocked_reason, progress_value, note, parent_entry_id)
        VALUES ($1::text::uuid, $2, $3, $4, $5::text::uuid, jsonb_build_object($9::text, $6::text), $7, $8, $10, $11::text::uuid)
        RETURNING entry_id, title, status, note, evidence, reported_at
    ) INSERT INTO oams.workforce_audit_events (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
      SELECT $5::text::uuid, 'interface_entry.created', 'interface_entry', entry_id,
             '在部门页面填了一条「' || title || '」（正式）', to_jsonb(entry) FROM entry")
        .bind(page).bind(title).bind(status).bind(evidence).bind(member).bind(department_status).bind(blocked_reason).bind(progress)
         .bind(fields.status).bind(note).bind(&parent).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(StatusCode::SEE_OTHER)
}

const SAVED_VIEW_PURPOSE: &[u8] = b"oams:saved-view:v1";

/// 保存的筛选/会议视图：一条链接回到同一组筛选；保存的是当前地址里的查询串。
async fn saved_views(
    pool: &PgPool,
    token: &str,
    page: &str,
    path: &str,
    params: &HashMap<String, String>,
) -> String {
    let views_sql = format!(
        "{HUMAN_MEMBER}
         SELECT v.name, v.query, v.kind
           FROM oams.saved_views v CROSS JOIN member
          WHERE v.member_id = member.member_id AND v.interface_id = $2::text::uuid
          ORDER BY v.created_at DESC LIMIT 12"
    );
    let views: Vec<(String, String, String)> = sqlx::query_as(&views_sql)
        .bind(digest(token))
        .bind(page)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    let current: Vec<(String, String)> = params
        .iter()
        .filter(|(key, _)| {
            !matches!(
                key.as_str(),
                "saved" | "uploaded" | "upload_error" | "error" | "archived" | "record"
            )
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in &current {
        serializer.append_pair(key, value);
    }
    let query = serializer.finish();
    let links = views
        .iter()
        .map(|(name, saved, kind)| {
            let href = if saved.is_empty() {
                escape_text(path)
            } else {
                escape_text(&format!("{path}?{saved}"))
            };
            format!(
                "<a class=\"saved-view{}\" href=\"{href}\">{}{}</a>",
                if kind == "meeting" { " is-meeting" } else { "" },
                if kind == "meeting" { "会议 · " } else { "" },
                escape_text(name)
            )
        })
        .collect::<Vec<_>>()
        .join("");
    format!(
        "<div class=\"saved-views\"><span class=\"saved-views-label\">视图</span>{links}\
         <form method=\"post\" action=\"/departments/{org}/{page}/views\" class=\"saved-views-save\">\
         <input type=\"hidden\" name=\"csrf\" value=\"{csrf}\">\
         <input type=\"hidden\" name=\"query\" value=\"{query}\">\
         <input name=\"name\" maxlength=\"60\" required placeholder=\"给这组筛选起个名\">\
         <select name=\"kind\"><option value=\"filter\">筛选视图</option><option value=\"meeting\">会议视图</option></select>\
         <button class=\"wh-btn-sm\" type=\"submit\">保存</button></form></div>",
        org = escape_text(&path.split('/').nth(2).unwrap_or_default()),
        page = escape_text(page),
        csrf = escape_text(&csrf(token, SAVED_VIEW_PURPOSE)),
    )
}

#[derive(Deserialize)]
pub(super) struct SavedViewForm {
    csrf: String,
    name: String,
    #[serde(default)]
    query: String,
    #[serde(default)]
    kind: String,
}

/// 保存当前视图；只存查询串，不存数据本身。
pub(super) async fn save_view(
    State(pool): State<PgPool>,
    Path((org, page)): Path<(String, String)>,
    headers: HeaderMap,
    Form(input): Form<SavedViewForm>,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    if !canonical_uuid(&org) || !canonical_uuid(&page) {
        return private(StatusCode::NOT_FOUND);
    }
    if input.csrf != csrf(token, SAVED_VIEW_PURPOSE) {
        return private(StatusCode::FORBIDDEN);
    }
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 60 {
        return private(Redirect::to(&format!("/departments/{org}/{page}")));
    }
    let kind = if input.kind == "meeting" {
        "meeting"
    } else {
        "filter"
    };
    let query: String = input.query.trim().chars().take(1000).collect();
    // 只留查询串，别让保存的视图把整段地址带进来。
    let query = query.split('?').next_back().unwrap_or_default();
    let insert_sql = format!(
        "{HUMAN_MEMBER}
         INSERT INTO oams.saved_views (member_id, interface_id, name, query, kind)
         SELECT m.member_id, i.interface_id, $3, $4, $5
           FROM member m JOIN oams.interfaces i ON i.interface_id = $2::text::uuid
          WHERE i.org_unit_id = $6::text::uuid"
    );
    let _ = sqlx::query(&insert_sql)
        .bind(digest(token))
        .bind(&page)
        .bind(name)
        .bind(query)
        .bind(kind)
        .bind(&org)
        .execute(&pool)
        .await;
    private(Redirect::to(&format!("/departments/{org}/{page}")))
}
pub(super) fn canonical_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

pub(super) fn escape_text(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

type RecordSqlRow = (String, String, String, String, String, String, String, i32);

struct RecordRow {
    entry_id: String,
    mine: bool,
    title: String,
    title_key: String,
    reporter: String,
    reported_at: String,
    word: String,
    values: Vec<(String, String, String)>,
    actions: Vec<(String, String)>,
    revision: i32,
    raw: Value,
}

struct FilterField {
    key: String,
    label: String,
    value: String,
    options: Vec<String>,
}

struct RecordData {
    rows: Vec<RecordRow>,
    total: u64,
    page: u64,
    pages: u64,
    filters: Vec<FilterField>,
    csrf: String,
    q: String,
    sort: String,
    show_mine: bool,
    search: bool,
    can_retract: bool,
}

fn record_size(params: &Value) -> u64 {
    params["page_size"].as_u64().unwrap_or(10).clamp(5, 50)
}

/// 整页口径：换版后，记在早先那一版上的条目仍是这一页的条目。
const PAGE_SCOPE: &str = "e.interface_id IN (SELECT v.interface_id FROM oams.interfaces v WHERE (v.org_unit_id, v.slug) = (SELECT w.org_unit_id, w.slug FROM oams.interfaces w WHERE w.interface_id = $1::text::uuid))";

/// 看板最多取多少条：多出来的那一条只用来判断「还有更多」。
const BOARD_LIMIT: u64 = 200;
const BOARD_OTHER: &str = "其他";
const BOARD_BLANK: &str = "未填写";
const STANDARD_STATUSES: [&str; 4] = ["planned", "in_progress", "blocked", "done"];

/// 成员名单与关联记录候选：记录清单、详情、看板共用的展示口径。
#[derive(Default)]
struct FieldChoices {
    members: HashMap<String, String>,
    relations: HashMap<String, HashMap<String, String>>,
}

async fn load_choices(pool: &PgPool, org: &str, descriptor: &Value) -> FieldChoices {
    let mut choices = FieldChoices::default();
    let fields: Vec<&Value> = descriptor["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    if fields
        .iter()
        .any(|field| field["type"].as_str() == Some("member"))
    {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT member_id::text, display_name FROM oams.workforce_members WHERE employment_status = 'active'",
        )
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        choices.members = rows.into_iter().collect();
    }
    for field in fields
        .iter()
        .filter(|field| field["type"].as_str() == Some("relation"))
    {
        let Some(key) = field["key"].as_str() else {
            continue;
        };
        let Some(target) = field["params"]["target"].as_str() else {
            continue;
        };
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT e.entry_id::text, e.title FROM oams.interface_entries e
             JOIN oams.interfaces i ON i.interface_id = e.interface_id
             WHERE i.org_unit_id = $1::text::uuid AND i.slug = $2 AND i.status = 'active'
               AND e.status_entry = 'active' AND e.entry_mode = 'live'
             ORDER BY e.reported_at DESC, e.entry_id DESC LIMIT 200",
        )
        .bind(org)
        .bind(target)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        choices
            .relations
            .insert(key.to_owned(), rows.into_iter().collect());
    }
    choices
}

/// 同一份展示口径：开关是／否、金额带符号、多选顿号、成员与关联出名字。
fn display_text(field: &Value, raw: &str, choices: &FieldChoices) -> String {
    if raw.is_empty() {
        return String::new();
    }
    match field["type"].as_str().unwrap_or("text") {
        "bool" => {
            if raw == "true" {
                "是".to_owned()
            } else {
                "否".to_owned()
            }
        }
        "money" => money_text(field, raw),
        "multi_enum" => raw
            .split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("、"),
        "member" => choices.members.get(raw).cloned().unwrap_or_default(),
        "relation" => field["key"]
            .as_str()
            .and_then(|key| choices.relations.get(key))
            .and_then(|targets| targets.get(raw))
            .cloned()
            .unwrap_or_default(),
        _ => raw.to_owned(),
    }
}

/// 金额写法：`¥1,200.00`；币种不认识就印代码，与 Python 的 `money_text` 同口径。
fn money_text(field: &Value, raw: &str) -> String {
    let text = raw.trim();
    if text.is_empty() {
        return String::new();
    }
    let currency = field["params"]["currency"].as_str().unwrap_or("CNY");
    let Some(cents) = decimal_cents(text) else {
        return text.to_owned();
    };
    let negative = cents < 0;
    let cents = cents.unsigned_abs();
    let whole = cents / 100;
    let fraction = cents % 100;
    let mut digits = whole.to_string();
    let mut grouped = String::new();
    while digits.len() > 3 {
        let split = digits.len() - 3;
        grouped.insert_str(0, &format!(",{}", &digits[split..]));
        digits.truncate(split);
    }
    grouped.insert_str(0, &digits);
    let sign = match currency {
        "CNY" | "JPY" => "¥",
        "USD" => "$",
        "EUR" => "€",
        "HKD" => "HK$",
        "GBP" => "£",
        _ => "",
    };
    let body = format!(
        "{}{}.{:02}",
        if negative { "-" } else { "" },
        grouped,
        fraction
    );
    if sign.is_empty() {
        format!("{currency} {body}")
    } else {
        format!("{sign}{body}")
    }
}

/// 十进制串换成「分」，四舍六入五取偶（与 Decimal 的 ROUND_HALF_EVEN 一致）。
fn decimal_cents(text: &str) -> Option<i128> {
    let mut chars = text.chars();
    let negative = match chars.clone().next() {
        Some('-') => {
            chars.next();
            true
        }
        Some('+') => {
            chars.next();
            false
        }
        _ => false,
    };
    let rest: String = chars.collect();
    let (whole_text, fraction_text) = match rest.split_once('.') {
        Some((whole, fraction)) => (whole, fraction),
        None => (rest.as_str(), ""),
    };
    let whole_text = if whole_text.is_empty() {
        "0"
    } else {
        whole_text
    };
    if !whole_text.bytes().all(|byte| byte.is_ascii_digit())
        || !fraction_text.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let whole: i128 = whole_text.parse().ok()?;
    let mut cents = whole.checked_mul(100)?;
    let digits: Vec<u8> = fraction_text.bytes().map(|byte| byte - b'0').collect();
    cents += digits.first().copied().unwrap_or(0) as i128 * 10;
    cents += digits.get(1).copied().unwrap_or(0) as i128;
    let round_up = match digits.get(2).copied() {
        Some(5) => {
            let tail = digits.get(3..).unwrap_or(&[]);
            tail.iter().any(|digit| *digit != 0) || cents % 2 == 1
        }
        Some(digit) => digit > 5,
        None => false,
    };
    if round_up {
        cents += 1;
    }
    Some(if negative { -cents } else { cents })
}

/// 一条记录压成给人看的单元格：`(字段 key, 标签, 展示串)`。
fn record_cells(
    parsed: &Value,
    keys: &[String],
    labels: &[(String, String)],
    by_key: &HashMap<String, &Value>,
    choices: &FieldChoices,
) -> Vec<(String, String, String)> {
    keys.iter()
        .map(|key| {
            let label = labels
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, label)| label.clone())
                .unwrap_or_else(|| key.clone());
            let raw = parsed[key].as_str().unwrap_or_default();
            let text = match by_key.get(key) {
                Some(field) => {
                    let shown = display_text(field, raw, choices);
                    if shown.is_empty()
                        && !raw.is_empty()
                        && matches!(field["type"].as_str(), Some("member" | "relation"))
                    {
                        "—".to_owned()
                    } else {
                        shown
                    }
                }
                None => raw.to_owned(),
            };
            (key.clone(), label, text)
        })
        .collect()
}

fn record_order(sort: &str) -> &'static str {
    RECORD_SORTS
        .iter()
        .find(|(name, _)| *name == sort)
        .map(|(_, order)| *order)
        .unwrap_or(RECORD_SORTS[0].1)
}

/// 整页口径的取数：本页启用版、active 条目、live 模式，筛选与搜索走白名单列。
struct ListRequest<'a> {
    params: &'a HashMap<String, String>,
    list_params: &'a Value,
    token: &'a str,
    can_retract: bool,
}

#[allow(clippy::manual_div_ceil)]
async fn load_records(
    pool: &PgPool,
    active_id: &str,
    member: &str,
    descriptor: &Value,
    request: &ListRequest<'_>,
    choices: &FieldChoices,
) -> Option<RecordData> {
    let params = request.params;
    let list_params = request.list_params;
    let token = request.token;
    let fields = descriptor["fields"].as_array()?.clone();
    let fields_json = serde_json::to_string(&fields).ok()?;
    let by_key: HashMap<String, &Value> = fields
        .iter()
        .filter(|field| field["key"].is_string())
        .map(|field| (field["key"].as_str().unwrap_or_default().to_owned(), field))
        .collect();
    let declared_filters: Vec<String> = list_params["filter"]
        .as_array()
        .map(|keys| {
            keys.iter()
                .filter_map(|key| key.as_str())
                .filter(|key| by_key.contains_key(*key))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let size = record_size(list_params);
    let page_no = params
        .get("page")
        .and_then(|text| text.parse().ok())
        .unwrap_or(1u64)
        .max(1);
    let declared_sort = list_params["sort"].as_str().unwrap_or("reported_at_desc");
    let declared_sort = if RECORD_SORTS.iter().any(|(name, _)| *name == declared_sort) {
        declared_sort.to_owned()
    } else {
        "reported_at_desc".to_owned()
    };
    let sort = params
        .get("sort")
        .filter(|sort| RECORD_SORTS.iter().any(|(name, _)| *name == sort.as_str()))
        .unwrap_or(&declared_sort.to_owned())
        .clone();
    let declared_mine = list_params["show_mine"].as_bool().unwrap_or(false);
    let show_mine = match params.get("show_mine") {
        None => declared_mine,
        Some(text) => matches!(text.as_str(), "1" | "true" | "on" | "yes"),
    };
    let search = list_params["search"].as_bool().unwrap_or(false);
    let q = search
        .then(|| {
            params
                .get("q")
                .map(|text| text.trim().chars().take(200).collect::<String>())
        })
        .flatten()
        .filter(|text| !text.is_empty());
    let picked: Vec<(String, String)> = declared_filters
        .iter()
        .filter_map(|key| {
            params
                .get(&format!("f_{key}"))
                .map(|value| value.trim())
                .filter(|value| !value.is_empty())
                .map(|value| (key.clone(), value.to_owned()))
        })
        .collect();
    let mut index = 2;
    let mut where_sql =
        String::from("PAGE_SCOPE AND e.status_entry = 'active' AND e.entry_mode = 'live'")
            .replace("PAGE_SCOPE", PAGE_SCOPE);
    if show_mine {
        where_sql.push_str(&format!(" AND e.reported_by = ${}::text::uuid", index));
        index += 1;
    }
    if q.is_some() {
        where_sql.push_str(&format!(" AND e.title ILIKE ${}", index));
        index += 1;
    }
    let value_sql = |key: &str, at: usize| {
        let map_to = by_key
            .get(key)
            .and_then(|field| field["map_to"].as_str())
            .unwrap_or("");
        let expression = match map_to {
            "status" => "COALESCE(NULLIF(e.extra->>KEY, ''), e.status)".to_owned(),
            "title" => "e.title".to_owned(),
            "blocked_reason" => "e.blocked_reason".to_owned(),
            "progress_value" => "e.progress_value::text".to_owned(),
            "note" => "e.note".to_owned(),
            "evidence" => "e.evidence".to_owned(),
            _ => "e.extra->>KEY".to_owned(),
        };
        expression.replace("KEY", &format!("${at}"))
    };
    for (key, _) in &picked {
        let expression = value_sql(key, index);
        index += 1;
        where_sql.push_str(&format!(" AND {expression} = ${index}"));
        index += 1;
    }
    let fields_index = index;
    let mut bindings: Vec<String> = Vec::new();
    for (key, value) in &picked {
        bindings.push(key.clone());
        bindings.push(value.clone());
    }
    let count_sql = format!("SELECT count(*) FROM oams.interface_entries e WHERE {where_sql}");
    let mut count = sqlx::query_scalar::<_, i64>(&count_sql).bind(active_id);
    if show_mine {
        count = count.bind(member);
    }
    if q.is_some() {
        count = count.bind(format!(
            "%{}%",
            like_escape(q.as_deref().unwrap_or_default())
        ));
    }
    for binding in &bindings {
        count = count.bind(binding);
    }
    let total: i64 = count.fetch_one(pool).await.unwrap_or(0);
    let pages = (total as u64 + size - 1) / size;
    let page_no = page_no.min(pages.max(1));
    let sql = format!(
        "SELECT e.entry_id::text, e.reported_by::text, COALESCE(m.display_name,''),
                e.reported_at::text, e.title, COALESCE(e.extra->>status_field.key, e.extra->>'status', e.status),
                COALESCE((SELECT jsonb_object_agg(f->>'key', COALESCE(
                    CASE f->>'map_to' WHEN 'title' THEN e.title WHEN 'status' THEN
                        COALESCE(e.extra->>(f->>'key'), e.status)
                        WHEN 'blocked_reason' THEN e.blocked_reason
                        WHEN 'progress_value' THEN e.progress_value::text
                        WHEN 'note' THEN e.note WHEN 'evidence' THEN e.evidence END,
                    e.extra->>(f->>'key')))
                    FROM jsonb_array_elements(${fields}::jsonb) f
                    WHERE f ? 'key'), '{{}}')::text, e.revision
         FROM oams.interface_entries e
         LEFT JOIN oams.workforce_members m ON m.member_id = e.reported_by
         LEFT JOIN LATERAL (SELECT field->>'key' AS key FROM jsonb_array_elements(
             CASE WHEN jsonb_typeof(${fields}::jsonb) = 'array' THEN ${fields}::jsonb ELSE '[]'::jsonb END
         ) field WHERE field->>'map_to' = 'status' LIMIT 1) status_field ON true
         WHERE {where_sql}
         ORDER BY {order} LIMIT {size} OFFSET {offset}",
        order = record_order(&sort),
        offset = (page_no - 1) * size,
        fields = fields_index
    );
    let mut query = sqlx::query_as::<_, RecordSqlRow>(&sql);
    query = query.bind(active_id);
    if show_mine {
        query = query.bind(member);
    }
    if q.is_some() {
        query = query.bind(format!(
            "%{}%",
            like_escape(q.as_deref().unwrap_or_default())
        ));
    }
    for binding in &bindings {
        query = query.bind(binding);
    }
    query = query.bind(&fields_json);
    let rows: Vec<RecordSqlRow> = query.fetch_all(pool).await.unwrap_or_default();
    let labels: Vec<(String, String)> = fields
        .iter()
        .filter_map(|field| {
            let key = field["key"].as_str()?;
            Some((
                key.to_owned(),
                field["label"].as_str().unwrap_or(key).to_owned(),
            ))
        })
        .collect();
    let shown_keys = list_params["fields"]
        .as_array()
        .map(|keys| {
            keys.iter()
                .filter_map(|key| key.as_str())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| labels.iter().map(|(key, _)| key.clone()).collect());
    let actions = descriptor["actions"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let title_key = fields
        .iter()
        .find(|field| field["map_to"].as_str() == Some("title"))
        .and_then(|field| field["key"].as_str())
        .unwrap_or_default()
        .to_owned();
    let record_rows = rows
        .into_iter()
        .map(
            |(entry_id, reporter_by, reporter, reported_at, title, word, values, revision)| {
                let parsed = serde_json::from_str::<Value>(&values).unwrap_or(Value::Null);
                let status_key = fields
                    .iter()
                    .find(|field| field["map_to"].as_str() == Some("status"))
                    .and_then(|field| field["key"].as_str())
                    .unwrap_or_default()
                    .to_owned();
                let cells = record_cells(&parsed, &shown_keys, &labels, &by_key, choices)
                    .into_iter()
                    .filter(|(key, _, text)| !text.is_empty() && *key != status_key)
                    .collect();
                let buttons = actions
                    .iter()
                    .filter(|action| {
                        action["from"]
                            .as_array()
                            .map(|from| {
                                from.iter()
                                    .any(|state| state.as_str() == Some(word.as_str()))
                            })
                            .unwrap_or(false)
                    })
                    .filter_map(|action| {
                        let key = action["key"].as_str()?.to_owned();
                        Some((
                            key.clone(),
                            action["label"].as_str().unwrap_or(&key).to_owned(),
                        ))
                    })
                    .collect();
                RecordRow {
                    entry_id,
                    mine: reporter_by == member,
                    title,
                    title_key: title_key.clone(),
                    reporter,
                    reported_at,
                    word,
                    values: cells,
                    actions: buttons,
                    revision,
                    raw: parsed,
                }
            },
        )
        .collect();
    let options_sql = "SELECT k, v FROM (
            SELECT f->>'key' AS k,
                   CASE f->>'map_to'
                       WHEN 'title' THEN e.title
                       WHEN 'status' THEN COALESCE(e.extra->>(f->>'key'), e.status)
                       WHEN 'blocked_reason' THEN e.blocked_reason
                       WHEN 'progress_value' THEN e.progress_value::text
                       WHEN 'note' THEN e.note
                       WHEN 'evidence' THEN e.evidence
                       ELSE e.extra->>(f->>'key')
                   END AS v
            FROM jsonb_array_elements($2::jsonb) f, oams.interface_entries e
            WHERE PAGE_SCOPE AND e.status_entry = 'active' AND e.entry_mode = 'live'
         ) t WHERE v IS NOT NULL AND btrim(v) <> '' AND k = ANY($3::text[])
         GROUP BY k, v ORDER BY k, v"
        .replace("PAGE_SCOPE", PAGE_SCOPE);
    let options: Vec<(String, String)> = sqlx::query_as(&options_sql)
        .bind(active_id)
        .bind(&fields_json)
        .bind(&declared_filters)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    let filter_fields = declared_filters
        .iter()
        .map(|key| FilterField {
            key: key.clone(),
            label: by_key
                .get(key)
                .and_then(|field| field["label"].as_str())
                .unwrap_or(key)
                .to_owned(),
            value: picked
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.clone())
                .unwrap_or_default(),
            options: options
                .iter()
                .filter(|(name, _)| name == key)
                .take(20)
                .map(|(_, value)| value.clone())
                .collect(),
        })
        .collect();
    Some(RecordData {
        rows: record_rows,
        total: total as u64,
        page: page_no,
        pages,
        filters: filter_fields,
        csrf: csrf(token, ENTRY_ACTION_PURPOSE),
        q: q.unwrap_or_default(),
        sort,
        show_mine,
        search,
        can_retract: request.can_retract,
    })
}

struct BoardCard {
    entry_id: String,
    title: String,
    reported_at: String,
    values: Vec<(String, String, String)>,
}

struct BoardColumn {
    key: String,
    label: String,
    count: u64,
    cards: Vec<BoardCard>,
}

struct BoardData {
    columns: Vec<BoardColumn>,
    total: u64,
    limit: u64,
    truncated: bool,
}

fn field_label(field: &Value) -> String {
    field["label"]
        .as_str()
        .filter(|label| !label.is_empty())
        .unwrap_or_else(|| field["key"].as_str().unwrap_or_default())
        .to_owned()
}

/// 看板分列的列序：状态按字段 `options`，枚举同样按 `options`。
fn board_plan(descriptor: &Value, field: &Value) -> (bool, Vec<String>) {
    if field["map_to"].as_str() == Some("status") {
        let mut words: Vec<String> = field["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|option| !option.trim().is_empty())
            .map(str::to_owned)
            .collect();
        if let Some(mapping) = descriptor["status_map"].as_object() {
            for word in mapping.keys() {
                if !words.iter().any(|known| known == word) {
                    words.push(word.clone());
                }
            }
        }
        (true, words)
    } else {
        (
            false,
            field["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        )
    }
}

/// 这条记录进哪一列：先对部门词/选项，再按标准态反查，最后是「其他 / 未填写」。
fn board_column_name(
    descriptor: &Value,
    status_kind: bool,
    word: &str,
    standard: &str,
    keys: &[String],
) -> String {
    if keys.iter().any(|key| key == word) {
        return word.to_owned();
    }
    if status_kind {
        if !word.is_empty() && !STANDARD_STATUSES.contains(&word) {
            return BOARD_OTHER.to_owned();
        }
        let standard = if word.is_empty() { standard } else { word };
        if let Some(mapping) = descriptor["status_map"].as_object() {
            for (known, state) in mapping {
                if state.as_str() == Some(standard) && keys.iter().any(|key| key == known) {
                    return known.clone();
                }
            }
        }
        return if word.is_empty() {
            BOARD_BLANK.to_owned()
        } else {
            BOARD_OTHER.to_owned()
        };
    }
    if word.is_empty() {
        BOARD_BLANK.to_owned()
    } else {
        BOARD_OTHER.to_owned()
    }
}

async fn load_board(
    pool: &PgPool,
    active_id: &str,
    descriptor: &Value,
    node: &Value,
    choices: &FieldChoices,
) -> Option<BoardData> {
    let mut params = node["params"].clone();
    if let Some(key) = node["params"]["query_key"]
        .as_str()
        .filter(|key| !key.is_empty())
        && let (Some(target), Some(query)) = (
            params.as_object_mut(),
            descriptor["queries"].get(key).and_then(Value::as_object),
        )
    {
        for (name, value) in query {
            target.insert(name.clone(), value.clone());
        }
    }
    let fields = descriptor["fields"].as_array()?.clone();
    let by_key: HashMap<String, &Value> = fields
        .iter()
        .filter(|field| field["key"].is_string())
        .map(|field| (field["key"].as_str().unwrap_or_default().to_owned(), field))
        .collect();
    let group_by = params["group_by"].as_str().unwrap_or_default();
    let Some(field) = by_key.get(group_by).copied() else {
        return Some(BoardData {
            columns: Vec::new(),
            total: 0,
            limit: BOARD_LIMIT,
            truncated: false,
        });
    };
    let (status_kind, words) = board_plan(descriptor, field);
    let shown: Vec<&Value> = params["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(|key| by_key.get(key).copied())
        .collect();
    let shown_keys: Vec<String> = shown
        .iter()
        .map(|field| field["key"].as_str().unwrap_or_default().to_owned())
        .collect();
    let labels: Vec<(String, String)> = shown
        .iter()
        .map(|field| {
            (
                field["key"].as_str().unwrap_or_default().to_owned(),
                field_label(field),
            )
        })
        .collect();
    let fields_json = serde_json::to_string(&fields).ok()?;
    let board_sql = "SELECT e.entry_id::text, e.title,
                to_char(e.reported_at AT TIME ZONE 'Asia/Shanghai', 'MM-DD HH24:MI'),
                COALESCE(e.extra->>$2, ''), e.status,
                COALESCE((SELECT jsonb_object_agg(f->>'key', COALESCE(
                    CASE f->>'map_to' WHEN 'title' THEN e.title WHEN 'status' THEN
                        COALESCE(e.extra->>(f->>'key'), e.status)
                        WHEN 'blocked_reason' THEN e.blocked_reason
                        WHEN 'progress_value' THEN e.progress_value::text
                        WHEN 'note' THEN e.note WHEN 'evidence' THEN e.evidence END,
                    e.extra->>(f->>'key')))
                    FROM jsonb_array_elements($3::jsonb) f
                    WHERE f ? 'key'), '{}')::text
         FROM oams.interface_entries e
         WHERE PAGE_SCOPE AND e.status_entry = 'active' AND e.entry_mode = 'live'
         ORDER BY e.reported_at DESC, e.entry_id DESC LIMIT 201"
        .replace("PAGE_SCOPE", PAGE_SCOPE);
    let rows: Vec<(String, String, String, String, String, String)> = sqlx::query_as(&board_sql)
        .bind(active_id)
        .bind(group_by)
        .bind(&fields_json)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    let truncated = rows.len() as u64 > BOARD_LIMIT;
    let mut columns: Vec<BoardColumn> = words
        .iter()
        .map(|word| BoardColumn {
            key: word.clone(),
            label: word.clone(),
            count: 0,
            cards: Vec::new(),
        })
        .collect();
    let mut cards = 0u64;
    for (entry_id, title, reported_at, word, standard, values) in
        rows.into_iter().take(BOARD_LIMIT as usize)
    {
        let name = board_column_name(descriptor, status_kind, word.trim(), &standard, &words);
        let index = match columns.iter().position(|column| column.key == name) {
            Some(index) => index,
            None => {
                columns.push(BoardColumn {
                    key: name.clone(),
                    label: name.clone(),
                    count: 0,
                    cards: Vec::new(),
                });
                columns.len() - 1
            }
        };
        let parsed = serde_json::from_str::<Value>(&values).unwrap_or(Value::Null);
        let cells = record_cells(&parsed, &shown_keys, &labels, &by_key, choices)
            .into_iter()
            .take(2)
            .collect();
        columns[index].cards.push(BoardCard {
            entry_id,
            title,
            reported_at,
            values: cells,
        });
        columns[index].count += 1;
        cards += 1;
    }
    // 「未填写 / 其他」排在最后，且只在真有记录时出现。
    let mut ordered: Vec<BoardColumn> = Vec::new();
    let mut blanks: Vec<BoardColumn> = Vec::new();
    for column in columns {
        if column.key == BOARD_BLANK || column.key == BOARD_OTHER {
            if column.count > 0 {
                blanks.push(column);
            }
        } else {
            ordered.push(column);
        }
    }
    ordered.extend(blanks);
    let total = if truncated {
        sqlx::query_scalar::<_, i64>(
            &"SELECT count(*) FROM oams.interface_entries e
             WHERE PAGE_SCOPE AND e.status_entry = 'active' AND e.entry_mode = 'live'"
                .replace("PAGE_SCOPE", PAGE_SCOPE),
        )
        .bind(active_id)
        .fetch_one(pool)
        .await
        .unwrap_or(cards as i64) as u64
    } else {
        cards
    };
    Some(BoardData {
        columns: ordered,
        total,
        limit: BOARD_LIMIT,
        truncated,
    })
}

/// 记录详情：选中一条就画它，没选就提示去列表点，整页还没记录时说人话。
enum DetailState {
    Record {
        entry_id: String,
        head: String,
        reporter: String,
        reported_at: String,
        facts: Vec<(String, String)>,
        files: Vec<(String, String, String, i32, Option<String>)>,
        children: Vec<(String, String, String)>,
    },
    Pick,
    Empty,
}

async fn load_detail(
    pool: &PgPool,
    active_id: &str,
    descriptor: &Value,
    node: &Value,
    record: Option<&str>,
    choices: &FieldChoices,
) -> DetailState {
    let fields = descriptor["fields"].as_array().cloned().unwrap_or_default();
    let by_key: HashMap<String, &Value> = fields
        .iter()
        .filter(|field| field["key"].is_string())
        .map(|field| (field["key"].as_str().unwrap_or_default().to_owned(), field))
        .collect();
    let named: Vec<String> = node["params"]["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|key| by_key.contains_key(*key))
        .map(str::to_owned)
        .collect();
    let keys: Vec<String> = if named.is_empty() {
        fields
            .iter()
            .filter_map(|field| field["key"].as_str().map(str::to_owned))
            .collect()
    } else {
        named
    };
    let labels: Vec<(String, String)> = keys
        .iter()
        .map(|key| {
            let label = by_key
                .get(key)
                .map(|field| field_label(field))
                .unwrap_or_else(|| key.clone());
            (key.clone(), label)
        })
        .collect();
    let wanted = record.filter(|id| canonical_uuid(id));
    if let Some(wanted) = wanted {
        let fields_json = serde_json::to_string(&fields).unwrap_or_else(|_| "[]".to_owned());
        let detail_sql = "SELECT e.title, COALESCE(m.display_name, ''),
                    to_char(e.reported_at AT TIME ZONE 'Asia/Shanghai', 'MM-DD HH24:MI'),
                    COALESCE((SELECT jsonb_object_agg(f->>'key', COALESCE(
                        CASE f->>'map_to' WHEN 'title' THEN e.title WHEN 'status' THEN
                            COALESCE(e.extra->>(f->>'key'), e.status)
                            WHEN 'blocked_reason' THEN e.blocked_reason
                            WHEN 'progress_value' THEN e.progress_value::text
                            WHEN 'note' THEN e.note WHEN 'evidence' THEN e.evidence END,
                        e.extra->>(f->>'key')))
                        FROM jsonb_array_elements($3::jsonb) f
                        WHERE f ? 'key'), '{}')::text
             FROM oams.interface_entries e
             LEFT JOIN oams.workforce_members m ON m.member_id = e.reported_by
             WHERE e.entry_id = $2::text::uuid AND PAGE_SCOPE
               AND e.status_entry = 'active'"
            .replace("PAGE_SCOPE", PAGE_SCOPE);
        let found: Option<(String, String, String, String)> = sqlx::query_as(&detail_sql)
            .bind(active_id)
            .bind(wanted)
            .bind(&fields_json)
            .fetch_optional(pool)
            .await
            .unwrap_or(None);
        if let Some((title, reporter, reported_at, values)) = found {
            let parsed = serde_json::from_str::<Value>(&values).unwrap_or(Value::Null);
            let title_key = keys
                .iter()
                .find(|key| {
                    by_key
                        .get(*key)
                        .map(|field| field["map_to"].as_str() == Some("title"))
                        .unwrap_or(false)
                })
                .cloned()
                .or_else(|| keys.first().cloned());
            let head = title_key
                .as_deref()
                .map(|key| display_text(by_key[key], parsed[key].as_str().unwrap_or(""), choices))
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| title.clone());
            let facts = keys
                .iter()
                .zip(labels.iter())
                .map(|(key, (_, label))| {
                    let raw = parsed[key].as_str().unwrap_or_default();
                    let text = match by_key.get(key) {
                        Some(field) => {
                            let shown = display_text(field, raw, choices);
                            if shown.is_empty()
                                && !raw.is_empty()
                                && matches!(field["type"].as_str(), Some("member" | "relation"))
                            {
                                "—".to_owned()
                            } else {
                                shown
                            }
                        }
                        None => raw.to_owned(),
                    };
                    (
                        label.clone(),
                        if text.is_empty() {
                            "—".to_owned()
                        } else {
                            text
                        },
                    )
                })
                .collect();
            let mut files: Vec<(String, String, String, i32, Option<String>)> = sqlx::query_as(
                "SELECT f.file_id::text, f.filename, f.content_type, f.version_no, f.sha256
                 FROM oams.entry_files f
                 JOIN oams.interface_entries e ON e.entry_id = f.entry_id
                 WHERE f.entry_id = $1::text::uuid AND f.status_entry = 'active'
                   AND e.status_entry = 'active'
                   AND e.interface_id IN (SELECT v.interface_id FROM oams.interfaces v
                       WHERE (v.org_unit_id, v.slug) = (SELECT w.org_unit_id, w.slug
                           FROM oams.interfaces w WHERE w.interface_id = $2::text::uuid))
                 ORDER BY f.filename, f.version_no DESC, f.file_id",
            )
            .bind(wanted)
            .bind(active_id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
            // 文本类凭证读前 4 KB 给详情页做预览；读不到就只留下载。
            for file in &mut files {
                if matches!(
                    file.2.as_str(),
                    "text/plain" | "text/csv" | "text/markdown" | "application/json"
                ) {
                    let path = super::collab::upload_directory().join(&file.0);
                    file.4 = tokio::fs::read_to_string(&path)
                        .await
                        .ok()
                        .map(|text| text.chars().take(4000).collect());
                }
            }
            let children: Vec<(String, String, String)> = sqlx::query_as(
                "SELECT entry_id::text, COALESCE(title, ''),
                        to_char(reported_at AT TIME ZONE 'Asia/Shanghai', 'MM-DD HH24:MI')
                   FROM oams.interface_entries
                  WHERE parent_entry_id = $1::text::uuid AND status_entry = 'active'
                  ORDER BY reported_at, entry_id",
            )
            .bind(wanted)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
            return DetailState::Record {
                entry_id: wanted.to_owned(),
                head,
                reporter,
                reported_at,
                facts,
                files,
                children,
            };
        }
    }
    let total: i64 = sqlx::query_scalar(
        &"SELECT count(*) FROM oams.interface_entries e
         WHERE PAGE_SCOPE AND e.status_entry = 'active' AND e.entry_mode = 'live'"
            .replace("PAGE_SCOPE", PAGE_SCOPE),
    )
    .bind(active_id)
    .fetch_one(pool)
    .await
    .unwrap_or(0);
    if total == 0 {
        DetailState::Empty
    } else {
        DetailState::Pick
    }
}

fn record_link(params: &HashMap<String, String>, page: u64, show_mine: bool) -> String {
    let mut pairs: Vec<(String, String)> = params
        .iter()
        .filter(|(name, _)| !matches!(name.as_str(), "page" | "show_mine"))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    pairs.push((
        "show_mine".to_owned(),
        if show_mine { "1" } else { "0" }.to_owned(),
    ));
    pairs.push(("page".to_owned(), page.to_string()));
    pairs.sort();
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (name, value) in pairs {
        serializer.append_pair(&name, &value);
    }
    serializer.finish()
}

/// 审批预览用的空清单：标题与一句人话，不摆空表格。
fn render_empty_record_list(params: &Value) -> String {
    let title = params["title"]
        .as_str()
        .filter(|title| !title.is_empty())
        .map(|title| format!("<h4 class=\"wh-module-title\">{}</h4>", escape_text(title)))
        .unwrap_or_default();
    format!(
        "<section class=\"wh-m wh-display wh-record-list\" data-type=\"record_list\">{title}<p class=\"wh-empty\">这一页还没有记录。</p></section>"
    )
}

fn render_empty_record_table(params: &Value) -> String {
    let title = params["title"]
        .as_str()
        .filter(|title| !title.is_empty())
        .map(|title| format!("<h4 class=\"wh-module-title\">{}</h4>", escape_text(title)))
        .unwrap_or_default();
    format!(
        "<section class=\"wh-m wh-display wh-record-table\" data-type=\"record_table\">{title}<p class=\"wh-empty\">这一页还没有记录，填第一条后会出现在这张表里。</p></section>"
    )
}

/// 可编辑记录表格：一张表里既看记录、又能改，还能直接补一条。
/// 表格行是记录，最后一列是行内修改；行下面是新增表单。页面如果已有别的填报模块
/// （外层已经是 form），新增控件就并入外层表单，避免表单套表单。
fn render_record_table(data: &RecordData, params: &Value, context: &RenderContext<'_>) -> String {
    let title = params["title"]
        .as_str()
        .filter(|title| !title.is_empty())
        .map(|title| format!("<h4 class=\"wh-module-title\">{}</h4>", escape_text(title)))
        .unwrap_or_default();
    let mut html = format!(
        "<section class=\"wh-m wh-display wh-record-table\" data-type=\"record_table\">{title}"
    );
    if data.rows.is_empty() {
        html.push_str("<p class=\"wh-empty\">这一页还没有记录，填第一条后会出现在这张表里。</p>");
    } else {
        let first = data.rows.first();
        let headers = first
            .map(|row| {
                row.values
                    .iter()
                    .filter(|(key, _, _)| key != &row.title_key)
                    .map(|(_, label, _)| escape_text(label))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        html.push_str("<div class=\"wh-table-controls\"><table class=\"wh-table wh-record-table-grid\"><thead><tr><th>标题</th>");
        for label in &headers {
            html.push_str(&format!("<th>{label}</th>"));
        }
        html.push_str("<th>修改</th></tr></thead><tbody>");
        for row in &data.rows {
            html.push_str("<tr>");
            html.push_str(&format!(
                "<td data-label=\"标题\"><a class=\"wh-record-link\" href=\"{}\">{}</a></td>",
                escape_text(&record_href(context, &row.entry_id)),
                escape_text(if row.title.is_empty() {
                    "—"
                } else {
                    &row.title
                })
            ));
            for (key, label, text) in &row.values {
                if key == &row.title_key {
                    continue;
                }
                html.push_str(&format!(
                    "<td data-label=\"{}\">{}</td>",
                    escape_text(label),
                    escape_text(if text.is_empty() { "—" } else { text })
                ));
            }
            html.push_str(&format!(
                "<td data-label=\"修改\">{}</td></tr>",
                row_edit_form(context, row, data)
            ));
        }
        html.push_str("</tbody></table></div>");
    }
    html.push_str(&record_add_form(context));
    html.push_str("</section>");
    html
}

/// 表格底部的新增表单：只收还没被别的模块画过的可写字段。
fn record_add_form(context: &RenderContext<'_>) -> String {
    if !context.can_write {
        return String::new();
    }
    let Some(descriptor) = context.descriptor else {
        return String::new();
    };
    let Some(fields) = descriptor["fields"].as_array() else {
        return String::new();
    };
    let pending: Vec<Value> = {
        let seen = context.seen.borrow();
        fields
            .iter()
            .filter(|field| {
                let key = field["key"].as_str().unwrap_or_default();
                !key.is_empty()
                    && !seen.contains(key)
                    && !matches!(
                        field["map_to"].as_str().unwrap_or(""),
                        "status" | "display_only" | "sample_status" | "approval_status"
                    )
                    && field["type"].as_str() != Some("file")
            })
            .cloned()
            .collect()
    };
    if pending.is_empty() {
        return String::new();
    }
    let mut inputs = String::new();
    for field in &pending {
        let Some(key) = field["key"].as_str() else {
            continue;
        };
        let textarea = matches!(field["map_to"].as_str(), Some("note" | "blocked_reason"));
        inputs.push_str(&field_input(context, field, key, textarea, ""));
    }
    if context.form_active {
        format!(
            "<details class=\"wh-record-add\"><summary>＋ 新增一条</summary><div class=\"wh-record-add-fields\">{inputs}</div><p class=\"wh-table-hint\">填好后用页尾的「提交」按钮保存。</p></details>"
        )
    } else {
        format!(
            "<details class=\"wh-record-add\"><summary>＋ 新增一条</summary><form method=\"post\" action=\"{path}\"><input type=\"hidden\" name=\"csrf\" value=\"{csrf}\"><div class=\"wh-record-add-fields\">{inputs}</div><button class=\"wh-btn-sm\" type=\"submit\">保存这条</button></form></details>",
            path = escape_text(context.path),
            csrf = escape_text(&csrf(context.token, b"oams:interface-form:v1")),
        )
    }
}

/// 审批预览用的看板：按声明算出列，卡片为空——看的是「这一页长什么样」。
fn sample_board(descriptor: &Value, params: &Value) -> BoardData {
    let mut columns = Vec::new();
    if let Some(field) = descriptor["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|field| field["key"].as_str() == params["group_by"].as_str())
    {
        let mut words: Vec<String> = field["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|word| !word.trim().is_empty())
            .map(str::to_owned)
            .collect();
        if field["map_to"].as_str() == Some("status")
            && let Some(mapping) = descriptor["status_map"].as_object()
        {
            for word in mapping.keys() {
                if !words.iter().any(|known| known == word) {
                    words.push(word.clone());
                }
            }
        }
        columns = words
            .into_iter()
            .map(|word| BoardColumn {
                key: word.clone(),
                label: word,
                count: 0,
                cards: Vec::new(),
            })
            .collect();
    }
    BoardData {
        columns,
        total: 0,
        limit: BOARD_LIMIT,
        truncated: false,
    }
}

/// 审批预览用的提醒条：数量写「若干」，让人看得见形状与措辞。
fn render_sample_notice(params: &Value) -> String {
    let tone = match params["tone"].as_str() {
        Some("warn") => "warn",
        _ => "info",
    };
    let text = params["text"]
        .as_str()
        .unwrap_or_default()
        .replace("{count}", "若干");
    format!(
        "<section class=\"wh-m\" data-type=\"notice_rule\"><div class=\"wh-notice-bar is-{tone}\"><span class=\"wh-notice-sum\"><span class=\"wh-notice-dot\" aria-hidden=\"true\"></span><span class=\"wh-notice-text\">{}</span></span></div></section>",
        escape_text(&text)
    )
}

fn render_board(params: &Value, board: &BoardData, context: &RenderContext<'_>) -> String {
    let mut html = String::from("<section class=\"wh-m wh-display wh-board\" data-type=\"board\">");
    if let Some(title) = params["title"].as_str().filter(|title| !title.is_empty()) {
        html.push_str(&format!(
            "<h4 class=\"wh-module-title\">{}</h4>",
            escape_text(title)
        ));
    }
    if board.columns.is_empty() {
        html.push_str("<p class=\"wh-empty\">还没有记录。</p></section>");
        return html;
    }
    html.push_str("<div class=\"wh-board-cols\">");
    for column in &board.columns {
        html.push_str(&format!(
            "<section class=\"wh-board-col\" data-state=\"{}\"><header class=\"wh-board-col-head\"><span class=\"wh-board-col-name\">{}</span><span class=\"wh-board-col-count\">{}</span></header><div class=\"wh-board-cards\">",
            escape_text(&column.key),
            escape_text(&column.label),
            column.count
        ));
        for card in &column.cards {
            html.push_str(&format!(
                "<a class=\"wh-board-card\" href=\"{}\"><span class=\"wh-board-card-title\">{}</span>",
                escape_text(&record_href(context, &card.entry_id)),
                escape_text(&card.title)
            ));
            if !card.values.is_empty() {
                html.push_str("<span class=\"wh-board-card-fields\">");
                for (_, label, text) in &card.values {
                    html.push_str(&format!(
                        "<span class=\"wh-board-card-field\"><span class=\"wh-board-card-key\">{}</span><span class=\"wh-board-card-value\">{}</span></span>",
                        escape_text(label),
                        escape_text(text)
                    ));
                }
                html.push_str("</span>");
            }
            if !card.reported_at.is_empty() {
                html.push_str(&format!(
                    "<span class=\"wh-board-card-time\">{}</span>",
                    escape_text(&card.reported_at)
                ));
            }
            html.push_str("</a>");
        }
        if column.cards.is_empty() {
            html.push_str("<p class=\"wh-board-empty\">没有</p>");
        }
        html.push_str("</div></section>");
    }
    html.push_str("</div>");
    if board.truncated {
        html.push_str(&format!(
            "<p class=\"wh-board-note\">共 {} 条，仅列出最近 {} 条。</p>",
            board.total, board.limit
        ));
    }
    html.push_str("</section>");
    html
}

fn render_record_detail(
    params: &Value,
    detail: &DetailState,
    context: &RenderContext<'_>,
) -> String {
    let mut html = String::from(
        "<section class=\"wh-m wh-display wh-record-detail\" data-type=\"record_detail\">",
    );
    if let Some(title) = params["title"].as_str().filter(|title| !title.is_empty()) {
        html.push_str(&format!(
            "<h4 class=\"wh-module-title\">{}</h4>",
            escape_text(title)
        ));
    }
    match detail {
        DetailState::Record {
            entry_id,
            head,
            reporter,
            reported_at,
            facts,
            files,
            children,
        } => {
            html.push_str(&format!(
                "<div class=\"wh-record-detail-head\"><span class=\"wh-record-title\">{}</span><span class=\"wh-record-meta\"><span class=\"wh-record-who\">{}</span><span class=\"wh-record-when\">{}</span></span></div><dl class=\"wh-record-facts\">",
                escape_text(head),
                escape_text(reporter),
                escape_text(reported_at)
            ));
            for (label, text) in facts {
                html.push_str(&format!(
                    "<div class=\"wh-record-fact\"><dt>{}</dt><dd>{}</dd></div>",
                    escape_text(label),
                    escape_text(text)
                ));
            }
            html.push_str("</dl>");
            html.push_str(&format!(
                "<p class=\"wh-meta\">编号 {}</p>",
                escape_text(entry_id.get(..8).unwrap_or(&entry_id))
            ));
            if !children.is_empty() {
                html.push_str("<div class=\"wh-child-list\"><span class=\"wh-meta\">挂在这条下面的记录</span><ul>");
                for (child, title, when) in children {
                    html.push_str(&format!(
                        "<li><a href=\"{}?record={}\">{}</a><span class=\"wh-meta\">{}</span></li>",
                        escape_text(&record_href(context, child)),
                        escape_text(child),
                        escape_text(title),
                        escape_text(when)
                    ));
                }
                html.push_str("</ul></div>");
            }
            html.push_str("<div class=\"files\">");
            for (id, filename, content_type, version, preview) in files {
                let url = format!("/files/{id}");
                let badge = format!("v{version}");
                if content_type.starts_with("image/") {
                    html.push_str(&format!(
                        "<a class=\"file-thumb\" href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\" title=\"{} {}\" aria-label=\"打开凭证 {} {}\"><img src=\"{}\" alt=\"{}\" loading=\"lazy\"><span class=\"file-version\">{}</span></a>",
                        escape_text(&url),
                        escape_text(filename),
                        badge,
                        escape_text(filename),
                        badge,
                        escape_text(&url),
                        escape_text(filename),
                        badge
                    ));
                } else if content_type == "application/pdf" {
                    html.push_str(&format!(
                        "<details class=\"file-preview\"><summary class=\"file-chip\"><span>{}</span><span class=\"file-version\">{}</span></summary><iframe class=\"file-frame\" src=\"{}\" title=\"{}\" loading=\"lazy\"></iframe></details>",
                        escape_text(filename),
                        badge,
                        escape_text(&url),
                        escape_text(filename)
                    ));
                } else if let Some(text) = preview {
                    html.push_str(&format!(
                        "<details class=\"file-preview\"><summary class=\"file-chip\"><span>{}</span><span class=\"file-version\">{}</span></summary><pre class=\"file-text\">{}</pre></details>",
                        escape_text(filename),
                        badge,
                        escape_text(&text)
                    ));
                } else {
                    html.push_str(&format!(
                        "<a class=\"file-chip\" href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\"><span>{}</span><span class=\"file-version\">{}</span></a>",
                        escape_text(&url),
                        escape_text(filename),
                        badge
                    ));
                }
            }
            if context.can_write && !context.token.is_empty() {
                let action = format!(
                    "/departments/{}/{}/entries/{}/files",
                    context.org, context.page, entry_id
                );
                html.push_str(&format!(
                    "<form method=\"post\" action=\"{}\" enctype=\"multipart/form-data\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><label class=\"file-add\">上传凭证<input type=\"file\" name=\"file\" accept=\".png,.jpg,.jpeg,.webp,.pdf,.txt,.csv,.md,.json,.docx,.xlsx,.zip\" required hidden onchange=\"if(this.files.length)this.form.submit()\"></label></form>",
                    escape_text(&action),
                    csrf(context.token, b"oams:interface-form:v1")
                ));
            }
            html.push_str("</div>");
        }
        DetailState::Empty => {
            html.push_str("<p class=\"wh-empty\">这一页还没有记录。</p>");
        }
        DetailState::Pick => {
            html.push_str("<p class=\"wh-empty\">从列表点一条记录，它的内容显示在这里。</p>");
        }
    }
    html.push_str("</section>");
    html
}

// ---------------------------------------------------------------------------
// 填报控件：按字段类型画一个能交上去的控件，名字就是字段 key
// ---------------------------------------------------------------------------

/// 一个标准来源（字段 key 或声明过的 map_to）对应的字段。
fn field_for<'a>(context: &'a RenderContext<'_>, source: &str) -> Option<&'a Value> {
    context.descriptor?["fields"]
        .as_array()?
        .iter()
        .find(|field| {
            field["key"].as_str() == Some(source) || field["map_to"].as_str() == Some(source)
        })
}

/// 这个字段当前的展示值（最新一条记录），没有就是空串。
fn field_value<'a>(context: &'a RenderContext<'_>, field: &Value) -> &'a str {
    field["key"]
        .as_str()
        .and_then(|key| context.values.get(key))
        .map(String::as_str)
        .unwrap_or("")
}

/// 画一个控件并记下这个字段已经画过（页尾就不再多补一个输入框）。
///
/// 名字默认就是字段 key；表格每行传 `key@行号`，子表传 `store_key.行.列`。
fn field_input(
    context: &RenderContext<'_>,
    field: &Value,
    name: &str,
    textarea: bool,
    value: &str,
) -> String {
    let key = field["key"].as_str().unwrap_or_default();
    context.seen.borrow_mut().insert(key.to_owned());
    let number = context.uid.get() + 1;
    context.uid.set(number);
    let id = format!("wh-f-{number}");
    let label = escape_text(&field_label(field));
    let name = escape_text(name);
    let value = escape_text(value);
    match field["type"].as_str().unwrap_or("text") {
        "enum" => {
            let mut options = String::new();
            for option in field["options"].as_array().into_iter().flatten() {
                let Some(option) = option.as_str() else {
                    continue;
                };
                let selected = if option == value { " selected" } else { "" };
                options.push_str(&format!(
                    "<option{selected}>{}</option>",
                    escape_text(option)
                ));
            }
            format!(
                "<label class=\"wh-field\" for=\"{id}\">{label}<select class=\"wh-input\" id=\"{id}\" name=\"{name}\"><option value=\"\">请选择</option>{options}</select></label>"
            )
        }
        "bool" => format!(
            "<label class=\"wh-field wh-field-bool\" for=\"{id}\">{label}<input type=\"hidden\" name=\"{name}\" value=\"false\"><input class=\"wh-input\" id=\"{id}\" name=\"{name}\" type=\"checkbox\" value=\"true\"{checked}></label>",
            checked = if value == "true" { " checked" } else { "" }
        ),
        "date" => format!(
            "<label class=\"wh-field\" for=\"{id}\">{label}<input class=\"wh-input\" id=\"{id}\" name=\"{name}\" type=\"date\" value=\"{value}\"></label>"
        ),
        "number" | "money" | "percent" => format!(
            "<label class=\"wh-field\" for=\"{id}\">{label}<input class=\"wh-input\" id=\"{id}\" name=\"{name}\" type=\"number\" step=\"any\" value=\"{value}\"></label>"
        ),
        "multi_enum" => {
            let picked: Vec<&str> = value.split(',').map(str::trim).collect();
            let mut options = String::new();
            for option in field["options"].as_array().into_iter().flatten() {
                let Some(option) = option.as_str() else {
                    continue;
                };
                let on = if picked.contains(&option) {
                    " checked"
                } else {
                    ""
                };
                options.push_str(&format!(
                    "<label><input type=\"checkbox\" name=\"{name}\" value=\"{}\"{on}> {}</label>",
                    escape_text(option),
                    escape_text(option)
                ));
            }
            format!(
                "<div class=\"wh-field\" role=\"group\" aria-label=\"{label}\">{label}<div class=\"wh-inline\">{options}</div></div>"
            )
        }
        _ if textarea => format!(
            "<label class=\"wh-field\" for=\"{id}\">{label}<textarea class=\"wh-input\" id=\"{id}\" name=\"{name}\">{value}</textarea></label>"
        ),
        _ => format!(
            "<label class=\"wh-field\" for=\"{id}\">{label}<input class=\"wh-input\" id=\"{id}\" name=\"{name}\" type=\"text\" value=\"{value}\"></label>"
        ),
    }
}

/// 按标准来源画控件：页面上没有这个字段就不画。
fn input_for(context: &RenderContext<'_>, source: &str, textarea: bool) -> String {
    match field_for(context, source) {
        Some(field) => {
            let key = field["key"].as_str().unwrap_or(source);
            let value = field_value(context, field).to_owned();
            field_input(context, field, key, textarea, &value)
        }
        None => String::new(),
    }
}

/// 页尾补上没有任何模块画到的字段：作者声明了、模块没画，就还是得能填。
fn unshown_fields(context: &RenderContext<'_>) -> String {
    let Some(fields) = context
        .descriptor
        .and_then(|descriptor| descriptor["fields"].as_array())
    else {
        return String::new();
    };
    // 先把还没画过的字段挑出来，再逐个画（画控件时也会记这个字段，不能同时读着）。
    let pending: Vec<Value> = {
        let seen = context.seen.borrow();
        fields
            .iter()
            .filter(|field| field["key"].as_str().is_some_and(|key| !seen.contains(key)))
            .cloned()
            .collect()
    };
    let mut html = String::new();
    for field in &pending {
        let Some(key) = field["key"].as_str() else {
            continue;
        };
        let textarea = matches!(field["map_to"].as_str(), Some("note" | "blocked_reason"));
        let value = field_value(context, field).to_owned();
        html.push_str(&field_input(context, field, key, textarea, &value));
    }
    if html.is_empty() {
        return String::new();
    }
    format!(
        "<section class=\"wh-m wh-input wh-unshown-fields\"><div class=\"wh-card-body\">{html}</div></section>"
    )
}

// ---------------------------------------------------------------------------
// 数据模块渲染：子表、明细表、时间线、条件提醒、排行、嵌入、图片、凭证
// ---------------------------------------------------------------------------

/// 一条记录在条件提醒里用到的部分：值、状态词、距今小时。
struct NoticeEntry {
    entry_id: String,
    title: String,
    standard: String,
    word: String,
    hours: f64,
    values: HashMap<String, String>,
}

struct NoticeData {
    key: Option<String>,
    count: usize,
    items: Vec<(String, String)>,
}

/// 上一版记录的展示串（与 Python 的 `_interface_values` 同一套回填口径）。
fn map_values(descriptor: &Value, entry: &Value) -> HashMap<String, String> {
    let mut values = HashMap::new();
    let Some(fields) = descriptor["fields"].as_array() else {
        return values;
    };
    for field in fields {
        let Some(key) = field["key"].as_str() else {
            continue;
        };
        let raw = match field["map_to"].as_str() {
            Some("status") => entry["status"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_default(),
            Some(
                target @ ("title" | "blocked_reason" | "progress_value" | "note" | "evidence"),
            ) => {
                let column = entry[target].as_str().unwrap_or_default();
                column.to_owned()
            }
            _ => entry["extra"]
                .get(key)
                .map(|value| match value {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                })
                .unwrap_or_default(),
        };
        values.insert(key.to_owned(), raw);
    }
    values
}

/// 这一页最新一条正式记录的值：表单回填与图片、凭证、子表这些块都读它。
async fn load_page_values(
    pool: &PgPool,
    active_id: &str,
    descriptor: &Value,
) -> HashMap<String, String> {
    let entry: Option<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('title', title, 'status', status,
            'blocked_reason', blocked_reason, 'progress_value', progress_value,
            'note', note, 'evidence', evidence, 'extra', COALESCE(extra, '{}'::jsonb))
         FROM oams.interface_entries
         WHERE interface_id = $1::text::uuid AND status_entry = 'active' AND entry_mode = 'live'
         ORDER BY reported_at DESC, entry_id DESC LIMIT 1",
    )
    .bind(active_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    match entry {
        Some(entry) => map_values(descriptor, &entry),
        None => HashMap::new(),
    }
}

fn value_of<'a>(context: &'a RenderContext<'_>, source: &str) -> &'a str {
    let field_key = context.descriptor.and_then(|descriptor| {
        descriptor["fields"]
            .as_array()
            .and_then(|fields| {
                fields.iter().find(|field| {
                    field["key"].as_str() == Some(source)
                        || field["map_to"].as_str() == Some(source)
                })
            })
            .and_then(|field| field["key"].as_str())
    });
    context
        .values
        .get(field_key.unwrap_or(source))
        .map(String::as_str)
        .unwrap_or("")
}

fn safe_url(value: &str) -> String {
    let raw = value.trim();
    if raw.is_empty() {
        return String::new();
    }
    match url::Url::parse(raw) {
        Ok(url) => match url.scheme().to_ascii_lowercase().as_str() {
            "http" | "https" | "mailto" => raw.to_owned(),
            _ => String::new(),
        },
        // 没有 scheme 的相对地址：链接可以，图片另有判据。
        Err(_) => {
            if raw.starts_with("//") {
                String::new()
            } else {
                raw.to_owned()
            }
        }
    }
}

fn safe_image_url(value: &str) -> String {
    let raw = safe_url(value);
    if raw.is_empty() {
        return String::new();
    }
    match url::Url::parse(&raw) {
        Ok(url) => match url.scheme().to_ascii_lowercase().as_str() {
            "http" | "https" => raw,
            _ => String::new(),
        },
        Err(_) => {
            if raw.starts_with('/') && !raw.starts_with("//") {
                raw
            } else {
                String::new()
            }
        }
    }
}

fn embed_problem(raw: &str) -> &'static str {
    let text = raw.trim();
    if text.is_empty() {
        return "嵌入地址要以 https:// 开头";
    }
    if text
        .chars()
        .any(|ch| ch.is_whitespace() || (ch as u32) < 0x20)
    {
        return "嵌入地址里不能有空格或换行";
    }
    // 与 Python 的 urlsplit 同一判据：`https:///x` 这种没有主机的地址不算完整网址。
    let authority = text
        .split_once("://")
        .map(|(_, rest)| rest)
        .filter(|rest| !rest.starts_with('/'));
    match authority.map(|_| url::Url::parse(text)) {
        Some(Ok(url))
            if (url.scheme().eq_ignore_ascii_case("https")
                || (url.scheme().eq_ignore_ascii_case("http")
                    && url.host_str().is_some_and(is_loopback_host)))
                && url.host_str().is_some_and(|host| !host.is_empty())
                && url.username().is_empty()
                && url.password().is_none() =>
        {
            ""
        }
        _ => "嵌入地址要以 https:// 开头",
    }
}

fn render_notice(params: &Value, notice: &NoticeData, context: &RenderContext<'_>) -> String {
    let tone = match params["tone"].as_str() {
        Some("warn") => "warn",
        _ => "info",
    };
    // 数量由后端填好，模板不再拼（与 Python 同一句话）。
    let text = params["text"]
        .as_str()
        .unwrap_or_default()
        .replace("{count}", &notice.count.to_string());
    let mut html = String::from("<section class=\"wh-m\" data-type=\"notice_rule\">");
    if notice.items.is_empty() {
        html.push_str(&format!(
            "<div class=\"wh-notice-bar is-{tone}\"><span class=\"wh-notice-sum\"><span class=\"wh-notice-dot\" aria-hidden=\"true\"></span><span class=\"wh-notice-text\">{}</span></span></div>",
            escape_text(&text)
        ));
    } else {
        html.push_str(&format!(
            "<details class=\"wh-notice-bar is-{tone}\"><summary class=\"wh-notice-sum\"><span class=\"wh-notice-dot\" aria-hidden=\"true\"></span><span class=\"wh-notice-text\">{}</span><span class=\"wh-notice-more\">看这几条</span></summary><ul class=\"wh-notice-items\">",
            escape_text(&text)
        ));
        for (title, entry_id) in notice.items.iter().take(3) {
            html.push_str(&format!(
                "<li><a class=\"wh-notice-item\" href=\"{}\">{}</a></li>",
                escape_text(&record_href(context, entry_id)),
                escape_text(title)
            ));
        }
        html.push_str("</ul></details>");
    }
    html.push_str("</section>");
    html
}

fn render_sub_list(params: &Value, context: &RenderContext<'_>) -> String {
    if context.form_active {
        return render_sub_list_input(params, context);
    }
    let fields: Vec<&Value> = params["fields"].as_array().into_iter().flatten().collect();
    let store_key = params["store_key"].as_str().unwrap_or("sub_list");
    let max_rows = params["max_rows"].as_u64().unwrap_or(20).clamp(1, 200);
    let rows: Vec<Value> = context
        .values
        .get(store_key)
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|parsed| parsed.as_array().cloned())
        .unwrap_or_default();
    let mut html = String::from("<section class=\"wh-m wh-sub-list\" data-type=\"sub_list\">");
    if rows.is_empty() {
        html.push_str("<p class=\"wh-empty\">还没有明细。</p>");
    } else {
        html.push_str("<div class=\"wh-sub-list-scroll\"><table class=\"wh-table wh-sub-list-table\"><thead><tr>");
        for field in &fields {
            html.push_str(&format!("<th>{}</th>", escape_text(&field_label(field))));
        }
        html.push_str("</tr></thead><tbody>");
        for row in rows.iter().take(max_rows as usize) {
            html.push_str("<tr>");
            for field in &fields {
                let key = field["key"].as_str().unwrap_or_default();
                let cell = row[key]
                    .as_str()
                    .filter(|text| !text.is_empty())
                    .unwrap_or("—");
                html.push_str(&format!(
                    "<td data-label=\"{}\">{}</td>",
                    escape_text(&field_label(field)),
                    escape_text(cell)
                ));
            }
            html.push_str("</tr>");
        }
        html.push_str("</tbody></table></div>");
    }
    html.push_str("</section>");
    html
}

/// 子表在填报态：一份带名字的格子，名字是 `store_key.行号.列名`。
fn render_sub_list_input(params: &Value, context: &RenderContext<'_>) -> String {
    let fields: Vec<&Value> = params["fields"].as_array().into_iter().flatten().collect();
    let store_key = params["store_key"].as_str().unwrap_or("sub_list");
    let rows: Vec<Value> = context
        .values
        .get(store_key)
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|parsed| parsed.as_array().cloned())
        .unwrap_or_default();
    let max_rows = params["max_rows"].as_u64().unwrap_or(20).clamp(1, 200) as usize;
    let mut html = String::from(
        "<section class=\"wh-m wh-sub-list wh-input\" data-type=\"sub_list\"><div class=\"wh-sub-list-scroll\"><table class=\"wh-table wh-sub-list-table\" data-sub-list><thead><tr>",
    );
    for field in &fields {
        html.push_str(&format!("<th>{}</th>", escape_text(&field_label(field))));
    }
    html.push_str("</tr></thead><tbody>");
    let rows: Vec<Value> = if rows.is_empty() {
        vec![json!({})]
    } else {
        rows.into_iter().take(max_rows).collect()
    };
    for (index, row) in rows.iter().enumerate() {
        html.push_str(&format!("<tr data-row=\"{index}\">"));
        for field in &fields {
            let key = field["key"].as_str().unwrap_or_default();
            let name = format!("{store_key}.{index}.{key}");
            let shown = row[key].as_str().unwrap_or_default();
            html.push_str(&format!(
                "<td data-label=\"{}\">{}</td>",
                escape_text(&field_label(field)),
                field_input(context, field, &name, false, shown)
            ));
        }
        html.push_str("</tr>");
    }
    html.push_str("</tbody></table></div></section>");
    html
}

/// 明细表在填报态：一行一条记录，格子名带 `@行号`。
fn render_table_input(params: &Value, context: &RenderContext<'_>) -> String {
    let columns: Vec<&Value> = params["columns"].as_array().into_iter().flatten().collect();
    if columns.is_empty() {
        return String::new();
    }
    let rows = params["rows"].as_u64().unwrap_or(1).clamp(1, 5);
    let mut html =
        String::from("<section class=\"wh-m wh-table-module wh-input\" data-type=\"table\">");
    if let Some(title) = params["title"].as_str().filter(|title| !title.is_empty()) {
        html.push_str(&format!(
            "<h4 class=\"wh-module-title\">{}</h4>",
            escape_text(title)
        ));
    }
    html.push_str("<div class=\"wh-table-controls\"><table class=\"wh-table\"><thead><tr>");
    for column in &columns {
        html.push_str(&format!("<th>{}</th>", escape_text(&field_label(column))));
    }
    html.push_str("</tr></thead><tbody>");
    for row in 0..rows {
        html.push_str(&format!("<tr data-row=\"{row}\">"));
        for column in &columns {
            let key = column["key"].as_str().unwrap_or_default();
            let name = format!("{key}@{row}");
            let value = if row == 0 {
                field_value(context, column).to_owned()
            } else {
                String::new()
            };
            html.push_str(&format!(
                "<td data-label=\"{}\">{}</td>",
                escape_text(&field_label(column)),
                field_input(context, column, &name, false, &value)
            ));
        }
        html.push_str("</tr>");
    }
    html.push_str("</tbody></table></div></section>");
    html
}

fn render_blocker_list(params: &Value, context: &RenderContext<'_>) -> String {
    let mut html =
        String::from("<section class=\"wh-m wh-blocker-list\" data-type=\"blocker_list\">");
    if let Some(title) = params["title"].as_str().filter(|title| !title.is_empty()) {
        html.push_str(&format!(
            "<h4 class=\"wh-module-title\">{}</h4>",
            escape_text(title)
        ));
    }
    if context.form_active {
        html.push_str(&input_for(context, "title", false));
        html.push_str(&input_for(context, "blocked_reason", true));
        html.push_str(&input_for(context, "needs_decision", false));
        html.push_str(&input_for(context, "status", false));
        html.push_str("</section>");
        return html;
    }
    let title = value_of(context, "title");
    let reason = value_of(context, "blocked_reason");
    let needs = value_of(context, "needs_decision");
    let word = value_of(context, "status");
    html.push_str(&format!(
        "<div class=\"wh-row\"><span class=\"wh-title\">{}</span>{}</div>",
        escape_text(if title.is_empty() {
            "阻塞事项"
        } else {
            title
        }),
        if word.is_empty() {
            "<span class=\"wh-badge wh-badge-empty\">—</span>".to_owned()
        } else {
            format!("<span class=\"wh-badge\">{}</span>", escape_text(word))
        }
    ));
    if !reason.is_empty() {
        html.push_str(&format!("<p class=\"wh-note\">{}</p>", escape_text(reason)));
    } else if !title.is_empty() {
        html.push_str("<p class=\"wh-empty\">未填写原因</p>");
    } else {
        html.push_str("<p class=\"wh-empty\">当前没有阻塞。</p>");
    }
    if !needs.is_empty() && needs != "false" {
        let shown = if needs == "true" { "是" } else { needs };
        html.push_str(&format!(
            "<p class=\"wh-evidence\">需要决策：{}</p>",
            escape_text(shown)
        ));
    }
    html.push_str("</section>");
    html
}

fn render_metric_input(params: &Value, context: &RenderContext<'_>) -> String {
    let unit = params["unit"].as_str().unwrap_or_default();
    let mut html =
        String::from("<section class=\"wh-m wh-metric-input\" data-type=\"metric_input\">");
    if let Some(title) = params["title"].as_str().filter(|title| !title.is_empty()) {
        html.push_str(&format!(
            "<h4 class=\"wh-module-title\">{}</h4>",
            escape_text(title)
        ));
    }
    if context.form_active {
        html.push_str(&input_for(context, "title", false));
        html.push_str("<div class=\"wh-inline\">");
        html.push_str(&input_for(context, "metric_value", false));
        if !unit.is_empty() {
            html.push_str(&format!(
                "<span class=\"wh-unit\">{}</span>",
                escape_text(unit)
            ));
        }
        html.push_str("</div></section>");
        return html;
    }
    let title = value_of(context, "title");
    let raw = value_of(context, "metric_value");
    let shown = if raw.is_empty() {
        "<em class=\"wh-num-empty\">未填</em>".to_owned()
    } else {
        escape_text(&format_number(raw, unit))
    };
    html.push_str(&format!(
        "<div class=\"wh-row\"><span class=\"wh-title\">{}</span><span class=\"wh-num\">{}{}</span></div></section>",
        escape_text(if title.is_empty() { "数值录入" } else { title }),
        shown,
        escape_text(unit)
    ));
    html
}

/// 查件框：普通 GET 表单，结果区装后端算好的那一块。
fn render_lookup_box(params: &Value, context: &RenderContext<'_>) -> String {
    let key_field = params["key_field"]
        .as_str()
        .filter(|key| !key.trim().is_empty())
        .unwrap_or("order_no");
    let label = params["label"]
        .as_str()
        .filter(|label| !label.is_empty())
        .unwrap_or("单号");
    let number = context.uid.get() + 1;
    context.uid.set(number);
    let uid = format!("wh-lookup-{number}");
    let mut html = format!(
        "<section class=\"wh-m wh-display wh-lookup-box\" data-type=\"lookup_box\" data-key-field=\"{}\">",
        escape_text(key_field)
    );
    if let Some(title) = params["title"].as_str().filter(|title| !title.is_empty()) {
        html.push_str(&format!(
            "<h4 class=\"wh-module-title\">{}</h4>",
            escape_text(title)
        ));
    }
    let disabled = if context.form_active { "" } else { " disabled" };
    let enter = if context.form_active {
        " onkeydown=\"if (event.key === 'Enter') { event.preventDefault(); this.parentNode.querySelector('.wh-lookup-go').click(); }\"".to_owned()
    } else {
        String::new()
    };
    let go = if context.form_active {
        format!(
            " hx-get=\"?\" hx-target=\"#{uid}-result\" hx-swap=\"innerHTML\" hx-include=\"#{uid}-input\" hx-trigger=\"click\" onclick=\"if (!document.getElementById('{uid}-input').value.trim()) event.stopImmediatePropagation();\""
        )
    } else {
        String::new()
    };
    let label = escape_text(label);
    html.push_str(&format!(
        "<div class=\"wh-lookup-form\"><label class=\"wh-field-label\" for=\"{uid}-input\">{label}</label><div class=\"wh-lookup-line\"><input class=\"wh-input\" id=\"{uid}-input\" name=\"lookup\" type=\"search\" placeholder=\"输入{label}\" autocomplete=\"off\"{enter}{disabled}><button class=\"wh-lookup-go\" type=\"button\"{go}{disabled}>查询</button></div><div class=\"wh-lookup-result\" id=\"{uid}-result\" aria-live=\"polite\">{}</div></div></section>",
        if context.lookup_result.is_empty() {
            "<p class=\"wh-empty\">输入单号后在这里看结果。</p>".to_owned()
        } else {
            context.lookup_result.clone()
        }
    ));
    html
}

/// 外部查询：按登记来源的状态画表单或结果，未登记就按「未开放」。
fn render_external_lookup(node: &Value, context: &RenderContext<'_>) -> String {
    let params = &node["params"];
    let key = node["key"].as_str().unwrap_or_default().to_owned();
    let state = context
        .external
        .get(&key)
        .cloned()
        .unwrap_or_else(|| json!({"state": "disabled"}));
    let status = state["state"].as_str().unwrap_or("disabled");
    let label = params["label"]
        .as_str()
        .filter(|label| !label.is_empty())
        .unwrap_or("关键词");
    let mut html = String::from(
        "<section class=\"wh-m wh-display wh-lookup-box\" data-type=\"external_lookup\">",
    );
    if matches!(
        status,
        "idle" | "ready" | "empty" | "invalid" | "unavailable"
    ) {
        let query = escape_text(state["query"].as_str().unwrap_or_default());
        let tab = if context.tab.is_empty() {
            String::new()
        } else {
            format!(
                "<input type=\"hidden\" name=\"tab\" value=\"{}\">",
                escape_text(context.tab)
            )
        };
        html.push_str(&format!(
            "<form method=\"get\" class=\"wh-lookup-form\"><input type=\"hidden\" name=\"source_block\" value=\"{key}\">{tab}<label class=\"wh-field-label\">{}</label><div class=\"wh-lookup-line\"><input class=\"wh-input\" type=\"search\" name=\"source_q\" required maxlength=\"100\" value=\"{query}\"><button class=\"wh-lookup-go\" type=\"submit\">查询</button></div></form>",
            escape_text(label)
        ));
    }
    match status {
        "ready" => {
            for row in state["rows"].as_array().into_iter().flatten() {
                let title = escape_text(row["title"].as_str().unwrap_or_default());
                let code = row["code"].as_str().unwrap_or_default();
                html.push_str(&format!(
                    "<article class=\"wh-lookup-hit\"><h3 class=\"wh-module-title\">{title}</h3>"
                ));
                if !code.is_empty() && code != row["title"].as_str().unwrap_or_default() {
                    html.push_str(&format!("<p class=\"wh-meta\">{}</p>", escape_text(code)));
                }
                for section in row["sections"].as_array().into_iter().flatten() {
                    html.push_str(&format!(
                        "<section><h4 class=\"wh-module-title\">{}</h4><dl class=\"wh-lookup-fields\">",
                        escape_text(section["label"].as_str().unwrap_or_default())
                    ));
                    for field in section["fields"].as_array().into_iter().flatten() {
                        let kind = field["kind"].as_str().unwrap_or("text");
                        let shown = match field["value"].as_str() {
                            Some(value) => escape_text(value),
                            None if kind == "number" => "暂无数据".to_owned(),
                            None => "—".to_owned(),
                        };
                        html.push_str(&format!(
                            "<div class=\"wh-lookup-line\"><dt>{}</dt><dd>{shown}</dd></div>",
                            escape_text(field["label"].as_str().unwrap_or_default())
                        ));
                    }
                    html.push_str("</dl></section>");
                }
                html.push_str("</article>");
            }
        }
        "empty" => html.push_str("<p class=\"wh-empty\">未找到匹配结果。</p>"),
        "invalid" => html.push_str("<p class=\"wh-empty\">请输入不超过 100 字的关键词。</p>"),
        "unavailable" => html.push_str("<p class=\"wh-empty\">暂时无法查询，请稍后重试。</p>"),
        _ => html.push_str("<p class=\"wh-empty\">当前页面未开放查询。</p>"),
    }
    html.push_str("</section>");
    html
}

fn render_activity_feed(params: &Value, context: &RenderContext<'_>) -> String {
    let limit = params["limit"].as_u64().unwrap_or(10) as usize;
    let mut html = String::from(
        "<section class=\"wh-m wh-display wh-activity-feed\" data-type=\"activity_feed\">",
    );
    if let Some(title) = params["title"].as_str().filter(|title| !title.is_empty()) {
        html.push_str(&format!(
            "<h4 class=\"wh-module-title\">{}</h4>",
            escape_text(title)
        ));
    }
    if context.activities.is_empty() {
        html.push_str("<p class=\"wh-empty\">还没有动态。</p></section>");
        return html;
    }
    html.push_str("<ul class=\"wh-feed\">");
    for (when, what, who) in context.activities.iter().take(limit) {
        html.push_str(&format!(
            "<li><span class=\"wh-feed-when\">{}</span><span class=\"wh-feed-what\">{}</span><span class=\"wh-feed-who\">{}</span></li>",
            escape_text(when),
            escape_text(what),
            escape_text(who)
        ));
    }
    html.push_str("</ul></section>");
    html
}

fn render_timeline(params: &Value, context: &RenderContext<'_>) -> String {
    if context.form_active {
        render_timeline_input(params, context)
    } else {
        render_timeline_plain(params, context)
    }
}

/// 时间线在填报态：声明节点照画，下面补标题、日期和状态三个控件。
fn render_timeline_input(params: &Value, context: &RenderContext<'_>) -> String {
    let html = render_timeline_plain(params, context);
    let html = html.trim_end_matches("</section>").to_owned();
    let mut form = String::new();
    form.push_str(&input_for(context, "title", false));
    form.push_str(&input_for(context, "due_at", false));
    form.push_str(&input_for(context, "status", false));
    format!("{html}<div class=\"wh-grid-3\">{form}</div></section>")
}

fn render_table_module(params: &Value, context: &RenderContext<'_>) -> String {
    if context.form_active {
        return render_table_input(params, context);
    }
    let columns: Vec<&Value> = params["columns"].as_array().into_iter().flatten().collect();
    if columns.is_empty() {
        return String::new();
    }
    let has_values = columns.iter().any(|column| {
        column["key"]
            .as_str()
            .map(|key| !value_of(context, key).is_empty())
            .unwrap_or(false)
    });
    let mut html = String::from("<section class=\"wh-m wh-table-module\" data-type=\"table\">");
    if let Some(title) = params["title"].as_str().filter(|title| !title.is_empty()) {
        html.push_str(&format!(
            "<h4 class=\"wh-module-title\">{}</h4>",
            escape_text(title)
        ));
    }
    if !has_values {
        html.push_str("<p class=\"wh-empty\">还没有明细。</p></section>");
        return html;
    }
    html.push_str("<table class=\"wh-table\"><thead><tr>");
    for column in &columns {
        html.push_str(&format!("<th>{}</th>", escape_text(&field_label(column))));
    }
    html.push_str("</tr></thead><tbody><tr>");
    for column in &columns {
        let label = field_label(column);
        let text = value_of(context, column["key"].as_str().unwrap_or_default());
        let shown = match context.descriptor.and_then(|descriptor| {
            descriptor["fields"].as_array().and_then(|fields| {
                fields
                    .iter()
                    .find(|field| field["key"].as_str() == column["key"].as_str())
            })
        }) {
            Some(field) => display_text(field, text, &context.choices),
            None => text.to_owned(),
        };
        html.push_str(&format!(
            "<td data-label=\"{}\">{}</td>",
            escape_text(&label),
            escape_text(if shown.is_empty() { "—" } else { &shown })
        ));
    }
    html.push_str("</tr></tbody></table></section>");
    html
}

fn render_timeline_plain(params: &Value, context: &RenderContext<'_>) -> String {
    let items: Vec<&Value> = params["items"].as_array().into_iter().flatten().collect();
    let mut html = String::from("<section class=\"wh-m wh-timeline\" data-type=\"timeline\">");
    if let Some(title) = params["title"].as_str().filter(|title| !title.is_empty()) {
        html.push_str(&format!(
            "<h4 class=\"wh-module-title\">{}</h4>",
            escape_text(title)
        ));
    }
    let current = value_of(context, "title");
    if items.is_empty() && current.is_empty() {
        html.push_str("<p class=\"wh-empty\">还没有里程碑。</p></section>");
        return html;
    }
    html.push_str("<ol class=\"wh-timeline-list\">");
    for item in &items {
        let tone = match item["status"].as_str() {
            Some("done") => "done",
            Some("blocked") => "blocked",
            _ => "planned",
        };
        html.push_str(&format!(
            "<li class=\"wh-timeline-item\"><span class=\"wh-dot wh-dot-{tone}\"></span><span class=\"wh-timeline-text\">{}</span>",
            escape_text(item["text"].as_str().unwrap_or_default())
        ));
        if let Some(due) = item["due"].as_str().filter(|due| !due.is_empty()) {
            html.push_str(&format!(
                "<span class=\"wh-meta\">{}</span>",
                escape_text(due)
            ));
        }
        html.push_str("</li>");
    }
    if !current.is_empty() {
        html.push_str(&format!(
            "<li class=\"wh-timeline-item\"><span class=\"wh-dot wh-dot-planned\"></span><span class=\"wh-timeline-text\">{}</span><span class=\"wh-meta\">{}</span></li>",
            escape_text(current),
            escape_text({
                let due = value_of(context, "due_at");
                if due.is_empty() { "未排期" } else { due }
            })
        ));
    }
    html.push_str("</ol></section>");
    html
}

fn render_rank_list(params: &Value, context: &RenderContext<'_>) -> String {
    let key = params["metric_key"].as_str().unwrap_or_default();
    let limit = params["limit"].as_u64().unwrap_or(5).clamp(1, 20) as usize;
    let mut rows: Vec<(String, &PageMetric)> = context
        .metrics
        .iter()
        .filter_map(|(name, metric)| {
            name.strip_prefix("rank.")
                .and_then(|rest| rest.strip_prefix(key))
                .and_then(|label| label.strip_prefix('.'))
                .map(|label| (label.to_owned(), *metric))
        })
        .collect();
    rows.sort_by(|left, right| right.1.3.cmp(&left.1.3));
    let title = params["title"]
        .as_str()
        .filter(|title| !title.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            context
                .metrics
                .get(key)
                .map(|metric| format!("{} 排行", metric.1))
        })
        .unwrap_or_default();
    let mut html = format!(
        "<section class=\"wh-m wh-display wh-rank-list\" data-type=\"rank_list\"><h4 class=\"wh-rank-title\">{}</h4>",
        escape_text(&title)
    );
    if rows.is_empty() {
        html.push_str("<p class=\"wh-empty\">还没有排行数据。</p>");
    } else {
        html.push_str("<ol class=\"wh-rank-rows\">");
        for (index, (label, metric)) in rows.iter().take(limit).enumerate() {
            let value = metric.3.as_deref().unwrap_or("—");
            html.push_str(&format!(
                "<li><span class=\"wh-rank-no\">{}</span><span class=\"wh-rank-label\">{}</span><span class=\"wh-rank-value\">{}{}</span></li>",
                index + 1,
                escape_text(label),
                escape_text(value),
                escape_text(&metric.2)
            ));
        }
        html.push_str("</ol>");
    }
    html.push_str("</section>");
    html
}

/// 这一页所有合规、非同源的嵌入地址，第二个值表示要不要探活。
fn embed_endpoints(descriptor: &Value, host: Option<&str>) -> Vec<(String, bool)> {
    let mut urls: Vec<(String, bool)> = Vec::new();
    let mut pending: Vec<&Value> = descriptor["modules"]
        .as_array()
        .map(|items| items.iter().collect())
        .unwrap_or_default();
    while let Some(node) = pending.pop() {
        if node["type"].as_str() == Some("embed_frame")
            && let Some(raw) = node["params"]["url"].as_str()
            && embed_problem(raw).is_empty()
        {
            let url = raw.trim().to_owned();
            if !same_origin(&url, host) && !urls.iter().any(|(seen, _)| seen == &url) {
                urls.push((url, node["params"]["probe"].as_bool() != Some(false)));
            }
        }
        if let Some(children) = node["children"].as_array() {
            pending.extend(children.iter());
        }
    }
    urls
}

/// 这一页要探活的嵌入地址：去重、跳过 `probe: false`、不合规与同源的都不白探。
fn embed_targets(descriptor: &Value, host: Option<&str>) -> Vec<String> {
    embed_endpoints(descriptor, host)
        .into_iter()
        .filter(|(_, probe)| *probe)
        .map(|(url, _)| url)
        .collect()
}

/// 本机调试地址允许 http：回环地址没有传输层风险，生产地址仍只收 https。
fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false)
}

fn same_origin(candidate: &str, host: Option<&str>) -> bool {
    let Some(host) = host else {
        return false;
    };
    let (host_name, host_port) = split_host(host);
    let Ok(parsed) = url::Url::parse(candidate) else {
        return false;
    };
    parsed
        .host_str()
        .is_some_and(|name| name.eq_ignore_ascii_case(host_name))
        && parsed.port() == host_port
}

/// 同源是 scheme + host + port。只比主机名会把“同一台机器的另一个端口”误判成同源，
/// 既拦掉正常嵌入，也不符合浏览器的判据。
fn split_host(host: &str) -> (&str, Option<u16>) {
    if let Some(rest) = host.strip_prefix('[')
        && let Some((name, tail)) = rest.split_once(']')
    {
        return (
            name,
            tail.strip_prefix(':').and_then(|port| port.parse().ok()),
        );
    }
    match host.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
            (name, port.parse().ok())
        }
        _ => (host, None),
    }
}

/// 服务端探活：3 秒硬超时，HEAD 不认就退 GET；有回应且不是 5xx 算能打开。
async fn probe_embeds(urls: Vec<String>) -> HashMap<String, bool> {
    let mut results = HashMap::new();
    if urls.is_empty() {
        return results;
    }
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .user_agent("OAMS-probe/1.0")
        .build()
    else {
        return results;
    };
    let mut tasks = tokio::task::JoinSet::new();
    for url in urls {
        let client = client.clone();
        tasks.spawn(async move {
            // 整个探活（HEAD 不认再 GET）一起受 3 秒预算约束：两次请求各 3 秒会让
            // 一页最多等 6 秒，页面本身反而像卡死了。
            let probe = async {
                match client.head(&url).send().await {
                    Ok(response) => response.status().as_u16() < 500,
                    Err(_) => match client.get(&url).send().await {
                        Ok(response) => response.status().as_u16() < 500,
                        Err(_) => false,
                    },
                }
            };
            let reachable = tokio::time::timeout(Duration::from_secs(3), probe)
                .await
                .unwrap_or(false);
            (url, reachable)
        });
    }
    while let Some(joined) = tasks.join_next().await {
        if let Ok((url, reachable)) = joined {
            results.insert(url, reachable);
        }
    }
    results
}

/// 嵌入系统加载后的收尾：iframe 的 load 到了就撤掉骨架；8 秒还没到则换成兜底提示。
/// 作者写了固定高度时把 `data-height` 落到 `--oams-embed-h`（模板层不写行内样式）。
const EMBED_RUNTIME: &str = r#"<script>(function(){var block=document.currentScript&&document.currentScript.closest(".wh-embed");if(!block)return;var body=block.querySelector(".wh-embed-body");var frame=block.querySelector(".wh-embed-frame");var fallback=body.querySelector("[hidden]");var skeleton=block.querySelector(".wh-embed-skeleton");var fixed=body.getAttribute("data-height");if(fixed){body.style.setProperty("--oams-embed-h",fixed+"px");}frame.addEventListener("load",function(){skeleton.hidden=true;});window.setTimeout(function(){if(skeleton.hidden)return;skeleton.hidden=true;fallback.hidden=false;},8000);})();</script>"#;

fn render_embed(params: &Value, context: &RenderContext<'_>) -> String {
    let raw = params["url"].as_str().unwrap_or_default();
    let mut title = params["title"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_owned();
    if title.is_empty() {
        title = context
            .descriptor
            .and_then(|descriptor| descriptor["name"].as_str())
            .unwrap_or_default()
            .to_owned();
    }
    let problem = embed_problem(raw);
    let mut url = String::new();
    let mut open_href = String::new();
    let mut reason = problem.to_owned();
    if problem.is_empty() {
        let candidate = raw.trim();
        open_href = candidate.to_owned();
        if same_origin(candidate, context.host.as_deref()) {
            reason = "本站页面不能这样嵌入，请直接打开".to_owned();
        } else {
            url = candidate.to_owned();
        }
    }
    if !url.is_empty() && context.embeds.get(&url) == Some(&false) {
        // 服务端探过：打不开就别画一块空白等浏览器转圈。
        reason = "这个地址打不开，可以单独打开查看".to_owned();
    }
    let open_icon = "<svg width=\"16\" height=\"16\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\"><path d=\"M14 4h6v6\"/><path d=\"M20 4 11 13\"/><path d=\"M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5\"/></svg>";
    let height = params["height"].as_u64().filter(|height| *height > 0);
    let mut html =
        String::from("<section class=\"wh-m wh-display wh-embed\" data-type=\"embed_frame\">");
    if !open_href.is_empty() {
        html.push_str(&format!(
            "<a class=\"wh-embed-open-float\" href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\" title=\"在新标签页打开\" aria-label=\"在新标签页打开\">{open_icon}</a>",
            escape_text(&open_href)
        ));
    }
    html.push_str(&format!(
        "<div class=\"wh-embed-body\"{}>",
        height
            .map(|height| format!(" data-height=\"{}\"", height.max(320)))
            .unwrap_or_default()
    ));
    if !reason.is_empty() {
        html.push_str(&format!(
            "<div class=\"wh-embed-fallback\"><span>{}</span>",
            escape_text(&reason)
        ));
        if !open_href.is_empty() {
            html.push_str(&format!(
                "<a class=\"wh-embed-open\" href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\" title=\"在新标签页打开\" aria-label=\"在新标签页打开\">{open_icon}</a>",
                escape_text(&open_href)
            ));
        }
        html.push_str("</div>");
    } else {
        let frame_id = format!("oams-embed-{}", context.uid.get());
        context.uid.set(context.uid.get() + 1);
        let bootstrap = context
            .embed_tokens
            .get(&url)
            .map(|token| {
                embed_bootstrap(
                    &frame_id,
                    &url,
                    token,
                    &context.embed_member,
                    &context.embed_org,
                    &context.embed_page,
                )
            })
            .unwrap_or_default();
        html.push_str(&format!(
            "<iframe id=\"{}\" class=\"wh-embed-frame\" src=\"{}\" title=\"{}\" sandbox=\"allow-scripts allow-forms allow-same-origin allow-popups allow-downloads\" referrerpolicy=\"no-referrer\"></iframe>{}<div hidden><div class=\"wh-embed-fallback\"><span>这个地址没能加载，可以单独打开查看</span><a class=\"wh-embed-open\" href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\" title=\"在新标签页打开\" aria-label=\"在新标签页打开\">{open_icon}</a></div></div><div class=\"wh-embed-skeleton\" aria-hidden=\"true\"></div>",
            escape_text(&frame_id),
            escape_text(&url),
            escape_text(&title),
            bootstrap,
            escape_text(&open_href)
        ));
        html.push_str(EMBED_RUNTIME);
    }
    html.push_str("</div></section>");
    html
}

fn embed_bootstrap(
    id: &str,
    url: &str,
    token: &str,
    member: &str,
    org: &str,
    page: &str,
) -> String {
    let Ok(parsed) = url::Url::parse(url) else {
        return String::new();
    };
    let origin = serde_json::to_string(&parsed.origin().ascii_serialization()).unwrap_or_default();
    let id = serde_json::to_string(id).unwrap_or_default();
    let payload = serde_json::json!({
        "type": "oams.context",
        "token": token,
        "member": member,
        "org": org,
        "page": page,
        "theme": {"mode": "light"}
    })
    .to_string()
    .replace("</", "<\\/");
    format!(
        "<script>(function(){{var f=document.getElementById({id}),o={origin},d={payload};if(!f)return;function send(){{try{{f.contentWindow.postMessage(d,o);}}catch(e){{}}}}f.addEventListener('load',send);window.addEventListener('message',function(e){{if(e.origin!==o)return;var m=e.data||{{}};if(m.type==='oams.ready')send();if(m.type==='oams.title'&&m.title)document.title=m.title+' · OAMS';}});}})();</script>"
    )
}

fn render_image_block(params: &Value, context: &RenderContext<'_>) -> String {
    let src = [params["src"].as_str(), Some(value_of(context, "image_url"))]
        .into_iter()
        .flatten()
        .map(safe_image_url)
        .find(|url| !url.is_empty())
        .unwrap_or_default();
    let wrote_address = [params["src"].as_str(), Some(value_of(context, "image_url"))]
        .into_iter()
        .flatten()
        .any(|value| !value.trim().is_empty());
    let caption = params["caption"].as_str().unwrap_or_default();
    let fit = match params["fit"].as_str() {
        Some("contain") => "contain",
        _ => "cover",
    };
    let mut html =
        String::from("<section class=\"wh-m wh-image-block\" data-type=\"image_block\">");
    if !src.is_empty() {
        html.push_str(&format!(
            "<div class=\"wh-image-block-slot\"><img class=\"wh-image-block-pic wh-fit-{fit}\" src=\"{}\" alt=\"{}\" loading=\"lazy\" onload=\"this.closest('.wh-image-block').classList.add('wh-image-block-ready')\" onerror=\"this.closest('.wh-image-block').classList.add('wh-image-block-failed')\"><span class=\"wh-image-block-skeleton\" aria-hidden=\"true\"></span><span class=\"wh-image-block-broken\"><span class=\"wh-image-block-broken-text\">图片暂时取不到。</span></span></div>",
            escape_text(&src),
            escape_text(caption)
        ));
    } else if wrote_address {
        html.push_str("<div class=\"wh-image-block-slot\"><span class=\"wh-image-block-broken\"><span class=\"wh-image-block-broken-text\">图片暂时取不到。</span></span></div>");
    } else {
        html.push_str("<p class=\"wh-empty\">还没有图片。</p>");
    }
    if !caption.is_empty() {
        html.push_str(&format!(
            "<p class=\"wh-meta\">{}</p>",
            escape_text(caption)
        ));
    }
    html.push_str("</section>");
    html
}

fn render_evidence_gallery(params: &Value, context: &RenderContext<'_>) -> String {
    let mut html =
        String::from("<section class=\"wh-m wh-evidence-gallery\" data-type=\"evidence_gallery\">");
    if let Some(title) = params["title"].as_str().filter(|title| !title.is_empty()) {
        html.push_str(&format!(
            "<h4 class=\"wh-module-title\">{}</h4>",
            escape_text(title)
        ));
    }
    if context.form_active {
        html.push_str(&input_for(context, "title", false));
        html.push_str(&input_for(context, "evidence_url", false));
        html.push_str(&input_for(context, "note", true));
    }
    let heading = value_of(context, "title");
    if !heading.is_empty() {
        html.push_str(&format!(
            "<p class=\"wh-evidence-title\">{}</p>",
            escape_text(heading)
        ));
    }
    let url = safe_url(value_of(context, "evidence_url"));
    if url.is_empty() {
        html.push_str("<p class=\"wh-empty\">还没有贴凭证。</p>");
    } else {
        let label = {
            let evidence = value_of(context, "evidence");
            if evidence.is_empty() { &url } else { evidence }
        };
        html.push_str(&format!(
            "<a class=\"wh-link\" href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\">{}</a>",
            escape_text(&url),
            escape_text(label)
        ));
    }
    let note = value_of(context, "note");
    if !note.is_empty() {
        html.push_str(&format!("<p class=\"wh-meta\">{}</p>", escape_text(note)));
    }
    html.push_str("</section>");
    html
}

/// 外部查询每个块的状态：来源是否登记、这张页在不在白名单、这次选了哪一块。
async fn external_states(
    pool: &PgPool,
    page: &str,
    descriptor: &Value,
    params: &HashMap<String, String>,
) -> HashMap<String, Value> {
    let mut nodes: Vec<&Value> = Vec::new();
    let mut pending: Vec<&Value> = descriptor["modules"]
        .as_array()
        .map(|items| items.iter().collect())
        .unwrap_or_default();
    while let Some(node) = pending.pop() {
        if node["type"].as_str() == Some("external_lookup") {
            nodes.push(node);
        }
        if let Some(children) = node["children"].as_array() {
            pending.extend(children.iter());
        }
    }
    if nodes.is_empty() {
        return HashMap::new();
    }
    let address: Option<(String, String)> = sqlx::query_as(
        "SELECT o.org_code, i.slug FROM oams.interfaces i JOIN oams.org_units o USING (org_unit_id) WHERE i.interface_id = $1::text::uuid",
    )
    .bind(page)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let address = address.map(|(code, slug)| format!("{code}/{slug}"));
    let registry = super::external::load(pool).await;
    let selected = params.get("source_block").map(String::as_str);
    let query = params.get("source_q").map(String::as_str).unwrap_or("");
    let mut states = HashMap::new();
    for node in nodes {
        let key = node["key"].as_str().unwrap_or_default().to_owned();
        let settings = &node["params"];
        let Some(source) = settings["source"]
            .as_str()
            .and_then(|name| registry.get(name))
        else {
            states.insert(key, json!({"state": "disabled"}));
            continue;
        };
        let sections: Vec<String> = settings["sections"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|section| source.sections.contains_key(*section))
            .map(str::to_owned)
            .collect();
        let listed = address
            .as_deref()
            .is_some_and(|address| source.pages.iter().any(|page| page == address));
        if !listed
            || sections.is_empty()
            || sections.len() != settings["sections"].as_array().map(Vec::len).unwrap_or(0)
        {
            states.insert(key, json!({"state": "disabled"}));
            continue;
        }
        if selected == Some(key.as_str()) {
            let state = super::external::search(source, query, &sections).await;
            states.insert(key, state);
        } else {
            states.insert(key, json!({"state": "idle", "query": ""}));
        }
    }
    states
}

/// 底栏那排三级页：这个部门里这个人能打开的发布页，当前那一页高亮。
/// 底栏三级页：一个部门下的发布页；current 是当前页的 id，空串表示新建页。
pub(super) async fn department_tabs(
    pool: &PgPool,
    token: &str,
    org: &str,
    current: &str,
) -> Vec<(String, String, bool)> {
    shell_tabs(pool, token, org, current).await
}

async fn shell_tabs(
    pool: &PgPool,
    token: &str,
    org: &str,
    current: &str,
) -> Vec<(String, String, bool)> {
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT} SELECT COALESCE(jsonb_agg(jsonb_build_array(i.interface_id::text, i.name) ORDER BY i.name), '[]')::text {PUBLISHED_SCOPE} AND i.org_unit_id = $2::text::uuid"
    );
    let rows = sqlx::query_scalar::<_, String>(&sql)
        .bind(digest(token))
        .bind(org)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .and_then(|body| serde_json::from_str::<Vec<(String, String)>>(&body).ok())
        .unwrap_or_default();
    // 自己的草稿和送审页也要留在底栏，否则离开目录页就找不回来了。
    let drafts_sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
         SELECT COALESCE(jsonb_agg(jsonb_build_array(i.interface_id::text, i.name, i.status)
             ORDER BY i.name), '[]')::text
         FROM oams.interfaces i CROSS JOIN member m
         WHERE i.org_unit_id = $2::text::uuid AND i.status IN ('draft', 'pending')
           AND (i.created_by IS NULL OR i.created_by = m.member_id)
           AND EXISTS (SELECT 1 FROM report_writer)
           AND (EXISTS (SELECT 1 FROM company_admin)
                OR i.org_unit_id IN (SELECT org_unit_id FROM department_scope))"
    );
    let drafts = sqlx::query_scalar::<_, String>(&drafts_sql)
        .bind(digest(token))
        .bind(org)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .and_then(|body| serde_json::from_str::<Vec<(String, String, String)>>(&body).ok())
        .unwrap_or_default();
    let mut tabs: Vec<(String, String, bool)> = rows
        .into_iter()
        .map(|(id, name)| {
            (
                format!("/departments/{org}/{id}"),
                name,
                id.eq_ignore_ascii_case(current),
            )
        })
        .collect();
    for (id, name, status) in drafts {
        tabs.push((
            format!("/departments/{org}/{id}/draft"),
            format!(
                "{} · {}",
                name,
                if status == "draft" {
                    "草稿"
                } else {
                    "待审核"
                }
            ),
            id.eq_ignore_ascii_case(current),
        ));
    }
    tabs
}

/// 模块树里有没有会产出记录、或需要填空的模块。
fn modules_contain(descriptor: &Value, kinds: &[&str]) -> bool {
    let mut pending: Vec<&Value> = descriptor["modules"]
        .as_array()
        .map(|items| items.iter().collect())
        .unwrap_or_default();
    while let Some(node) = pending.pop() {
        if let Some(kind) = node["type"].as_str()
            && kinds.contains(&kind)
        {
            return true;
        }
        if let Some(children) = node["children"].as_array() {
            pending.extend(children.iter());
        }
    }
    false
}

/// 除单进度模块外，还要单独收格子的模块：有它们就不能走那张精简表单。
fn has_extra_inputs(descriptor: &Value) -> bool {
    modules_contain(
        descriptor,
        &[
            "table",
            "timeline",
            "sub_list",
            "evidence_gallery",
            "blocker_list",
            "metric_input",
            "image_block",
        ],
    )
}

/// 会产出记录的模块（与 Python 模块注册表里的 produces 一致）。
fn has_input_producers(descriptor: &Value) -> bool {
    modules_contain(
        descriptor,
        &[
            "progress_row",
            "table",
            "timeline",
            "evidence_gallery",
            "blocker_list",
            "metric_input",
        ],
    )
}

/// 审计事件的说法：页面动态流只印中文，不印机器键；不认识的说一句中性话。
pub(super) fn describe_event(event_type: &str) -> &'static str {
    match event_type {
        "interface.created" => "新建了页面版本",
        "interface.review_requested" => "提交了页面送审",
        "interface.review_withdrawn" => "撤回了送审",
        "interface.review_stage_passed" => "通过了本级页面审核",
        "interface.approved" => "通过了页面版本",
        "interface.rejected" => "退回了页面版本",
        "interface.copied" => "复制了页面",
        "interface.access_changed" => "调整了页面权限",
        "interface.entries_exported" => "导出了页面条目",
        "interface_entry.created" => "填写了页面条目",
        "interface_entry.file_attached" => "贴了凭证文件",
        "interface_entry.image_added" => "传了一张图片",
        "interface_entry.retracted" => "撤回了条目",
        "interface_entry.transitioned" => "改了条目状态",
        "interface_entry.edited" => "修改了页面条目",
        "interface_entry.linked" => "挂了条目关联",
        "interface_entry.unlinked" => "解除了条目关联",
        "member.created" => "新建了成员",
        "member.status_changed" => "改了成员状态",
        "assignment.created" => "安排了任职",
        "assignment.ended" => "结束了任职",
        "work_item_report.retracted" => "撤回了进展汇报",
        "grant.created" => "授予了权限",
        "grant.revoked" => "收回了权限",
        "org_unit.created" => "新建了部门",
        "work_item.created" => "新建了工作项",
        "activity.start" => "开始了活动",
        "activity.end" => "结束了活动",
        "activity.resume" => "恢复了活动",
        "activity.switch_item" => "切到了下一项",
        "activity.item_delete" => "删除了活动事项",
        "app.status.disabled" => "停用了应用",
        "app.status.enabled" => "启用了应用",
        "session.issued" => "签发了登录会话",
        "session.password_login" => "通过密码登录",
        "session.password_failed" => "密码登录失败",
        "member.password_set" => "设置了成员密码",
        "member.joined_via_invite" => "通过邀请加入了团队",
        "invitation.created" => "生成了团队邀请",
        "invitation.revoked" => "撤销了团队邀请",
        "member.password_changed" => "修改了密码",
        "session.break_glass" => "使用了应急登录",
        "session.sso_login" => "通过统一登录进入",
        "session.sso_login_failed" => "统一登录失败",
        "session.sso_unmatched" => "未绑定的统一登录尝试",
        "identity_provider.created" => "新建了身份提供商",
        "identity_provider.updated" => "修改了身份提供商",
        "identity_provider.tested" => "测试了身份提供商",
        "identity_provider.activated" => "启用了身份提供商",
        "identity_provider.disabled" => "停用了身份提供商",
        "identity_provider.enforced" => "调整了强制登录",
        "member.identity_linked" => "绑定了外部身份",
        "session.sso_blocked" => "统一登录被拒绝",
        "member.directory_created" => "从目录同步新建了成员",
        "member.directory_updated" => "从目录同步更新了成员",
        "org_unit.directory_created" => "从目录同步新建了部门",
        "org_unit.directory_updated" => "从目录同步更新了部门",
        "position.directory_created" => "从目录同步新建了岗位",
        "assignment.directory_created" => "从目录同步安排了任职",
        "assignment.directory_ended" => "从目录同步结束了任职",
        "directory_sync.saved" => "保存了目录同步配置",
        "directory_sync.completed" => "完成了目录同步",
        "directory_sync.failed" => "目录同步失败",
        "announcement.published" => "发布了公司公告",
        "system.updated" => "更新了 OAMS 版本",
        "system.update_applied" => "应用了新版本",
        _ => "完成了一次操作",
    }
}

/// 这一页真发生过的动作：审计表里属于本页条目与页面的那几条，按时间倒序。
async fn load_activities(pool: &PgPool, page_id: &str) -> Vec<(String, String, String)> {
    let sql = "SELECT e.event_type,
                to_char(e.occurred_at AT TIME ZONE 'Asia/Shanghai', 'MM-DD HH24:MI'),
                COALESCE(m.display_name, '')
         FROM oams.workforce_audit_events e
         LEFT JOIN oams.workforce_members m ON m.member_id = e.actor_member_id
         WHERE (e.subject_type = 'interface_entry' AND e.subject_id IN (
                  SELECT x.entry_id FROM oams.interface_entries x
                  WHERE x.interface_id IN (SELECT v.interface_id FROM oams.interfaces v
                    WHERE (v.org_unit_id, v.slug) = (SELECT w.org_unit_id, w.slug FROM oams.interfaces w
                      WHERE w.interface_id = $1::text::uuid))))
            OR (e.subject_type = 'interface' AND e.subject_id IN (
                  SELECT v.interface_id FROM oams.interfaces v
                  WHERE (v.org_unit_id, v.slug) = (SELECT w.org_unit_id, w.slug FROM oams.interfaces w
                    WHERE w.interface_id = $1::text::uuid)))
         ORDER BY e.occurred_at DESC, e.event_id DESC LIMIT 10";
    let rows: Vec<(String, String, String)> = sqlx::query_as(sql)
        .bind(page_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    rows.into_iter()
        .map(|(event, when, who)| (when, describe_event(&event).to_owned(), who))
        .collect()
}

/// 查件框的结果块：按这一页声明的单号字段找最新一条，连同「还有几条」与旧版提示。
async fn load_lookup(pool: &PgPool, page_id: &str, descriptor: &Value, query: &str) -> String {
    const PROMPT: &str = "<p class=\"wh-empty\">输入单号后在这里看结果。</p>";
    let Some(box_node) = find_module(descriptor, "lookup_box") else {
        return String::new();
    };
    let key_field = box_node["params"]["key_field"]
        .as_str()
        .filter(|key| !key.trim().is_empty())
        .unwrap_or("order_no");
    let fields = descriptor["fields"].as_array().cloned().unwrap_or_default();
    let key = fields.iter().find(|field| {
        field["map_to"].as_str() == Some(key_field) || field["key"].as_str() == Some(key_field)
    });
    let Some(key) = key else {
        return String::new();
    };
    let text = query.trim().chars().take(100).collect::<String>();
    if text.is_empty() {
        return PROMPT.to_owned();
    }
    let column = match key["map_to"].as_str() {
        Some(target @ ("title" | "blocked_reason" | "note" | "evidence")) => format!("e.{target}"),
        Some("status") => "e.status".to_owned(),
        Some("progress_value") => "e.progress_value::text".to_owned(),
        // 没有标准列的字段存在 extra 里：键走参数，值跟查询词比。
        _ => "e.extra->>$4".to_owned(),
    };
    let sql = format!(
        "SELECT e.entry_id::text, e.interface_id::text,
                COALESCE((SELECT jsonb_object_agg(f->>'key', COALESCE(
                    CASE f->>'map_to' WHEN 'title' THEN e.title WHEN 'status' THEN
                        COALESCE(e.extra->>(f->>'key'), e.status)
                        WHEN 'blocked_reason' THEN e.blocked_reason
                        WHEN 'progress_value' THEN e.progress_value::text
                        WHEN 'note' THEN e.note WHEN 'evidence' THEN e.evidence END,
                    e.extra->>(f->>'key')))
                    FROM jsonb_array_elements($3::jsonb) f WHERE f ? 'key'), '{{}}')::text
         FROM oams.interface_entries e
         WHERE PAGE_SCOPE AND e.status_entry = 'active' AND e.entry_mode = 'live'
           AND {column} = $2
         ORDER BY e.reported_at DESC, e.entry_id DESC LIMIT 2"
    )
    .replace("PAGE_SCOPE", PAGE_SCOPE);
    let fields_json = serde_json::to_string(&fields).unwrap_or_else(|_| "[]".to_owned());
    let field_key = key["key"].as_str().unwrap_or_default().to_owned();
    let rows: Vec<(String, String, String)> = sqlx::query_as(&sql)
        .bind(page_id)
        .bind(&text)
        .bind(&fields_json)
        .bind(&field_key)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    let Some((entry_id, version_id, values)) = rows.first() else {
        return "<p class=\"wh-empty\">本页没有该单号。此查询仅限当前页面。</p>".to_owned();
    };
    let _ = entry_id;
    let parsed: HashMap<String, Value> = serde_json::from_str(values).unwrap_or_default();
    let mut lines = String::new();
    for field in &fields {
        let Some(key) = field["key"].as_str() else {
            continue;
        };
        let raw = match field["map_to"].as_str() {
            Some("status") => parsed
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            _ => parsed
                .get(key)
                .map(|value| match value {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                })
                .unwrap_or_default(),
        };
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let label = escape_text(&field_label(field));
        let shown = escape_text(raw);
        if field["map_to"].as_str() == Some("evidence_url") {
            let url = safe_url(raw);
            if !url.is_empty() {
                lines.push_str(&format!(
                    "<div class=\"wh-lookup-line\"><dt>{label}</dt><dd><a class=\"wh-link\" href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\">{shown}</a></dd></div>",
                    escape_text(&url)
                ));
                continue;
            }
        }
        lines.push_str(&format!(
            "<div class=\"wh-lookup-line\"><dt>{label}</dt><dd>{shown}</dd></div>"
        ));
    }
    let mut html = format!(
        "<div class=\"wh-lookup-hit\" data-lookup-hit=\"1\"><dl class=\"wh-lookup-fields\">{lines}</dl>"
    );
    if *version_id != page_id {
        html.push_str("<p class=\"wh-meta\">该条目记在更早的版本上，字段按当前版本显示。</p>");
    }
    if rows.len() > 1 {
        html.push_str("<p class=\"wh-meta\">另外还有 1 条同号，这里显示最新的一条。</p>");
    }
    html.push_str("</div>");
    html
}

/// 条件提醒：与记录列表同一处取数（本页启用版、active、live、同一套「只看本人」）。
/// 定时任务用：这一页每条件有多少条，以及该显示的那句话。
pub(super) async fn notice_summaries(
    pool: &PgPool,
    page_id: &str,
    descriptor: &Value,
) -> Vec<(String, usize)> {
    let mut texts: HashMap<Option<String>, String> = HashMap::new();
    let mut pending: Vec<&Value> = descriptor["modules"]
        .as_array()
        .map(|items| items.iter().collect())
        .unwrap_or_default();
    let mut nodes: Vec<&Value> = Vec::new();
    while let Some(node) = pending.pop() {
        if node["type"].as_str() == Some("notice_rule") {
            nodes.push(node);
        }
        if let Some(children) = node["children"].as_array() {
            pending.extend(children.iter());
        }
    }
    nodes.reverse();
    for node in nodes {
        let text = node["params"]["text"]
            .as_str()
            .unwrap_or("有新的条件提醒")
            .to_owned();
        texts.insert(node["key"].as_str().map(str::to_owned), text);
    }
    load_notices(pool, page_id, descriptor, "", false)
        .await
        .into_iter()
        .filter(|notice| notice.count > 0)
        .map(|notice| {
            let text = texts
                .get(&notice.key)
                .cloned()
                .unwrap_or_else(|| "有新的条件提醒".to_owned());
            (text, notice.count)
        })
        .collect()
}

async fn load_notices(
    pool: &PgPool,
    active_id: &str,
    descriptor: &Value,
    member: &str,
    show_mine: bool,
) -> Vec<NoticeData> {
    let mut nodes: Vec<&Value> = Vec::new();
    let mut pending: Vec<&Value> = descriptor["modules"]
        .as_array()
        .map(|items| items.iter().collect())
        .unwrap_or_default();
    while let Some(node) = pending.pop() {
        if node["type"].as_str() == Some("notice_rule") {
            nodes.push(node);
        }
        if let Some(children) = node["children"].as_array() {
            pending.extend(children.iter());
        }
    }
    nodes.reverse();
    if nodes.is_empty() {
        return Vec::new();
    }
    let fields = descriptor["fields"].as_array().cloned().unwrap_or_default();
    let status_key = fields
        .iter()
        .find(|field| field["map_to"].as_str() == Some("status"))
        .and_then(|field| field["key"].as_str())
        .unwrap_or_default()
        .to_owned();
    let fields_json = serde_json::to_string(&fields).unwrap_or_else(|_| "[]".to_owned());
    let mine_sql = if show_mine {
        " AND e.reported_by = $4::text::uuid"
    } else {
        ""
    };
    let sql = format!(
        "SELECT e.entry_id::text, e.title, e.status,
                COALESCE(NULLIF(e.extra->>$2, ''), e.status),
                (EXTRACT(EPOCH FROM (now() - e.reported_at)) / 3600)::float8,
                COALESCE((SELECT jsonb_object_agg(f->>'key', COALESCE(
                    CASE f->>'map_to' WHEN 'title' THEN e.title WHEN 'status' THEN
                        COALESCE(e.extra->>(f->>'key'), e.status)
                        WHEN 'blocked_reason' THEN e.blocked_reason
                        WHEN 'progress_value' THEN e.progress_value::text
                        WHEN 'note' THEN e.note WHEN 'evidence' THEN e.evidence END,
                    e.extra->>(f->>'key')))
                    FROM jsonb_array_elements($3::jsonb) f WHERE f ? 'key'), '{{}}')::text
         FROM oams.interface_entries e
         WHERE PAGE_SCOPE AND e.status_entry = 'active' AND e.entry_mode = 'live'{mine_sql}
         ORDER BY e.reported_at DESC, e.entry_id DESC LIMIT 500"
    )
    .replace("PAGE_SCOPE", PAGE_SCOPE);
    let mut query = sqlx::query_as::<_, (String, String, String, String, f64, String)>(&sql)
        .bind(active_id)
        .bind(&status_key);
    if show_mine {
        query = query.bind(member);
    }
    let rows = query
        .bind(&fields_json)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    let entries: Vec<NoticeEntry> = rows
        .into_iter()
        .map(|(entry_id, title, standard, word, hours, values)| {
            let parsed = serde_json::from_str::<HashMap<String, Value>>(&values)
                .unwrap_or_default()
                .into_iter()
                .map(|(key, value)| {
                    let text = match value {
                        Value::String(text) => text,
                        Value::Null => String::new(),
                        other => other.to_string(),
                    };
                    (key, text)
                })
                .collect();
            NoticeEntry {
                entry_id,
                title,
                standard,
                word,
                hours,
                values: parsed,
            }
        })
        .collect();
    let today =
        sqlx::query_scalar::<_, String>("SELECT (now() AT TIME ZONE 'Asia/Shanghai')::date::text")
            .fetch_one(pool)
            .await
            .ok()
            .and_then(|text| civil_days(&text));
    let by_key: HashMap<String, &Value> = fields
        .iter()
        .filter(|field| field["key"].is_string())
        .map(|field| (field["key"].as_str().unwrap_or_default().to_owned(), field))
        .collect();
    let mut notices = Vec::new();
    for node in nodes {
        let params = &node["params"];
        let field = params["field"]
            .as_str()
            .filter(|key| !key.is_empty())
            .and_then(|key| by_key.get(key).copied());
        let op = params["op"].as_str().unwrap_or_default();
        let value = params["value"].as_f64().unwrap_or(0.0);
        let age_hours = params["age_hours"].as_u64().unwrap_or(0);
        let status_in: Vec<&str> = params["status_in"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|word| !word.trim().is_empty())
            .collect();
        let limit = params["limit"].as_u64().unwrap_or(3).clamp(1, 10) as usize;
        let matched: Vec<&NoticeEntry> = entries
            .iter()
            .filter(|entry| {
                notice_matches(
                    entry.field_value(field),
                    field,
                    op,
                    value,
                    age_hours,
                    &status_in,
                    entry,
                    today,
                )
            })
            .collect();
        if matched.is_empty() {
            continue;
        }
        notices.push(NoticeData {
            key: node["key"].as_str().map(str::to_owned),
            count: matched.len(),
            items: matched
                .iter()
                .take(limit)
                .map(|entry| (entry.title.clone(), entry.entry_id.clone()))
                .collect(),
        });
    }
    notices
}

impl NoticeEntry {
    /// 这一条在某字段上的原值：状态走标准列，其余走存下来的值。
    fn field_value(&self, field: Option<&Value>) -> Option<&str> {
        let field = field?;
        if field["map_to"].as_str() == Some("status") {
            return Some(self.standard.as_str());
        }
        let key = field["key"].as_str()?;
        self.values.get(key).map(String::as_str)
    }
}

#[allow(clippy::too_many_arguments)]
fn notice_matches(
    raw: Option<&str>,
    field: Option<&Value>,
    op: &str,
    value: f64,
    age_hours: u64,
    status_in: &[&str],
    entry: &NoticeEntry,
    today: Option<i64>,
) -> bool {
    if !status_in.is_empty()
        && !status_in.iter().any(|word| *word == entry.word)
        && !status_in.iter().any(|word| *word == entry.standard)
    {
        return false;
    }
    if age_hours > 0 {
        return entry.hours > age_hours as f64;
    }
    // 只写 status_in 的提醒：命中状态就算一条，不需要再比字段。
    let Some(field) = field else {
        return !status_in.is_empty() && op.is_empty();
    };
    let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return false;
    };
    let left = if field["type"].as_str() == Some("date") {
        match (civil_days(raw), today) {
            (Some(day), Some(today)) => (day - today) as f64,
            _ => return false,
        }
    } else {
        let cleaned: String = raw
            .chars()
            .filter(|ch| !matches!(ch, ',' | '¥' | ' '))
            .collect();
        match cleaned.parse::<f64>() {
            Ok(number) if number.is_finite() => number,
            _ => return false,
        }
    };
    match op {
        "gt" => left > value,
        "lt" => left < value,
        "eq" => left == value,
        "ne" => left != value,
        _ => false,
    }
}

/// `YYYY-MM-DD` → 距 1970-01-01 的天数（Howard Hinnant 的民用历算法）。
fn civil_days(text: &str) -> Option<i64> {
    let head = text.get(..10)?;
    let mut parts = head.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: i64 = parts.next()?.parse().ok()?;
    let day: i64 = parts.next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146097 + doe - 719468)
}

/// 指标值按 Python 的 `format_metric` 念：整数带千分位，`.roi` 两位小数，
/// `.gmv` 记成万元；单位由调用方另画（卡片里的单位是单独一个元素）。
fn format_metric_value(key: &str, raw: &str) -> String {
    let Ok(number) = raw.trim().replace(',', "").parse::<f64>() else {
        return raw.to_owned();
    };
    if !number.is_finite() {
        return raw.to_owned();
    }
    let round2 = |value: f64| {
        if value >= 0.0 {
            (value * 100.0 + 0.5).floor() / 100.0
        } else {
            (value * 100.0 - 0.5).ceil() / 100.0
        }
    };
    if key.ends_with(".roi") {
        return format!("{:.2}", round2(number));
    }
    if key.ends_with(".gmv") {
        return format!(
            "¥{} 万",
            group_thousands(&format!("{:.2}", number / 10000.0))
        );
    }
    let rounded = if number >= 0.0 {
        (number + 0.5).floor()
    } else {
        (number - 0.5).ceil()
    };
    group_thousands(&format!("{rounded:.0}"))
}

/// 指标数字的写法：整数不带小数，非整数两位，比例带 %，元过万写成「万」。
fn format_number(raw: &str, unit: &str) -> String {
    let Ok(number) = raw.trim().replace(',', "").parse::<f64>() else {
        return raw.to_owned();
    };
    if !number.is_finite() {
        return raw.to_owned();
    }
    if unit == "元" {
        return if number.abs() >= 10000.0 {
            format!(
                "¥{} 万",
                group_thousands(&format!("{:.2}", number / 10000.0))
            )
        } else {
            format!("¥{}", group_thousands(&format!("{number:.2}")))
        };
    }
    let text = if number.fract() == 0.0 {
        group_thousands(&format!("{number:.0}"))
    } else {
        group_thousands(&format!("{number:.2}"))
    };
    if unit == "%" {
        return format!("{text}%");
    }
    if unit.is_empty() {
        text
    } else {
        format!("{text} {unit}")
    }
}

/// `1234.50` → `1,234.50`：整数部分按三位加逗号，小数原样留着。
fn group_thousands(text: &str) -> String {
    let (whole, fraction) = match text.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (text, None),
    };
    let (sign, digits) = match whole.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", whole),
    };
    let mut grouped = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    match fraction {
        Some(fraction) => format!("{sign}{grouped}.{fraction}"),
        None => format!("{sign}{grouped}"),
    }
}

/// 点一行看详情：带着当前的页码、筛选与子页打开同一条记录。
fn record_href(context: &RenderContext<'_>, entry_id: &str) -> String {
    let mut pairs: Vec<(String, String)> = context
        .query
        .iter()
        .filter(|(name, _)| name.as_str() != "record")
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    pairs.push(("record".to_owned(), entry_id.to_owned()));
    pairs.sort();
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (name, value) in pairs {
        serializer.append_pair(&name, &value);
    }
    format!("{}?{}", context.path, serializer.finish())
}

/// 记录列表里的行内编辑：只列这一页声明为可改的字段，保存走同一条编辑接口。
fn row_edit_form(context: &RenderContext<'_>, row: &RecordRow, data: &RecordData) -> String {
    if !(row.mine || data.can_retract) {
        return String::new();
    }
    let Some(descriptor) = context.descriptor else {
        return String::new();
    };
    let editable = editable_field_keys(descriptor);
    if editable.is_empty() {
        return String::new();
    }
    let mut fields = String::new();
    for field in descriptor["fields"].as_array().into_iter().flatten() {
        let Some(key) = field["key"].as_str() else {
            continue;
        };
        if !editable.contains(key) {
            continue;
        }
        let label = escape_text(field["label"].as_str().unwrap_or(key));
        let map_to = field["map_to"].as_str().unwrap_or("");
        let current = row
            .raw
            .get(key)
            .map_or_else(String::new, |value| match value {
                Value::Null => String::new(),
                Value::String(text) => text.clone(),
                Value::Bool(true) => "true".to_owned(),
                Value::Bool(false) => "false".to_owned(),
                other => other.to_string(),
            });
        let current = escape_text(&current);
        let name = format!("value_{}", escape_text(key));
        let control = if map_to == "needs_decision" {
            format!(
                "<select name=\"{name}\"><option value=\"false\"{}>否</option><option value=\"true\"{}>是</option></select>",
                if current == "true" { "" } else { " selected" },
                if current == "true" { " selected" } else { "" }
            )
        } else if map_to == "progress_value" {
            format!(
                "<input name=\"{name}\" type=\"number\" min=\"0\" max=\"100\" value=\"{current}\">"
            )
        } else if matches!(field["type"].as_str(), Some("long_text"))
            || matches!(map_to, "note" | "evidence" | "blocked_reason")
        {
            format!("<textarea name=\"{name}\" rows=\"2\" maxlength=\"4000\">{current}</textarea>")
        } else {
            format!("<input name=\"{name}\" type=\"text\" value=\"{current}\" maxlength=\"4000\">")
        };
        fields.push_str(&format!("<label>{label}{control}</label>"));
    }
    format!(
        "<details class=\"wh-row-edit\"><summary>编辑这条</summary>\
         <form method=\"post\" action=\"/departments/{org}/{page}/entries/{entry}/edit\">\
         <input type=\"hidden\" name=\"csrf\" value=\"{csrf}\">\
         <input type=\"hidden\" name=\"revision\" value=\"{revision}\">\
         <div class=\"wh-row-edit-fields\">{fields}</div>\
         <label>修改原因<input name=\"reason\" maxlength=\"1000\" required placeholder=\"例如：金额录错，按发票更正\"></label>\
         <button class=\"wh-btn-sm\" type=\"submit\">保存修改</button>\
         <span class=\"wh-row-edit-hint\">保存后版本号 +1，并写审计。</span></form></details>",
        org = escape_text(context.org),
        page = escape_text(context.page),
        entry = escape_text(&row.entry_id),
        csrf = escape_text(&csrf(context.token, ENTRY_EDIT_PURPOSE)),
        revision = row.revision,
    )
}

fn render_record_list(data: &RecordData, params: &Value, context: &RenderContext) -> String {
    let title = params["title"]
        .as_str()
        .filter(|title| !title.is_empty())
        .map(|title| format!("<h4 class=\"wh-module-title\">{}</h4>", escape_text(title)))
        .unwrap_or_default();
    let base = context.path;
    let bar = if data.filters.is_empty() && !data.search {
        String::new()
    } else {
        let selects = data
            .filters
            .iter()
            .map(|field| {
                let options = field
                    .options
                    .iter()
                    .map(|value| {
                        format!(
                            "<option value=\"{}\"{}>{}</option>",
                            escape_text(value),
                            if *value == field.value { " selected" } else { "" },
                            escape_text(value)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("");
                format!(
                    "<label>{}<select name=\"f_{}\"><option value=\"\">全部</option>{}</select></label>",
                    escape_text(&field.label),
                    field.key,
                    options
                )
            })
            .collect::<Vec<_>>()
            .join("");
        let search = if data.search {
            format!(
                "<label>搜索<input type=\"search\" name=\"q\" value=\"{}\" placeholder=\"按标题搜索\"></label>",
                escape_text(&data.q)
            )
        } else {
            String::new()
        };
        format!(
            "<form class=\"wh-record-toolbar\" method=\"get\" action=\"{base}?\"><input type=\"hidden\" name=\"show_mine\" value=\"{}\"><input type=\"hidden\" name=\"sort\" value=\"{}\">{}<button class=\"wh-btn-sm\" type=\"submit\">筛选</button></form>",
            if data.show_mine { "1" } else { "0" },
            escape_text(&data.sort),
            selects + &search
        )
    };
    let head = format!(
        "<div class=\"wh-record-head\"><span>共 {} 条</span><a href=\"{}?{}\" role=\"switch\" aria-checked=\"{}\">只看我提交的</a></div>",
        data.total,
        base,
        record_link(&context.query, 1, !data.show_mine),
        if data.show_mine { "true" } else { "false" }
    );
    if data.rows.is_empty() {
        let empty = if data.show_mine {
            "这一页还没有我提交的记录。"
        } else {
            "这一页还没有记录。"
        };
        return format!(
            "<section class=\"wh-m wh-record-list\" data-type=\"record_list\">{title}{bar}{head}<p class=\"wh-empty\">{empty}</p></section>"
        );
    }
    let rows = data
        .rows
        .iter()
        .map(|row| {
            let cells = row
                .values
                .iter()
                .filter(|(key, _, _)| key != &row.title_key)
                .map(|(_, label, text)| {
                    format!(
                        "<span class=\"wh-record-field\"><span class=\"wh-record-label\">{}</span><span class=\"wh-record-value\">{}</span></span>",
                        escape_text(label),
                        escape_text(text)
                    )
                })
                .collect::<Vec<_>>()
                .join("");
            let action_base = format!("/departments/{}/{}", context.org, context.page);
            let mut buttons = row
                .actions
                .iter()
                .map(|(key, label)| {
                    format!(
                        "<form method=\"post\" action=\"{}/entries/{}/transition?next={}\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"action\" value=\"{}\"><button class=\"wh-btn-sm\" type=\"submit\">{}</button></form>",
                        action_base,
                        row.entry_id,
                        url::form_urlencoded::byte_serialize(format!("{base}?{}", record_link(&context.query, data.page, data.show_mine)).as_bytes()).collect::<String>(),
                        data.csrf,
                        key,
                        escape_text(label)
                    )
                })
                .collect::<Vec<_>>()
                .join("");
            if data.can_retract {
                buttons.push_str(&format!(
                    "<form method=\"post\" action=\"{}/entries/{}/retract\" class=\"wh-inline\" onsubmit=\"return confirm('撤回后这条记录会退出部门汇总，但记录本身和审计会保留。确定撤回？')\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><input name=\"reason\" maxlength=\"120\" placeholder=\"撤回原因（可留空）\" aria-label=\"撤回原因\"><button class=\"wh-btn-sm\" type=\"submit\">撤回这条</button></form>",
                    action_base, row.entry_id, data.csrf
                ));
            }
            let edit = row_edit_form(context, row, data);
            format!(
                "<li class=\"wh-record-item{}\"><a class=\"wh-record-row\" href=\"{}\"><span class=\"wh-record-main\"><span class=\"wh-record-title\">{}</span><span class=\"wh-record-fields\">{}</span></span><span class=\"wh-record-side\"><span class=\"wh-badge\">{}</span><span class=\"wh-record-meta\"><span>{}</span><span>{}</span></span></span></a><span class=\"wh-record-acts\">{}</span>{}</li>",
                if row.mine { " is-mine" } else { "" },
                escape_text(&record_href(context, &row.entry_id)),
                escape_text(&row.title),
                cells,
                escape_text(&row.word),
                escape_text(&row.reporter),
                escape_text(&row.reported_at),
                buttons,
                edit
            )
        })
        .collect::<Vec<_>>()
        .join("");
    let pager = if data.pages > 1 {
        format!(
            "<nav class=\"wh-record-pager\" aria-label=\"翻页\">{}<span>第 {} / {} 页</span>{}</nav>",
            if data.page > 1 {
                format!(
                    "<a class=\"wh-btn-sm\" href=\"{}?{}\">上一页</a>",
                    base,
                    record_link(&context.query, data.page - 1, data.show_mine)
                )
            } else {
                "<span class=\"wh-btn-sm is-off\" aria-disabled=\"true\">上一页</span>".to_owned()
            },
            data.page,
            data.pages,
            if data.page < data.pages {
                format!(
                    "<a class=\"wh-btn-sm\" href=\"{}?{}\">下一页</a>",
                    base,
                    record_link(&context.query, data.page + 1, data.show_mine)
                )
            } else {
                "<span class=\"wh-btn-sm is-off\" aria-disabled=\"true\">下一页</span>".to_owned()
            }
        )
    } else {
        String::new()
    };
    format!(
        "<section class=\"wh-m wh-display wh-record-list\" data-type=\"record_list\">{title}{bar}{head}<ul class=\"wh-record-rows\">{rows}</ul>{pager}</section>"
    )
}

#[cfg(test)]
mod tests {
    use super::{
        BoardColumn, BoardData, DetailState, Display, FieldChoices, NoticeEntry, PageMetric,
        RenderContext, bare_page, board_column_name, civil_days, decimal_cents,
        editable_field_keys, embed_bootstrap, embed_problem, money_text, notice_matches,
        progress_count, render_board, render_embed, render_evidence_gallery, render_image_block,
        render_metrics, render_modules, render_notice, render_rank_list, render_sub_list,
        render_table_module, render_timeline, safe_image_url, safe_url, same_origin, split_host,
        status_rows,
    };
    use serde_json::json;
    use std::collections::HashMap;

    #[test]
    fn a_single_embed_module_makes_a_bare_page() {
        let embed = json!({"type": "embed_frame", "url": "https://example.com"});
        assert!(bare_page(&json!({"modules": [embed.clone()]})));
        // 单子节点的排版容器只是外壳，里面还是那一块。
        assert!(bare_page(&json!({
            "modules": [{"type": "rows", "children": [embed.clone()]}]
        })));
        // 多摆一块就不是铺满页：白卡的边和内距正是把两块分开的东西。
        assert!(!bare_page(
            &json!({"modules": [embed, {"type": "note_block"}]})
        ));
        assert!(!bare_page(&json!({"modules": [{"type": "record_list"}]})));
        assert!(!bare_page(&json!({})));
    }

    #[test]
    fn display_flags_default_to_showing_everything() {
        let all = Display::from_descriptor(&json!({}));
        assert!(all.views && all.summary && all.metrics && all.recent);
        // 只关一项，其余照旧。
        let some = Display::from_descriptor(&json!({"display": {"recent": false}}));
        assert!(some.views && some.summary && some.metrics && !some.recent);
        // 四项都关：作者要纯内容区。
        let none = Display::from_descriptor(&json!({
            "display": {"views": false, "summary": false, "metrics": false, "recent": false}
        }));
        assert!(!none.views && !none.summary && !none.metrics && !none.recent);
    }

    #[test]
    fn metrics_without_rows_say_no_records_not_a_dash() {
        let metrics = vec![
            PageMetric(
                "dept.FIN.amount".to_owned(),
                "金额".to_owned(),
                "元".to_owned(),
                None,
            ),
            PageMetric(
                "dept.FIN.count".to_owned(),
                "数量".to_owned(),
                "条".to_owned(),
                Some("0".to_owned()),
            ),
        ];
        let html = render_metrics(&metrics);
        assert!(html.contains("暂无记录"), "{html}");
        assert!(html.contains("<dt>数量</dt><dd>0 条</dd>"), "{html}");
    }

    #[test]
    fn editable_keys_default_to_writable_fields_when_page_declares_none() {
        let descriptor = json!({
            "fields": [
                {"key": "title", "map_to": "title", "type": "text"},
                {"key": "count", "map_to": "count", "type": "number"},
                {"key": "state", "map_to": "status", "type": "enum"},
                {"key": "week", "map_to": "display_only", "type": "date"},
                {"key": "upload", "map_to": "file", "type": "file"}
            ]
        });
        let keys = editable_field_keys(&descriptor);
        assert!(keys.contains("title"));
        assert!(keys.contains("count"));
        assert!(!keys.contains("state"));
        assert!(!keys.contains("week"));
        assert!(!keys.contains("upload"));
    }

    #[test]
    fn explicit_entry_edit_fields_win() {
        let descriptor = json!({
            "entry_edit": {"fields": ["count"]},
            "fields": [
                {"key": "title", "map_to": "title", "type": "text"},
                {"key": "count", "map_to": "count", "type": "number"}
            ]
        });
        let keys = editable_field_keys(&descriptor);
        assert_eq!(keys.len(), 1);
        assert!(keys.contains("count"));
    }

    #[test]
    fn money_follows_the_same_rounding_as_the_python_side() {
        let field = json!({"type": "money", "params": {"currency": "CNY"}});
        let shown = |raw: &str| money_text(&field, raw);
        assert_eq!(shown("1234.5"), "¥1,234.50");
        assert_eq!(shown("0.005"), "¥0.00");
        assert_eq!(shown("0.015"), "¥0.02");
        assert_eq!(shown("-1200"), "¥-1,200.00");
        assert_eq!(shown("12.3456"), "¥12.35");
        assert_eq!(decimal_cents("1e3"), None);
        let unknown = json!({"type": "money", "params": {"currency": "CHF"}});
        assert_eq!(money_text(&unknown, "8"), "CHF 8.00");
    }

    #[test]
    fn board_columns_reverse_lookup_standard_states() {
        let descriptor = json!({"status_map": {"待办": "planned", "处理中": "in_progress"}});
        let keys = ["待办".to_owned(), "处理中".to_owned()];
        assert_eq!(
            board_column_name(&descriptor, true, "待办", "planned", &keys),
            "待办"
        );
        // 条目里没留部门词时回填的是标准态，按 status_map 反查回那一列。
        assert_eq!(
            board_column_name(&descriptor, true, "in_progress", "in_progress", &keys),
            "处理中"
        );
        assert_eq!(
            board_column_name(&descriptor, true, "抄错词", "planned", &keys),
            "其他"
        );
        // 状态字段空值时回填的是标准态，照样反查回那一列。
        assert_eq!(
            board_column_name(&descriptor, true, "", "planned", &keys),
            "待办"
        );
        // 这页没配「done」的词：标准态反查不到就落「其他」。
        assert_eq!(
            board_column_name(&descriptor, true, "done", "done", &keys),
            "其他"
        );
        // 真没值、也反查不到时才落「未填写」。
        assert_eq!(
            board_column_name(&descriptor, true, "", "done", &keys),
            "未填写"
        );
        // 枚举字段没填才是真「未填写」（状态字段的空值会回填标准态）。
        assert_eq!(
            board_column_name(&descriptor, false, "", "", &keys),
            "未填写"
        );
        assert_eq!(
            board_column_name(&descriptor, false, "未配置选项", "", &keys),
            "其他"
        );
    }

    #[test]
    fn board_renders_counts_and_card_links() {
        let board = BoardData {
            columns: vec![BoardColumn {
                key: "待办".into(),
                label: "待办".into(),
                count: 1,
                cards: vec![super::BoardCard {
                    entry_id: "e-1".into(),
                    title: "看板甲".into(),
                    reported_at: "12-01 09:30".into(),
                    values: vec![("amount".into(), "金额".into(), "¥1,234.50".into())],
                }],
            }],
            total: 1,
            limit: 200,
            truncated: false,
        };
        let context = RenderContext {
            path: "/departments/org/page",
            query: [("tab".to_owned(), "board".to_owned())]
                .into_iter()
                .collect(),
            ..RenderContext::default()
        };
        let html = render_board(&json!({"title": "进度看板"}), &board, &context);
        assert!(html.contains("进度看板") && html.contains("wh-board-col-count\">1<"));
        assert!(html.contains("/departments/org/page?record=e-1&amp;tab=board"));
        assert!(html.contains("¥1,234.50"));
        let empty = render_board(
            &json!({}),
            &BoardData {
                columns: Vec::new(),
                total: 0,
                limit: 200,
                truncated: false,
            },
            &context,
        );
        assert!(empty.contains("还没有记录。"));
    }

    #[test]
    fn record_detail_never_prints_a_bare_member_id() {
        let choices = FieldChoices::default();
        let _ = choices;
        let html = super::render_record_detail(
            &json!({"title": "记录详情"}),
            &DetailState::Record {
                entry_id: "e-1".into(),
                head: "看板甲".into(),
                reporter: "示例管理员".into(),
                reported_at: "12-01 09:30".into(),
                facts: vec![("负责".into(), "—".into())],
                files: Vec::new(),
                children: Vec::new(),
            },
            &RenderContext::default(),
        );
        assert!(html.contains("看板甲") && html.contains("<dd>—</dd>"));
        assert!(
            super::render_record_detail(&json!({}), &DetailState::Empty, &RenderContext::default())
                .contains("还没有记录")
        );
        assert!(
            super::render_record_detail(&json!({}), &DetailState::Pick, &RenderContext::default())
                .contains("从列表点一条记录")
        );
    }

    #[test]
    fn civil_date_math_matches_the_python_helper() {
        assert_eq!(civil_days("1970-01-01"), Some(0));
        assert_eq!(civil_days("1970-01-02"), Some(1));
        assert_eq!(civil_days("2026-12-01"), Some(20788));
        assert_eq!(civil_days("2026-13-01"), None);
        assert_eq!(civil_days("不是日期"), None);
    }

    fn notice_entry() -> NoticeEntry {
        NoticeEntry {
            entry_id: "e-1".into(),
            title: "看板甲".into(),
            standard: "planned".into(),
            word: "待办".into(),
            hours: 0.5,
            values: [("amount".to_owned(), "1500".to_owned())]
                .into_iter()
                .collect(),
        }
    }

    #[test]
    fn notice_rules_only_count_records_that_can_be_compared() {
        let entry = notice_entry();
        let amount = json!({"key": "amount", "type": "money"});
        let due = json!({"key": "due", "type": "date"});
        let today = civil_days("2026-12-01");
        // 金额超阈值、状态词对得上。
        assert!(notice_matches(
            Some("1500"),
            Some(&amount),
            "gt",
            1000.0,
            0,
            &["待办"],
            &entry,
            today
        ));
        // 状态词不在范围里：不算。
        assert!(!notice_matches(
            Some("1500"),
            Some(&amount),
            "gt",
            1000.0,
            0,
            &["已完结"],
            &entry,
            today
        ));
        // 空值、读不出数字：不算（不是 0）。
        assert!(!notice_matches(
            Some(""),
            Some(&amount),
            "gt",
            0.0,
            0,
            &[],
            &entry,
            today
        ));
        assert!(!notice_matches(
            Some("待定"),
            Some(&amount),
            "gt",
            0.0,
            0,
            &[],
            &entry,
            today
        ));
        // 日期按「距今多少天」比：往后 5 天 → 5 天。
        assert!(notice_matches(
            Some("2026-12-06"),
            Some(&due),
            "gt",
            3.0,
            0,
            &[],
            &entry,
            today
        ));
        // 停留时长按小时比：这条 0.5 小时，门槛 1 小时不算，门槛 0 小时也不是「按小时比」。
        assert!(!notice_matches(None, None, "", 0.0, 1, &[], &entry, today));
        assert!(!notice_matches(None, None, "", 0.0, 0, &[], &entry, today));
    }

    #[test]
    fn urls_only_keep_the_schemes_they_should() {
        assert_eq!(safe_url("https://example.com/a"), "https://example.com/a");
        assert_eq!(safe_url("mailto:a@example.com"), "mailto:a@example.com");
        assert_eq!(safe_url("javascript:alert(1)"), "");
        assert_eq!(safe_url("data:text/html,x"), "");
        assert_eq!(safe_url("/files/1"), "/files/1");
        assert_eq!(safe_image_url("/images/1"), "/images/1");
        assert_eq!(safe_image_url("//evil.example/x"), "");
        assert_eq!(safe_image_url("javascript:alert(1)"), "");
        assert_eq!(
            safe_image_url("https://example.com/x.png"),
            "https://example.com/x.png"
        );
        assert_eq!(embed_problem("https://example.com/e"), "");
        assert_eq!(
            embed_problem("http://example.com/e"),
            "嵌入地址要以 https:// 开头"
        );
        assert_eq!(
            embed_problem("https:///nohost"),
            "嵌入地址要以 https:// 开头"
        );
    }

    fn block_context() -> RenderContext<'static> {
        let mut values = HashMap::new();
        values.insert(
            "image_url".to_owned(),
            "https://example.com/p.png".to_owned(),
        );
        values.insert(
            "evidence_url".to_owned(),
            "https://example.com/proof.pdf".to_owned(),
        );
        values.insert("note".to_owned(), "备注一".to_owned());
        values.insert("amount".to_owned(), "1500".to_owned());
        values.insert(
            "items".to_owned(),
            "[{\"name\":\"螺丝\",\"qty\":\"3\"}]".to_owned(),
        );
        RenderContext {
            path: "/departments/org/page",
            values,
            ..RenderContext::default()
        }
    }

    #[test]
    fn block_modules_draw_what_the_record_says() {
        let context = block_context();
        let sub = render_sub_list(
            &json!({"store_key": "items", "fields": [
                {"key": "name", "label": "名称"}, {"key": "qty", "label": "数量"}]}),
            &context,
        );
        assert!(sub.contains("螺丝") && sub.contains("<td data-label=\"数量\">3</td>"));
        let table = render_table_module(
            &json!({"columns": [{"key": "amount", "label": "金额"}]}),
            &context,
        );
        assert!(table.contains("<td data-label=\"金额\">1500</td>"));
        let timeline = render_timeline(
            &json!({"items": [{"text": "立项", "status": "done", "due": "12-01"}]}),
            &context,
        );
        assert!(timeline.contains("立项") && timeline.contains("wh-dot-done"));
        let image = render_image_block(&json!({"src": "javascript:alert(1)"}), &context);
        assert!(image.contains("图片暂时取不到。"));
        let picture = render_image_block(&json!({"caption": "说明"}), &context);
        assert!(picture.contains("https://example.com/p.png") && picture.contains("说明"));
        let evidence = render_evidence_gallery(&json!({}), &context);
        assert!(evidence.contains("https://example.com/proof.pdf") && evidence.contains("备注一"));
        let embed = render_embed(&json!({"url": "http://example.com/e"}), &context);
        assert!(embed.contains("嵌入地址要以 https:// 开头"));
        let rank = render_rank_list(&json!({"metric_key": "amount"}), &context);
        assert!(rank.contains("还没有排行数据。"));
    }

    #[test]
    fn notice_bar_fills_the_count_and_links_records() {
        let context = block_context();
        let notice = super::NoticeData {
            key: Some("n1".into()),
            count: 3,
            items: vec![("看板甲".into(), "e-1".into())],
        };
        let html = render_notice(
            &json!({"key": "n1", "text": "有 {count} 条要处理", "tone": "warn"}),
            &notice,
            &context,
        );
        assert!(html.contains("有 3 条要处理") && html.contains("is-warn"));
        assert!(html.contains("/departments/org/page?record=e-1"));
        let quiet = super::NoticeData {
            key: None,
            count: 2,
            items: Vec::new(),
        };
        let plain = render_notice(&json!({"text": "{count} 条到期"}), &quiet, &context);
        assert!(plain.contains("2 条到期") && !plain.contains("<details"));
    }

    #[tokio::test]
    async fn embed_probe_reports_reachability_without_a_http_client_crash() {
        let results = super::probe_embeds(vec![
            "https://example.com/".to_owned(),
            "https://nonexistent-oams.invalid/e".to_owned(),
        ])
        .await;
        // 打不开的地址一定回 false；能打开的地址在有网时是 true，离线时也不会漏键。
        assert_eq!(
            results.get("https://nonexistent-oams.invalid/e"),
            Some(&false)
        );
        assert!(results.contains_key("https://example.com/"));
    }

    #[test]
    fn metric_values_read_like_the_python_formatter() {
        assert_eq!(
            super::format_metric_value("dept.FIN.count", "2000"),
            "2,000"
        );
        assert_eq!(
            super::format_metric_value("dept.FIN.money", "1234.5"),
            "1,235"
        );
        assert_eq!(super::format_metric_value("dept.FIN.roi", "5.1751"), "5.18");
        assert_eq!(
            super::format_metric_value("dept.FIN.gmv", "17458700"),
            "¥1,745.87 万"
        );
        assert_eq!(super::format_metric_value("dept.FIN.money", "abc"), "abc");
    }

    #[test]
    fn preview_keeps_data_modules_visible_as_shapes() {
        let descriptor = json!({
            "fields": [
                {"key": "stage", "map_to": "status", "type": "enum", "options": ["待办", "处理中"]},
            ],
            "status_map": {"待办": "planned", "处理中": "in_progress"},
            "modules": [
                {"type": "record_list", "params": {"title": "清单"}},
                {"type": "board", "params": {"title": "看板", "group_by": "stage"}},
                {"type": "record_detail", "params": {"title": "详情"}},
                {"type": "notice_rule", "params": {"text": "有 {count} 条要处理"}},
            ],
        });
        let sample = super::render_progress_sample(&descriptor);
        let context = RenderContext {
            path: "/reviews/x/preview",
            tab: "",
            sample: true,
            descriptor: Some(&descriptor),
            ..RenderContext::default()
        };
        let html = render_modules(
            descriptor["modules"].as_array().unwrap(),
            &sample,
            0,
            false,
            &context,
        );
        assert!(html.contains("这一页还没有记录。"));
        assert!(html.contains("data-state=\"待办\"") && html.contains("data-state=\"处理中\""));
        assert!(html.contains("有 若干 条要处理"));
    }

    #[test]
    fn status_distribution_does_not_guess_between_department_words() {
        let descriptor =
            json!({"status_map":{"等配件":"blocked","等厂商":"blocked","已完成":"done"}});
        let groups = [
            (Some("blocked".into()), Some("等配件".into()), 2),
            (Some("blocked".into()), None, 3),
            (Some("done".into()), None, 1),
        ];
        let rows = status_rows(&descriptor, &groups, false);
        let count = |label| rows.iter().find(|row| row.label == label).unwrap().count;
        assert_eq!(count("等配件"), 2);
        assert_eq!(count("等厂商"), 0);
        assert_eq!(count("已完成"), 1);
    }

    #[test]
    fn page_navigation_links_to_each_rendered_card() {
        let nav = json!({"type":"page_nav","children":[
            {"type":"card","params":{"title":"<概览>"},"children":[{"type":"note_block","params":{"text":"说明"}}]},
            {"type":"card","params":{"title":"空段落"},"children":[]}
        ]});
        let html = render_modules(&[nav.clone(), nav], "", 0, false, &RenderContext::default());
        for id in ["pn-1-1", "pn-2-1"] {
            assert!(html.contains(&format!("href=\"#{id}\">&lt;概览&gt;")));
            assert_eq!(html.matches(&format!("id=\"{id}\"")).count(), 1);
        }
        assert!(!html.contains("空段落"));
    }

    #[test]
    fn steps_mark_the_current_item_and_escape_labels() {
        let node = json!({"type": "steps", "params": {"steps": ["开始", "<复核>"], "current": 9}});
        let html = render_modules(&[node], "", 0, false, &RenderContext::default());
        assert!(html.contains("wh-step is-done"));
        assert!(html.contains("wh-step is-current\" aria-current=\"step\""));
        assert!(html.contains("&lt;复核&gt;"));
    }

    #[test]
    fn recognizes_only_a_single_progress_module_within_the_layout_limit() {
        let progress = json!({"type": "progress_row"});
        let wrapped =
            json!({"type": "columns", "children": [{"type": "card", "children": [progress]}]});
        assert_eq!(progress_count(&json!([wrapped]), 0), Some(1));
        assert_eq!(
            progress_count(&json!([wrapped, {"type": "record_list"}]), 0),
            None
        );
        assert_eq!(
            progress_count(&json!([{"type": "rows", "children": [wrapped]}]), 6),
            None
        );
        assert_eq!(
            progress_count(
                &json!([{"type": "progress_row", "children": [{"type": "record_list"}]}]),
                0
            ),
            None
        );
        let html = render_modules(
            &[wrapped],
            "<form></form>",
            0,
            false,
            &RenderContext::default(),
        );
        assert!(
            html.contains("<div class=\"wh-cell\"><section class=\"wh-m wh-container wh-card\"")
        );
    }

    #[test]
    fn same_origin_compares_host_and_port() {
        assert!(same_origin(
            "http://127.0.0.1:19080/page",
            Some("127.0.0.1:19080")
        ));
        assert!(!same_origin(
            "http://127.0.0.1:18100/page",
            Some("127.0.0.1:19080")
        ));
        assert!(same_origin(
            "https://team.example.com/page",
            Some("team.example.com")
        ));
        assert_eq!(split_host("[::1]:19080"), ("::1", Some(19080)));
        assert_eq!(split_host("team.example.com"), ("team.example.com", None));
    }

    #[test]
    fn loopback_http_is_allowed_but_remote_http_is_not() {
        assert!(embed_problem("http://127.0.0.1:18100/").is_empty());
        assert!(embed_problem("http://localhost:18100/").is_empty());
        assert!(!embed_problem("http://example.com/").is_empty());
        assert!(embed_problem("https://example.com/").is_empty());
    }

    #[test]
    fn bootstrap_keeps_one_closing_script_tag() {
        let html = embed_bootstrap(
            "frame",
            "https://system.example.com",
            "token",
            "member",
            "DESIGN",
            "</script><script>alert(1)</script>",
        );
        assert_eq!(html.matches("</script>").count(), 1, "{html}");
        assert!(html.contains("https://system.example.com"));
    }

    #[test]
    fn embed_frame_retires_skeleton_and_applies_fixed_height() {
        let context = block_context();
        let html = render_embed(
            &json!({"url": "https://example.com/embed", "title": "外部系统", "height": 640}),
            &context,
        );
        assert!(html.contains(r#"data-height="640""#), "{html}");
        assert!(html.contains(r#"class="wh-embed-frame" src="https://example.com/embed""#));
        assert!(html.contains("frame.addEventListener(\"load\""), "{html}");
        assert!(html.contains("skeleton.hidden=true"), "{html}");
        assert!(html.contains("fallback.hidden=false"), "{html}");
        assert!(html.contains("},8000);"), "{html}");
        assert!(html.contains("--oams-embed-h"), "{html}");
        // 打不开的地址只画兜底，不挂 iframe，也不带加载收尾脚本。
        let blocked = render_embed(&json!({"url": "http://example.com/embed"}), &context);
        assert!(!blocked.contains("wh-embed-frame"), "{blocked}");
        assert!(!blocked.contains("--oams-embed-h"), "{blocked}");
    }
}
