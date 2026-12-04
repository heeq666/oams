use super::{
    pages::{GRANT_CONTEXT, HUMAN_MEMBER, canonical_uuid, escape_text},
    session::{cookie, digest, private},
};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, Redirect, Response},
};
use serde::Deserialize;
use sqlx::PgPool;

const FLAGS: &str = "
, flags AS (
    SELECT EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.work_items' AND action = 'read'
                   GROUP BY resource HAVING NOT bool_or(effect = 'deny')) AS can_read,
           EXISTS (SELECT 1 FROM grants WHERE action = 'manage' AND resource IN
            ('workforce.work_items', 'workforce.members', 'workforce.interfaces', 'workforce.positions',
             'workforce.assignments', 'workforce.org_units', 'workforce.grants')
            GROUP BY resource HAVING NOT bool_or(effect = 'deny')) OR EXISTS (SELECT 1 FROM company_admin) AS admin
)";

const SUMMARY: &str = "
, departments AS (
    SELECT o.org_unit_id, o.name,
           count(p.position_id) AS open_items,
           count(p.position_id) FILTER (WHERE w.status = 'blocked') AS blocked,
           count(p.position_id) FILTER (WHERE w.needs_decision) AS needs_decision,
           count(p.position_id) FILTER (WHERE s.latest_reported_at IS NULL) AS never_reported,
           count(p.position_id) FILTER (WHERE w.status IN ('blocked', 'in_progress') AND
              (s.latest_reported_at IS NULL OR s.latest_reported_at < now() - make_interval(days => $2))) AS overdue
    FROM oams.org_units o JOIN oams.work_items w USING (org_unit_id)
    LEFT JOIN oams.positions p ON p.position_id = w.position_id AND w.status IN ('planned', 'in_progress', 'blocked')
    LEFT JOIN oams.work_item_current_state s USING (work_item_id)
    CROSS JOIN flags f WHERE o.status = 'active' AND f.can_read
    GROUP BY o.org_unit_id, o.name
)
SELECT f.can_read,
       (SELECT jsonb_build_array(COALESCE(sum(open_items), 0), COALESCE(sum(blocked), 0),
          COALESCE(sum(needs_decision), 0), COALESCE(sum(never_reported), 0), COALESCE(sum(overdue), 0))::text FROM departments),
       COALESCE((SELECT jsonb_agg(jsonb_build_array(org_unit_id, name, open_items, blocked, needs_decision, never_reported, overdue)
           ORDER BY name, org_unit_id) FROM departments WHERE f.admin OR org_unit_id IN (SELECT org_unit_id FROM seats)), '[]'::jsonb)::text
FROM member CROSS JOIN flags f";

const DETAIL: &str = "
SELECT o.name, COALESCE((
    SELECT jsonb_agg(jsonb_build_array(w.title, p.title, w.status, w.blocked_reason,
                 w.needs_decision, s.latest_progress_value)
           ORDER BY CASE w.status WHEN 'blocked' THEN 0 WHEN 'in_progress' THEN 1 ELSE 2 END,
                    w.needs_decision DESC, w.updated_at DESC, w.work_item_id)
    FROM oams.work_items w JOIN oams.positions p USING (position_id)
    LEFT JOIN oams.work_item_current_state s USING (work_item_id)
    WHERE w.org_unit_id = o.org_unit_id AND w.status IN ('planned', 'in_progress', 'blocked')
), '[]'::jsonb)::text
FROM oams.org_units o CROSS JOIN member CROSS JOIN flags f
WHERE o.org_unit_id = $2::text::uuid AND o.status = 'active' AND f.can_read
  AND (f.admin OR o.org_unit_id IN (SELECT org_unit_id FROM seats))";

#[derive(Deserialize)]
pub(super) struct ProgressQuery {
    stale_days: Option<i32>,
}

pub(super) async fn center(
    State(pool): State<PgPool>,
    Query(query): Query<ProgressQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(Redirect::to("/login?next=/progress"));
    };
    let caps = super::shell::caps(&pool, token).await;
    let days = query.stale_days.unwrap_or(7);
    if !(1..=365).contains(&days) {
        return private(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let sql = format!("{HUMAN_MEMBER}{GRANT_CONTEXT}{FLAGS}{SUMMARY}");
    let (totals, departments) = match sqlx::query_as::<_, (bool, String, String)>(&sql)
        .bind(digest(token))
        .bind(days)
        .fetch_optional(&pool)
        .await
    {
        Ok(Some((true, totals, departments))) => (totals, departments),
        Ok(Some((false, _, _))) => return private(StatusCode::FORBIDDEN),
        Ok(None) => return private(Redirect::to("/login?next=/progress")),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    type Department = (String, String, u64, u64, u64, u64, u64);
    let (Ok(totals), Ok(departments)) = (
        serde_json::from_str::<[u64; 5]>(&totals),
        serde_json::from_str::<Vec<Department>>(&departments),
    ) else {
        return private(StatusCode::INTERNAL_SERVER_ERROR);
    };
    let mut html = String::from(
        "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><title>进度中心 · OAMS</title><main><h1>进度中心</h1><p class=\"sub\">部门汇报汇聚在这里。先看风险，再进入部门看每项工作的进度和依据。</p><p><a class=\"btn\" href=\"/reports\">去汇报进度 →</a></p><table><thead><tr><th scope=\"col\">范围</th><th scope=\"col\">未完成</th><th scope=\"col\">阻塞</th><th scope=\"col\">待决策</th><th scope=\"col\">未汇报</th><th scope=\"col\">逾期未更新</th></tr></thead><tbody>",
    );
    append_row(&mut html, "全公司", None, totals);
    for (org, name, open, blocked, decision, never, overdue) in departments {
        append_row(
            &mut html,
            &name,
            Some(&org),
            [open, blocked, decision, never, overdue],
        );
    }
    html.push_str("</tbody></table></main></html>");
    private(Html(super::shell::upgrade_caps(
        &html,
        "进度",
        "/progress",
        &caps,
    )))
}

fn append_row(html: &mut String, label: &str, org: Option<&str>, counts: [u64; 5]) {
    let label = escape_text(label);
    html.push_str("<tr><th scope=\"row\">");
    if let Some(org) = org {
        html.push_str(&format!("<a href=\"/progress/{org}\">{label}</a>"));
    } else {
        html.push_str(&label);
    }
    html.push_str("</th>");
    for count in counts {
        html.push_str(&format!("<td>{count}</td>"));
    }
    html.push_str("</tr>");
}

pub(super) async fn detail(
    State(pool): State<PgPool>,
    Path(org): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(Redirect::to("/login?next=/progress"));
    };
    let caps = super::shell::caps(&pool, token).await;
    if !canonical_uuid(&org) {
        return private(StatusCode::NOT_FOUND);
    }
    let query = format!("{HUMAN_MEMBER}{GRANT_CONTEXT}{FLAGS}{DETAIL}");
    let (name, items) = match sqlx::query_as::<_, (String, String)>(&query)
        .bind(digest(token))
        .bind(org)
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return private(StatusCode::NOT_FOUND),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    type Item = (String, String, String, Option<String>, bool, Option<i32>);
    let Ok(items) = serde_json::from_str::<Vec<Item>>(&items) else {
        return private(StatusCode::INTERNAL_SERVER_ERROR);
    };
    let name = escape_text(&name);
    let mut html = format!(
        "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><title>{name} · OAMS</title><main><a href=\"/progress\">进度中心</a><h1>{name} · 未完成工作项</h1>"
    );
    if items.is_empty() {
        html.push_str("<p>暂无未完成工作项</p>");
    } else {
        html.push_str("<table><thead><tr><th scope=\"col\">工作项</th><th scope=\"col\">负责岗位</th><th scope=\"col\">状态</th><th scope=\"col\">阻塞原因</th><th scope=\"col\">待决策</th><th scope=\"col\">完成进度</th></tr></thead><tbody>");
        for (title, position, status, reason, decision, progress) in items {
            let status = match status.as_str() {
                "blocked" => "阻塞",
                "in_progress" => "进行中",
                _ => "未开始",
            };
            let decision = if decision { "是" } else { "否" };
            let progress = progress.map_or_else(|| "—".to_owned(), |n| format!("{n}%"));
            html.push_str(&format!("<tr><th scope=\"row\">{}</th><td>{}</td><td>{status}</td><td>{}</td><td>{decision}</td><td>{progress}</td></tr>", escape_text(&title), escape_text(&position), escape_text(reason.as_deref().unwrap_or("—"))));
        }
        html.push_str("</tbody></table>");
    }
    html.push_str("</main></html>");
    private(Html(super::shell::upgrade_caps(
        &html,
        "进度",
        "/progress",
        &caps,
    )))
}
