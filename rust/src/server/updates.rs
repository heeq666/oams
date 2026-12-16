//! 站内更新：版本检查、执行更新和更新页。
//!
//! 只有公司管理员能点「更新」；执行顺序是 下载 → 校验摘要 → 写 releases/<版本> →
//! 切换 current → 记系统公告 → 退出进程由 `oams-run` 拉起。页面自己轮询
//! `/api/version`，重启期间显示「正在重启」，新进程回来后显示完成。

use super::pages::{csrf, escape_text};
use super::session::{cookie, private};
use super::{announcements, release, shell};
use axum::{
    Router,
    extract::{Form, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Json, Response},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;

fn redirect(location: &str) -> Response {
    private(axum::response::Redirect::to(location))
}

const UPDATE_PURPOSE: &[u8] = b"oams:system-update:v1";

pub(super) fn routes() -> Router<PgPool> {
    Router::new()
        .route("/system/update", get(page).post(start_update))
        .route("/system/update/panel", get(panel))
        .route("/api/version", get(api_version))
}

#[derive(Deserialize)]
pub(super) struct UpdateForm {
    csrf: String,
}

async fn api_version(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let token = cookie(&headers);
    let member = match token {
        Some(token) => super::session::member_for_token(&pool, token)
            .await
            .map(|(_, member, _)| member),
        None => None,
    };
    let caps = match token {
        Some(token) => shell::caps(&pool, token).await,
        None => shell::Caps::default(),
    };
    let unread = match member.as_deref() {
        Some(member) => announcements::unread(&pool, member).await,
        None => 0,
    };
    let latest = release::latest(false).await;
    let (latest_view, online, error) = match latest {
        Ok(Some(manifest)) => {
            let online = release::newer(&manifest.version, release::VERSION);
            (
                json!({
                    "version": manifest.version,
                    "released_at": manifest.released_at,
                    "notes": manifest.notes,
                }),
                online,
                Value::Null,
            )
        }
        Ok(None) => (Value::Null, false, Value::Null),
        Err(message) => (Value::Null, false, Value::String(message)),
    };
    Json(json!({
        "version": release::VERSION,
        "build": release::BUILD,
        "managed": release::managed(),
        "feed": release::feed().is_some(),
        "latest": latest_view,
        "update_available": online,
        "can_update": online && release::managed() && caps.company,
        "unread_announcements": unread,
        "rolling": rolling(&pool).await,
        "error": error,
    }))
    .into_response()
}

/// 最近一次更新：重启会打断内存状态，所以进度一直落在库里。
async fn rolling(pool: &PgPool) -> Value {
    let row: Option<(String, String, String, String, String, String)> = sqlx::query_as(
        "SELECT from_version, to_version, status, COALESCE(message, ''),
                to_char(started_at AT TIME ZONE 'Asia/Shanghai', 'HH24:MI'),
                to_char(started_at, 'YYYY-MM-DD')
           FROM oams.system_updates
          WHERE started_at > now() - interval '20 minutes'
          ORDER BY started_at DESC LIMIT 1",
    )
    .fetch_optional(pool)
    .await
    .unwrap_or(None);
    match row {
        Some((from, to, status, message, at, day)) => json!({
            "from": from,
            "to": to,
            "status": status,
            "message": message,
            "at": at,
            "day": day,
        }),
        None => Value::Null,
    }
}

async fn page(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = cookie(&headers) else {
        return redirect("/login?next=/system/update");
    };
    if super::session::member_for_token(&pool, token)
        .await
        .is_none()
    {
        return redirect("/login?next=/system/update");
    }
    let caps = shell::caps(&pool, token).await;
    let latest = release::latest(false).await;
    let rolling = rolling(&pool).await;
    let (latest_block, available) = match &latest {
        Ok(Some(manifest)) if release::newer(&manifest.version, release::VERSION) => {
            let notes = if manifest.notes.trim().is_empty() {
                "更新源没有附变更说明。".to_owned()
            } else {
                manifest
                    .notes
                    .split("\n\n")
                    .map(|paragraph| {
                        format!(
                            "<p class=\"ann-body\">{}</p>",
                            escape_text(paragraph).replace('\n', "<br>")
                        )
                    })
                    .collect::<String>()
            };
            (
                format!(
                    "<div class=\"row1\"><h2>可更新到 {}</h2><span class=\"pill success\">有新版本</span></div>\
                     <p class=\"meta\">发布于 {}</p>{notes}",
                    escape_text(&manifest.version),
                    escape_text(if manifest.released_at.is_empty() {
                        "未注明"
                    } else {
                        &manifest.released_at
                    }),
                ),
                true,
            )
        }
        Ok(Some(manifest)) => (
            format!(
                "<h2>已是最新版本 {}</h2>",
                escape_text(&manifest.version)
            ),
            false,
        ),
        Ok(None) => (
            "<h2>没有配置更新源</h2><p class=\"meta\">这个部署用 <code>OAMS_UPDATE_FEED</code> 指向更新源之后，才能在这里检查新版本。</p>".to_owned(),
            false,
        ),
        Err(message) => (
            format!(
                "<h2>更新源打不开</h2><p class=\"meta\" role=\"alert\">{}</p>",
                escape_text(message)
            ),
            false,
        ),
    };
    let managed_note = if !release::managed() {
        "<p class=\"meta\">这个部署不是受管布局（没有 <code>OAMS_HOME/current</code>），可以检查版本，但请按文档手动替换程序。</p>".to_owned()
    } else if !caps.company {
        "<p class=\"meta\">只有公司管理员能在站内执行更新。</p>".to_owned()
    } else {
        String::new()
    };
    let action = if available && release::managed() && caps.company {
        let form_token = csrf(token, UPDATE_PURPOSE);
        format!(
            "<form method=\"post\" action=\"/system/update\" class=\"update-action\">\
             <input type=\"hidden\" name=\"csrf\" value=\"{form_token}\">\
             <button type=\"submit\">更新到 {} 并重启</button></form>",
            escape_text(
                latest
                    .as_ref()
                    .ok()
                    .and_then(|manifest| manifest.as_ref())
                    .map(|manifest| manifest.version.as_str())
                    .unwrap_or("")
            ),
        )
    } else {
        String::new()
    };
    let rolling_view = match &rolling {
        Value::Null => String::new(),
        value => {
            let from = value["from"].as_str().unwrap_or("");
            let to = value["to"].as_str().unwrap_or("");
            let status = value["status"].as_str().unwrap_or("");
            if status == "done" && to == release::VERSION {
                format!(
                    "<p role=\"status\" class=\"notice\">已从 {from} 更新到 {to}，新版本正在运行。</p>"
                )
            } else if status == "failed" {
                format!(
                    "<p role=\"alert\" class=\"notice\">更新到 {to} 失败：{}</p>",
                    escape_text(value["message"].as_str().unwrap_or("未知原因"))
                )
            } else {
                format!(
                    "<p role=\"status\" class=\"notice\">正在从 {from} 更新到 {to}（{status}）。页面会自动刷新，期间不要关闭服务。</p>"
                )
            }
        }
    };
    // 只有更新正在进行时才轮询；完成后重载一次，重载后的页面不再带脚本，避免来回刷新。
    let poll_script = match &rolling {
        Value::Null => String::new(),
        value => match value["status"].as_str().unwrap_or("") {
            "downloading" | "installing" | "restarting" => {
                "<script>(function(){var timer=setInterval(function(){fetch('/api/version',{cache:'no-store'}).then(function(r){return r.json();}).then(function(v){var roll=v.rolling;if(!roll)return;if(roll.status==='done'&&v.version===roll.to){clearInterval(timer);location.reload();}if(roll.status==='failed'){clearInterval(timer);location.reload();}}).catch(function(){});},2000);})();</script>".to_owned()
            }
            _ => String::new(),
        },
    };
    let heading = shell::back_title("版本与更新", "/settings", "返回设置");
    let content = format!(
        "<div class=\"pagehead\"><div>{heading}\
         <p class=\"sub\">当前 {version}（构建 {build}）。</p></div>\
         <a class=\"btn-ghost\" href=\"/announcements\">更新公告</a></div>\
         {rolling_view}<div class=\"grid-12\">\
         <section class=\"card span-12\">{latest_block}{managed_note}{action}</section></div>{poll_script}",
        version = escape_text(release::VERSION),
        build = escape_text(release::BUILD),
    );
    private(Html(shell::page_at(
        "/system/update",
        "版本与更新",
        &shell::rails("/system/update"),
        &[],
        &[],
        &content,
        &caps,
    )))
}

/// `GET /system/update/panel`：底栏「发现新版本」弹窗的内容，不整页跳转。
async fn panel(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = cookie(&headers) else {
        return private((StatusCode::UNAUTHORIZED, "请先登录"));
    };
    let caps = shell::caps(&pool, token).await;
    if !caps.company {
        return private((StatusCode::FORBIDDEN, "只有公司管理员能执行更新"));
    }
    let close = "<button type=\"button\" class=\"update-panel-close\" data-update-close aria-label=\"关闭\">×</button>";
    let body = match release::latest(false).await {
        Ok(Some(manifest)) if release::newer(&manifest.version, release::VERSION) => {
            let notes = if manifest.notes.trim().is_empty() {
                "<p class=\"update-notes\">更新源没有附变更说明。</p>".to_owned()
            } else {
                manifest
                    .notes
                    .split("\n\n")
                    .map(|paragraph| {
                        format!(
                            "<p class=\"update-notes\">{}</p>",
                            escape_text(paragraph).replace('\n', "<br>")
                        )
                    })
                    .collect::<String>()
            };
            let action = if release::managed() {
                format!(
                    "<form method=\"post\" action=\"/system/update\" data-update-form><input type=\"hidden\" name=\"csrf\" value=\"{}\"><button type=\"submit\">更新到 {} 并重启</button><p class=\"update-hint\">下载并校验完成后自动重启，页面会自己刷新。</p></form>",
                    csrf(token, UPDATE_PURPOSE),
                    escape_text(&manifest.version)
                )
            } else {
                "<p class=\"update-hint\">这个部署不是受管布局，请按文档手动更新。</p>".to_owned()
            };
            format!(
                "<div class=\"update-panel\" data-to=\"{}\"><div class=\"update-panel-head\"><h2>{} → {}</h2>{close}</div>{}<p class=\"update-progress\" data-update-progress hidden></p>{action}</div>",
                escape_text(&manifest.version),
                escape_text(release::VERSION),
                escape_text(&manifest.version),
                notes
            )
        }
        Ok(Some(_)) => format!(
            "<div class=\"update-panel\"><div class=\"update-panel-head\"><h2>已是最新版本 {}</h2>{close}</div></div>",
            escape_text(release::VERSION)
        ),
        Ok(None) => format!(
            "<div class=\"update-panel\"><div class=\"update-panel-head\"><h2>没有配置更新源</h2>{close}</div><p class=\"update-hint\">这个部署配置更新源之后才能在这里检查新版本。</p></div>"
        ),
        Err(message) => format!(
            "<div class=\"update-panel\"><div class=\"update-panel-head\"><h2>更新源打不开</h2>{close}</div><p class=\"update-hint\">{}</p></div>",
            escape_text(&message)
        ),
    };
    private(Html(body))
}

async fn start_update(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    Form(form): Form<UpdateForm>,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return redirect("/login?next=/system/update");
    };
    let Some((_, member, _)) = super::session::member_for_token(&pool, token).await else {
        return redirect("/login?next=/system/update");
    };
    if form.csrf != csrf(token, UPDATE_PURPOSE) {
        return private(StatusCode::FORBIDDEN);
    }
    let caps = shell::caps(&pool, token).await;
    if !caps.company {
        return private(StatusCode::FORBIDDEN);
    }
    if !release::managed() {
        return private((
            StatusCode::CONFLICT,
            "这个部署没有受管发布目录，请按文档手动更新",
        ));
    }
    let manifest = match release::latest(true).await {
        Ok(Some(manifest)) if release::newer(&manifest.version, release::VERSION) => manifest,
        Ok(Some(_)) => return private((StatusCode::CONFLICT, "已经是最新版本")),
        Ok(None) => return private((StatusCode::SERVICE_UNAVAILABLE, "没有配置更新源")),
        Err(message) => return private((StatusCode::SERVICE_UNAVAILABLE, message)),
    };
    let busy: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM oams.system_updates
          WHERE status IN ('downloading', 'installing', 'restarting')
            AND started_at > now() - interval '10 minutes')",
    )
    .fetch_one(&pool)
    .await
    .unwrap_or(false);
    if busy {
        return redirect("/system/update");
    }
    let id: Result<String, sqlx::Error> = sqlx::query_scalar(
        "INSERT INTO oams.system_updates (from_version, to_version, status, actor_member_id)
         VALUES ($1, $2, 'downloading', $3::text::uuid) RETURNING update_id::text",
    )
    .bind(release::VERSION)
    .bind(&manifest.version)
    .bind(&member)
    .fetch_one(&pool)
    .await;
    let Ok(id) = id else {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    };
    let update_id = id.clone();
    let actor = member.clone();
    let pool = pool.clone();
    tokio::spawn(async move {
        run_update(pool, update_id, manifest, actor).await;
    });
    redirect("/system/update")
}

/// 后台更新：任何一步失败都把状态写清楚，进程不退出、旧版本继续服务。
async fn run_update(pool: PgPool, update_id: String, manifest: release::Manifest, actor: String) {
    let step = |status: &'static str, message: &'static str| {
        let pool = pool.clone();
        let update_id = update_id.clone();
        async move {
            let _ = sqlx::query(
                "UPDATE oams.system_updates SET status = $2, message = $3 WHERE update_id = $1::text::uuid",
            )
            .bind(&update_id)
            .bind(status)
            .bind(message)
            .execute(&pool)
            .await;
        }
    };
    step("downloading", "正在下载安装包").await;
    let bytes = match release::fetch(&manifest).await {
        Ok(bytes) => bytes,
        Err(message) => {
            fail(&pool, &update_id, &message).await;
            return;
        }
    };
    step("installing", "正在校验并切换版本").await;
    if let Err(message) = release::verify(&manifest, &bytes) {
        fail(&pool, &update_id, &message).await;
        return;
    }
    if let Err(message) = release::install(&manifest, &bytes) {
        fail(&pool, &update_id, &message).await;
        return;
    }
    let _ = announcements::record_release(&pool, &manifest.version, &manifest.notes, Some(&actor))
        .await;
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events
                (actor_member_id, event_type, subject_type, reason, after_state)
         VALUES ($1::text::uuid, 'system.update_applied', 'system', $2, $3)",
    )
    .bind(&actor)
    .bind(format!("更新到 {}", manifest.version))
    .bind(json!({"from": release::VERSION, "to": manifest.version}).to_string())
    .execute(&pool)
    .await;
    step("restarting", "新版本已就位，正在重启").await;
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    // 退出码 3 = 换好了；受管部署的 oams-run 会立刻拉起新版本。
    std::process::exit(release::RESTART_EXIT);
}

async fn fail(pool: &PgPool, update_id: &str, message: &str) {
    let _ = sqlx::query(
        "UPDATE oams.system_updates
            SET status = 'failed', message = $2, finished_at = now()
          WHERE update_id = $1::text::uuid",
    )
    .bind(update_id)
    .bind(message)
    .execute(pool)
    .await;
}
