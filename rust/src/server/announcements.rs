//! 更新公告：系统公告跟着版本走，公司公告由公司管理员发布。
//!
//! 两类公告同页分组展示，进入页面就算读过（未读数在底栏「公告」上）。

use super::pages::{csrf, escape_text};
use super::session::{cookie, private};
use super::shell;
use axum::{
    Router,
    extract::{Form, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, Response},
    routing::{get, post},
};
use serde::Deserialize;
use sqlx::PgPool;

fn redirect(location: &str) -> Response {
    private(axum::response::Redirect::to(location))
}

const ANN_PURPOSE: &[u8] = b"oams:announcements:v1";
const MAX_TITLE: usize = 120;
const MAX_BODY: usize = 4000;

pub(super) fn routes() -> Router<PgPool> {
    Router::new()
        .route("/announcements", get(list))
        .route("/announcements/panel", get(panel))
        .route("/settings/announcements", get(settings))
        .route("/announcements/company", post(create_company))
}

#[derive(Deserialize)]
pub(super) struct View {
    saved: Option<String>,
    error: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct CompanyForm {
    csrf: String,
    title: String,
    body: String,
}

struct Announcement {
    kind: String,
    version: Option<String>,
    title: String,
    body: String,
    author: String,
    when: String,
}

/// 底栏「公告」上的未读数：这个成员还没进过公告页看的那几条。
pub(super) async fn unread(pool: &PgPool, member: &str) -> i64 {
    let announcements = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM oams.announcements a
          WHERE NOT EXISTS (
                SELECT 1 FROM oams.announcement_reads r
                 WHERE r.announcement_id = a.announcement_id
                   AND r.member_id = $1::text::uuid)",
    )
    .bind(member)
    .fetch_one(pool)
    .await
    .unwrap_or(0);
    let reminders = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM oams.notifications
          WHERE member_id = $1::text::uuid AND read_at IS NULL",
    )
    .bind(member)
    .fetch_one(pool)
    .await
    .unwrap_or(0);
    announcements + reminders
}

/// 底栏弹窗里的「提醒」：定时任务写进来的条件提醒，打开即已读。
async fn reminder_section(pool: &PgPool, member: &str) -> String {
    let rows: Vec<(String, String, String, Option<String>)> = sqlx::query_as(
        "SELECT notification_id::text, title, body, link
           FROM oams.notifications
          WHERE member_id = $1::text::uuid AND read_at IS NULL
          ORDER BY created_at DESC LIMIT 8",
    )
    .bind(member)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    if rows.is_empty() {
        return String::new();
    }
    let ids: Vec<String> = rows.iter().map(|row| row.0.clone()).collect();
    let _ = sqlx::query(
        "UPDATE oams.notifications SET read_at = now()
          WHERE notification_id = ANY($1::text[]::uuid[]) AND member_id = $2::text::uuid",
    )
    .bind(&ids)
    .bind(member)
    .execute(pool)
    .await;
    let mut html = String::from("<h3 class=\"ann-group-title\">提醒</h3>");
    for (_, title, body, link) in rows {
        let heading = match link.filter(|link| link.starts_with('/')) {
            Some(link) => format!(
                "<a href=\"{}\">{}</a>",
                escape_text(&link),
                escape_text(&title)
            ),
            None => escape_text(&title),
        };
        html.push_str(&format!(
            "<article class=\"ann-item\"><strong>{heading}</strong><p class=\"ann-body\">{}</p></article>",
            escape_text(&body)
        ));
    }
    html
}

async fn fetch(pool: &PgPool) -> Vec<Announcement> {
    let rows: Vec<(String, Option<String>, String, String, String, String)> = sqlx::query_as(
        "SELECT a.kind, a.version, a.title, a.body, COALESCE(m.display_name, ''), to_char(a.published_at AT TIME ZONE 'Asia/Shanghai', 'YYYY-MM-DD HH24:MI')
           FROM oams.announcements a
           LEFT JOIN oams.workforce_members m ON m.member_id = a.author_member_id
          ORDER BY a.published_at DESC LIMIT 100",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    rows.into_iter()
        .map(|(kind, version, title, body, author, when)| Announcement {
            kind,
            version,
            title,
            body,
            author,
            when,
        })
        .collect()
}

/// 打开公告就算读过：未读数只用来提醒，不记录读了多久。
async fn mark_read(pool: &PgPool, member: &str) {
    let _ = sqlx::query(
        "INSERT INTO oams.announcement_reads (member_id, announcement_id)
         SELECT $1::text::uuid, announcement_id FROM oams.announcements
         ON CONFLICT DO NOTHING",
    )
    .bind(member)
    .execute(pool)
    .await;
}

pub(super) async fn list(
    State(pool): State<PgPool>,
    Query(view): Query<View>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return redirect("/login?next=/announcements");
    };
    let Some((_, member, _)) = super::session::member_for_token(&pool, token).await else {
        return redirect("/login?next=/announcements");
    };
    let caps = shell::caps(&pool, token).await;
    let rows = fetch(&pool).await;
    mark_read(&pool, &member).await;

    let system_count = rows.iter().filter(|row| row.kind == "system").count();
    let company_count = rows.iter().filter(|row| row.kind == "company").count();
    let notice = if view.saved.is_some() {
        "<p role=\"status\" class=\"notice\">公司公告已发布。</p>".to_owned()
    } else if view.error.is_some() {
        "<p role=\"alert\" class=\"notice\">标题和正文都要填，标题不超过 120 字、正文不超过 4000 字。</p>".to_owned()
    } else {
        String::new()
    };
    let grid = format!(
        "<div class=\"grid-12\"><div class=\"span-12\">{}</div></div>",
        tabbed(
            "ann-page",
            section(&rows, "system"),
            section(&rows, "company"),
            system_count,
            company_count
        )
    );
    let heading = shell::back_title("更新公告", "/", "返回首页");
    let content = format!(
        "<div class=\"pagehead\"><div>{heading}\
         <p class=\"sub\">系统更新与公司公告。</p></div></div>\
         {notice}{grid}"
    );
    private(Html(shell::page_at(
        "/announcements",
        "更新公告",
        &shell::rails("/announcements"),
        &[],
        &[],
        &content,
        &caps,
    )))
}

/// 底栏「公告」弹窗：只给最近几条，完整列表在 /announcements。
pub(super) async fn panel(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    let Some((_, member, _)) = super::session::member_for_token(&pool, token).await else {
        return private(StatusCode::UNAUTHORIZED);
    };
    let caps = shell::caps(&pool, token).await;
    let rows = fetch(&pool).await;
    mark_read(&pool, &member).await;
    let manage = if caps.company {
        "<a href=\"/settings/announcements\">发布公告</a>"
    } else {
        ""
    };
    let tabs = tabbed(
        "ann-panel",
        brief(&rows, "system"),
        brief(&rows, "company"),
        rows.iter().filter(|row| row.kind == "system").count(),
        rows.iter().filter(|row| row.kind == "company").count(),
    );
    private(Html(format!(
        "<div class=\"ann-panel-head\"><strong>更新公告</strong>\
         <span class=\"ann-panel-links\">{manage}<a href=\"/announcements\">全部</a>\
         <button type=\"button\" class=\"ann-panel-close\" aria-label=\"关闭\">×</button></span></div>\
         <div class=\"ann-panel-body\">{}{tabs}</div>",
        reminder_section(&pool, &member).await,
    )))
}

/// 设置里的公告管理：公司管理员在这里发布，公告本身在底栏弹窗里看。
pub(super) async fn settings(
    State(pool): State<PgPool>,
    Query(view): Query<View>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return redirect("/login?next=/settings/announcements");
    };
    let caps = shell::caps(&pool, token).await;
    if !caps.company {
        return private(StatusCode::FORBIDDEN);
    }
    let notice = if view.saved.is_some() {
        "<p role=\"status\" class=\"notice\">公司公告已发布，所有人在底栏「公告」里能看到。</p>"
            .to_owned()
    } else if view.error.is_some() {
        "<p role=\"alert\" class=\"notice\">标题和正文都要填，标题不超过 120 字、正文不超过 4000 字。</p>".to_owned()
    } else {
        String::new()
    };
    let form_token = csrf(token, ANN_PURPOSE);
    let run_token = csrf(token, b"oams:schedule-run:v1");
    let heading = shell::back_title("公告管理", "/settings", "返回设置");
    let content = format!(
        "<div class=\"pagehead\"><div>{heading}\
         <p class=\"sub\">发布公司层面的页面、流程和制度变化。</p></div></div>{notice}\
         <div class=\"grid-12\"><section class=\"card span-6\">\
         <h2>发布公司公告</h2>\
         <form method=\"post\" action=\"/announcements/company\">\
         <input type=\"hidden\" name=\"csrf\" value=\"{form_token}\">\
         <div class=\"field wide\"><label for=\"ann-title\">标题</label>\
         <input id=\"ann-title\" name=\"title\" maxlength=\"{MAX_TITLE}\" required placeholder=\"例如：报销流程改为线上提交\"></div>\
         <div class=\"field\"><label for=\"ann-body\">正文</label>\
         <textarea id=\"ann-body\" name=\"body\" rows=\"8\" maxlength=\"{MAX_BODY}\" required placeholder=\"写清变化、生效时间和找谁问。\"></textarea></div>\
         <button type=\"submit\">发布公告</button></form></section></div>\
         <section class=\"card\"><h2>定时提醒与周报</h2>\
         <p class=\"sub\">每天 09:00 把条件提醒推给相关部门的人；每周一 09:00 生成部门周报公告。下面这颗按钮可以手动补跑一次。</p>\
         <form method=\"post\" action=\"/system/run-schedule\"><input type=\"hidden\" name=\"csrf\" value=\"{run_token}\"><button type=\"submit\">现在运行一次</button></form></section>"
    );
    private(Html(shell::page_at(
        "/settings/announcements",
        "公告管理",
        &shell::rails("/settings/announcements"),
        &[],
        &[],
        &content,
        &caps,
    )))
}

fn tabbed(
    prefix: &str,
    system: String,
    company: String,
    system_count: usize,
    company_count: usize,
) -> String {
    format!(
        "<div class=\"ann-tabs-wrap\">\
         <input class=\"ann-radio ann-radio-system\" type=\"radio\" name=\"{prefix}-tab\" id=\"{prefix}-tab-system\" checked>\
         <input class=\"ann-radio ann-radio-company\" type=\"radio\" name=\"{prefix}-tab\" id=\"{prefix}-tab-company\">\
         <div class=\"ann-tabs\" role=\"tablist\">\
           <label class=\"ann-tab ann-label-system\" for=\"{prefix}-tab-system\">系统公告 <span class=\"ann-tab-count\">{system_count}</span></label>\
           <label class=\"ann-tab ann-label-company\" for=\"{prefix}-tab-company\">公司公告 <span class=\"ann-tab-count\">{company_count}</span></label>\
         </div>\
         <div class=\"ann-pane ann-pane-system\">{system}</div>\
         <div class=\"ann-pane ann-pane-company\">{company}</div>\
         </div>"
    )
}

fn brief(rows: &[Announcement], kind: &str) -> String {
    let items: Vec<&Announcement> = rows.iter().filter(|row| row.kind == kind).take(6).collect();
    if items.is_empty() {
        return format!(
            "<p class=\"meta\">{}</p>",
            if kind == "system" {
                "还没有系统公告。"
            } else {
                "还没有公司公告。"
            }
        );
    }
    items
        .iter()
        .map(|row| {
            format!(
                "<article class=\"ann-item\"><div class=\"row1\"><strong>{}</strong></div>\
                 <p class=\"meta\">{}</p><p class=\"ann-body\">{}</p></article>",
                escape_text(&row.title),
                escape_text(&row.when),
                escape_text(&row.body).replace('\n', "<br>")
            )
        })
        .collect()
}

fn section(rows: &[Announcement], kind: &str) -> String {
    let heading = if kind == "system" {
        "系统更新公告"
    } else {
        "公司更新公告"
    };
    let items: Vec<&Announcement> = rows.iter().filter(|row| row.kind == kind).collect();
    let body = if items.is_empty() {
        format!(
            "<p class=\"meta\">{}</p>",
            if kind == "system" {
                "还没有系统公告；每次版本更新会在这里留一条。"
            } else {
                "还没有公司公告。"
            }
        )
    } else {
        items
            .iter()
            .map(|row| {
                let version = row
                    .version
                    .as_ref()
                    .filter(|version| !version.is_empty())
                    .map(|version| {
                        format!(
                            "<span class=\"pill neutral\">v{}</span>",
                            escape_text(version)
                        )
                    })
                    .unwrap_or_default();
                let who = if row.author.is_empty() {
                    String::new()
                } else {
                    format!(" · {}", escape_text(&row.author))
                };
                let paragraphs = row
                    .body
                    .split("\n\n")
                    .map(|paragraph| {
                        format!(
                            "<p class=\"ann-body\">{}</p>",
                            escape_text(paragraph).replace('\n', "<br>")
                        )
                    })
                    .collect::<String>();
                format!(
                    "<article class=\"ann-item\"><div class=\"row1\"><strong>{}</strong>{}</div>\
                     <p class=\"meta\">{} · {}{}</p>{}</article>",
                    escape_text(&row.title),
                    version,
                    escape_text(&row.when),
                    escape_text(kind_label(kind)),
                    who,
                    paragraphs
                )
            })
            .collect::<String>()
    };
    format!(
        "<section class=\"card span-12\"><div class=\"row1\"><h2>{heading}</h2>\
         <span class=\"pill neutral\">{count} 条</span></div>{body}</section>",
        count = items.len()
    )
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "system" => "系统",
        _ => "公司",
    }
}

async fn create_company(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    Form(form): Form<CompanyForm>,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return redirect("/login?next=/announcements");
    };
    let Some((_, member, _)) = super::session::member_for_token(&pool, token).await else {
        return redirect("/login?next=/announcements");
    };
    if form.csrf != csrf(token, ANN_PURPOSE) {
        return private(StatusCode::FORBIDDEN);
    }
    if !shell::caps(&pool, token).await.company {
        return private(StatusCode::FORBIDDEN);
    }
    let title = form.title.trim();
    let body = form.body.trim();
    let ok = !title.is_empty()
        && title.chars().count() <= MAX_TITLE
        && !body.is_empty()
        && body.chars().count() <= MAX_BODY;
    if !ok {
        return redirect("/settings/announcements?error=1");
    }
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let id: Result<String, sqlx::Error> = async {
        let id: String = sqlx::query_scalar(
            "INSERT INTO oams.announcements (kind, title, body, author_member_id)
             VALUES ('company', $1, $2, $3::text::uuid) RETURNING announcement_id::text",
        )
        .bind(title)
        .bind(body)
        .bind(&member)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO oams.workforce_audit_events
                    (actor_member_id, event_type, subject_type, subject_id, reason)
             VALUES ($1::text::uuid, 'announcement.published', 'announcement', $2::text::uuid, $3)",
        )
        .bind(&member)
        .bind(&id)
        .bind(title)
        .execute(&mut *tx)
        .await?;
        Ok(id)
    }
    .await;
    match (id, tx.commit().await) {
        (Ok(_), Ok(())) => redirect("/settings/announcements?saved=1"),
        _ => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

/// 启动时保证当前版本有一条系统公告：升级流程会先写，这里兜住手动部署的库。
pub(super) async fn ensure_system(pool: &PgPool) {
    let version = super::release::VERSION;
    let exists: Result<bool, sqlx::Error> = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM oams.announcements WHERE kind = 'system' AND version = $1)",
    )
    .bind(version)
    .fetch_one(pool)
    .await;
    if !matches!(exists, Ok(false)) {
        return;
    }
    // 没有说明就不写公告：占位公告会挡住真正的更新说明（更新流程见到同版本已存在就跳过）。
    let Some(notes) = std::env::var("OAMS_RELEASE_NOTES")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
    else {
        return;
    };
    let _ = sqlx::query(
        "INSERT INTO oams.announcements (kind, version, title, body)
         VALUES ('system', $1, $2, $3)",
    )
    .bind(version)
    .bind(format!("OAMS {version}"))
    .bind(notes)
    .execute(pool)
    .await;
}

/// 没有发布说明时，启动兜底写下的占位正文；真正的说明到了要能盖掉它。
const NO_NOTES_PLACEHOLDER: &str = "当前运行的版本。之后每次更新都会在这里留一条系统公告。";

/// 升级时把更新源里的变更说明留成系统公告（在重启前写，重启后立刻能看到）。
pub(super) async fn record_release(
    pool: &PgPool,
    version: &str,
    notes: &str,
    actor: Option<&str>,
) -> Result<(), sqlx::Error> {
    let existing: Option<String> = sqlx::query_scalar(
        "SELECT body FROM oams.announcements WHERE kind = 'system' AND version = $1 LIMIT 1",
    )
    .bind(version)
    .fetch_optional(pool)
    .await?;
    if let Some(body) = existing {
        // 占位公告是启动兜底写的，不是人写的说明：有真正的变更说明就替换掉。
        if body == NO_NOTES_PLACEHOLDER && !notes.trim().is_empty() {
            sqlx::query(
                "UPDATE oams.announcements SET body = $2
                  WHERE kind = 'system' AND version = $1",
            )
            .bind(version)
            .bind(notes.trim())
            .execute(pool)
            .await?;
        }
        return Ok(());
    }
    let body = if notes.trim().is_empty() {
        "本次更新没有附变更说明。"
    } else {
        notes.trim()
    };
    sqlx::query(
        "INSERT INTO oams.announcements (kind, version, title, body, author_member_id)
         VALUES ('system', $1, $2, $3, $4::text::uuid)",
    )
    .bind(version)
    .bind(format!("OAMS {version} 已发布"))
    .bind(body)
    .bind(actor)
    .execute(pool)
    .await?;
    Ok(())
}
