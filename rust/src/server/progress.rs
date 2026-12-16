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
use std::collections::HashMap;

const FLAGS: &str = "
, flags AS (
    SELECT EXISTS (SELECT 1 FROM grants WHERE resource = 'workforce.work_items' AND action = 'read'
                   GROUP BY resource HAVING NOT bool_or(effect = 'deny')) AS can_read,
           EXISTS (SELECT 1 FROM company_admin) AS admin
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
           ORDER BY name, org_unit_id) FROM departments WHERE f.admin OR org_unit_id IN (SELECT org_unit_id FROM department_scope)), '[]'::jsonb)::text
FROM member CROSS JOIN flags f";

/// 每个部门当前未完成的工作项，带最近一条汇报。进度中心的部门卡用它画
/// 「阻塞/待决策」和「最近汇报」，避免一页只有一张数字表。
const BOARD_ITEMS: &str = "
SELECT COALESCE(jsonb_agg(jsonb_build_array(
    o.org_unit_id::text, o.name, w.title, p.title, w.status,
    COALESCE(w.blocked_reason, ''), w.needs_decision,
    s.latest_progress_value, COALESCE(r.note, ''), COALESCE(r.evidence, ''),
    COALESCE(to_char(r.reported_at AT TIME ZONE 'Asia/Shanghai', 'MM-DD HH24:MI'), ''),
    COALESCE(r.submitted_via, ''))
  ORDER BY o.name, CASE w.status WHEN 'blocked' THEN 0 WHEN 'in_progress' THEN 1 ELSE 2 END,
           w.needs_decision DESC, w.updated_at DESC), '[]')::text
FROM oams.work_items w
JOIN oams.positions p USING (position_id)
JOIN oams.org_units o ON o.org_unit_id = w.org_unit_id
LEFT JOIN oams.work_item_current_state s USING (work_item_id)
LEFT JOIN LATERAL (
    SELECT note, evidence, submitted_via, reported_at
    FROM oams.work_item_reports
    WHERE work_item_id = w.work_item_id AND status = 'active'
    ORDER BY reported_at DESC, report_id DESC LIMIT 1
) r ON true
CROSS JOIN member m CROSS JOIN flags f
WHERE w.status IN ('planned', 'in_progress', 'blocked')
  AND o.status = 'active' AND f.can_read
  AND (f.admin OR o.org_unit_id IN (SELECT org_unit_id FROM department_scope))";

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
  AND (f.admin OR o.org_unit_id IN (SELECT org_unit_id FROM department_scope))";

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
    let items_sql = format!("{HUMAN_MEMBER}{GRANT_CONTEXT}{FLAGS}{BOARD_ITEMS}");
    let item_rows = match sqlx::query_scalar::<_, String>(&items_sql)
        .bind(digest(token))
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(body)) => body,
        Ok(None) => return private(StatusCode::FORBIDDEN),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let Ok(items) = serde_json::from_str::<Vec<BoardItem>>(&item_rows) else {
        return private(StatusCode::INTERNAL_SERVER_ERROR);
    };
    let mut by_department: HashMap<String, Vec<BoardItem>> = HashMap::new();
    for item in items {
        by_department.entry(item.0.clone()).or_default().push(item);
    }

    let [open, blocked, decision, never, overdue] = totals;
    let mut html = format!(
        "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><title>进度中心 · OAMS</title><main>\
         <div class=\"pagehead\"><div><h1>公司进度中心</h1>\
         <p class=\"sub\">部门汇报汇聚在这里。先看风险，再进入部门看每项工作的进度和依据。</p></div>\
         <a class=\"btn\" href=\"/reports\">去汇报进度 →</a></div>\
         <div class=\"grid-12\"><div class=\"span-12 grid metrics\" aria-label=\"公司进度概览\">\
         <div class=\"metric\"><div class=\"n\">{open}</div><div class=\"k\">未完成事项</div></div>\
         <div class=\"metric{}\"><div class=\"n\">{blocked}</div><div class=\"k\">卡住的事项</div></div>\
         <div class=\"metric{}\"><div class=\"n\">{decision}</div><div class=\"k\">需要拍板</div></div>\
         <div class=\"metric\"><div class=\"n\">{never}</div><div class=\"k\">还没汇报</div></div>\
         <div class=\"metric\"><div class=\"n\">{overdue}</div><div class=\"k\">超过 {days} 天未更新</div></div>\
         </div></div><h2>各部门进度</h2><div class=\"grid-12\">",
        if blocked > 0 { " alert" } else { "" },
        if decision > 0 { " warn" } else { "" }
    );
    if departments.is_empty() {
        html.push_str("<p class=\"empty span-12\">暂无部门工作项。管理员创建岗位和事项后，这里会自动显示进展。</p>");
    }
    for (org, name, open, blocked, decision, never, _overdue) in &departments {
        let name = escape_text(name);
        let empty = Vec::new();
        let department_items = by_department.get(org).unwrap_or(&empty);
        let important: Vec<&BoardItem> = department_items
            .iter()
            .filter(|item| item.4 == "blocked" || item.6)
            .take(3)
            .collect();
        let mut recent: Vec<&BoardItem> = department_items
            .iter()
            .filter(|item| !item.10.is_empty())
            .collect();
        recent.sort_by(|a, b| b.10.cmp(&a.10));
        recent.truncate(2);

        html.push_str(&format!(
            "<section class=\"card progress-department span-12\"><div class=\"pagehead\"><h2>{name}</h2></div><div class=\"grid-12\"><div class=\"span-8\">"
        ));
        if important.is_empty() {
            html.push_str("<p class=\"meta\">当前没有标记阻塞或待决策的事项。</p>");
        } else {
            html.push_str("<ul class=\"items\">");
            for item in important {
                append_progress_item(&mut html, item);
            }
            html.push_str("</ul>");
        }
        if !recent.is_empty() {
            html.push_str("<h3>最近汇报</h3><ul class=\"items\">");
            for item in recent {
                let (_, _, title, position, _, _, _, _, note, evidence, at, _) = item;
                html.push_str(&format!(
                    "<li><div class=\"row1\"><strong>{}</strong><span class=\"pos\">{}</span></div>\
                     <p class=\"note\">{}</p><p class=\"evidence\">依据：{} · {}</p></li>",
                    escape_text(title),
                    escape_text(position),
                    if note.is_empty() {
                        "无进度说明".to_owned()
                    } else {
                        escape_text(note)
                    },
                    escape_text(evidence),
                    escape_text(at)
                ));
            }
            html.push_str("</ul>");
        }
        html.push_str(&format!(
            "</div><aside class=\"span-4 progress-side\" aria-label=\"部门数字\">\
             <div class=\"side-row\"><span class=\"n\">{open}</span><span class=\"k\">未完成</span></div>\
             <div class=\"side-row\"><span class=\"n\">{blocked}</span><span class=\"k\">阻塞</span></div>\
             <div class=\"side-row\"><span class=\"n\">{decision}</span><span class=\"k\">待决策</span></div>\
             <div class=\"side-row\"><span class=\"n\">{never}</span><span class=\"k\">未汇报</span></div>\
             <a class=\"side-link\" href=\"/board?org={}\">查看全部事项与依据 →</a></aside></div></section>",
            escape_text(org)
        ));
    }
    html.push_str("</div></main></html>");
    let rails = super::shell::main_rails(&pool, token, "/progress").await;
    private(Html(super::shell::upgrade_caps_rails(
        &html, "进度", &rails, &caps,
    )))
}

type BoardItem = (
    String,
    String,
    String,
    String,
    String,
    String,
    bool,
    Option<i32>,
    String,
    String,
    String,
    String,
);

fn append_progress_item(html: &mut String, item: &BoardItem) {
    let (_, _, title, position, status, reason, decision, progress, note, evidence, at, _) = item;
    let (badge, label) = if status == "blocked" {
        ("blocked", "阻塞")
    } else {
        ("decision", "待决策")
    };
    html.push_str(&format!(
        "<li class=\"{}\"><div class=\"row1\"><strong>{}</strong><span class=\"badge {badge}\">{label}</span><span class=\"pos\">{}</span></div>",
        escape_text(status),
        escape_text(title),
        escape_text(position)
    ));
    if !reason.is_empty() {
        html.push_str(&format!(
            "<p class=\"meta\">卡在：{}</p>",
            escape_text(reason)
        ));
    }
    if at.is_empty() {
        html.push_str("<p class=\"meta\">还没有进度汇报</p>");
    } else {
        html.push_str(&format!(
            "<p class=\"note\">{}</p><p class=\"evidence\">依据：{} · 更新于 {}{}</p>",
            if note.is_empty() {
                "无进度说明".to_owned()
            } else {
                escape_text(note)
            },
            escape_text(evidence),
            escape_text(at),
            progress
                .map(|value| format!(" · {value}%"))
                .unwrap_or_default()
        ));
    }
    let _ = decision;
    html.push_str("</li>");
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
    let heading = super::shell::back_title(
        &format!("{name} · 未完成工作项"),
        "/progress",
        "返回进度中心",
    );
    let mut html = format!(
        "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><title>{name} · OAMS</title><main>\
         <div class=\"pagehead\"><div>{heading}\
         <p class=\"sub\">按风险排序；阻塞和待决策排在前面。</p></div></div>"
    );
    if items.is_empty() {
        html.push_str("<div class=\"card\"><p class=\"empty\">暂无未完成工作项。</p></div>");
    } else {
        html.push_str("<div class=\"card\"><table><thead><tr><th scope=\"col\">工作项</th><th scope=\"col\">负责岗位</th><th scope=\"col\">状态</th><th scope=\"col\">阻塞原因</th><th scope=\"col\">待决策</th><th scope=\"col\">完成进度</th></tr></thead><tbody>");
        for (title, position, status, reason, decision, progress) in items {
            let (status, class) = match status.as_str() {
                "blocked" => ("阻塞", "badge blocked"),
                "in_progress" => ("进行中", "badge"),
                _ => ("未开始", "badge"),
            };
            let decision = if decision { "是" } else { "—" };
            let progress = progress.map_or_else(|| "—".to_owned(), |n| format!("{n}%"));
            html.push_str(&format!(
                "<tr><th scope=\"row\">{}</th><td>{}</td><td><span class=\"{class}\">{status}</span></td><td>{}</td><td>{decision}</td><td>{progress}</td></tr>",
                escape_text(&title),
                escape_text(&position),
                escape_text(reason.as_deref().unwrap_or("—"))
            ));
        }
        html.push_str("</tbody></table></div>");
    }
    html.push_str("</main></html>");
    let rails = super::shell::main_rails(&pool, token, "/progress").await;
    private(Html(super::shell::upgrade_caps_rails(
        &html, "进度", &rails, &caps,
    )))
}
