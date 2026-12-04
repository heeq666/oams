use super::{
    pages::{GRANT_CONTEXT, HUMAN_MEMBER, canonical_uuid, csrf},
    session::{bearer, cookie, digest, private},
};
use axum::{
    Form, Json,
    extract::{FromRequest, Multipart, Path, Query, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, Redirect, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::{Duration, Instant, sleep};

const THREAD_ACCESS: &str = "
    FROM oams.collab_threads t CROSS JOIN member m
    LEFT JOIN oams.interfaces i ON i.interface_id = t.interface_id AND i.status = 'active'
    WHERE t.status = 'active' AND ($3 = '' OR t.kind = $3)
      AND (CASE t.kind
        WHEN 'dm' THEN m.member_id IN (t.member_a, t.member_b)
        WHEN 'manage' THEN EXISTS (SELECT 1 FROM company_admin) OR t.org_unit_id IN (SELECT org_unit_id FROM administered)
        WHEN 'fill' THEN i.interface_id IS NOT NULL AND (
            EXISTS (SELECT 1 FROM company_admin) OR i.org_unit_id IN (SELECT org_unit_id FROM administered)
            OR i.position_id IN (SELECT position_id FROM assignments))
        ELSE false END)";

const COLLAB_GRANTS: &str = "
, administered AS (
    SELECT org_unit_id FROM department_scope
    WHERE EXISTS (
      SELECT 1 FROM grants WHERE action = 'manage' AND resource IN (
        'workforce.work_items', 'workforce.members', 'workforce.interfaces', 'workforce.positions',
        'workforce.assignments', 'workforce.org_units', 'workforce.grants')
      GROUP BY resource HAVING NOT bool_or(effect = 'deny'))
)";

const VISIBLE_THREADS: &str = "
, rooms AS (
    SELECT m.member_id, CASE WHEN t.status = 'active' THEN t.thread_id END AS thread_id,
           'manage' AS kind, '管理群' AS kind_label, o.name || ' · 管理群' AS title,
           jsonb_build_object('kind', 'manage', 'org_unit_id', o.org_unit_id) AS target
    FROM oams.org_units o CROSS JOIN member m
    LEFT JOIN oams.collab_threads t ON t.org_unit_id = o.org_unit_id AND t.kind = 'manage'
    WHERE o.status = 'active' AND o.unit_type <> 'company'
      AND (EXISTS (SELECT 1 FROM company_admin) OR o.org_unit_id IN (SELECT org_unit_id FROM administered))
    UNION ALL
    SELECT m.member_id, CASE WHEN t.status = 'active' THEN t.thread_id END,
           'fill', '交流群', i.name || ' · 交流群',
           jsonb_build_object('kind', 'fill', 'interface_id', i.interface_id)
    FROM oams.interfaces i CROSS JOIN member m
    LEFT JOIN oams.collab_threads t ON t.interface_id = i.interface_id AND t.kind = 'fill'
    WHERE i.status = 'active' AND (EXISTS (SELECT 1 FROM company_admin)
      OR i.org_unit_id IN (SELECT org_unit_id FROM administered)
      OR i.position_id IN (SELECT p.position_id FROM assignments a JOIN oams.positions p USING (position_id)
                           WHERE p.status = 'active'))
    UNION ALL
    SELECT m.member_id, t.thread_id, 'dm', '私聊', peer.display_name,
           jsonb_build_object('kind', 'dm', 'peer_member_id', peer.member_id)
    FROM oams.collab_threads t CROSS JOIN member m
    JOIN oams.workforce_members peer ON peer.member_id = CASE WHEN t.member_a = m.member_id THEN t.member_b ELSE t.member_a END
    WHERE t.kind = 'dm' AND t.status = 'active' AND m.member_id IN (t.member_a, t.member_b)
), summaries AS (
    SELECT r.thread_id, r.kind, r.kind_label, r.title, r.target, last.body AS last_message, last.created_at AS last_at,
           (SELECT count(*) FROM oams.collab_messages unread WHERE unread.thread_id = r.thread_id
              AND unread.seq > COALESCE(cursor.last_seq, 0) AND unread.author_id IS DISTINCT FROM r.member_id) AS unread
    FROM rooms r LEFT JOIN oams.collab_reads cursor ON cursor.thread_id = r.thread_id AND cursor.member_id = r.member_id
    LEFT JOIN LATERAL (SELECT body, created_at FROM oams.collab_messages WHERE thread_id = r.thread_id
                       ORDER BY seq DESC LIMIT 1) last ON true
 )";

const GROUP_ICON: &str = "<svg viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\"><path d=\"M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2\"></path><path d=\"M16 3.128a4 4 0 0 1 0 7.744\"></path><path d=\"M22 21v-2a4 4 0 0 0-3-3.87\"></path><circle cx=\"9\" cy=\"7\" r=\"4\"></circle></svg>";
const PERSON_ICON: &str = "<svg viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\"><path d=\"M19 21v-2a4 4 0 0 0-4-4H9a4 4 0 0 0-4 4v2\"></path><circle cx=\"12\" cy=\"7\" r=\"4\"></circle></svg>";
const AGENT_ICON: &str = "<svg viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\"><path d=\"M12 8V4H8\"></path><rect width=\"16\" height=\"12\" x=\"4\" y=\"8\" rx=\"2\"></rect><path d=\"M2 14h2\"></path><path d=\"M20 14h2\"></path><path d=\"M15 13v2\"></path><path d=\"M9 13v2\"></path></svg>";

const THREAD_LIST: &str = "
SELECT jsonb_build_object('threads', COALESCE((SELECT jsonb_agg(to_jsonb(s) ORDER BY s.last_at DESC NULLS LAST, s.kind, s.title, s.target)
                                              FROM summaries s), '[]'::jsonb))::text FROM member";

const MESSAGE_BATCH: &str = "
SELECT COALESCE(jsonb_agg(to_jsonb(message) ORDER BY message.seq)
       FILTER (WHERE message.message_id IS NOT NULL), '[]'::jsonb)::text
FROM thread LEFT JOIN LATERAL (
    SELECT m.message_id, m.thread_id, m.author_id, m.seq, m.body, m.created_at, m.reply_to_seq, m.mentions,
           m.author_kind, m.agent_model, w.display_name AS author_name,
           CASE WHEN f.file_id IS NULL THEN '[]'::jsonb ELSE jsonb_build_array(
               jsonb_build_object('file_id', f.file_id, 'filename', f.filename,
                   'content_type', f.content_type, 'byte_size', f.byte_size,
                    'url', $5::text || thread.kind || '/' || $2 || '/images/' || f.file_id::text))
           END AS attachments
    FROM oams.collab_messages m
    LEFT JOIN oams.workforce_members w ON w.member_id = m.author_id
    LEFT JOIN oams.collab_message_files f ON f.message_id = m.message_id AND f.thread_id = m.thread_id
    WHERE m.thread_id = thread.thread_id";

const MESSAGES_AFTER: &str = " AND m.seq > $4::bigint ORDER BY m.seq ASC";
const MESSAGES_BEFORE: &str = " AND m.seq < $4::bigint ORDER BY m.seq DESC";
const MESSAGES_LATEST: &str = " AND $4::bigint IS NULL ORDER BY m.seq DESC";
const MESSAGE_BATCH_END: &str = " LIMIT $6) message ON true GROUP BY thread.thread_id, thread.kind";

const MARK_BATCH_READ: &str = "
, mark_read AS (
    INSERT INTO oams.collab_reads (thread_id, member_id, last_seq)
    SELECT t.thread_id, m.member_id, (last_message.value->>'seq')::bigint
      FROM thread t CROSS JOIN member m CROSS JOIN batch
      CROSS JOIN LATERAL (SELECT batch.messages::jsonb -> -1 AS value) last_message
     WHERE last_message.value IS NOT NULL
    ON CONFLICT (thread_id, member_id) DO UPDATE
        SET last_seq = greatest(oams.collab_reads.last_seq, EXCLUDED.last_seq), read_at = now()
)";

const COMPAT_HEADER: &str = "
SELECT jsonb_build_object('thread_id', t.thread_id, 'kind', t.kind,
  'kind_label', CASE t.kind WHEN 'dm' THEN '私聊' WHEN 'manage' THEN '管理群' ELSE '交流群' END,
  'title', CASE t.kind WHEN 'dm' THEN COALESCE(peer.display_name, '私聊')
                       WHEN 'manage' THEN COALESCE(dept.name, '管理群')
                       ELSE COALESCE(i.name, '交流群') END,
  'subtitle', CASE WHEN t.kind = 'fill' THEN COALESCE(dept.name, '') ELSE '' END,
  'member_count', CASE WHEN t.kind <> 'dm' THEN (
      SELECT count(DISTINCT a.member_id) FROM oams.position_assignments a JOIN oams.positions p USING (position_id)
      WHERE p.org_unit_id = dept.org_unit_id AND a.status IN ('active', 'scheduled')
        AND a.starts_at <= now() AND (a.ends_at IS NULL OR now() < a.ends_at)
        AND (t.kind = 'manage' OR i.position_id IS NULL OR p.position_id = i.position_id)
  ) END)::text
FROM thread allowed JOIN oams.collab_threads t USING (thread_id) CROSS JOIN member m
LEFT JOIN oams.interfaces i ON i.interface_id = t.interface_id
LEFT JOIN oams.org_units dept ON dept.org_unit_id = CASE WHEN t.kind = 'manage' THEN t.org_unit_id ELSE i.org_unit_id END
LEFT JOIN oams.workforce_members peer ON peer.member_id = CASE WHEN t.member_a = m.member_id THEN t.member_b ELSE t.member_a END";

const AI_MEMBER: &str = "
WITH RECURSIVE member AS (
    SELECT s.member_id FROM oams.workforce_sessions s
    JOIN oams.workforce_members m USING (member_id)
    JOIN oams.connected_apps a ON s.auth_provider = 'connected-app:' || a.app_id::text
    WHERE s.token_digest = $1 AND s.revoked_at IS NULL AND s.expires_at > now()
      AND m.employment_status = 'active' AND m.token_version = s.token_version
      AND a.status = 'active'
      AND EXISTS (SELECT 1 FROM oams.app_authorizations g
        WHERE g.app_id = a.app_id AND g.member_id = s.member_id AND g.revoked_at IS NULL
          AND g.valid_until > now() AND ";

fn ai_member_query(send: bool) -> String {
    let scope = if send {
        "'collab:post'"
    } else {
        "'collab:read'"
    };
    format!("{AI_MEMBER}{scope} = ANY(g.scopes)))")
}

pub(super) async fn api_threads(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = bearer(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    let member = ai_member_query(false);
    let query = format!("{member}{GRANT_CONTEXT}{COLLAB_GRANTS}{VISIBLE_THREADS}{THREAD_LIST}");
    match sqlx::query_scalar::<_, String>(&query)
        .bind(digest(token))
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(body)) => match serde_json::from_str::<Value>(&body) {
            Ok(value) => private(Json(value)),
            Err(_) => private(StatusCode::INTERNAL_SERVER_ERROR),
        },
        Ok(None) => private(StatusCode::FORBIDDEN),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

pub(super) async fn unread_total(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(Json(json!({"total": 0})));
    };
    let query = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}{COLLAB_GRANTS}{VISIBLE_THREADS}
        SELECT COALESCE(sum(unread), 0)::bigint FROM summaries"
    );
    match sqlx::query_scalar::<_, i64>(&query)
        .bind(digest(token))
        .fetch_one(&pool)
        .await
    {
        Ok(total) => private(Json(json!({"total": total}))),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

/// 左栏：会话清单 + 通讯录（同一个部门的在岗成员）。
struct Pane {
    threads: Vec<(String, String, u64)>,
    contacts: Vec<(String, String)>,
}

async fn pane(pool: &PgPool, token: &str) -> Pane {
    let threads_sql =
        format!("{HUMAN_MEMBER}{GRANT_CONTEXT}{COLLAB_GRANTS}{VISIBLE_THREADS}{THREAD_LIST}");
    let threads: Value = match sqlx::query_scalar::<_, String>(&threads_sql)
        .bind(digest(token))
        .fetch_optional(pool)
        .await
    {
        Ok(Some(body)) => serde_json::from_str(&body).unwrap_or(Value::Null),
        _ => Value::Null,
    };
    let contacts_sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
SELECT COALESCE(jsonb_agg(jsonb_build_array(m.member_id::text, m.display_name) ORDER BY m.display_name), '[]')::text
FROM oams.workforce_members m CROSS JOIN member viewer
WHERE m.employment_status = 'active' AND m.member_id <> viewer.member_id
  AND (EXISTS (SELECT 1 FROM company_admin)
       OR EXISTS (SELECT 1 FROM oams.position_assignments a JOIN oams.positions p USING (position_id)
                  WHERE a.member_id = m.member_id AND p.org_unit_id IN (
                    SELECT DISTINCT p2.org_unit_id FROM oams.position_assignments a2
                    JOIN oams.positions p2 USING (position_id)
                    WHERE a2.member_id = viewer.member_id AND a2.status IN ('active','scheduled'))))
LIMIT 50"
    );
    let contacts: Vec<(String, String)> = sqlx::query_scalar::<_, String>(&contacts_sql)
        .bind(digest(token))
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .and_then(|body| serde_json::from_str(&body).ok())
        .unwrap_or_default();
    let mut rooms = Vec::new();
    for room in threads["threads"].as_array().into_iter().flatten() {
        let Some(href) = room_href(room) else {
            continue;
        };
        rooms.push((
            href,
            room["title"].as_str().unwrap_or("会话").to_owned(),
            room["unread"].as_u64().unwrap_or(0),
        ));
    }
    Pane {
        threads: rooms,
        contacts,
    }
}

fn thread_list_html(pane: &Pane, q: &str) -> String {
    let needle = q.trim().to_lowercase();
    let mut html = String::new();
    let mut any = false;
    for (href, title, unread) in &pane.threads {
        if !needle.is_empty() && !title.to_lowercase().contains(&needle) {
            continue;
        }
        any = true;
        html.push_str(&format!(
            "<a class=\"collab-row\" href=\"{href}\" hx-get=\"{href}\" hx-target=\"#collab-main\" hx-swap=\"innerHTML\"><span class=\"collab-avatar\" aria-hidden=\"true\">{avatar}</span><span class=\"collab-row-body\"><span class=\"collab-row-name\">{}</span></span>",
            super::pages::escape_text(title),
            avatar = GROUP_ICON
        ));
        if *unread != 0 {
            html.push_str(&format!(
                "<span class=\"collab-row-unread\">{unread}</span>"
            ));
        }
        html.push_str("</a>");
    }
    if !any {
        html.push_str(if needle.is_empty() {
            "<p class=\"collab-empty-hint\">当前没有可用的会话。</p>"
        } else {
            "<p class=\"collab-empty-hint\">没有匹配的会话。</p>"
        });
    }
    html
}

fn directory_html(pane: &Pane) -> String {
    let mut html = String::new();
    for (id, name) in &pane.contacts {
        let href = format!("/collab/start/dm/{id}");
        html.push_str(&format!(
            "<a class=\"collab-row dm\" href=\"{href}\" hx-get=\"{href}\" hx-target=\"#collab-main\" hx-swap=\"innerHTML\"><span class=\"collab-avatar\" aria-hidden=\"true\">{avatar}</span><span class=\"collab-row-body\"><span class=\"collab-row-name\">{}</span><span class=\"collab-row-last\">私聊</span></span></a>",
            super::pages::escape_text(name),
            avatar = PERSON_ICON
        ));
    }
    if html.is_empty() {
        html.push_str("<p class=\"collab-empty-hint\">还没有可以发起私聊的同事。</p>");
    }
    html
}

async fn sidebar(pool: &PgPool, token: &str, q: &str) -> String {
    let pane = pane(pool, token).await;
    format!(
        "<aside class=\"collab-side\"><div class=\"collab-side-head\"><label class=\"collab-search\"><span class=\"collab-search-icon\" aria-hidden=\"true\"><svg viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"m21 21-4.34-4.34\"></path><circle cx=\"11\" cy=\"11\" r=\"8\"></circle></svg></span><input type=\"search\" name=\"q\" value=\"{q0}\" placeholder=\"搜索会话\" aria-label=\"搜索会话\" autocomplete=\"off\" hx-get=\"/collab/side\" hx-trigger=\"input changed delay:200ms, search\" hx-include=\"#collab-view\" hx-target=\"#collab-thread-list\" hx-swap=\"innerHTML\"></label><button type=\"button\" class=\"collab-icon-btn\" data-collab-view-toggle aria-pressed=\"false\" aria-label=\"通讯录\" title=\"通讯录\"><svg viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\"><path d=\"M15 13a3 3 0 1 0-6 0\"></path><path d=\"M4 19.5v-15A2.5 2.5 0 0 1 6.5 2H19a1 1 0 0 1 1 1v18a1 1 0 0 1-1 1H6.5a1 1 0 0 1 0-5H20\"></path></svg></button></div><div id=\"collab-thread-list\" class=\"collab-list\">{threads}</div><div id=\"collab-directory\" class=\"collab-list\" hidden>{directory}</div><p class=\"collab-side-foot\">协作室</p></aside>",
        q0 = super::pages::escape_text(q),
        threads = thread_list_html(&pane, q),
        directory = directory_html(&pane)
    )
}

fn room_href(room: &Value) -> Option<String> {
    if let Some(id) = room["thread_id"].as_str().filter(|id| canonical_uuid(id)) {
        return Some(format!("/collab/threads/{id}"));
    }
    let (kind, key) = match room["kind"].as_str() {
        Some("manage") => ("manage", "org_unit_id"),
        Some("fill") => ("fill", "interface_id"),
        _ => return None,
    };
    let id = room["target"][key]
        .as_str()
        .filter(|id| canonical_uuid(id))?;
    Some(format!("/collab/start/{kind}/{id}"))
}

fn is_hx(headers: &axum::http::HeaderMap) -> bool {
    headers
        .get("hx-request")
        .and_then(|value| value.to_str().ok())
        == Some("true")
}

fn panel_shell(sidebar: &str) -> String {
    panel_shell_with(
        sidebar,
        "<div class=\"collab-empty\"><h2>协作室</h2><p class=\"sub\">从左边选择一个会话，或切到通讯录找人私聊。</p></div>",
    )
}

fn panel_shell_with(sidebar: &str, main: &str) -> String {
    format!(
        "<section class=\"collab-panel is-open\" role=\"dialog\" aria-label=\"协作室\" data-collab-view=\"threads\"><input type=\"hidden\" id=\"collab-view\" name=\"view\" value=\"threads\"><div class=\"collab-actions\"><button type=\"button\" class=\"collab-icon-btn collab-round-btn\" data-collab-tall aria-label=\"展开到顶\" aria-pressed=\"false\" title=\"展开到顶\"><svg viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\"><path class=\"i-max\" d=\"m7 15 5 5 5-5\"></path><path class=\"i-max\" d=\"m7 9 5-5 5 5\"></path><path class=\"i-restore\" d=\"m7 9 5-5 5 5\"></path><path class=\"i-restore\" d=\"m7 15 5 5 5-5\"></path></svg></button><button type=\"button\" class=\"collab-icon-btn collab-round-btn collab-close-round\" data-collab-close aria-label=\"关闭协作室\" title=\"关闭\"><svg viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\"><path d=\"M18 6 6 18\"></path><path d=\"m6 6 12 12\"></path></svg></button></div><div class=\"collab-body\">{sidebar}<div id=\"collab-main\" class=\"collab-main\">{main}</div></div></section>"
    )
}

pub(super) async fn browser_threads(
    State(pool): State<PgPool>,
    Query(input): Query<PanelQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(Redirect::to("/login?next=/collab"));
    };
    let q = input.q.unwrap_or_default();
    let side = sidebar(&pool, token, &q).await;
    let panel = panel_shell(&side);
    if is_hx(&headers) {
        return private(Html(panel));
    }
    let caps = super::shell::caps(&pool, token).await;
    private(Html(super::shell::page_caps(
        "协作室",
        &super::shell::rails("/collab"),
        &[],
        &[],
        &format!("<div class=\"collab-host\">{panel}</div>"),
        &caps,
    )))
}

#[derive(Deserialize)]
pub(super) struct SideQuery {
    view: Option<String>,
    q: Option<String>,
}

pub(super) async fn browser_side(
    State(pool): State<PgPool>,
    Query(input): Query<SideQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    let pane = pane(&pool, token).await;
    let body = if input.view.as_deref() == Some("directory") {
        directory_html(&pane)
    } else {
        thread_list_html(&pane, input.q.as_deref().unwrap_or(""))
    };
    private(Html(body))
}

fn group_target(kind: &str, id: String) -> Option<ThreadTarget> {
    if !canonical_uuid(&id) {
        return None;
    }
    match kind {
        "manage" => Some(ThreadTarget::Manage { org_unit_id: id }),
        "fill" => Some(ThreadTarget::Fill { interface_id: id }),
        _ => None,
    }
}

pub(super) async fn browser_start(
    State(pool): State<PgPool>,
    Path((kind, id)): Path<(String, String)>,
    Query(panel): Query<PanelQuery>,
    headers: HeaderMap,
) -> Response {
    let panel = panel.panel.as_deref() == Some("1");
    let hx = is_hx(&headers);
    let suffix = if hx {
        "?hx=1"
    } else if panel {
        "?panel=1"
    } else {
        ""
    };
    let Some(token) = cookie(&headers) else {
        return private(Redirect::to("/login?next=/collab"));
    };
    let Some(target) = group_target(&kind, id) else {
        return private(StatusCode::NOT_FOUND);
    };
    if let ThreadTarget::Dm {
        peer_member_id: member,
    } = &target
    {
        let name: Option<String> = sqlx::query_scalar(
            "SELECT display_name FROM oams.workforce_members WHERE member_id = $1::text::uuid",
        )
        .bind(member)
        .fetch_optional(&pool)
        .await
        .ok()
        .flatten();
        let Some(name) = name else {
            return private(StatusCode::NOT_FOUND);
        };
        let csrf = csrf(token, b"oams:collab-form:v1");
        let title = super::pages::escape_text(&name);
        let form = format!(
            "<h2>{title}</h2><p class=\"sub\">私聊</p><form method=\"post\" action=\"/collab/start/dm/{member}\" hx-post=\"/collab/start/dm/{member}?hx=1\" hx-target=\"#collab-main\" hx-swap=\"innerHTML\"><input type=\"hidden\" name=\"csrf\" value=\"{csrf}\"><label>消息 <textarea name=\"body\" maxlength=\"4000\" required></textarea></label><button type=\"submit\">发送</button></form>"
        );
        if hx {
            return private(Html(form));
        }
        return private(Html(super::shell::page_caps(
            &name,
            &super::shell::rails("/collab"),
            &[],
            &[],
            &format!(
                "<div class=\"collab-host\">{}</div>",
                panel_shell_with("", &form)
            ),
            &super::shell::caps(&pool, token).await,
        )));
    }
    let (key, id) = match &target {
        ThreadTarget::Manage { org_unit_id } => ("org_unit_id", org_unit_id),
        ThreadTarget::Fill { interface_id } => ("interface_id", interface_id),
        ThreadTarget::Dm { .. } => unreachable!(),
    };
    let query = format!("{HUMAN_MEMBER}{GRANT_CONTEXT}{COLLAB_GRANTS}{VISIBLE_THREADS}
        SELECT title, thread_id::text FROM rooms WHERE kind = $2 AND target->>$3 = ($4::text::uuid)::text");
    let title = match sqlx::query_as::<_, (String, Option<String>)>(&query)
        .bind(digest(token))
        .bind(&kind)
        .bind(key)
        .bind(id)
        .fetch_optional(&pool)
        .await
    {
        Ok(Some((_, Some(thread)))) => {
            return private(Redirect::to(&format!("/collab/threads/{thread}{suffix}")));
        }
        Ok(Some((title, None))) => super::pages::escape_text(&title),
        Ok(None) => return private(StatusCode::NOT_FOUND),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let csrf = csrf(token, b"oams:collab-form:v1");
    let action = format!("/collab/start/{kind}/{id}");
    let form = format!(
        "<h2>{title}</h2><form method=\"post\" action=\"{action}\" hx-post=\"{action}?hx=1\" hx-target=\"#collab-main\" hx-swap=\"innerHTML\"><input type=\"hidden\" name=\"csrf\" value=\"{csrf}\"><label>消息 <textarea name=\"body\" maxlength=\"4000\" required></textarea></label><button type=\"submit\" class=\"collab-send\">发送</button></form>"
    );
    if hx {
        return private(Html(form));
    }
    private(Html(super::shell::page_caps(
        &title,
        &super::shell::rails("/collab"),
        &[],
        &[],
        &format!(
            "<div class=\"collab-host\">{}</div>",
            panel_shell_with("", &form)
        ),
        &super::shell::caps(&pool, token).await,
    )))
}

pub(super) async fn browser_first_message(
    State(pool): State<PgPool>,
    Path((kind, id)): Path<(String, String)>,
    headers: HeaderMap,
    Form(input): Form<MessageForm>,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    let Some(target) = group_target(&kind, id) else {
        return private(StatusCode::NOT_FOUND);
    };
    let expected = csrf(token, b"oams:collab-form:v1");
    if !bool::from(expected.as_bytes().ct_eq(input.csrf.as_bytes())) {
        return private(StatusCode::FORBIDDEN);
    }
    let body = input.body.trim();
    if body.is_empty() || body.chars().count() > 4000 || body.contains('\0') {
        return private(StatusCode::BAD_REQUEST);
    }
    match store(
        &pool,
        token,
        Destination::Target(target),
        Outgoing {
            body,
            key: None,
            model: None,
            reply_to_seq: None,
            attachment: None,
            mentions: &[],
            compatible: true,
        },
    )
    .await
    {
        Ok(Ok((_, message))) => match message["thread_id"]
            .as_str()
            .filter(|id| canonical_uuid(id))
        {
            Some(id) => {
                let suffix = if is_hx(&headers) { "?hx=1" } else { "" };
                private(Redirect::to(&format!("/collab/threads/{id}{suffix}")))
            }
            None => private(StatusCode::INTERNAL_SERVER_ERROR),
        },
        Ok(Err(status)) => private(status),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

pub(super) async fn image(
    State(pool): State<PgPool>,
    Path(path): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    let (kind, thread, file) = path;
    read_image(&pool, &kind, Some(&thread), &file, token, HUMAN_MEMBER).await
}

pub(super) async fn legacy_image(
    State(pool): State<PgPool>,
    Path(file): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    read_image(&pool, "", None, &file, token, HUMAN_MEMBER).await
}

pub(super) async fn ai_image(
    State(pool): State<PgPool>,
    Path(path): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = bearer(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    let (kind, thread, file) = path;
    read_image(
        &pool,
        &kind,
        Some(&thread),
        &file,
        token,
        &ai_member_query(false),
    )
    .await
}

async fn read_image(
    pool: &PgPool,
    kind: &str,
    thread: Option<&str>,
    file: &str,
    token: &str,
    member_query: &str,
) -> Response {
    if thread.is_some_and(|thread| !canonical_uuid(thread)) || !canonical_uuid(file) {
        return private(StatusCode::NOT_FOUND);
    }
    let query = format!("{member_query}{GRANT_CONTEXT}{COLLAB_GRANTS},
        thread AS (SELECT t.thread_id {THREAD_ACCESS}
            AND t.thread_id = COALESCE($2::text::uuid, (SELECT thread_id FROM oams.collab_message_files WHERE file_id = $4::text::uuid)))
        SELECT f.content_type, f.byte_size, f.sha256
        FROM oams.collab_message_files f JOIN thread USING (thread_id)
        JOIN oams.collab_messages msg ON msg.message_id = f.message_id AND msg.thread_id = f.thread_id
        WHERE f.file_id = $4::text::uuid");
    let (mime, size, expected) = match sqlx::query_as::<_, (String, i32, String)>(&query)
        .bind(digest(token))
        .bind(thread)
        .bind(kind)
        .bind(file)
        .fetch_optional(pool)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return private(StatusCode::NOT_FOUND),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    if !matches!(mime.as_str(), "image/png" | "image/jpeg" | "image/webp")
        || !(1..=5_242_880).contains(&size)
    {
        return private(StatusCode::NOT_FOUND);
    }
    let Ok(source) =
        tokio::fs::File::open(upload_directory().join(file.to_ascii_lowercase())).await
    else {
        return private(StatusCode::NOT_FOUND);
    };
    let mut bytes = Vec::with_capacity(size as usize);
    if source
        .take(size as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .is_err()
        || bytes.len() != size as usize
        || format!("{:x}", Sha256::digest(&bytes)) != expected
    {
        return private(StatusCode::NOT_FOUND);
    }
    private((
        [
            (header::CONTENT_TYPE, mime.as_str()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    ))
}

pub(crate) fn upload_directory() -> std::path::PathBuf {
    std::env::var_os("OAMS_UPLOAD_DIR")
        .filter(|value| !value.is_empty())
        .map_or_else(
            || std::path::PathBuf::from(".local-uploads"),
            std::path::PathBuf::from,
        )
}

#[derive(Deserialize)]
pub(super) struct Cursor {
    before_seq: Option<i64>,
    after_seq: Option<i64>,
    limit: Option<i64>,
    wait_seconds: Option<u64>,
    panel: Option<String>,
    hx: Option<String>,
}

pub(super) async fn messages(
    State(pool): State<PgPool>,
    Path((kind, thread)): Path<(String, String)>,
    Query(cursor): Query<Cursor>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    read_messages(
        &pool,
        (&kind, &thread),
        cursor,
        token,
        HUMAN_MEMBER,
        MessageView::Batch,
        None,
        false,
        false,
    )
    .await
}

pub(super) async fn ai_messages(
    State(pool): State<PgPool>,
    Path((kind, thread)): Path<(String, String)>,
    Query(cursor): Query<Cursor>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = bearer(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    read_messages(
        &pool,
        (&kind, &thread),
        cursor,
        token,
        &ai_member_query(false),
        MessageView::Batch,
        None,
        false,
        false,
    )
    .await
}

pub(super) async fn api_messages(
    State(pool): State<PgPool>,
    Path(thread): Path<String>,
    Query(cursor): Query<Cursor>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = bearer(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    read_messages(
        &pool,
        ("", &thread),
        cursor,
        token,
        &ai_member_query(false),
        MessageView::Api,
        None,
        false,
        false,
    )
    .await
}

pub(super) async fn browser_thread(
    State(pool): State<PgPool>,
    Path(thread): Path<String>,
    Query(cursor): Query<Cursor>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(Redirect::to("/login?next=/collab"));
    };
    let caps = super::shell::caps(&pool, token).await;
    let panel = cursor.panel.as_deref() == Some("1");
    let fragment = is_hx(&headers) || cursor.hx.as_deref() == Some("1");
    read_messages(
        &pool,
        ("", &thread),
        cursor,
        token,
        HUMAN_MEMBER,
        MessageView::Browser,
        Some(&caps),
        panel,
        fragment,
    )
    .await
}

#[derive(Deserialize)]
pub(super) struct PanelQuery {
    panel: Option<String>,
    q: Option<String>,
}

enum MessageView {
    Batch,
    Api,
    Browser,
}

#[allow(clippy::too_many_arguments)]
async fn read_messages(
    pool: &PgPool,
    (kind, thread): (&str, &str),
    cursor: Cursor,
    token: &str,
    member_query: &str,
    view: MessageView,
    caps: Option<&super::shell::Caps>,
    panel: bool,
    iframe: bool,
) -> Response {
    if !canonical_uuid(thread) {
        return private(StatusCode::NOT_FOUND);
    }
    let invalid_cursor = if matches!(view, MessageView::Api) {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::BAD_REQUEST
    };
    let (order, boundary) = match (cursor.after_seq, cursor.before_seq) {
        (Some(seq), None) => (MESSAGES_AFTER, Some(seq)),
        (None, Some(seq)) => (MESSAGES_BEFORE, Some(seq)),
        (None, None) => (MESSAGES_LATEST, None),
        (Some(_), Some(_)) => return private(invalid_cursor),
    };
    if boundary.is_some_and(|seq| seq < 0) {
        return private(invalid_cursor);
    }
    let wait = cursor.wait_seconds.unwrap_or(0);
    if wait > 10 || (wait > 0 && cursor.after_seq.is_none()) {
        return private(invalid_cursor);
    }
    let header = if !matches!(view, MessageView::Batch) {
        COMPAT_HEADER
    } else {
        "SELECT NULL::text AS header"
    };
    let mark_read = if matches!(view, MessageView::Browser) && boundary.is_none() {
        MARK_BATCH_READ
    } else {
        ""
    };
    let query = format!(
        "{member_query}{GRANT_CONTEXT}{COLLAB_GRANTS}, thread AS (SELECT t.thread_id, t.kind {THREAD_ACCESS} AND t.thread_id = $2::text::uuid),
          batch(messages) AS ({MESSAGE_BATCH}{order}{MESSAGE_BATCH_END}){mark_read}
          SELECT batch.messages, header.value FROM batch CROSS JOIN LATERAL ({header}) header(value)"
    );
    let prefix = if member_query == HUMAN_MEMBER {
        "/experimental/collab/"
    } else {
        "/experimental/ai/collab/"
    };
    let token_digest = digest(token);
    let deadline = Instant::now() + Duration::from_secs(wait);
    loop {
        let (body, header) = match sqlx::query_as::<_, (String, Option<String>)>(&query)
            .bind(&token_digest)
            .bind(thread)
            .bind(kind)
            .bind(boundary)
            .bind(prefix)
            .bind(cursor.limit.unwrap_or(30).clamp(1, 100))
            .fetch_optional(pool)
            .await
        {
            Ok(Some(body)) => body,
            Ok(None) => return private(StatusCode::NOT_FOUND),
            Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
        };
        let Ok(messages) = serde_json::from_str::<Vec<Value>>(&body) else {
            return private(StatusCode::INTERNAL_SERVER_ERROR);
        };
        let remaining = deadline.saturating_duration_since(Instant::now());
        if !messages.is_empty() || remaining.is_zero() {
            return if let Some(header) = header {
                match serde_json::from_str::<Value>(&header) {
                    Ok(info) if matches!(view, MessageView::Browser) => {
                        let sidebar = sidebar(pool, token, "").await;
                        render_thread(
                            thread, token, &info, &messages, &sidebar, caps, panel, iframe,
                        )
                    }
                    Ok(info) => private(Json(json!({"thread": info, "messages": messages}))),
                    Err(_) => private(StatusCode::INTERNAL_SERVER_ERROR),
                }
            } else {
                private(Json(messages))
            };
        }
        sleep(remaining.min(Duration::from_secs(1))).await;
    }
}

const COLLAB_COMPOSER_SCRIPT: &str = r#"<script>
(function () {
  if (window.__oamsCollabComposer) return;
  window.__oamsCollabComposer = true;
  function formOf(el) { return el && el.closest ? el.closest('.collab-composer') : null; }
  function newId() {
    if (window.crypto && crypto.randomUUID) return crypto.randomUUID();
    var b = new Uint8Array(16);
    if (window.crypto && crypto.getRandomValues) crypto.getRandomValues(b);
    else for (var i = 0; i < 16; i += 1) b[i] = Math.floor(Math.random() * 256);
    b[6] = (b[6] & 15) | 64; b[8] = (b[8] & 63) | 128;
    var h = '';
    for (var j = 0; j < 16; j += 1) h += ('0' + b[j].toString(16)).slice(-2);
    return h.slice(0,8)+'-'+h.slice(8,12)+'-'+h.slice(12,16)+'-'+h.slice(16,20)+'-'+h.slice(20);
  }
  document.addEventListener('change', function (evt) {
    var input = evt.target;
    if (!input || !input.matches || !input.matches('.collab-composer input[type=file][name=image]')) return;
    var file = input.files && input.files[0];
    input.form.elements.body.required = !file;
    var label = input.closest('.collab-composer-image').querySelector('.collab-image-name');
    if (label) label.textContent = file ? file.name : '';
  });
  document.addEventListener('htmx:configRequest', function (evt) {
    var form = formOf(evt.detail.elt);
    var input = form && form.querySelector('input[name=client_msg_id]');
    if (!input) return;
    if (!input.value) input.value = newId();
    evt.detail.parameters.client_msg_id = input.value;
  });
  function fail(evt) {
    var detail = evt.detail || {};
    var form = formOf(detail.elt || (detail.requestConfig && detail.requestConfig.elt));
    if (!form) return;
    var buttons = form.querySelectorAll('button[disabled]');
    for (var i = 0; i < buttons.length; i += 1) buttons[i].disabled = false;
    var box = form.querySelector('textarea[name=body]');
    var host = document.getElementById('collab-msgs');
    var tpl = document.getElementById('collab-failed-tpl');
    if (!box || !host || !tpl) return;
    var text = box.value.trim();
    if (!text) return;
    var input = form.querySelector('input[name=client_msg_id]');
    var node = tpl.content.firstElementChild.cloneNode(true);
    node.setAttribute('data-client-msg-id', input ? input.value : '');
    node.querySelector('[data-failed-body]').textContent = text;
    var status = detail.xhr && detail.xhr.status;
    node.querySelector('[data-failed-because]').textContent = evt.type === 'htmx:sendError' ? '网络没连上' : (status ? '没发出去（' + status + '）' : '没发出去');
    node.querySelector('[data-resend]').addEventListener('click', function () {
      var current = document.querySelector('#collab-main .collab-composer');
      if (!current) return;
      var target = current.querySelector('textarea[name=body]');
      var id = current.querySelector('input[name=client_msg_id]');
      target.value = node.querySelector('[data-failed-body]').textContent;
      if (id) id.value = node.getAttribute('data-client-msg-id') || '';
      node.remove();
      if (current.requestSubmit) current.requestSubmit(); else current.dispatchEvent(new Event('submit', {bubbles:true, cancelable:true}));
    });
    host.appendChild(node);
    host.scrollTop = host.scrollHeight;
    box.value = ''; box.style.height = '';
  }
  document.addEventListener('htmx:sendError', fail);
  document.addEventListener('htmx:responseError', fail);

  var start = -1, chosen = 0;
  function pop() { return document.querySelector('#collab-main .collab-mention-pop'); }
  function box() { return document.querySelector('#collab-main .collab-composer textarea[name=body]'); }
  function people() {
    var seen = {}, out = [];
    document.querySelectorAll('#collab-msgs .collab-msg-name').forEach(function (el) {
      var name = (el.textContent || '').trim();
      if (name && name !== '系统' && name !== '没有发出去' && !seen[name]) { seen[name] = 1; out.push(name); }
    });
    return out;
  }
  function hide() { var p = pop(); if (p) { p.hidden = true; p.innerHTML = ''; } start = -1; chosen = 0; }
  function show(at, query) {
    var p = pop();
    if (!p) return;
    var rows = people().filter(function (name) { return !query || name.toLowerCase().indexOf(query.toLowerCase()) >= 0; });
    if (!rows.length) { hide(); return; }
    if (chosen >= rows.length) chosen = 0;
    p.innerHTML = '';
    rows.forEach(function (name, index) {
      var b = document.createElement('button');
      b.type = 'button'; b.className = 'collab-mention-item' + (index === chosen ? ' on' : '');
      b.setAttribute('role', 'option'); b.setAttribute('aria-selected', index === chosen ? 'true' : 'false');
      b.setAttribute('data-name', name); b.textContent = '@' + name;
      p.appendChild(b);
    });
    p.hidden = false; start = at;
  }
  function pick(name) {
    var el = box(); if (!el || start < 0) return;
    var caret = el.selectionStart, text = el.value;
    el.value = text.slice(0, start) + '@' + name + ' ' + text.slice(caret);
    var pos = start + name.length + 2;
    el.setSelectionRange(pos, pos); hide(); el.focus();
    el.dispatchEvent(new Event('input', { bubbles: true }));
  }
  document.addEventListener('input', function (evt) {
    var el = evt.target;
    if (!el || !el.matches || !el.matches('#collab-main .collab-composer textarea[name=body]')) return;
    var caret = el.selectionStart; if (caret === null) return;
    var before = el.value.slice(0, caret), at = before.lastIndexOf('@');
    if (at < 0 || (at > 0 && !/\s/.test(before.charAt(at - 1)))) { hide(); return; }
    var query = before.slice(at + 1);
    if (/[\s@]/.test(query) || query.length > 20) { hide(); return; }
    show(at, query);
  });
  document.addEventListener('keydown', function (evt) {
    var p = pop();
    if (!p || p.hidden) return;
    var el = evt.target;
    if (!el || !el.matches || !el.matches('#collab-main .collab-composer textarea[name=body]')) return;
    var items = p.querySelectorAll('.collab-mention-item');
    if (!items.length) return;
    if (evt.key === 'ArrowDown' || evt.key === 'ArrowUp') {
      chosen = (chosen + (evt.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length;
      for (var i = 0; i < items.length; i += 1) {
        items[i].classList.toggle('on', i === chosen);
        items[i].setAttribute('aria-selected', i === chosen ? 'true' : 'false');
      }
      evt.preventDefault(); return;
    }
    if (evt.key === 'Enter' || evt.key === 'Tab') {
      evt.preventDefault(); pick(items[chosen].getAttribute('data-name')); return;
    }
    if (evt.key === 'Escape') { evt.preventDefault(); hide(); }
  });
  document.addEventListener('mousedown', function (evt) {
    var item = evt.target.closest && evt.target.closest('.collab-mention-item');
    if (!item) return;
    evt.preventDefault(); pick(item.getAttribute('data-name'));
  });
})();
</script>"#;

fn render_thread(
    thread: &str,
    token: &str,
    info: &Value,
    messages: &[Value],
    sidebar: &str,
    caps: Option<&super::shell::Caps>,
    panel: bool,
    iframe: bool,
) -> Response {
    let all = super::shell::Caps::default();
    let caps = caps.unwrap_or(&all);
    use super::pages::escape_text;
    let panel_q = if panel { "?panel=1" } else { "" };
    let title = escape_text(info["title"].as_str().unwrap_or("会话"));
    let mut msgs = String::new();
    if let Some(seq) = messages
        .first()
        .and_then(|message| message["seq"].as_i64())
        .filter(|seq| *seq > 1)
    {
        msgs.push_str(&format!("<a href=\"?before_seq={seq}\">更早的消息</a>"));
    }
    if messages.is_empty() {
        msgs.push_str("<p class=\"collab-empty-hint\">还没有消息，发第一条吧。</p>");
    }
    for message in messages {
        let author = escape_text(message["author_name"].as_str().unwrap_or("系统"));
        let text = escape_text(message["body"].as_str().unwrap_or_default()).replace('\n', "<br>");
        let avatar_kind = if message["author_kind"] == "agent" {
            AGENT_ICON
        } else {
            PERSON_ICON
        };
        let time = message["created_at"]
            .as_str()
            .unwrap_or("")
            .get(11..16)
            .unwrap_or("");
        msgs.push_str(&format!(
            "<article class=\"collab-msg\"><span class=\"collab-avatar sm\" aria-hidden=\"true\">{avatar_kind}</span><div class=\"collab-msg-body\"><div class=\"collab-msg-meta\"><span class=\"collab-msg-name\">{author}</span><span class=\"collab-msg-time\">{time}</span></div>"
        ));
        if message["author_kind"] == "agent" {
            let model = escape_text(message["agent_model"].as_str().unwrap_or_default());
            msgs.push_str(&format!("<span class=\"collab-model\">{model}</span>"));
        }
        msgs.push_str(&format!("<p class=\"collab-msg-text\">{text}</p>"));
        for attachment in message["attachments"].as_array().into_iter().flatten() {
            if let Some(id) = attachment["file_id"]
                .as_str()
                .filter(|id| canonical_uuid(id))
            {
                msgs.push_str(&format!(
                    "<p><a href=\"/collab/images/{id}\">查看图片</a></p>"
                ));
            }
        }
        msgs.push_str("</div></article>");
    }
    let csrf = csrf(token, b"oams:collab-form:v1");
    let mut composer = String::new();
    composer.push_str(&format!(
        "<form class=\"collab-composer\" method=\"post\" action=\"/collab/threads/{thread}{panel_q}\" hx-post=\"/collab/threads/{thread}{panel_q}\" hx-target=\"#collab-main\" hx-swap=\"innerHTML\" enctype=\"multipart/form-data\"><input type=\"hidden\" name=\"csrf\" value=\"{csrf}\"><input type=\"hidden\" name=\"client_msg_id\" value=\"\"><div class=\"collab-composer-box\"><textarea name=\"body\" rows=\"1\" maxlength=\"4000\" required placeholder=\"说点什么；输入 @ 可以提醒同事\" aria-label=\"发言\"></textarea><button type=\"submit\" class=\"collab-send\" aria-label=\"发送\" title=\"发送\"><svg viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\"><path d=\"m5 12 7-7 7 7\"></path><path d=\"M12 19V5\"></path></svg></button></div><div class=\"collab-mention-pop\" role=\"listbox\" aria-label=\"选择要提醒的人\" hidden></div><div class=\"collab-composer-image\"><label class=\"collab-image-pick\" title=\"添加图片\"><input type=\"file\" name=\"image\" accept=\"image/png,image/jpeg,image/webp\"><span>图片</span></label><span class=\"collab-image-name\" aria-live=\"polite\"></span></div><p class=\"collab-composer-hint\">输入 @ 提醒同事；图片上限 5 MB</p></form><template id=\"collab-failed-tpl\"><article class=\"collab-msg collab-msg-failed\"><div class=\"collab-msg-body\"><div class=\"collab-msg-meta\"><span class=\"collab-msg-name\">没有发出去</span></div><p class=\"collab-msg-text\" data-failed-body></p><p class=\"meta\" data-failed-because></p><button type=\"button\" class=\"collab-icon-btn\" data-resend>重发</button></div></article></template>"
    ));
    composer.push_str(COLLAB_COMPOSER_SCRIPT);
    let kind_label = escape_text(info["kind_label"].as_str().unwrap_or("会话"));
    let subtitle = if info["kind"].as_str() == Some("dm") {
        String::new()
    } else {
        format!(
            "部门成员 {} 人 · 公司管理员可见",
            info["member_count"].as_i64().unwrap_or(0)
        )
    };
    let html = format!(
        "<div class=\"collab-thread\" data-thread-id=\"{thread}\"><header class=\"collab-thread-head\"><button type=\"button\" class=\"collab-icon-btn collab-back\" data-collab-back aria-label=\"返回会话列表\" title=\"返回\"><svg viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\"><path d=\"m15 18-6-6 6-6\"></path></svg></button><div class=\"collab-thread-titles\"><div class=\"collab-thread-name\">{title} <span class=\"collab-kind\">{kind_label}</span></div><p class=\"collab-thread-sub\">{subtitle}</p></div></header><div class=\"collab-msgs\" id=\"collab-msgs\">{msgs}</div>{composer}</div>"
    );
    let heading = info["title"].as_str().unwrap_or("会话");
    if iframe {
        return private(Html(html));
    }
    let panel = panel_shell_with(sidebar, &html);
    private(Html(super::shell::page_caps(
        heading,
        &super::shell::rails("/collab"),
        &[],
        &[],
        &format!("<div class=\"collab-host\">{panel}</div>"),
        caps,
    )))
}

#[derive(Deserialize)]
pub(super) struct MessageForm {
    csrf: String,
    body: String,
    client_msg_id: Option<String>,
    reply_to_seq: Option<i64>,
}

#[derive(Deserialize)]
pub(super) struct AgentMessage {
    #[serde(default)]
    body: String,
    client_msg_id: Option<String>,
    agent_model: String,
    reply_to_seq: Option<i64>,
    image: Option<ImageInput>,
    #[serde(default)]
    mentions: Vec<String>,
}

#[derive(Deserialize)]
pub(super) struct TargetMessage {
    target: ThreadTarget,
    #[serde(flatten)]
    message: AgentMessage,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ThreadTarget {
    Manage { org_unit_id: String },
    Fill { interface_id: String },
    Dm { peer_member_id: String },
}

enum Destination<'a> {
    Existing(&'a str, &'a str),
    Target(ThreadTarget),
}

#[derive(Deserialize)]
struct ImageInput {
    filename: String,
    content_base64: String,
}

struct Attachment {
    filename: String,
    mime: &'static str,
    bytes: Vec<u8>,
}

struct Outgoing<'a> {
    body: &'a str,
    key: Option<&'a str>,
    model: Option<&'a str>,
    reply_to_seq: Option<i64>,
    attachment: Option<Attachment>,
    mentions: &'a [String],
    compatible: bool,
}

impl ImageInput {
    fn decode(self) -> Option<Attachment> {
        const LIMIT: usize = 5 * 1024 * 1024;
        if self.content_base64.len() > LIMIT.div_ceil(3) * 4 {
            return None;
        }
        let bytes = STANDARD.decode(self.content_base64).ok()?;
        Attachment::new(&self.filename, bytes)
    }
}

impl Attachment {
    fn new(filename: &str, bytes: Vec<u8>) -> Option<Self> {
        const LIMIT: usize = 5 * 1024 * 1024;
        if bytes.len() > LIMIT {
            return None;
        }
        let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            "image/png"
        } else if bytes.starts_with(b"\xff\xd8\xff") {
            "image/jpeg"
        } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            "image/webp"
        } else {
            return None;
        };
        let name: String = filename
            .trim()
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .chars()
            .filter(|ch| !ch.is_control())
            .collect();
        let filename = name.trim_matches([' ', '.']);
        let filename = if filename.is_empty() {
            "凭证"
        } else {
            filename
        };
        Some(Attachment {
            filename: filename.chars().take(120).collect(),
            mime,
            bytes,
        })
    }
}

pub(super) async fn ai_send(
    State(pool): State<PgPool>,
    Path((kind, thread)): Path<(String, String)>,
    headers: HeaderMap,
    Json(input): Json<AgentMessage>,
) -> Response {
    send_agent_message(
        &pool,
        Destination::Existing(&kind, &thread),
        &headers,
        input,
        false,
    )
    .await
}

pub(super) async fn api_send(
    State(pool): State<PgPool>,
    Path(thread): Path<String>,
    headers: HeaderMap,
    Json(input): Json<AgentMessage>,
) -> Response {
    send_agent_message(
        &pool,
        Destination::Existing("", &thread),
        &headers,
        input,
        true,
    )
    .await
}

pub(super) async fn api_send_target(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    Json(input): Json<TargetMessage>,
) -> Response {
    send_agent_message(
        &pool,
        Destination::Target(input.target),
        &headers,
        input.message,
        true,
    )
    .await
}

async fn send_agent_message(
    pool: &PgPool,
    thread: Destination<'_>,
    headers: &HeaderMap,
    input: AgentMessage,
    compatible: bool,
) -> Response {
    let Some(token) = bearer(headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    let model = input.agent_model.trim();
    if model.is_empty() || model.chars().count() > 120 || model.chars().any(char::is_control) {
        return private(StatusCode::BAD_REQUEST);
    }
    let attachment = match input.image.map(ImageInput::decode) {
        Some(Some(image)) => Some(image),
        Some(None) => return private(StatusCode::BAD_REQUEST),
        None => None,
    };
    send_message(
        pool,
        thread,
        token,
        Outgoing {
            body: &input.body,
            key: input.client_msg_id.as_deref(),
            model: Some(model),
            reply_to_seq: input.reply_to_seq,
            attachment,
            mentions: &input.mentions,
            compatible,
        },
    )
    .await
}

pub(super) async fn send(
    State(pool): State<PgPool>,
    Path((kind, thread)): Path<(String, String)>,
    request: Request,
) -> Response {
    send_browser_message(&pool, &kind, &thread, request).await
}

pub(super) async fn browser_send(
    State(pool): State<PgPool>,
    Path(thread): Path<String>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    request: Request,
) -> Response {
    let panel = uri
        .query()
        .is_some_and(|query| query.split('&').any(|pair| pair == "panel=1"));
    let hx = is_hx(request.headers());
    let response = send_browser_message(&pool, "", &thread, request).await;
    if response.status().is_success() {
        let suffix = if hx {
            "?hx=1"
        } else if panel {
            "?panel=1"
        } else {
            ""
        };
        private(Redirect::to(&format!("/collab/threads/{thread}{suffix}")))
    } else {
        response
    }
}

async fn send_browser_message(
    pool: &PgPool,
    kind: &str,
    thread: &str,
    request: Request,
) -> Response {
    let Some(token) = cookie(request.headers()).map(str::to_owned) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    if !canonical_uuid(thread) {
        return private(StatusCode::NOT_FOUND);
    }
    let (input, attachment) = match browser_message(request, pool).await {
        Ok(input) => input,
        Err(status) => return private(status),
    };
    let expected = csrf(&token, b"oams:collab-form:v1");
    if !bool::from(expected.as_bytes().ct_eq(input.csrf.as_bytes())) {
        return private(StatusCode::FORBIDDEN);
    }
    send_message(
        pool,
        Destination::Existing(kind, thread),
        &token,
        Outgoing {
            body: &input.body,
            key: input.client_msg_id.as_deref(),
            model: None,
            reply_to_seq: input.reply_to_seq,
            attachment,
            mentions: &[],
            compatible: false,
        },
    )
    .await
}

async fn browser_message(
    request: Request,
    pool: &PgPool,
) -> Result<(MessageForm, Option<Attachment>), StatusCode> {
    let multipart = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(';')
                .next()
                .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("multipart/form-data"))
        });
    if !multipart {
        return Form::<MessageForm>::from_request(request, pool)
            .await
            .map(|Form(form)| (form, None))
            .map_err(|error| error.status());
    }
    let mut parts = Multipart::from_request(request, pool)
        .await
        .map_err(|error| error.status())?;
    let mut form = MessageForm {
        csrf: String::new(),
        body: String::new(),
        client_msg_id: None,
        reply_to_seq: None,
    };
    let mut attachment = None;
    let mut seen = std::collections::HashSet::new();
    while let Some(part) = parts.next_field().await.map_err(|error| error.status())? {
        let name = part.name().unwrap_or_default().to_owned();
        if !matches!(
            name.as_str(),
            "body" | "csrf" | "client_msg_id" | "reply_to_seq" | "image"
        ) {
            continue;
        }
        if !seen.insert(name.clone()) {
            return Err(StatusCode::BAD_REQUEST);
        }
        if name == "image" {
            let filename = part.file_name().ok_or(StatusCode::BAD_REQUEST)?.to_owned();
            let bytes = part.bytes().await.map_err(|error| error.status())?;
            if !filename.is_empty() || !bytes.is_empty() {
                attachment = Some(
                    Attachment::new(&filename, bytes.to_vec()).ok_or(StatusCode::BAD_REQUEST)?,
                );
            }
            continue;
        }
        let value = part.text().await.map_err(|error| error.status())?;
        match name.as_str() {
            "body" => form.body = value,
            "csrf" => form.csrf = value,
            "client_msg_id" => form.client_msg_id = Some(value),
            "reply_to_seq" if !value.is_empty() => {
                form.reply_to_seq = Some(value.parse().map_err(|_| StatusCode::BAD_REQUEST)?)
            }
            _ => {}
        }
    }
    Ok((form, attachment))
}

async fn send_message(
    pool: &PgPool,
    thread: Destination<'_>,
    token: &str,
    mut message: Outgoing<'_>,
) -> Response {
    if matches!(thread, Destination::Existing(_, id) if !canonical_uuid(id)) {
        return private(StatusCode::NOT_FOUND);
    }
    if message.mentions.len() > 50 || message.mentions.iter().any(|value| value.contains('\0')) {
        return private(StatusCode::BAD_REQUEST);
    }
    message.body = message.body.trim();
    if (message.body.is_empty() && message.attachment.is_none())
        || message.body.chars().count() > 4000
        || message.body.contains('\0')
    {
        return private(StatusCode::BAD_REQUEST);
    }
    message.key = message.key.map(str::trim).filter(|key| !key.is_empty());
    if message
        .key
        .is_some_and(|key| key.chars().count() > 100 || key.contains('\0'))
    {
        return private(StatusCode::BAD_REQUEST);
    }
    let compatible = message.compatible;
    match store(pool, token, thread, message).await {
        Ok(Ok((status, message))) => private((
            status,
            Json(if compatible {
                json!({"message": message})
            } else {
                message
            }),
        )),
        Ok(Err(status)) => private(status),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

async fn resolve_target(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    member_query: &str,
    token: &str,
    target: ThreadTarget,
) -> Result<Result<(&'static str, String), StatusCode>, sqlx::Error> {
    // Keep authorization and the unique-index conflict target specific to each room kind.
    let (kind, id, insert, lookup) = match target {
        ThreadTarget::Manage { org_unit_id } => ("manage", org_unit_id,
            "INSERT INTO oams.collab_threads (kind, org_unit_id, title)
             SELECT 'manage', o.org_unit_id, o.name || ' · 管理群' FROM oams.org_units o CROSS JOIN member
             WHERE o.org_unit_id = $2::text::uuid AND (EXISTS (SELECT 1 FROM company_admin)
                OR o.org_unit_id IN (SELECT org_unit_id FROM administered))
             ON CONFLICT (org_unit_id) WHERE kind = 'manage' DO NOTHING",
            "SELECT thread_id::text FROM oams.collab_threads WHERE kind = 'manage' AND org_unit_id = $2::text::uuid AND EXISTS (SELECT 1 FROM member)"),
        ThreadTarget::Fill { interface_id } => ("fill", interface_id,
            "INSERT INTO oams.collab_threads (kind, interface_id, title)
             SELECT 'fill', i.interface_id, i.name || ' · 交流群' FROM oams.interfaces i CROSS JOIN member
             WHERE i.interface_id = $2::text::uuid AND i.status = 'active' AND (EXISTS (SELECT 1 FROM company_admin)
                OR i.org_unit_id IN (SELECT org_unit_id FROM administered)
                OR i.position_id IN (SELECT position_id FROM assignments))
             ON CONFLICT (interface_id) WHERE kind = 'fill' DO NOTHING",
            "SELECT thread_id::text FROM oams.collab_threads WHERE kind = 'fill' AND interface_id = $2::text::uuid AND EXISTS (SELECT 1 FROM member)"),
        ThreadTarget::Dm { peer_member_id } => ("dm", peer_member_id,
            "INSERT INTO oams.collab_threads (kind, member_a, member_b)
             SELECT 'dm', least(m.member_id, peer.member_id), greatest(m.member_id, peer.member_id)
             FROM member m JOIN oams.workforce_members peer ON peer.member_id = $2::text::uuid
             WHERE m.member_id <> peer.member_id
             ON CONFLICT (member_a, member_b) WHERE kind = 'dm' DO NOTHING",
            "SELECT t.thread_id::text FROM oams.collab_threads t CROSS JOIN member m WHERE t.kind = 'dm'
             AND t.member_a = least(m.member_id, $2::text::uuid) AND t.member_b = greatest(m.member_id, $2::text::uuid)"),
    };
    if !canonical_uuid(&id) {
        return Ok(Err(StatusCode::UNPROCESSABLE_ENTITY));
    }
    let digest = digest(token);
    sqlx::query(&format!(
        "{member_query}{GRANT_CONTEXT}{COLLAB_GRANTS} {insert}"
    ))
    .bind(&digest)
    .bind(&id)
    .execute(&mut **tx)
    .await?;
    // A fresh statement can see the winner of a concurrent insert.
    let thread = sqlx::query_scalar::<_, String>(&format!("{member_query} {lookup}"))
        .bind(&digest)
        .bind(&id)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(thread
        .map(|thread| (kind, thread))
        .ok_or(StatusCode::NOT_FOUND))
}

async fn store(
    pool: &PgPool,
    token: &str,
    destination: Destination<'_>,
    message: Outgoing<'_>,
) -> Result<Result<(StatusCode, Value), StatusCode>, sqlx::Error> {
    let Outgoing {
        body,
        key,
        model,
        reply_to_seq,
        attachment,
        mentions,
        compatible,
    } = message;
    let mut tx = pool.begin().await?;
    // 先锁住会话，再用下一条语句读取序号，与 Python 的发送顺序一致。
    let ai_query = model.map(|_| ai_member_query(true));
    let member_query = ai_query.as_deref().unwrap_or(HUMAN_MEMBER);
    let resolved;
    let (kind, thread) = match destination {
        Destination::Existing(kind, thread) => (kind, thread),
        Destination::Target(target) => {
            match resolve_target(&mut tx, member_query, token, target).await? {
                Ok(value) => resolved = value,
                Err(status) => return Ok(Err(status)),
            }
            (resolved.0, resolved.1.as_str())
        }
    };
    let author_kind = if model.is_some() { "agent" } else { "human" };
    let lock = format!(
        "{member_query}{GRANT_CONTEXT}{COLLAB_GRANTS} SELECT m.member_id::text {THREAD_ACCESS} AND t.thread_id = $2::text::uuid FOR UPDATE OF t"
    );
    let Some(member) = sqlx::query_scalar::<_, String>(&lock)
        .bind(digest(token))
        .bind(thread)
        .bind(kind)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(Err(StatusCode::NOT_FOUND));
    };

    if let Some(key) = key
        && let Some((seq, own)) = sqlx::query_as::<_, (i64, bool)>(
            "SELECT seq, COALESCE(author_id = $3::text::uuid AND author_kind = $4
                    AND agent_model IS NOT DISTINCT FROM $5, false) FROM oams.collab_messages
             WHERE thread_id = $1::text::uuid AND client_msg_id = $2",
        )
        .bind(thread)
        .bind(key)
        .bind(&member)
        .bind(author_kind)
        .bind(model)
        .fetch_optional(&mut *tx)
        .await?
    {
        return if own {
            Ok(Ok((
                StatusCode::OK,
                sent_message(&mut tx, thread, seq, compatible).await?,
            )))
        } else {
            Ok(Err(StatusCode::CONFLICT))
        };
    }
    let names: Vec<_> = mentions
        .iter()
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .collect();
    let mut recipients = Vec::new();
    if !names.is_empty() {
        let ids: Vec<_> = names
            .iter()
            .map(|value| canonical_uuid(value).then_some(*value))
            .collect();
        let resolved = sqlx::query_scalar::<_, Option<String>>(
            "SELECT coalesce(by_id.member_id, by_code.member_id)::text
             FROM unnest($1::text[], $2::text[]) WITH ORDINALITY AS requested(code, id, ord)
             LEFT JOIN oams.workforce_members by_id ON by_id.member_id = requested.id::uuid
             LEFT JOIN oams.workforce_members by_code ON by_code.employee_code = requested.code
             ORDER BY requested.ord",
        )
        .bind(names)
        .bind(ids)
        .fetch_all(&mut *tx)
        .await?;
        let mut seen = std::collections::HashSet::new();
        for recipient in resolved {
            let Some(recipient) = recipient else {
                return Ok(Err(StatusCode::BAD_REQUEST));
            };
            if seen.insert(recipient.clone()) {
                recipients.push(recipient);
            }
        }
    }
    let inserted = sqlx::query_as::<_, (i64, String)>(
        "INSERT INTO oams.collab_messages (thread_id, seq, author_id, body, client_msg_id, author_kind, agent_model, reply_to_seq, mentions)
         SELECT $1::text::uuid, next.seq, $2::text::uuid, $3, $4, $5, $6, $7::bigint, $8::text[]::uuid[]
         FROM (SELECT COALESCE(max(seq), 0) + 1 AS seq FROM oams.collab_messages WHERE thread_id = $1::text::uuid) next
         WHERE $7::bigint IS NULL OR EXISTS (
             SELECT 1 FROM oams.collab_messages WHERE thread_id = $1::text::uuid AND seq = $7
         ) RETURNING seq, message_id::text",
    )
    .bind(thread)
    .bind(member)
    .bind(body)
    .bind(key)
    .bind(author_kind)
    .bind(model)
    .bind(reply_to_seq)
    .bind(recipients)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((seq, message_id)) = inserted else {
        return Ok(Err(StatusCode::BAD_REQUEST));
    };
    if let Some(image) = attachment {
        let id = sqlx::query_scalar::<_, String>(
            "INSERT INTO oams.collab_message_files (message_id, thread_id, filename, content_type, byte_size, sha256)
             VALUES ($1::text::uuid, $2::text::uuid, $3, $4, $5, $6) RETURNING file_id::text",
        ).bind(message_id).bind(thread).bind(image.filename).bind(image.mime)
            .bind(image.bytes.len() as i32).bind(format!("{:x}", Sha256::digest(&image.bytes)))
            .fetch_one(&mut *tx).await?;
        let directory = upload_directory();
        tokio::fs::create_dir_all(&directory).await?;
        let path = directory.join(id);
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await?;
        let result = async {
            file.write_all(&image.bytes).await?;
            file.sync_all().await
        }
        .await;
        drop(file);
        if let Err(error) = result {
            let _ = tokio::fs::remove_file(path).await;
            return Err(error.into());
        }
        // 提交结果不明确时保留文件，避免已提交的附件丢失。
    }
    let response = sent_message(&mut tx, thread, seq, compatible).await?;
    tx.commit().await?;
    Ok(Ok((
        if compatible {
            StatusCode::OK
        } else {
            StatusCode::CREATED
        },
        response,
    )))
}

async fn sent_message(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread: &str,
    seq: i64,
    compatible: bool,
) -> Result<Value, sqlx::Error> {
    if !compatible {
        return Ok(json!({"seq": seq}));
    }
    let row = sqlx::query_scalar::<_, String>(
        "SELECT jsonb_build_object('message_id', m.message_id, 'thread_id', m.thread_id,
             'seq', m.seq, 'author_id', m.author_id, 'author_name', w.display_name,
             'author_kind', m.author_kind, 'agent_model', m.agent_model, 'body', m.body,
             'mentions', m.mentions, 'reply_to_seq', m.reply_to_seq, 'created_at', m.created_at,
             'attachments', CASE WHEN f.file_id IS NULL THEN '[]'::jsonb ELSE jsonb_build_array(
                 jsonb_build_object('file_id', f.file_id, 'filename', f.filename,
                     'content_type', f.content_type, 'byte_size', f.byte_size,
                     'url', '/experimental/ai/collab/' || t.kind || '/' || t.thread_id || '/images/' || f.file_id)) END)::text
         FROM oams.collab_messages m JOIN oams.collab_threads t USING (thread_id)
         LEFT JOIN oams.workforce_members w ON w.member_id = m.author_id
         LEFT JOIN oams.collab_message_files f ON f.message_id = m.message_id AND f.thread_id = m.thread_id
         WHERE m.thread_id = $1::text::uuid AND m.seq = $2",
    ).bind(thread).bind(seq).fetch_one(&mut **tx).await?;
    serde_json::from_str(&row).map_err(|error| sqlx::Error::Decode(Box::new(error)))
}
