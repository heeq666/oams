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
    let mut content = String::from(
        "<h1>活动</h1><p class=\"sub\">一屏一项，点一个档就投出去；主持人可以加项、开始和结束。</p>",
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
    content.push_str("<table class=\"wh-table\"><thead><tr><th>活动</th><th>部门</th><th>状态</th><th>项</th><th>票</th><th></th></tr></thead><tbody>");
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
    if rows.is_empty() {
        content.push_str("<tr><td colspan=\"6\">还没有活动。</td></tr>");
    }
    content.push_str("</tbody></table>");
    private(Html(super::shell::page(
        "活动",
        &super::shell::rails("/activities"),
        &[],
        &[],
        &content,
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
    let Ok(mut tx) = tx_for(&pool, &me).await else {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    };
    if !super::pages::canonical_uuid(&activity_id) {
        eprintln!("activity detail: bad id {activity_id:?}");
        return private(StatusCode::NOT_FOUND);
    }
    let header_sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
SELECT a.title, a.status, o.name, a.options::text, (a.created_by = $3::text::uuid)
         FROM oams.activities a JOIN oams.org_units o USING (org_unit_id)
         WHERE a.activity_id = $2::text::uuid
           AND (a.org_unit_id IN (SELECT org_unit_id FROM department_scope)
                OR a.activity_id IN (SELECT activity_id FROM oams.activity_participants WHERE member_id = $3::text::uuid))"
    );
    let header: Option<(String, String, String, String, bool)> = match sqlx::query_as(&header_sql)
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
    let Some((title, status, org, options, host)) = header else {
        return private(StatusCode::NOT_FOUND);
    };
    let items: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT i.item_id::text, i.title,
                (SELECT v.value FROM oams.activity_votes v WHERE v.item_id = i.item_id AND v.member_id = $2::text::uuid)
         FROM oams.activity_items i WHERE i.activity_id = $1::text::uuid ORDER BY i.position, i.title",
    )
    .bind(&activity_id)
    .bind(&me)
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
    let mut content = format!(
        "<h1>{}</h1><p class=\"sub\">{} · {}</p>",
        escape_text(&title),
        escape_text(&org),
        match status.as_str() {
            "live" => "进行中",
            "ended" => "已结束",
            _ => "草稿",
        }
    );
    if host {
        content.push_str(&format!(
            "<form method=\"post\" action=\"/activities/{}/items\" class=\"card\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><h2>加一项</h2><label>标题<input name=\"title\" maxlength=\"120\" required></label><button type=\"submit\">加入</button></form>",
            escape_text(&activity_id),
            csrf(token, ACTIVITY_FORM)
        ));
        if status != "live" {
            content.push_str(&format!(
                "<form method=\"post\" action=\"/activities/{}/start\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><button type=\"submit\">开始投票</button></form>",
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
    }
    for (item_id, item_title, mine) in &items {
        content.push_str(&format!(
            "<section class=\"card\"><h2>{}</h2>",
            escape_text(item_title)
        ));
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
    private(Html(super::shell::page(
        &title,
        &super::shell::rails("/activities"),
        &[],
        &[],
        &content,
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
         WHERE a.activity_id = $1::text::uuid AND a.created_by = $2::text::uuid AND a.status = 'draft'",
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
    .bind(&item)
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
    let sql = if action == "start" {
        "UPDATE oams.activities SET status = 'live', started_at = now()
         WHERE activity_id = $1::text::uuid AND created_by = $2::text::uuid AND status = 'draft'
           AND EXISTS (SELECT 1 FROM oams.activity_items WHERE activity_id = $1::text::uuid)"
    } else {
        "UPDATE oams.activities SET status = 'ended', ended_at = now()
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
    let _ = tx.commit().await;
    private(Redirect::to(&format!("/activities/{activity_id}/view")))
}
