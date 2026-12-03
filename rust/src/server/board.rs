//! 工作项看板（只读）：按部门看工作项，按状态分列。

use super::pages::{GRANT_CONTEXT, HUMAN_MEMBER, escape_text};
use super::session::{digest, private};
use axum::{
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, Redirect, Response},
};
use serde::Deserialize;
use sqlx::PgPool;

#[derive(Deserialize, Default)]
pub(super) struct BoardQuery {
    org: Option<String>,
}

const STATUS_ORDER: [(&str, &str); 5] = [
    ("planned", "计划中"),
    ("in_progress", "进行中"),
    ("blocked", "阻塞"),
    ("done", "已完成"),
    ("cancelled", "已取消"),
];

pub(super) async fn board(
    State(pool): State<PgPool>,
    Query(query): Query<BoardQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = super::session::cookie(&headers) else {
        return private(Redirect::to("/login?next=/board"));
    };
    let caps = super::shell::caps(&pool, token).await;
    let orgs_sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
SELECT COALESCE(jsonb_agg(jsonb_build_array(o.org_unit_id::text, o.name) ORDER BY o.name), '[]')::text
FROM oams.org_units o CROSS JOIN member m
WHERE o.status = 'active' AND o.unit_type <> 'company'
  AND (EXISTS (SELECT 1 FROM company_admin)
       OR o.org_unit_id IN (SELECT org_unit_id FROM department_scope))
  AND (EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.work_items' AND action IN ('read', 'manage'))
       AND NOT EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.work_items' AND effect = 'deny'))
"
    );
    let orgs: Vec<(String, String)> = match sqlx::query_scalar::<_, String>(&orgs_sql)
        .bind(digest(token))
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(body)) => serde_json::from_str(&body).unwrap_or_default(),
        Ok(None) => return private(Redirect::to("/login?next=/board")),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    if orgs.is_empty() {
        return private(Html(super::shell::page_caps(
            "工作看板",
            &super::shell::rails("/board"),
            &[],
            &[],
            "<h1>工作看板</h1><p class=\"sub\">没有可查看的工作项，或当前账号没有查看权限。</p>",
            &caps,
        )));
    }
    let selected = query
        .org
        .as_deref()
        .filter(|org| orgs.iter().any(|(id, _)| id == org))
        .map(str::to_owned)
        .unwrap_or_else(|| orgs[0].0.clone());
    let items_sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
SELECT COALESCE(jsonb_agg(jsonb_build_array(w.title, w.status, w.kind, p.title)
  ORDER BY CASE w.status WHEN 'blocked' THEN 0 WHEN 'in_progress' THEN 1 WHEN 'planned' THEN 2 ELSE 3 END,
           w.updated_at DESC), '[]')::text
FROM oams.work_items w
JOIN oams.positions p USING (position_id)
CROSS JOIN member m
WHERE w.org_unit_id = $2::text::uuid
  AND (EXISTS (SELECT 1 FROM company_admin) OR w.org_unit_id IN (SELECT org_unit_id FROM department_scope))"
    );
    let items: Vec<(String, String, String, String)> =
        match sqlx::query_scalar::<_, String>(&items_sql)
            .bind(digest(token))
            .bind(&selected)
            .fetch_optional(&pool)
            .await
        {
            Ok(Some(body)) => serde_json::from_str(&body).unwrap_or_default(),
            Ok(None) => return private(Redirect::to("/login?next=/board")),
            Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
        };
    let mut switcher = String::from(
        "<form method=\"get\" class=\"wh-inline\"><label>部门 <select name=\"org\" onchange=\"this.form.submit()\">",
    );
    for (id, name) in &orgs {
        let chosen = if *id == selected { " selected" } else { "" };
        switcher.push_str(&format!(
            "<option value=\"{}\"{chosen}>{}</option>",
            escape_text(id),
            escape_text(name)
        ));
    }
    switcher.push_str("</select></label><noscript><button>切换</button></noscript></form>");
    let mut columns = String::new();
    for (status, label) in STATUS_ORDER {
        let mut cards = String::new();
        let mut count = 0;
        for (title, item_status, kind, position) in &items {
            if item_status != status {
                continue;
            }
            count += 1;
            let kind_label = match kind.as_str() {
                "project" => "项目",
                "adhoc" => "临时",
                _ => "日常",
            };
            cards.push_str(&format!(
                "<a class=\"wh-board-card\" href=\"/board?org={selected}\"><span class=\"wh-board-card-title\">{}</span><span class=\"wh-board-card-fields\"><span class=\"wh-board-card-field\"><span class=\"wh-board-card-key\">{}</span><span class=\"wh-board-card-value\">{}</span></span></span></a>",
                escape_text(title),
                escape_text(kind_label),
                escape_text(position)
            ));
        }
        if cards.is_empty() {
            cards.push_str("<p class=\"wh-board-empty\">没有</p>");
        }
        columns.push_str(&format!(
            "<section class=\"wh-board-col\" data-state=\"{status}\"><header class=\"wh-board-col-head\"><span class=\"wh-board-col-name\">{label}</span><span class=\"wh-board-col-count\">{count}</span></header><div class=\"wh-board-cards\">{cards}</div></section>"
        ));
    }
    let content = format!(
        "<h1>工作看板</h1><p class=\"sub\">按部门看工作项；点部门切换。</p>{switcher}<section class=\"wh-m wh-display wh-board\"><div class=\"wh-board-cols\">{columns}</div></section>"
    );
    private(Html(super::shell::page_caps(
        "工作看板",
        &super::shell::rails("/board"),
        &[],
        &[],
        &content,
        &caps,
    )))
}
