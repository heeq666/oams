//! 活动：列表、新建、投票与控制台（加项、开始、结束）。
//!
//! 一屏一项、点一个档就投出去；控制台只有主持人能开。投票按人按项唯一，
//! 改票是覆盖，不是追加。

use super::pages::{GRANT_CONTEXT, HUMAN_MEMBER, csrf, escape_text};
use super::session::{digest, private};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{Html, Redirect, Response},
};
use sqlx::PgPool;

const ACTIVITY_FORM: &[u8] = b"oams:activity-form:v1";

fn login() -> Response {
    private(Redirect::to("/login?next=/activities"))
}

async fn member(pool: &PgPool, token: &str) -> Option<String> {
    let sql = format!("{HUMAN_MEMBER} SELECT member_id::text FROM member");
    sqlx::query_scalar::<_, String>(&sql)
        .bind(digest(token))
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
}

/// 活动几张表带行级策略：先在同一事务里把当前成员设进 `oams.member_id`，
/// 之后这些查询才看得见/写得进自己那一行。
async fn tx_for<'a>(
    pool: &'a PgPool,
    me: &str,
) -> Result<sqlx::Transaction<'a, sqlx::Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT set_config('oams.member_id', $1, true)")
        .bind(me)
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

/// 主持人判定：本场创建者，或名单里身份是 host 的人；顺带取状态与部门。
async fn host_activity(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    activity_id: &str,
    me: &str,
) -> Option<(String, String, String)> {
    sqlx::query_as(
        "SELECT a.status, a.title, a.org_unit_id::text
         FROM oams.activities a
         WHERE a.activity_id = $1::text::uuid
           AND (a.created_by = $2::text::uuid
                OR EXISTS (SELECT 1 FROM oams.activity_participants p
                           WHERE p.activity_id = a.activity_id AND p.member_id = $2::text::uuid
                             AND p.role = 'host'))",
    )
    .bind(activity_id)
    .bind(me)
    .fetch_optional(&mut **tx)
    .await
    .ok()
    .flatten()
}

async fn audit_activity(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    me: &str,
    activity_id: &str,
    event: &str,
    reason: &str,
) {
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events (actor_member_id, event_type, subject_type, subject_id, reason) VALUES ($1::text::uuid, $2, 'activity', $3::text::uuid, $4)",
    )
    .bind(me)
    .bind(event)
    .bind(activity_id)
    .bind(reason)
    .execute(&mut **tx)
    .await;
}

fn form_value<'a>(pairs: &'a [(String, String)], name: &str) -> &'a str {
    pairs
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.trim())
        .unwrap_or("")
}

pub(super) async fn list(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = super::session::cookie(&headers) else {
        return login();
    };
    let Some(me) = member(&pool, token).await else {
        return login();
    };
    let caps = super::shell::caps(&pool, token).await;
    let Ok(mut tx) = tx_for(&pool, &me).await else {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    };
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
SELECT COALESCE(jsonb_agg(jsonb_build_array(a.activity_id::text, a.title, a.status, o.name,
    (SELECT count(*) FROM oams.activity_items i WHERE i.activity_id = a.activity_id),
    (SELECT count(*) FROM oams.activity_votes v WHERE v.activity_id = a.activity_id),
    (a.created_by = $2::text::uuid))
  ORDER BY a.created_at DESC), '[]')::text
FROM oams.activities a JOIN oams.org_units o USING (org_unit_id) CROSS JOIN member m
WHERE a.org_unit_id IN (SELECT org_unit_id FROM department_scope)
   OR a.activity_id IN (SELECT p.activity_id FROM oams.activity_participants p WHERE p.member_id = m.member_id)"
    );
    let rows: Vec<(String, String, String, String, i64, i64, bool)> =
        match sqlx::query_scalar::<_, String>(&sql)
            .bind(digest(token))
            .bind(&me)
            .fetch_optional(&mut *tx)
            .await
        {
            Ok(Some(body)) => serde_json::from_str(&body).unwrap_or_default(),
            _ => return login(),
        };
    let orgs: Vec<(String, String)> = sqlx::query_as(
        "SELECT DISTINCT o.org_unit_id::text, o.name FROM oams.org_units o
          CROSS JOIN member m
          WHERE o.status = 'active' AND o.unit_type <> 'company'
            AND o.org_unit_id IN (SELECT org_unit_id FROM department_scope)
          ORDER BY o.name",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap_or_default();
    let heading = super::shell::back_title("活动", "/", "返回首页");
    let mut content = format!(
        "<div class=\"pagehead\"><div>{heading}<p class=\"sub\">一屏一项，点一个档就投出去；主持人可以加项、开始和结束。</p></div><span class=\"pill neutral\">共 {} 场</span></div>",
        rows.len()
    );
    if !orgs.is_empty() {
        let mut options = String::new();
        for (id, name) in &orgs {
            options.push_str(&format!(
                "<option value=\"{}\">{}</option>",
                escape_text(id),
                escape_text(name)
            ));
        }
        content.push_str(&format!(
            "<form method=\"post\" action=\"/activities\" class=\"card\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><h2>新建活动</h2><label>部门<select name=\"org_unit_id\">{options}</select></label><label>标题<input name=\"title\" maxlength=\"120\" required></label><button type=\"submit\">新建</button></form>",
            csrf(token, ACTIVITY_FORM)
        ));
    }
    if rows.is_empty() {
        content.push_str("<div class=\"card\"><p class=\"empty\">还没有活动。</p></div>");
    } else {
        content.push_str("<table class=\"wh-table\"><thead><tr><th>活动</th><th>部门</th><th>状态</th><th>项</th><th>票</th><th></th></tr></thead><tbody>");
    }
    for (id, title, status, org, items, votes, host) in &rows {
        let state = match status.as_str() {
            "live" => "进行中",
            "ended" => "已结束",
            _ => "草稿",
        };
        let action = if *host {
            format!(
                "<a class=\"wh-btn-sm\" href=\"/activities/{}\">控制台</a>",
                escape_text(id)
            )
        } else {
            format!(
                "<a class=\"wh-btn-sm\" href=\"/activities/{}\">去投票</a>",
                escape_text(id)
            )
        };
        content.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{state}</td><td>{items}</td><td>{votes}</td><td>{action}</td></tr>",
            escape_text(title),
            escape_text(org)
        ));
    }
    if !rows.is_empty() {
        content.push_str("</tbody></table>");
    }
    private(Html(super::shell::page_caps(
        "活动",
        &super::shell::rails("/activities"),
        &[],
        &[],
        &content,
        &caps,
    )))
}

pub(super) async fn create(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = super::session::cookie(&headers) else {
        return login();
    };
    let Some(me) = member(&pool, token).await else {
        return login();
    };
    let Ok(mut tx) = tx_for(&pool, &me).await else {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    };
    if form_value(&pairs, "csrf") != csrf(token, ACTIVITY_FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let title = form_value(&pairs, "title");
    let org = form_value(&pairs, "org_unit_id");
    if title.is_empty() || org.is_empty() {
        return private(StatusCode::BAD_REQUEST);
    }
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}, made AS (
  INSERT INTO oams.activities (org_unit_id, title, created_by)
  SELECT $2::text::uuid, $3, m.member_id FROM member m
  WHERE $2::text::uuid IN (SELECT org_unit_id FROM department_scope)
  RETURNING activity_id, org_unit_id
), people AS (
  INSERT INTO oams.activity_participants (activity_id, member_id, role)
  SELECT made.activity_id, x.member_id,
         CASE WHEN x.member_id = m.member_id THEN 'host' ELSE 'voter' END
  FROM made CROSS JOIN member m
  CROSS JOIN LATERAL (
    SELECT DISTINCT a.member_id FROM oams.position_assignments a
    JOIN oams.positions p USING (position_id)
    WHERE p.org_unit_id = made.org_unit_id AND a.status IN ('active', 'scheduled')
      AND a.starts_at <= now() AND (a.ends_at IS NULL OR now() < a.ends_at)) x
)
SELECT activity_id::text FROM made"
    );
    let created: Option<String> = sqlx::query_scalar(&sql)
        .bind(digest(token))
        .bind(org)
        .bind(title)
        .fetch_optional(&mut *tx)
        .await
        .unwrap_or(None);
    let Some(created) = created else {
        return private(StatusCode::FORBIDDEN);
    };
    let _ = tx.commit().await;
    private(Redirect::to(&format!("/activities/{created}/view")))
}

pub(super) async fn detail(
    State(pool): State<PgPool>,
    Path(activity_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = super::session::cookie(&headers) else {
        return login();
    };
    let Some(me) = member(&pool, token).await else {
        return login();
    };
    let caps = super::shell::caps(&pool, token).await;
    let Ok(mut tx) = tx_for(&pool, &me).await else {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    };
    if !super::pages::canonical_uuid(&activity_id) {
        eprintln!("activity detail: bad id {activity_id:?}");
        return private(StatusCode::NOT_FOUND);
    }
    let header_sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
SELECT a.title, a.status, o.name, a.options::text,
         (a.created_by = $3::text::uuid OR EXISTS (
            SELECT 1 FROM oams.activity_participants p
            WHERE p.activity_id = a.activity_id AND p.member_id = $3::text::uuid AND p.role = 'host')),
         COALESCE(a.current_item_id::text, '')
         FROM oams.activities a JOIN oams.org_units o USING (org_unit_id)
         WHERE a.activity_id = $2::text::uuid
           AND (a.org_unit_id IN (SELECT org_unit_id FROM department_scope)
                OR a.activity_id IN (SELECT activity_id FROM oams.activity_participants WHERE member_id = $3::text::uuid))"
    );
    let header: Option<(String, String, String, String, bool, String)> =
        match sqlx::query_as(&header_sql)
            .bind(digest(token))
            .bind(&activity_id)
            .bind(&me)
            .fetch_optional(&mut *tx)
            .await
        {
            Ok(value) => value,
            Err(error) => {
                eprintln!("activity detail header error: {error}");
                None
            }
        };
    let Some((title, status, org, options, host, current)) = header else {
        return private(StatusCode::NOT_FOUND);
    };
    let items: Vec<(String, String, Option<String>, i32)> = sqlx::query_as(
        "SELECT i.item_id::text, i.title,
                (SELECT v.value FROM oams.activity_votes v WHERE v.item_id = i.item_id AND v.member_id = $2::text::uuid),
                i.position
         FROM oams.activity_items i WHERE i.activity_id = $1::text::uuid ORDER BY i.position, i.title",
    )
    .bind(&activity_id)
    .bind(&me)
    .fetch_all(&mut *tx)
    .await
    .unwrap_or_default();
    let people: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT p.member_id::text, m.display_name, p.role
         FROM oams.activity_participants p JOIN oams.workforce_members m USING (member_id)
         WHERE p.activity_id = $1::text::uuid ORDER BY (p.role <> 'host'), m.display_name",
    )
    .bind(&activity_id)
    .fetch_all(&mut *tx)
    .await
    .unwrap_or_default();
    let candidates: Vec<(String, String)> = sqlx::query_as(
        "SELECT DISTINCT m.member_id::text, m.display_name
         FROM oams.workforce_members m
         JOIN oams.position_assignments a ON a.member_id = m.member_id
         JOIN oams.positions p USING (position_id)
         WHERE p.org_unit_id = (SELECT org_unit_id FROM oams.activities WHERE activity_id = $1::text::uuid)
           AND m.employment_status = 'active'
           AND a.status IN ('active', 'scheduled') AND a.starts_at <= now()
           AND (a.ends_at IS NULL OR now() < a.ends_at)
           AND NOT EXISTS (SELECT 1 FROM oams.activity_participants x
                           WHERE x.activity_id = $1::text::uuid AND x.member_id = m.member_id)
         ORDER BY m.display_name",
    )
    .bind(&activity_id)
    .fetch_all(&mut *tx)
    .await
    .unwrap_or_default();
    // 计数走 SECURITY DEFINER 函数：直接查票会被行级策略裁成「只看得见自己那一票」。
    let counts: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT item_id::text, value, n FROM oams.activity_vote_counts($1::text::uuid)",
    )
    .bind(&activity_id)
    .fetch_all(&mut *tx)
    .await
    .unwrap_or_default();
    let choices: Vec<String> = serde_json::from_str(&options).unwrap_or_default();
    let heading = super::shell::back_title(&escape_text(&title), "/activities", "返回活动列表");
    let mut content = format!(
        "{heading}<p class=\"sub\">{} · {}</p>",
        escape_text(&org),
        match status.as_str() {
            "live" => "进行中",
            "ended" => "已结束",
            _ => "草稿",
        }
    );
    if host {
        if status != "ended" {
            content.push_str(&format!(
                "<form method=\"post\" action=\"/activities/{}/items\" class=\"card\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><h2>加一项</h2><label>标题<input name=\"title\" maxlength=\"120\" required></label><button type=\"submit\">加入</button></form>",
                escape_text(&activity_id),
                csrf(token, ACTIVITY_FORM)
            ));
        }
        if status == "draft" || status == "ended" {
            let action = if status == "draft" { "start" } else { "resume" };
            let label = if status == "draft" {
                "开始投票"
            } else {
                "恢复活动"
            };
            content.push_str(&format!(
                "<form method=\"post\" action=\"/activities/{}/{action}\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><button type=\"submit\">{label}</button></form>",
                escape_text(&activity_id),
                csrf(token, ACTIVITY_FORM)
            ));
        }
        if status == "live" {
            content.push_str(&format!(
                "<form method=\"post\" action=\"/activities/{}/end\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><button type=\"submit\">结束</button></form>",
                escape_text(&activity_id),
                csrf(token, ACTIVITY_FORM)
            ));
        }
        content.push_str(&format!(
            "<section class=\"card\"><h2>参与人（{}）</h2><ul>",
            people.len()
        ));
        for (member_id, name, role) in &people {
            let tag = if role == "host" {
                "主持人"
            } else {
                "投票人"
            };
            let remove = if status == "ended" {
                String::new()
            } else {
                format!(
                    "<form method=\"post\" action=\"/activities/{}/people\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"member_id\" value=\"{}\"><input type=\"hidden\" name=\"action\" value=\"remove\"><button class=\"wh-btn-sm\" type=\"submit\">移出</button></form>",
                    escape_text(&activity_id),
                    csrf(token, ACTIVITY_FORM),
                    escape_text(member_id)
                )
            };
            content.push_str(&format!("<li>{}（{tag}） {remove}</li>", escape_text(name)));
        }
        content.push_str("</ul>");
        if status != "ended" && !candidates.is_empty() {
            let mut options = String::new();
            for (member_id, name) in &candidates {
                options.push_str(&format!(
                    "<option value=\"{}\">{}</option>",
                    escape_text(member_id),
                    escape_text(name)
                ));
            }
            content.push_str(&format!(
                "<form method=\"post\" action=\"/activities/{}/people\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"action\" value=\"add\"><label>加入<select name=\"member_id\">{options}</select></label><button class=\"wh-btn-sm\" type=\"submit\">加入</button></form>",
                escape_text(&activity_id),
                csrf(token, ACTIVITY_FORM)
            ));
        }
        content.push_str("</section>");
    }
    for (item_id, item_title, mine, position) in &items {
        let is_current = *item_id == current;
        content.push_str(&format!(
            "<section class=\"card\"{}><h2>{}. {}{}</h2>",
            if is_current {
                " aria-current=\"true\""
            } else {
                ""
            },
            position,
            escape_text(item_title),
            if is_current { " · 当前" } else { "" }
        ));
        if host && status != "ended" {
            let mut controls = String::new();
            controls.push_str(&format!(
                "<form method=\"post\" action=\"/activities/{}/items/{}/move\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"dir\" value=\"up\"><button class=\"wh-btn-sm\" type=\"submit\">上移</button></form>",
                escape_text(&activity_id), escape_text(item_id), csrf(token, ACTIVITY_FORM)
            ));
            controls.push_str(&format!(
                "<form method=\"post\" action=\"/activities/{}/items/{}/move\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"dir\" value=\"down\"><button class=\"wh-btn-sm\" type=\"submit\">下移</button></form>",
                escape_text(&activity_id), escape_text(item_id), csrf(token, ACTIVITY_FORM)
            ));
            if status == "live" && !is_current {
                controls.push_str(&format!(
                    "<form method=\"post\" action=\"/activities/{}/switch\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"item_id\" value=\"{}\"><button class=\"wh-btn-sm\" type=\"submit\">切到这一项</button></form>",
                    escape_text(&activity_id), csrf(token, ACTIVITY_FORM), escape_text(item_id)
                ));
            }
            controls.push_str(&format!(
                "<form method=\"post\" action=\"/activities/{}/items/{}/delete\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><button class=\"wh-btn-sm\" type=\"submit\">删除</button></form>",
                escape_text(&activity_id), escape_text(item_id), csrf(token, ACTIVITY_FORM)
            ));
            content.push_str(&format!("<p class=\"wh-inline\">{controls}</p>"));
        }
        for choice in &choices {
            let count = counts
                .iter()
                .find(|(id, value, _)| id == item_id && value == choice)
                .map(|(_, _, count)| *count)
                .unwrap_or(0);
            let mark = if mine.as_deref() == Some(choice.as_str()) {
                " ✓"
            } else {
                ""
            };
            if status == "live" {
                content.push_str(&format!(
                    "<form method=\"post\" action=\"/activities/{}/vote\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"item_id\" value=\"{}\"><input type=\"hidden\" name=\"value\" value=\"{}\"><button class=\"wh-btn-sm\" type=\"submit\">{}（{count}）{mark}</button></form> ",
                    escape_text(&activity_id),
                    csrf(token, ACTIVITY_FORM),
                    escape_text(item_id),
                    escape_text(choice),
                    escape_text(choice)
                ));
            } else {
                content.push_str(&format!(
                    "<span class=\"wh-badge\">{}（{count}）{mark}</span> ",
                    escape_text(choice)
                ));
            }
        }
        content.push_str("</section>");
    }
    if items.is_empty() {
        content.push_str("<p class=\"sub\">还没有选项，主持人加一项后开始。</p>");
    }
    private(Html(super::shell::page_caps(
        &title,
        &super::shell::rails("/activities"),
        &[],
        &[],
        &content,
        &caps,
    )))
}

pub(super) async fn add_item(
    State(pool): State<PgPool>,
    Path(activity_id): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = super::session::cookie(&headers) else {
        return login();
    };
    let Some(me) = member(&pool, token).await else {
        return login();
    };
    let Ok(mut tx) = tx_for(&pool, &me).await else {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    };
    if form_value(&pairs, "csrf") != csrf(token, ACTIVITY_FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let title = form_value(&pairs, "title");
    if title.is_empty() || !super::pages::canonical_uuid(&activity_id) {
        return private(StatusCode::BAD_REQUEST);
    }
    let inserted = sqlx::query(
        "INSERT INTO oams.activity_items (activity_id, position, title)
         SELECT a.activity_id, COALESCE((SELECT max(position) + 1 FROM oams.activity_items WHERE activity_id = a.activity_id), 1), $3
         FROM oams.activities a
         WHERE a.activity_id = $1::text::uuid AND a.created_by = $2::text::uuid AND a.status IN ('draft', 'live')",
    )
    .bind(&activity_id)
    .bind(&me)
    .bind(title)
    .execute(&mut *tx)
    .await
    .map(|done| done.rows_affected())
    .unwrap_or(0);
    if inserted == 0 {
        return private(StatusCode::FORBIDDEN);
    }
    let _ = tx.commit().await;
    private(Redirect::to(&format!("/activities/{activity_id}/view")))
}

pub(super) async fn vote(
    State(pool): State<PgPool>,
    Path(activity_id): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = super::session::cookie(&headers) else {
        return login();
    };
    let Some(me) = member(&pool, token).await else {
        return login();
    };
    let Ok(mut tx) = tx_for(&pool, &me).await else {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    };
    if form_value(&pairs, "csrf") != csrf(token, ACTIVITY_FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let item = form_value(&pairs, "item_id");
    let value = form_value(&pairs, "value");
    if !super::pages::canonical_uuid(&activity_id) || !super::pages::canonical_uuid(item) {
        return private(StatusCode::NOT_FOUND);
    }
    let result = sqlx::query(
        "INSERT INTO oams.activity_votes (activity_id, item_id, member_id, value)
         SELECT a.activity_id, i.item_id, $2::text::uuid, $3
         FROM oams.activities a JOIN oams.activity_items i ON i.activity_id = a.activity_id
         WHERE a.activity_id = $1::text::uuid AND i.item_id = $4::text::uuid
           AND a.status = 'live'
           AND a.activity_id IN (SELECT activity_id FROM oams.activity_participants WHERE member_id = $2::text::uuid)
           AND $3 = ANY(SELECT jsonb_array_elements_text(a.options))
         ON CONFLICT (activity_id, item_id, member_id)
         DO UPDATE SET value = EXCLUDED.value, updated_at = now()",
    )
    .bind(&activity_id)
    .bind(&me)
    .bind(value)
    .bind(item)
    .execute(&mut *tx)
    .await;
    let ok = match &result {
        Ok(done) => done.rows_affected(),
        Err(error) => {
            eprintln!("vote failed: {error}");
            0
        }
    };
    if ok == 0 {
        return private(StatusCode::FORBIDDEN);
    }
    let _ = tx.commit().await;
    private(Redirect::to(&format!("/activities/{activity_id}/view")))
}

pub(super) async fn people_change(
    State(pool): State<PgPool>,
    Path(activity_id): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = super::session::cookie(&headers) else {
        return login();
    };
    let Some(me) = member(&pool, token).await else {
        return login();
    };
    let Ok(mut tx) = tx_for(&pool, &me).await else {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    };
    if form_value(&pairs, "csrf") != csrf(token, ACTIVITY_FORM)
        || !super::pages::canonical_uuid(&activity_id)
    {
        return private(StatusCode::FORBIDDEN);
    }
    let Some((status, _, org)) = host_activity(&mut tx, &activity_id, &me).await else {
        return private(StatusCode::FORBIDDEN);
    };
    if status == "ended" {
        return private(StatusCode::CONFLICT);
    }
    let target = form_value(&pairs, "member_id");
    if !super::pages::canonical_uuid(target) {
        return private(StatusCode::BAD_REQUEST);
    }
    match form_value(&pairs, "action") {
        "add" => {
            let allowed: Option<(i64,)> = sqlx::query_as(
                "SELECT count(*) FROM oams.workforce_members m
                 JOIN oams.position_assignments a ON a.member_id = m.member_id
                 JOIN oams.positions p USING (position_id)
                 WHERE m.member_id = $1::text::uuid AND m.employment_status = 'active'
                   AND p.org_unit_id = $2::text::uuid
                   AND a.status IN ('active', 'scheduled') AND a.starts_at <= now()
                   AND (a.ends_at IS NULL OR now() < a.ends_at)",
            )
            .bind(target)
            .bind(&org)
            .fetch_optional(&mut *tx)
            .await
            .unwrap_or(None);
            if allowed.map(|(count,)| count).unwrap_or(0) == 0 {
                return private(StatusCode::FORBIDDEN);
            }
            let _ = sqlx::query(
                "INSERT INTO oams.activity_participants (activity_id, member_id, role)
                 VALUES ($1::text::uuid, $2::text::uuid, 'voter')
                 ON CONFLICT (activity_id, member_id) DO NOTHING",
            )
            .bind(&activity_id)
            .bind(target)
            .execute(&mut *tx)
            .await;
        }
        "remove" => {
            let role: Option<(String,)> = sqlx::query_as(
                "SELECT role FROM oams.activity_participants WHERE activity_id = $1::text::uuid AND member_id = $2::text::uuid",
            )
            .bind(&activity_id)
            .bind(target)
            .fetch_optional(&mut *tx)
            .await
            .unwrap_or(None);
            let Some((role,)) = role else {
                return private(StatusCode::NOT_FOUND);
            };
            if role == "host" {
                let hosts: (i64,) = sqlx::query_as(
                    "SELECT count(*) FROM oams.activity_participants WHERE activity_id = $1::text::uuid AND role = 'host'",
                )
                .bind(&activity_id)
                .fetch_one(&mut *tx)
                .await
                .unwrap_or((0,));
                if hosts.0 <= 1 {
                    return private(StatusCode::CONFLICT);
                }
            }
            let _ = sqlx::query(
                "DELETE FROM oams.activity_participants WHERE activity_id = $1::text::uuid AND member_id = $2::text::uuid",
            )
            .bind(&activity_id)
            .bind(target)
            .execute(&mut *tx)
            .await;
        }
        _ => return private(StatusCode::BAD_REQUEST),
    }
    let _ = tx.commit().await;
    private(Redirect::to(&format!("/activities/{activity_id}/view")))
}

pub(super) async fn item_move(
    State(pool): State<PgPool>,
    Path((activity_id, item_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = super::session::cookie(&headers) else {
        return login();
    };
    let Some(me) = member(&pool, token).await else {
        return login();
    };
    let Ok(mut tx) = tx_for(&pool, &me).await else {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    };
    if form_value(&pairs, "csrf") != csrf(token, ACTIVITY_FORM)
        || !super::pages::canonical_uuid(&activity_id)
        || !super::pages::canonical_uuid(&item_id)
    {
        return private(StatusCode::FORBIDDEN);
    }
    let Some((status, _, _)) = host_activity(&mut tx, &activity_id, &me).await else {
        return private(StatusCode::FORBIDDEN);
    };
    if status == "ended" {
        return private(StatusCode::CONFLICT);
    }
    let ids: Vec<(String,)> = sqlx::query_as(
        "SELECT item_id::text FROM oams.activity_items WHERE activity_id = $1::text::uuid ORDER BY position, title",
    )
    .bind(&activity_id)
    .fetch_all(&mut *tx)
    .await
    .unwrap_or_default();
    let order: Vec<String> = ids.into_iter().map(|(id,)| id).collect();
    let Some(index) = order.iter().position(|id| *id == item_id) else {
        return private(StatusCode::NOT_FOUND);
    };
    let step: i64 = if form_value(&pairs, "dir") == "down" {
        1
    } else {
        -1
    };
    let other = index as i64 + step;
    if other < 0 || other as usize >= order.len() {
        return private(Redirect::to(&format!("/activities/{activity_id}/view")));
    }
    let mut reordered = order.clone();
    reordered.swap(index, other as usize);
    // 先全取负再依次落正：唯一键在中间那一刻也不会撞车。
    let _ = sqlx::query(
        "UPDATE oams.activity_items SET position = -position WHERE activity_id = $1::text::uuid",
    )
    .bind(&activity_id)
    .execute(&mut *tx)
    .await;
    for (at, id) in reordered.iter().enumerate() {
        let _ = sqlx::query(
            "UPDATE oams.activity_items SET position = $3 WHERE activity_id = $1::text::uuid AND item_id = $2::text::uuid",
        )
        .bind(&activity_id)
        .bind(id)
        .bind((at + 1) as i32)
        .execute(&mut *tx)
        .await;
    }
    let _ = tx.commit().await;
    private(Redirect::to(&format!("/activities/{activity_id}/view")))
}

pub(super) async fn item_delete(
    State(pool): State<PgPool>,
    Path((activity_id, item_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = super::session::cookie(&headers) else {
        return login();
    };
    let Some(me) = member(&pool, token).await else {
        return login();
    };
    let Ok(mut tx) = tx_for(&pool, &me).await else {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    };
    if form_value(&pairs, "csrf") != csrf(token, ACTIVITY_FORM)
        || !super::pages::canonical_uuid(&activity_id)
        || !super::pages::canonical_uuid(&item_id)
    {
        return private(StatusCode::FORBIDDEN);
    }
    let Some((status, title, _)) = host_activity(&mut tx, &activity_id, &me).await else {
        return private(StatusCode::FORBIDDEN);
    };
    if status == "ended" {
        return private(StatusCode::CONFLICT);
    }
    let item: Option<(String, i32)> = sqlx::query_as(
        "SELECT title, position FROM oams.activity_items WHERE activity_id = $1::text::uuid AND item_id = $2::text::uuid",
    )
    .bind(&activity_id)
    .bind(&item_id)
    .fetch_optional(&mut *tx)
    .await
    .unwrap_or(None);
    let Some((item_title, position)) = item else {
        return private(StatusCode::NOT_FOUND);
    };
    let _ = sqlx::query(
        "UPDATE oams.activities SET current_item_id = NULL WHERE activity_id = $1::text::uuid AND current_item_id = $2::text::uuid",
    )
    .bind(&activity_id)
    .bind(&item_id)
    .execute(&mut *tx)
    .await;
    let _ = sqlx::query("DELETE FROM oams.activity_items WHERE activity_id = $1::text::uuid AND item_id = $2::text::uuid")
        .bind(&activity_id)
        .bind(&item_id)
        .execute(&mut *tx)
        .await;
    audit_activity(
        &mut tx,
        &me,
        &activity_id,
        "activity.item_delete",
        &format!("删掉了活动「{title}」的第 {position} 项「{item_title}」。"),
    )
    .await;
    let _ = tx.commit().await;
    private(Redirect::to(&format!("/activities/{activity_id}/view")))
}

pub(super) async fn resume(
    State(pool): State<PgPool>,
    Path(activity_id): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = super::session::cookie(&headers) else {
        return login();
    };
    let Some(me) = member(&pool, token).await else {
        return login();
    };
    let Ok(mut tx) = tx_for(&pool, &me).await else {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    };
    if form_value(&pairs, "csrf") != csrf(token, ACTIVITY_FORM)
        || !super::pages::canonical_uuid(&activity_id)
    {
        return private(StatusCode::FORBIDDEN);
    }
    let Some((status, title, _)) = host_activity(&mut tx, &activity_id, &me).await else {
        return private(StatusCode::FORBIDDEN);
    };
    if status != "ended" {
        return private(StatusCode::CONFLICT);
    }
    let first: Option<(String,)> = sqlx::query_as(
        "SELECT item_id::text FROM oams.activity_items WHERE activity_id = $1::text::uuid ORDER BY position, title LIMIT 1",
    )
    .bind(&activity_id)
    .fetch_optional(&mut *tx)
    .await
    .unwrap_or(None);
    let Some((first,)) = first else {
        return private(StatusCode::CONFLICT);
    };
    let _ = sqlx::query(
        "UPDATE oams.activities SET status = 'live', ended_at = NULL, current_item_id = $2::text::uuid WHERE activity_id = $1::text::uuid",
    )
    .bind(&activity_id)
    .bind(&first)
    .execute(&mut *tx)
    .await;
    audit_activity(
        &mut tx,
        &me,
        &activity_id,
        "activity.resume",
        &format!("恢复了活动「{title}」。"),
    )
    .await;
    let _ = tx.commit().await;
    private(Redirect::to(&format!("/activities/{activity_id}/view")))
}

pub(super) async fn switch_item(
    State(pool): State<PgPool>,
    Path(activity_id): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = super::session::cookie(&headers) else {
        return login();
    };
    let Some(me) = member(&pool, token).await else {
        return login();
    };
    let Ok(mut tx) = tx_for(&pool, &me).await else {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    };
    let item = form_value(&pairs, "item_id").to_owned();
    let csrf_ok = form_value(&pairs, "csrf") == csrf(token, ACTIVITY_FORM);
    let ids_ok = super::pages::canonical_uuid(&activity_id) && super::pages::canonical_uuid(&item);
    if !csrf_ok || !ids_ok {
        return private(StatusCode::FORBIDDEN);
    }
    let Some((status, title, _)) = host_activity(&mut tx, &activity_id, &me).await else {
        return private(StatusCode::FORBIDDEN);
    };
    if status != "live" {
        return private(StatusCode::CONFLICT);
    }
    let found: Option<(i32, String)> = sqlx::query_as(
        "SELECT position, title FROM oams.activity_items WHERE activity_id = $1::text::uuid AND item_id = $2::text::uuid",
    )
    .bind(&activity_id)
    .bind(&item)
    .fetch_optional(&mut *tx)
    .await
    .unwrap_or(None);
    let Some((position, item_title)) = found else {
        return private(StatusCode::NOT_FOUND);
    };
    let _ = sqlx::query("UPDATE oams.activities SET current_item_id = $2::text::uuid WHERE activity_id = $1::text::uuid")
        .bind(&activity_id)
        .bind(&item)
        .execute(&mut *tx)
        .await;
    audit_activity(
        &mut tx,
        &me,
        &activity_id,
        "activity.switch_item",
        &format!("活动「{title}」切到第 {position} 项「{item_title}」。"),
    )
    .await;
    let _ = tx.commit().await;
    private(Redirect::to(&format!("/activities/{activity_id}/view")))
}

pub(super) async fn start(
    State(pool): State<PgPool>,
    Path(activity_id): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    set_status(pool, activity_id, "start", headers, body).await
}

pub(super) async fn end(
    State(pool): State<PgPool>,
    Path(activity_id): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    set_status(pool, activity_id, "end", headers, body).await
}

async fn set_status(
    pool: PgPool,
    activity_id: String,
    action: &str,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let Some(token) = super::session::cookie(&headers) else {
        return login();
    };
    let Some(me) = member(&pool, token).await else {
        return login();
    };
    let Ok(mut tx) = tx_for(&pool, &me).await else {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    };
    if form_value(&pairs, "csrf") != csrf(token, ACTIVITY_FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let Some((current, title, _)) = host_activity(&mut tx, &activity_id, &me).await else {
        return private(StatusCode::FORBIDDEN);
    };
    let sql = if action == "start" {
        if current != "draft" {
            return private(StatusCode::CONFLICT);
        }
        "UPDATE oams.activities SET status = 'live', started_at = now(),
           current_item_id = (SELECT item_id FROM oams.activity_items WHERE activity_id = $1::text::uuid ORDER BY position, title LIMIT 1)
         WHERE activity_id = $1::text::uuid AND created_by = $2::text::uuid AND status = 'draft'
           AND EXISTS (SELECT 1 FROM oams.activity_items WHERE activity_id = $1::text::uuid)"
    } else {
        if current != "live" {
            return private(StatusCode::CONFLICT);
        }
        "UPDATE oams.activities SET status = 'ended', ended_at = now(), current_item_id = NULL
         WHERE activity_id = $1::text::uuid AND created_by = $2::text::uuid AND status = 'live'"
    };
    let updated = sqlx::query(sql)
        .bind(&activity_id)
        .bind(&me)
        .execute(&mut *tx)
        .await
        .map(|done| done.rows_affected())
        .unwrap_or(0);
    if updated == 0 {
        return private(StatusCode::CONFLICT);
    }
    let (event, reason) = if action == "start" {
        ("activity.start", format!("开始了活动「{title}」。"))
    } else {
        ("activity.end", format!("结束了活动「{title}」。"))
    };
    audit_activity(&mut tx, &me, &activity_id, event, &reason).await;
    let _ = tx.commit().await;
    private(Redirect::to(&format!("/activities/{activity_id}/view")))
}
