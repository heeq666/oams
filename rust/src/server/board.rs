//! 工作项看板：按部门看未完成事项，带层级筛选、阶段筛选和最近汇报。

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
    layer: Option<String>,
    stage: Option<String>,
    stale_days: Option<i64>,
}

const LAYERS: [(&str, &str); 5] = [
    ("all", "全部"),
    ("blocked", "阻塞"),
    ("decision", "待决策"),
    ("agent", "AI 代笔"),
    ("silent", "沉默"),
];

type CardRow = (
    String,
    String,
    String,
    String,
    Option<String>,
    bool,
    String,
    i64,
    Option<String>,
    Option<i16>,
    Option<String>,
    Option<String>,
    Option<String>,
    bool,
);

struct Card {
    _id: String,
    title: String,
    kind: String,
    status: String,
    blocked_reason: Option<String>,
    needs_decision: bool,
    position: String,
    holder_count: i64,
    channel: Option<String>,
    progress: Option<i16>,
    note: Option<String>,
    evidence: Option<String>,
    reported_at: Option<String>,
    overdue: bool,
}

impl Card {
    fn reported(&self) -> bool {
        self.reported_at.is_some()
    }

    fn matches_layer(&self, layer: &str) -> bool {
        match layer {
            "blocked" => self.status == "blocked",
            "decision" => self.needs_decision,
            "agent" => self.channel.as_deref() == Some("agent"),
            "silent" => !self.reported() || self.overdue,
            _ => true,
        }
    }
}

pub(super) async fn board(
    State(pool): State<PgPool>,
    Query(query): Query<BoardQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = super::session::cookie(&headers) else {
        return private(Redirect::to("/login?next=/board"));
    };
    let caps = super::shell::caps(&pool, token).await;
    let stale_days = query.stale_days.unwrap_or(7).clamp(1, 365);
    let layer = match query.layer.as_deref() {
        Some(value) if LAYERS.iter().any(|(id, _)| *id == value) => value.to_owned(),
        _ => "all".to_owned(),
    };
    let stage = match query.stage.as_deref() {
        Some("planned" | "in_progress" | "blocked") => query.stage.clone().unwrap_or_default(),
        _ => String::new(),
    };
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
        let rails = super::shell::main_rails(&pool, token, "/board").await;
        return private(Html(super::shell::page_caps(
            "工作看板",
            &rails,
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
SELECT w.work_item_id::text, w.title, w.kind, w.status, w.blocked_reason, w.needs_decision,
       p.position_code || ' · ' || p.title, (SELECT count(*) FROM oams.position_assignments a
         WHERE a.position_id = p.position_id AND a.status IN ('active','scheduled')
           AND a.starts_at <= now() AND (a.ends_at IS NULL OR now() < a.ends_at)),
       s.latest_submitted_via, s.latest_progress_value, s.latest_note, s.latest_evidence,
       to_char(s.latest_reported_at AT TIME ZONE 'Asia/Shanghai', 'YYYY-MM-DD HH24:MI'),
       CASE WHEN w.status IN ('in_progress','blocked')
             AND (s.latest_reported_at IS NULL OR s.latest_reported_at < now() - make_interval(days => $3))
            THEN true ELSE false END
FROM oams.work_items w
JOIN oams.positions p USING (position_id)
LEFT JOIN oams.work_item_current_state s ON s.work_item_id = w.work_item_id
CROSS JOIN member m
WHERE w.org_unit_id = $2::text::uuid
  AND w.status IN ('planned','in_progress','blocked')
  AND (EXISTS (SELECT 1 FROM company_admin) OR w.org_unit_id IN (SELECT org_unit_id FROM department_scope))
ORDER BY CASE w.status WHEN 'blocked' THEN 0 WHEN 'in_progress' THEN 1 ELSE 2 END,
         w.needs_decision DESC, w.updated_at DESC"
    );
    let rows: Vec<CardRow> = match sqlx::query_as::<_, CardRow>(&items_sql)
        .bind(digest(token))
        .bind(&selected)
        .bind(stale_days as i32)
        .fetch_all(&pool)
        .await
    {
        Ok(rows) => rows,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let cards: Vec<Card> = rows
        .into_iter()
        .map(
            |(
                id,
                title,
                kind,
                status,
                blocked_reason,
                needs_decision,
                position,
                holder_count,
                channel,
                progress,
                note,
                evidence,
                reported_at,
                overdue,
            )| Card {
                _id: id,
                title,
                kind,
                status,
                blocked_reason,
                needs_decision,
                position,
                holder_count,
                channel,
                progress,
                note,
                evidence,
                reported_at,
                overdue,
            },
        )
        .collect();

    let finished: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM oams.work_items
         WHERE org_unit_id=$1::text::uuid AND status IN ('done','cancelled')",
    )
    .bind(&selected)
    .fetch_one(&pool)
    .await
    .unwrap_or(0);

    let mut orgnav = String::from("<nav class=\"orgnav\" aria-label=\"选择部门\">");
    for (id, name) in &orgs {
        let on = if *id == selected { " on" } else { "" };
        let current = if *id == selected {
            " aria-current=\"page\""
        } else {
            ""
        };
        orgnav.push_str(&format!(
            "<a class=\"{on}\" href=\"{}\"{current}>{}</a>",
            board_link(id, &layer, &stage, stale_days),
            escape_text(name)
        ));
    }
    orgnav.push_str("</nav>");

    let blocked = cards.iter().filter(|card| card.status == "blocked").count();
    let decisions = cards.iter().filter(|card| card.needs_decision).count();
    let never = cards.iter().filter(|card| !card.reported()).count();
    let overdue = cards.iter().filter(|card| card.overdue).count();
    let vacant = cards.iter().filter(|card| card.holder_count == 0).count();
    let agent = cards
        .iter()
        .filter(|card| card.channel.as_deref() == Some("agent"))
        .count();
    let human = cards.iter().filter(|card| card.reported()).count() - agent;
    let total_reported = agent + human;
    let summary = format!(
        "<div class=\"span-8 grid metrics\" aria-label=\"部门数字\">\
         <div class=\"metric\"><div class=\"n\">{}</div><div class=\"k\">未完成工作项</div></div>\
         <div class=\"metric{}\"><div class=\"n\">{blocked}</div><div class=\"k\">阻塞</div></div>\
         <div class=\"metric{}\"><div class=\"n\">{decisions}</div><div class=\"k\">待决策</div></div>\
         <div class=\"metric{}\"><div class=\"n\">{never}</div><div class=\"k\">未汇报</div></div>\
         <div class=\"metric\"><div class=\"n\">{overdue}</div><div class=\"k\">超过 {stale_days} 天未更新</div></div>\
         <div class=\"metric{}\"><div class=\"n\">{vacant}</div><div class=\"k\">岗位空缺</div></div></div>",
        cards.len(),
        if blocked > 0 { " alert" } else { "" },
        if decisions > 0 { " warn" } else { "" },
        if never > 0 { " warn" } else { "" },
        if vacant > 0 { " alert" } else { "" }
    );
    let split = if total_reported > 0 {
        format!(
            "<div class=\"split\"><span class=\"agent\" style=\"width: {}%\"></span><span class=\"human\" style=\"width: {}%\"></span></div>",
            (agent * 100) as f64 / total_reported as f64,
            (human * 100) as f64 / total_reported as f64
        )
    } else {
        String::new()
    };
    let legend = format!(
        "<div class=\"legend\"><span><span class=\"dot\" style=\"background:var(--agent)\"></span>AI 代笔 {agent}</span><span><span class=\"dot\" style=\"background:var(--muted)\"></span>人工 {human}</span></div>"
    );
    let scorecard = format!(
        "<div class=\"channel-scorecard span-4\"><div class=\"head\"><span class=\"k\">最新申报渠道（当前状态）</span><span class=\"n\">{agent} / {total_reported} AI 代笔</span></div>{split}{legend}</div>"
    );

    let hint = match layer.as_str() {
        "blocked" => "状态为阻塞，必须写明卡在哪",
        "decision" => "已被标记需要管理层拍板",
        "agent" => "最新一条进度由 AI 代笔提交",
        "silent" => "从没报过，或超过阈值没更新",
        _ => "该部门下所有未完成工作项",
    };
    let mut layer_tabs = String::from("<div class=\"span-12\"><div class=\"tabs layers\">");
    for (id, label) in LAYERS {
        let count = cards
            .iter()
            .filter(|card| card.matches_layer(id) && (stage.is_empty() || card.status == stage))
            .count();
        let on = if layer == id { " on" } else { "" };
        let current = if layer == id {
            " aria-current=\"true\""
        } else {
            ""
        };
        layer_tabs.push_str(&format!(
            "<a class=\"{on}\" href=\"{}\"{current}>{}<span class=\"cnt\">{count}</span></a>",
            board_link(&selected, id, &stage, stale_days),
            escape_text(label)
        ));
    }
    layer_tabs.push_str(&format!(
        "</div><p class=\"sub\" style=\"margin:0\">当前图层：{} — {hint}</p></div>",
        escape_text(
            LAYERS
                .iter()
                .find(|(id, _)| *id == layer)
                .map(|(_, label)| *label)
                .unwrap_or("全部")
        )
    ));

    let mut flow =
        String::from("<div class=\"span-12\"><div class=\"flowstrip\" aria-label=\"阶段\">");
    for (index, (id, label)) in [
        ("planned", "未开始"),
        ("in_progress", "进行中"),
        ("blocked", "阻塞"),
    ]
    .into_iter()
    .enumerate()
    {
        if id == "blocked" {
            flow.push_str("<span class=\"fork\" aria-hidden=\"true\">↳</span>");
        }
        let count = cards
            .iter()
            .filter(|card| card.status == id && card.matches_layer(&layer))
            .count();
        let on = if stage == id { " on" } else { "" };
        let current = if stage == id {
            " aria-current=\"true\""
        } else {
            ""
        };
        let href = if stage == id {
            board_link(&selected, &layer, "", stale_days)
        } else {
            board_link(&selected, &layer, id, stale_days)
        };
        flow.push_str(&format!(
            "<a class=\"stage {id}{on}\" href=\"{href}\"{current}>{}<span class=\"cnt\">{count}</span></a>",
            escape_text(label)
        ));
        if index < 2 {
            flow.push_str("<span class=\"arrow\" aria-hidden=\"true\">▸</span>");
        }
    }
    flow.push_str(&format!(
        "<span class=\"stage done terminal{}\" title=\"部门累计，明细见工作项列表\">已完成<span class=\"cnt\">{finished}</span></span>",
        if finished == 0 { " zero" } else { "" }
    ));
    if !stage.is_empty() {
        flow.push_str(&format!(
            "<a class=\"clear\" href=\"{}\">清除阶段筛选 ×</a>",
            board_link(&selected, &layer, "", stale_days)
        ));
    }
    flow.push_str("</div></div>");

    let visible: Vec<&Card> = cards
        .iter()
        .filter(|card| card.matches_layer(&layer) && (stage.is_empty() || card.status == stage))
        .collect();
    let mut items = String::new();
    for card in &visible {
        items.push_str(&render_list_item(card));
    }
    if visible.is_empty() {
        items.push_str("<li><p class=\"empty\">这一层现在是空的。</p></li>");
    }
    let list = format!(
        "<div class=\"span-12\"><h2>{} · {} 项</h2><ul class=\"items\">{items}</ul></div>",
        escape_text(
            LAYERS
                .iter()
                .find(|(id, _)| *id == layer)
                .map(|(_, label)| *label)
                .unwrap_or("全部")
        ),
        visible.len()
    );
    let content = format!(
        "<div class=\"pagehead\"><div><h1>工作看板</h1><p class=\"sub\">按部门看未完成事项；先看风险，再按层级和阶段收窄。数据每 {stale_days} 天未更新记为逾期。</p></div></div>{orgnav}<div class=\"grid-12\">{summary}{scorecard}{layer_tabs}{flow}{list}</div>"
    );
    let rails = super::shell::main_rails(&pool, token, "/board").await;
    private(Html(super::shell::page_caps(
        "工作看板",
        &rails,
        &[],
        &[],
        &content,
        &caps,
    )))
}

fn board_link(org: &str, layer: &str, stage: &str, stale_days: i64) -> String {
    format!(
        "/board?org={}&layer={}&stage={}&stale_days={stale_days}",
        escape_text(org),
        escape_text(layer),
        escape_text(stage)
    )
}

fn render_list_item(card: &Card) -> String {
    let status_label = match card.status.as_str() {
        "planned" => "未开始",
        "in_progress" => "进行中",
        "blocked" => "阻塞",
        _ => card.status.as_str(),
    };
    let kind = match card.kind.as_str() {
        "project" => "项目",
        "adhoc" => "临时",
        _ => "日常",
    };
    let mut html = format!(
        "<li class=\"{}\"><div class=\"row1\"><span class=\"title\">{}</span><span class=\"badge{}\">{status_label}</span>",
        escape_text(&card.status),
        escape_text(&card.title),
        if card.status == "blocked" {
            " blocked"
        } else {
            ""
        }
    );
    if card.needs_decision {
        html.push_str("<span class=\"badge decision\">待决策</span>");
    }
    html.push_str(&format!(
        "<span class=\"pos\">{} · {kind}{}{}</span></div>",
        escape_text(&card.position),
        if card.holder_count == 0 {
            "<em class=\"vac\">岗位空缺</em>"
        } else {
            ""
        },
        if card.overdue {
            "<em class=\"vac\">逾期未更新</em>"
        } else {
            ""
        }
    ));
    if let Some(reason) = card
        .blocked_reason
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        html.push_str(&format!(
            "<div class=\"meta\">卡在：{}</div>",
            escape_text(reason)
        ));
    }
    if let Some(at) = card.reported_at.as_deref() {
        let who = if card.channel.as_deref() == Some("agent") {
            "AI 代笔"
        } else {
            "人工"
        };
        html.push_str(&format!(
            "<div class=\"meta\"><span class=\"badge {}\">{who}</span>",
            if card.channel.as_deref() == Some("agent") {
                "agent"
            } else {
                "human"
            }
        ));
        if let Some(progress) = card.progress {
            html.push_str(&format!(" <span>进度 {progress}%</span>"));
        }
        html.push_str(&format!(" <span>更新于 {}</span></div>", escape_text(at)));
        if let Some(note) = card.note.as_deref().filter(|value| !value.is_empty()) {
            html.push_str(&format!("<div class=\"note\">{}</div>", escape_text(note)));
        }
        if let Some(evidence) = card.evidence.as_deref().filter(|value| !value.is_empty()) {
            html.push_str(&format!(
                "<div class=\"evidence\">依据：{}</div>",
                escape_text(evidence)
            ));
        }
        if let Some(progress) = card.progress {
            html.push_str(&format!(
                "<div class=\"bar\"><span style=\"width: {progress}%\"></span></div>"
            ));
        }
    } else {
        html.push_str("<div class=\"meta\"><span class=\"badge\">未汇报</span></div>");
    }
    html.push_str("</li>");
    html
}
