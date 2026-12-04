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

const STATUS_ORDER: [(&str, &str); 3] = [
    ("planned", "未开始"),
    ("in_progress", "进行中"),
    ("blocked", "阻塞"),
];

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

    let mut switcher = String::from(
        "<form method=\"get\" class=\"wh-inline\"><input type=\"hidden\" name=\"layer\" value=\"",
    );
    switcher.push_str(&escape_text(&layer));
    switcher.push_str("\"><input type=\"hidden\" name=\"stage\" value=\"");
    switcher.push_str(&escape_text(&stage));
    switcher.push_str("\"><label>部门 <select name=\"org\" onchange=\"this.form.submit()\">");
    for (id, name) in &orgs {
        let chosen = if *id == selected { " selected" } else { "" };
        switcher.push_str(&format!(
            "<option value=\"{}\"{chosen}>{}</option>",
            escape_text(id),
            escape_text(name)
        ));
    }
    switcher.push_str("</select></label><noscript><button>切换</button></noscript></form>");

    let summary = format!(
        "<div class=\"grid\"><div class=\"metric\"><div class=\"n\">{}</div><div class=\"k\">未完成</div></div>\
         <div class=\"metric\"><div class=\"n\">{}</div><div class=\"k\">阻塞</div></div>\
         <div class=\"metric\"><div class=\"n\">{}</div><div class=\"k\">待决策</div></div>\
         <div class=\"metric\"><div class=\"n\">{}</div><div class=\"k\">未汇报</div></div>\
         <div class=\"metric\"><div class=\"n\">{}</div><div class=\"k\">逾期未更新</div></div></div>",
        cards.len(),
        cards.iter().filter(|card| card.status == "blocked").count(),
        cards.iter().filter(|card| card.needs_decision).count(),
        cards.iter().filter(|card| !card.reported()).count(),
        cards.iter().filter(|card| card.overdue).count()
    );

    let mut layer_tabs = String::from("<nav class=\"tabs\" aria-label=\"筛选层级\">");
    for (id, label) in LAYERS {
        let count = cards
            .iter()
            .filter(|card| card.matches_layer(id) && (stage.is_empty() || card.status == stage))
            .count();
        let on = if layer == id { " on" } else { "" };
        let href = board_link(&selected, id, &stage, stale_days);
        layer_tabs.push_str(&format!(
            "<a class=\"{on}\" href=\"{href}\">{}<span class=\"cnt\">{count}</span></a>",
            escape_text(label)
        ));
    }
    layer_tabs.push_str("</nav>");

    let mut flow = String::from("<section class=\"flowstrip\" aria-label=\"阶段\">");
    for (id, label) in [
        ("planned", "未开始"),
        ("in_progress", "进行中"),
        ("blocked", "阻塞"),
    ] {
        let count = cards
            .iter()
            .filter(|card| card.status == id && card.matches_layer(&layer))
            .count();
        let on = if stage == id { " on" } else { "" };
        let href = if stage == id {
            board_link(&selected, &layer, "", stale_days)
        } else {
            board_link(&selected, &layer, id, stale_days)
        };
        flow.push_str(&format!(
            "<a class=\"stage{on}\" href=\"{href}\">{}<span class=\"cnt\">{count}</span></a>",
            escape_text(label)
        ));
    }
    flow.push_str(&format!(
        "<a class=\"clear\" href=\"{}\">清除筛选</a></section>",
        board_link(&selected, "all", "", stale_days)
    ));

    let visible: Vec<&Card> = cards
        .iter()
        .filter(|card| card.matches_layer(&layer) && (stage.is_empty() || card.status == stage))
        .collect();
    let mut columns = String::new();
    for (status, label) in STATUS_ORDER {
        let mut rendered = String::new();
        let mut count = 0;
        for card in visible.iter().filter(|card| card.status == status) {
            count += 1;
            rendered.push_str(&render_card(card));
        }
        if rendered.is_empty() {
            rendered.push_str("<p class=\"wh-board-empty\">没有</p>");
        }
        columns.push_str(&format!(
            "<section class=\"wh-board-col\" data-state=\"{status}\"><header class=\"wh-board-col-head\"><span class=\"wh-board-col-name\">{label}</span><span class=\"wh-board-col-count\">{count}</span></header><div class=\"wh-board-cards\">{rendered}</div></section>"
        ));
    }
    let content = format!(
        "<h1>工作看板</h1><p class=\"sub\">按部门看未完成事项；先看风险，再按层级和阶段收窄。数据每 {stale_days} 天未更新记为逾期。</p>{switcher}{summary}{layer_tabs}{flow}<section class=\"wh-m wh-display wh-board\"><div class=\"wh-board-cols\">{columns}</div></section>"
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

fn board_link(org: &str, layer: &str, stage: &str, stale_days: i64) -> String {
    format!(
        "/board?org={}&layer={}&stage={}&stale_days={stale_days}",
        escape_text(org),
        escape_text(layer),
        escape_text(stage)
    )
}

fn render_card(card: &Card) -> String {
    let mut html = format!(
        "<a class=\"wh-board-card\" href=\"/reports\"><span class=\"wh-board-card-title\">{}</span>",
        escape_text(&card.title)
    );
    let kind = match card.kind.as_str() {
        "project" => "项目",
        "adhoc" => "临时",
        _ => "日常",
    };
    html.push_str(&format!(
        "<span class=\"wh-board-card-fields\"><span class=\"wh-board-card-field\"><span class=\"wh-board-card-key\">类型</span><span class=\"wh-board-card-value\">{kind}</span></span><span class=\"wh-board-card-field\"><span class=\"wh-board-card-key\">岗位</span><span class=\"wh-board-card-value\">{}{}</span></span>",
        escape_text(&card.position),
        if card.holder_count == 0 {
            "<em class=\"vac\"> · 空缺</em>"
        } else {
            ""
        }
    ));
    if card.needs_decision {
        html.push_str(
            "<span class=\"wh-board-card-field\"><span class=\"wh-board-card-key\">标记</span><span class=\"wh-board-card-value\">待决策</span></span>",
        );
    }
    html.push_str("</span>");
    if card.overdue {
        html.push_str("<span class=\"badge decision\">逾期未更新</span>");
    }
    if let Some(reason) = card
        .blocked_reason
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        html.push_str(&format!(
            "<span class=\"wh-board-card-note\">卡在：{}</span>",
            escape_text(reason)
        ));
    }
    match (&card.reported_at, &card.channel) {
        (Some(at), channel) => {
            let who = if channel.as_deref() == Some("agent") {
                "AI 代笔"
            } else {
                "本人"
            };
            html.push_str(&format!(
                "<span class=\"wh-board-card-time\">{who} · {}{}</span>",
                escape_text(at),
                card.progress
                    .map(|value| format!(" · {value}%"))
                    .unwrap_or_default()
            ));
            if let Some(note) = card.note.as_deref().filter(|value| !value.is_empty()) {
                html.push_str(&format!(
                    "<span class=\"wh-board-card-note\">{}</span>",
                    escape_text(note)
                ));
            }
            if let Some(evidence) = card.evidence.as_deref().filter(|value| !value.is_empty()) {
                html.push_str(&format!(
                    "<span class=\"wh-board-card-note\">依据：{}</span>",
                    escape_text(evidence)
                ));
            }
            if let Some(progress) = card.progress {
                html.push_str(&format!(
                    "<span class=\"bar\"><span style=\"width: {progress}%\"></span></span>"
                ));
            }
        }
        (None, _) => {
            html.push_str("<span class=\"wh-board-card-time\">还没有进度汇报</span>");
        }
    }
    html.push_str("</a>");
    html
}
