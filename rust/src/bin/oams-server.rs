use axum::{Json, Router, extract::State, http::StatusCode, response::Redirect, routing::get};
use serde_json::{Value, json};
use sqlx::postgres::{PgPool, PgPoolOptions};
use std::{env, net::SocketAddr, process::ExitCode, time::Duration};

#[path = "../server/activities.rs"]
mod activities;
#[path = "../server/admin.rs"]
mod admin;
#[path = "../server/api_admin.rs"]
mod api_admin;
#[path = "../server/apps.rs"]
mod apps;
#[path = "../server/board.rs"]
mod board;
#[path = "../server/collab.rs"]
mod collab;
#[path = "../server/export.rs"]
mod export;
#[path = "../server/external.rs"]
mod external;
#[path = "../server/identity.rs"]
mod identity;
#[path = "../server/info.rs"]
mod info;
#[path = "../server/join.rs"]
mod join;
#[path = "../server/page_access.rs"]
mod page_access;
#[path = "../server/pages.rs"]
mod pages;
#[path = "../server/passwords.rs"]
mod passwords;
#[path = "../server/progress.rs"]
mod progress;
#[path = "../server/reports.rs"]
mod reports;
#[path = "../server/reviews.rs"]
mod reviews;
#[path = "../server/scim.rs"]
mod scim;
#[path = "../server/session.rs"]
mod session;
#[path = "../server/shell.rs"]
mod shell;
#[path = "../server/work_items.rs"]
mod work_items;

#[tokio::main]
async fn main() -> ExitCode {
    if let Err(error) = serve().await {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

async fn serve() -> Result<(), Box<dyn std::error::Error>> {
    let database_url = env::var("OAMS_RUNTIME_DATABASE_URL")
        .ok()
        .filter(|url| !url.is_empty())
        .or_else(|| env::var("OAMS_DATABASE_URL").ok())
        .ok_or("请设置 OAMS_RUNTIME_DATABASE_URL 或 OAMS_DATABASE_URL")?;
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(Duration::from_secs(2))
        .connect_lazy(&database_url)
        .map_err(|_| "PostgreSQL 连接配置无效")?;
    let address: SocketAddr = env::var("OAMS_RUST_BIND")
        .unwrap_or_else(|_| "127.0.0.1:19080".to_owned())
        .parse()?;
    if !address.ip().is_loopback() {
        return Err("Rust 试验服务只支持本机监听".into());
    }
    if env::args().nth(1).as_deref() == Some("migrate") {
        let mut conn = pool
            .acquire()
            .await
            .map_err(|_| "连不上数据库，无法执行迁移")?;
        sqlx::raw_sql(include_str!("../../migrations/0001_identity_providers.sql"))
            .execute(&mut *conn)
            .await?;
        sqlx::raw_sql(include_str!("../../migrations/0002_local_passwords.sql"))
            .execute(&mut *conn)
            .await?;
        sqlx::raw_sql(include_str!("../../migrations/0003_member_invitations.sql"))
            .execute(&mut *conn)
            .await?;
        sqlx::raw_sql(include_str!("../../migrations/0004_usernames.sql"))
            .execute(&mut *conn)
            .await?;
        sqlx::raw_sql(include_str!("../../migrations/0005_saml_scim.sql"))
            .execute(&mut *conn)
            .await?;
        sqlx::raw_sql(include_str!("../../migrations/0006_saml_signing_slo.sql"))
            .execute(&mut *conn)
            .await?;
        eprintln!("身份提供商迁移已应用");
        return Ok(());
    }
    let listener = tokio::net::TcpListener::bind(address).await?;
    eprintln!("OAMS Rust 正在监听 {}", listener.local_addr()?);
    axum::serve(listener, router(pool)).await?;
    Ok(())
}

fn router(pool: PgPool) -> Router {
    Router::new()
        .merge(session::routes())
        .merge(identity::routes())
        .merge(scim::routes())
        .merge(passwords::routes())
        .merge(join::routes())
        .route(
            "/",
            get(|| async { axum::response::Redirect::to("/departments") }),
        )
        .route(
            "/favicon.ico",
            get(|| async { axum::http::StatusCode::NO_CONTENT }),
        )
        .route("/departments", get(pages::directory))
        // 旧入口兼容：书签和外链不断，能映射的都送到新路由。
        .route("/settings/apps", get(|| async { Redirect::to("/apps") }))
        .route("/interfaces", get(|| async { Redirect::to("/reviews") }))
        .route(
            "/interfaces/board",
            get(|| async { Redirect::to("/board") }),
        )
        .route(
            "/interfaces/{interface_id}",
            get(
                |axum::extract::Path(id): axum::extract::Path<String>| async move {
                    Redirect::to(&format!("/reviews/{id}/preview"))
                },
            ),
        )
        .route(
            "/setup/interfaces",
            get(|| async { Redirect::to("/departments") }),
        )
        .route(
            "/setup/pilot",
            get(|| async { Redirect::to("/admin/members") }),
        )
        .route(
            "/setup/positions",
            get(|| async { Redirect::to("/admin/positions") }),
        )
        .route("/board/body", get(|| async { Redirect::to("/board") }))
        .route("/collab/open", get(|| async { Redirect::to("/collab") }))
        .route("/collab/threads", get(|| async { Redirect::to("/collab") }))
        .route(
            "/images/{file}",
            get(
                |axum::extract::Path(file): axum::extract::Path<String>| async move {
                    Redirect::to(&format!("/files/{file}"))
                },
            ),
        )
        .route(
            "/departments/{org}",
            get(
                |axum::extract::Path(_): axum::extract::Path<String>| async {
                    Redirect::to("/departments")
                },
            ),
        )
        .route(
            "/activities/{activity_id}",
            get(
                |axum::extract::Path(id): axum::extract::Path<String>| async move {
                    Redirect::to(&format!("/activities/{id}/view"))
                },
            ),
        )
        .route(
            "/activities/{activity_id}/host",
            get(
                |axum::extract::Path(id): axum::extract::Path<String>| async move {
                    Redirect::to(&format!("/activities/{id}/view"))
                },
            ),
        )
        .route("/pages/{org_code}/{slug}", get(pages::by_slug))
        .route("/v1/pages", get(pages::api_department_pages))
        .route("/v1/me", get(pages::api_me))
        .route("/v1/work-items", get(work_items::list))
        .route(
            "/v1/members",
            get(admin::api_members).post(api_admin::create_member),
        )
        .route("/v1/audit-events", get(admin::api_audit_events))
        .route(
            "/v1/positions",
            get(admin::api_positions).post(api_admin::create_position),
        )
        .route(
            "/v1/assignments",
            get(admin::api_assignments).post(api_admin::create_assignment),
        )
        .route(
            "/v1/grants",
            get(admin::api_grants).post(api_admin::create_grant),
        )
        .route(
            "/v1/grants/{grant_id}/revoke",
            axum::routing::post(api_admin::revoke_grant),
        )
        .route(
            "/v1/org-units",
            get(admin::api_org_units).post(api_admin::create_org_unit),
        )
        .route("/v1/apps", get(admin::api_apps))
        .route(
            "/v1/apps/{app_id}/status",
            axum::routing::post(api_admin::app_status),
        )
        .route(
            "/v1/work-items/{work_item_id}",
            axum::routing::patch(api_admin::update_work_item),
        )
        .route(
            "/v1/positions/{position_id}/config-versions",
            get(api_admin::list_position_config_versions)
                .post(api_admin::create_position_config_version),
        )
        .route(
            "/v1/position-config-versions/{version_id}/approve",
            axum::routing::post(api_admin::approve_position_config_version),
        )
        .route(
            "/v1/members/{member_id}/status",
            axum::routing::patch(admin::api_member_status),
        )
        .route(
            "/v1/assignments/{assignment_id}/end",
            axum::routing::post(admin::api_end_assignment),
        )
        .route(
            "/v1/work-items/{id}/reports",
            get(work_items::reports).post(work_items::submit_report),
        )
        .route(
            "/v1/reports/{report_id}/retract",
            axum::routing::post(work_items::retract_report),
        )
        .route("/v1/interfaces/{id}", get(pages::api_definition))
        .route(
            "/v1/interfaces",
            axum::routing::post(reviews::api_create_interface),
        )
        .route(
            "/v1/interfaces/{id}/submit",
            axum::routing::post(reviews::api_submit_interface),
        )
        .route(
            "/v1/interfaces/{id}/review",
            axum::routing::post(reviews::api_review_interface),
        )
        .route("/v1/interfaces/{id}/entries", get(pages::api_entries))
        .route(
            "/v1/interfaces/{id}/queries/{module_key}",
            axum::routing::post(pages::api_declared_query),
        )
        .route(
            "/v1/interfaces/{id}/entries",
            axum::routing::post(pages::api_create_entry),
        )
        .route(
            "/v1/interfaces/{id}/entries/{entry}",
            axum::routing::patch(pages::api_edit_entry),
        )
        .route(
            "/api/apps/codes",
            axum::routing::post(apps::api_create_code),
        )
        .route(
            "/api/apps/token",
            axum::routing::post(apps::api_exchange_token),
        )
        .route(
            "/api/apps/authorizations/{id}/revoke",
            axum::routing::post(apps::api_revoke),
        )
        .route("/connect/{code}", get(apps::connect_page))
        .route(
            "/connect/{code}",
            axum::routing::post(apps::connect_approve),
        )
        .route("/apps", get(apps::apps_page))
        .route("/apps/connect", axum::routing::post(apps::apps_connect))
        .route("/apps/{id}/revoke", axum::routing::post(apps::web_revoke))
        .route(
            "/v1/interfaces/{id}/entries/{entry}/actions",
            axum::routing::post(pages::api_entry_action),
        )
        .route(
            "/departments/{org}/{page}/entries/{entry}/transition",
            axum::routing::post(pages::entry_transition),
        )
        .route(
            "/departments/{org}/{page}/entries/{entry}/retract",
            axum::routing::post(pages::entry_retract),
        )
        .route(
            "/departments/{org}/{page}/entries/{entry}/link",
            axum::routing::post(pages::entry_link),
        )
        .route(
            "/departments/{org}/{page}/entries/{entry}/edit",
            get(pages::entry_edit_form).post(pages::entry_edit_submit),
        )
        .route(
            "/v1/interfaces/{id}/entries/{entry}/files",
            axum::routing::post(pages::api_attach_file)
                .layer(axum::extract::DefaultBodyLimit::max(11 * 1024 * 1024)),
        )
        .route(
            "/static/oams-modules.css",
            get(|| async {
                (
                    [(axum::http::header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../../../app/oams/static/oams-modules.css"),
                )
            }),
        )
        .route(
            "/static/oams-collab.css",
            get(|| async {
                (
                    [(axum::http::header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../../../app/oams/static/oams-collab.css"),
                )
            }),
        )
        .route(
            "/static/vendor/htmx.min.js",
            get(|| async {
                (
                    [(
                        axum::http::header::CONTENT_TYPE,
                        "text/javascript; charset=utf-8",
                    )],
                    include_str!("../../../app/oams/static/vendor/htmx.min.js"),
                )
            }),
        )
        .route(
            "/static/oams-roster.css",
            get(|| async {
                (
                    [(axum::http::header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../../../app/oams/static/oams-roster.css"),
                )
            }),
        )
        .route(
            "/static/brand/logo.png",
            get(|| async {
                (
                    [(axum::http::header::CONTENT_TYPE, "image/png")],
                    include_bytes!("../../../app/oams/static/brand/logo.png").as_slice(),
                )
            }),
        )
        .route(
            "/static/brand/logo-login.png",
            get(|| async {
                (
                    [(axum::http::header::CONTENT_TYPE, "image/png")],
                    include_bytes!("../../../app/oams/static/brand/logo-login.png").as_slice(),
                )
            }),
        )
        .route(
            "/static/wh-popover.js",
            get(|| async {
                (
                    [(
                        axum::http::header::CONTENT_TYPE,
                        "text/javascript; charset=utf-8",
                    )],
                    include_str!("../../../app/oams/static/wh-popover.js"),
                )
            }),
        )
        .route(
            "/static/wh-select.js",
            get(|| async {
                (
                    [(
                        axum::http::header::CONTENT_TYPE,
                        "text/javascript; charset=utf-8",
                    )],
                    include_str!("../../../app/oams/static/wh-select.js"),
                )
            }),
        )
        .route(
            "/static/oams-table.js",
            get(|| async {
                (
                    [(
                        axum::http::header::CONTENT_TYPE,
                        "text/javascript; charset=utf-8",
                    )],
                    include_str!("../../../app/oams/static/oams-table.js"),
                )
            }),
        )
        .route(
            "/static/oams-shell.css",
            get(|| async {
                (
                    [(axum::http::header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../../static/oams-shell.css"),
                )
            }),
        )
        .route(
            "/activities",
            get(activities::list).post(activities::create),
        )
        .route("/activities/{activity_id}/view", get(activities::detail))
        .route(
            "/activities/{activity_id}/items",
            axum::routing::post(activities::add_item),
        )
        .route(
            "/activities/{activity_id}/vote",
            axum::routing::post(activities::vote),
        )
        .route(
            "/activities/{activity_id}/start",
            axum::routing::post(activities::start),
        )
        .route(
            "/activities/{activity_id}/end",
            axum::routing::post(activities::end),
        )
        .route(
            "/activities/{activity_id}/resume",
            axum::routing::post(activities::resume),
        )
        .route(
            "/activities/{activity_id}/switch",
            axum::routing::post(activities::switch_item),
        )
        .route(
            "/activities/{activity_id}/people",
            axum::routing::post(activities::people_change),
        )
        .route(
            "/activities/{activity_id}/items/{item_id}/move",
            axum::routing::post(activities::item_move),
        )
        .route(
            "/activities/{activity_id}/items/{item_id}/delete",
            axum::routing::post(activities::item_delete),
        )
        .route(
            "/admin/invitations",
            get(admin::invitations_page).post(admin::invitations_create),
        )
        .route(
            "/admin/invitations/{id}/revoke",
            axum::routing::post(admin::invitation_revoke),
        )
        .route("/setup", get(admin::setup_page))
        .route(
            "/setup/icons/{org}",
            get(admin::org_icon_page).post(admin::org_icon_save),
        )
        .route("/setup/org-units", axum::routing::post(admin::org_create))
        .route(
            "/admin/members/{member_id}/token",
            axum::routing::post(admin::member_token),
        )
        .route(
            "/admin/members/token",
            axum::routing::post(admin::member_token_form),
        )
        .route(
            "/settings/apps/{app_id}/status",
            axum::routing::post(admin::app_status),
        )
        .route(
            "/progress/work-items",
            get(admin::work_items_list).post(admin::work_items_create),
        )
        .route(
            "/admin/work-items",
            get(|| async { axum::response::Redirect::to("/progress/work-items") }),
        )
        .route(
            "/admin/positions",
            get(admin::positions_list).post(admin::positions_create),
        )
        .route(
            "/admin/grants",
            get(admin::grants_list).post(admin::grants_create),
        )
        .route(
            "/admin/grants/{grant_id}/revoke",
            axum::routing::post(admin::grant_revoke),
        )
        .route(
            "/admin/members",
            get(admin::members_list).post(admin::members_create),
        )
        .route(
            "/admin/members/status",
            axum::routing::post(admin::member_status_form),
        )
        .route(
            "/admin/members/assignment/end",
            axum::routing::post(admin::end_assignment_form),
        )
        .route(
            "/admin/assignments",
            axum::routing::post(admin::assignments_create),
        )
        .route("/admin/audit", get(admin::audit_list))
        .route("/settings", get(admin::settings))
        .route("/board", get(board::board))
        .route("/roster", get(info::roster))
        .route("/settings/help", get(info::help))
        .route("/connect-guide", get(info::guide))
        .route("/progress", get(progress::center))
        .route("/progress/{org}", get(progress::detail))
        .route("/reports", get(reports::page))
        .route("/reports/{item}", axum::routing::post(reports::submit))
        .route(
            "/departments/{org}/pages/{slug}/export",
            get(export::download),
        )
        .route(
            "/departments/{org}/new",
            get(reviews::new_draft_form).post(reviews::create_draft),
        )
        .route("/departments/{org}/{page}/draft", get(reviews::draft_page))
        .route("/reviews", get(reviews::queue))
        .route("/reviews/decided", get(reviews::decided))
        .route("/reviews/settings", get(page_access::list))
        .route(
            "/reviews/settings/{org}/{slug}/access",
            get(page_access::dialog).post(page_access::save),
        )
        .route("/reviews/{page}/preview", get(reviews::preview))
        .route("/v1/collab/threads", get(collab::api_threads))
        .route("/collab", get(collab::browser_threads))
        .route("/collab/side", get(collab::browser_side))
        .route("/collab/unread.json", get(collab::unread_total))
        .route(
            "/collab/start/{kind}/{id}",
            get(collab::browser_start).post(collab::browser_first_message),
        )
        .route(
            "/collab/threads/{thread}",
            get(collab::browser_thread)
                .post(collab::browser_send)
                .layer(axum::extract::DefaultBodyLimit::max(5_300_000)),
        )
        .route("/collab/images/{file}", get(collab::legacy_image))
        .route(
            "/v1/collab/messages",
            axum::routing::post(collab::api_send_target)
                .layer(axum::extract::DefaultBodyLimit::max(7_100_000)),
        )
        .route(
            "/v1/collab/threads/{thread}/messages",
            get(collab::api_messages)
                .post(collab::api_send)
                .layer(axum::extract::DefaultBodyLimit::max(7_100_000)),
        )
        .route(
            "/experimental/collab/{kind}/{thread}/images/{file}",
            get(collab::image),
        )
        .route(
            "/experimental/ai/collab/{kind}/{thread}/images/{file}",
            get(collab::ai_image),
        )
        .route(
            "/experimental/ai/collab/{kind}/{thread}/messages",
            get(collab::ai_messages)
                .post(collab::ai_send)
                .layer(axum::extract::DefaultBodyLimit::max(7_100_000)),
        )
        .route(
            "/experimental/collab/{kind}/{thread}/messages",
            get(collab::messages)
                .post(collab::send)
                .layer(axum::extract::DefaultBodyLimit::max(5_300_000)),
        )
        .route(
            "/reviews/{page}/reject",
            axum::routing::post(reviews::reject),
        )
        .route(
            "/reviews/{page}/approve",
            axum::routing::post(reviews::approve_browser),
        )
        .route(
            "/departments/{org}/{page}",
            get(pages::published).post(pages::submit),
        )
        .route(
            "/departments/{org}/{page}/entries/{entry}/files",
            axum::routing::post(pages::browser_attach_file)
                .layer(axum::extract::DefaultBodyLimit::max(11 * 1024 * 1024)),
        )
        .route("/files/{file}", get(pages::download_file))
        .route(
            "/departments/{org}/{page}/submit-review",
            axum::routing::post(reviews::submit_review),
        )
        .route(
            "/departments/{org}/{page}/withdraw-review",
            axum::routing::post(reviews::withdraw_review),
        )
        .route(
            "/health/live",
            get(|| async { Json(json!({"status": "ok"})) }),
        )
        .route("/health/ready", get(ready))
        .with_state(pool)
}

async fn ready(State(pool): State<PgPool>) -> (StatusCode, Json<Value>) {
    let query = sqlx::query("SELECT 1").execute(&pool);
    if matches!(
        tokio::time::timeout(Duration::from_secs(2), query).await,
        Ok(Ok(_))
    ) {
        return (
            StatusCode::OK,
            Json(json!({"status": "ready", "database": "connected"})),
        );
    }
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"status": "unavailable", "database": "unreachable"})),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn readiness_fails_when_postgres_is_unavailable() {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let port = socket.local_addr().unwrap().port();
        let pool = PgPoolOptions::new()
            .connect_lazy(&format!("postgresql://unused@127.0.0.1:{port}/oams"))
            .unwrap();
        let (status, Json(body)) = ready(State(pool)).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            body,
            json!({"status": "unavailable", "database": "unreachable"})
        );
    }
}
