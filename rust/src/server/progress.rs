use super::{
    pages::{GRANT_CONTEXT, HUMAN_MEMBER, escape_text},
    session::{cookie, digest, private},
};
use axum::{
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, Redirect, Response},
};
use serde::Deserialize;
use sqlx::PgPool;

const SUMMARY: &str = "
, flags AS (
    SELECT EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.work_items' AND action = 'read'
                   GROUP BY resource HAVING NOT bool_or(effect = 'deny')) AS can_read,
           EXISTS (SELECT 1 FROM grants WHERE action = 'manage' AND resource IN
            ('workforce.work_items', 'workforce.members', 'workforce.interfaces', 'workforce.positions',
             'workforce.assignments', 'workforce.org_units', 'workforce.grants')
            GROUP BY resource HAVING NOT bool_or(effect = 'deny')) OR EXISTS (SELECT 1 FROM company_admin) AS admin
), departments AS (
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
       COALESCE((SELECT jsonb_agg(jsonb_build_array(name, open_items, blocked, needs_decision, never_reported, overdue)
           ORDER BY name, org_unit_id) FROM departments WHERE f.admin OR org_unit_id IN (SELECT org_unit_id FROM seats)), '[]'::jsonb)::text
FROM member CROSS JOIN flags f";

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
    let days = query.stale_days.unwrap_or(7);
    if !(1..=365).contains(&days) {
        return private(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let sql = format!("{HUMAN_MEMBER}{GRANT_CONTEXT}{SUMMARY}");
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
    type Department = (String, u64, u64, u64, u64, u64);
    let (Ok(totals), Ok(departments)) = (
        serde_json::from_str::<[u64; 5]>(&totals),
        serde_json::from_str::<Vec<Department>>(&departments),
    ) else {
        return private(StatusCode::INTERNAL_SERVER_ERROR);
    };
    let mut html = String::from(
        "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><title>进度中心 · OAMS</title><main><h1>进度中心</h1><table><thead><tr><th scope=\"col\">范围</th><th scope=\"col\">未完成</th><th scope=\"col\">阻塞</th><th scope=\"col\">待决策</th><th scope=\"col\">未汇报</th><th scope=\"col\">逾期未更新</th></tr></thead><tbody>",
    );
    append_row(&mut html, "全公司", totals);
    for (name, open, blocked, decision, never, overdue) in departments {
        append_row(&mut html, &name, [open, blocked, decision, never, overdue]);
    }
    html.push_str("</tbody></table></main></html>");
    private(Html(html))
}

fn append_row(html: &mut String, label: &str, counts: [u64; 5]) {
    html.push_str(&format!(
        "<tr><th scope=\"row\">{}</th>",
        escape_text(label)
    ));
    for count in counts {
        html.push_str(&format!("<td>{count}</td>"));
    }
    html.push_str("</tr>");
}
