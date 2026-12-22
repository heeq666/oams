use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use serde_json::{Value, json};
use sqlx::postgres::{PgPool, PgPoolOptions};
use std::{env, net::SocketAddr, process::ExitCode, time::Duration};

#[path = "../server/activities.rs"]
mod activities;
#[path = "../server/admin.rs"]
mod admin;
#[path = "../server/announcements.rs"]
mod announcements;
#[path = "../server/api_admin.rs"]
mod api_admin;
#[path = "../server/apps.rs"]
mod apps;
#[path = "../server/board.rs"]
mod board;
#[path = "../server/collab.rs"]
mod collab;
#[path = "../server/embed.rs"]
mod embed;
#[path = "../server/export.rs"]
mod export;
#[path = "../server/external.rs"]
mod external;
#[path = "../server/external_admin.rs"]
mod external_admin;
#[path = "../server/identity.rs"]
mod identity;
#[path = "../server/info.rs"]
mod info;
#[path = "../server/init.rs"]
mod init;
#[path = "../server/join.rs"]
mod join;
#[path = "../server/launchpad.rs"]
mod launchpad;
#[path = "../server/migrations.rs"]
mod migrations;
#[path = "../server/org_sync.rs"]
mod org_sync;
#[path = "../server/page_access.rs"]
mod page_access;
#[path = "../server/pages.rs"]
mod pages;
#[path = "../server/passwords.rs"]
mod passwords;
#[path = "../server/people.rs"]
mod people;
#[path = "../server/progress.rs"]
mod progress;
#[path = "../server/release.rs"]
mod release;
#[path = "../server/reports.rs"]
mod reports;
#[path = "../server/reviews.rs"]
mod reviews;
#[path = "../server/runner.rs"]
mod runner;
#[path = "../server/schedule.rs"]
mod schedule;
#[path = "../server/scim.rs"]
mod scim;
#[path = "../server/service.rs"]
mod service;
#[path = "../server/session.rs"]
mod session;
#[path = "../server/shell.rs"]
mod shell;
#[path = "../server/supervise.rs"]
mod supervise;
#[path = "../server/systems.rs"]
mod systems;
#[path = "../server/systems_stage.rs"]
mod systems_stage;
#[path = "../server/systems_ui.rs"]
mod systems_ui;
#[path = "../server/updates.rs"]
mod updates;
#[path = "../server/work_items.rs"]
mod work_items;

#[tokio::main]
async fn main() -> ExitCode {
    // 监督进程不碰数据库，也不起 HTTP 服务；它只是替托管系统持有 Job 句柄。
    let words: Vec<String> = env::args().skip(1).collect();
    if words.first().map(String::as_str) == Some("supervise") {
        std::process::exit(supervise::run_cli(&words[1..]));
    }
    if let Err(error) = serve().await {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

async fn serve() -> Result<(), Box<dyn std::error::Error>> {
    // 清单校验不碰数据库，放在取连接之前。
    if env::args().nth(1).as_deref() == Some("system")
        && env::args().nth(2).as_deref() == Some("check")
    {
        let args: Vec<String> = env::args().skip(3).collect();
        return systems::check_cli(&args).map_err(Into::into);
    }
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
    if env::args().nth(1).as_deref() == Some("system") {
        let args: Vec<String> = env::args().skip(3).collect();
        return match env::args().nth(2).as_deref() {
            Some("register") => systems::register_cli(&pool, &args).await,
            Some("install") => systems::install_cli(&pool, &args).await,
            Some("deploy") => runner::deploy_cli(&pool, &args).await,
            Some("start") => runner::start_cli(&pool, &args).await,
            Some("stop") => runner::stop_cli(&pool, &args).await,
            Some("uninstall") => runner::uninstall_cli(&pool, &args).await,
            Some("status") => runner::status_cli(&pool, &args).await,
            Some("logs") => runner::logs_cli(&pool, &args).await,
            Some("rollback") => runner::rollback_cli(&pool, &args).await,
            Some("backup") => runner::backup_cli(&pool, &args).await,
            _ => Err(
                "用法：oams-server system <check|register|install|deploy|start|stop|uninstall|status|logs|rollback|backup> ..."
                    .into(),
            ),
        };
    }
    let address: SocketAddr = env::var("OAMS_RUST_BIND")
        .unwrap_or_else(|_| "127.0.0.1:19080".to_owned())
        .parse()?;
    if !address.ip().is_loopback() {
        return Err("Rust 试验服务只支持本机监听".into());
    }
    if env::args().nth(1).as_deref() == Some("migrate") {
        let applied = migrations::apply(&pool).await?;
        if applied == 0 {
            eprintln!("数据库已是最新，没有待执行的迁移");
        } else {
            eprintln!("已应用 {applied} 条迁移");
        }
        return Ok(());
    }
    // 站内更新只换程序、不跑迁移；每次启动先补齐，新页面才不会因缺表报错。
    match migrations::apply(&pool).await {
        Ok(0) => {}
        Ok(applied) => eprintln!("启动迁移：已应用 {applied} 条"),
        Err(message) => eprintln!("启动迁移失败：{message}"),
    }
    if env::args().nth(1).as_deref() == Some("bootstrap-admin") {
        bootstrap_admin(&pool, env::args().skip(2).collect()).await?;
        return Ok(());
    }
    // 版本收尾：上次更新中断的记录、当前版本的系统公告，都在这时补齐。
    release::reconcile(&pool).await;
    announcements::ensure_system(&pool).await;
    schedule::spawn(pool.clone());
    org_sync::spawn(pool.clone());
    let listener = tokio::net::TcpListener::bind(address).await?;
    eprintln!("OAMS Rust 正在监听 {}", listener.local_addr()?);
    axum::serve(listener, router(pool)).await?;
    Ok(())
}

/// 初始化第一位系统管理员：账号默认 admin，打印一次性初始密码，首次登录强制改密。
/// `--adopt` 用于早期只有 ADMIN001、还没设过密码的库，把那位管理员接管成新账号。
async fn bootstrap_admin(
    pool: &PgPool,
    args: Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut username = "admin".to_owned();
    let mut name = "系统管理员".to_owned();
    let mut org_code = "COMPANY".to_owned();
    let mut org_name = "公司".to_owned();
    let mut password: Option<String> = None;
    let mut adopt = false;
    let mut iter = args.into_iter();
    while let Some(flag) = iter.next() {
        match flag.as_str() {
            "--username" => username = iter.next().ok_or("--username 需要一个值")?,
            "--name" => name = iter.next().ok_or("--name 需要一个值")?,
            "--org-code" => org_code = iter.next().ok_or("--org-code 需要一个值")?,
            "--org-name" => org_name = iter.next().ok_or("--org-name 需要一个值")?,
            "--password" => password = Some(iter.next().ok_or("--password 需要一个值")?),
            "--adopt" => adopt = true,
            other => return Err(format!("未知选项 {other}").into()),
        }
    }
    if username.trim().is_empty() {
        return Err("账号不能为空".into());
    }
    let password = match password {
        Some(value) if passwords::valid(&value) => value,
        Some(_) => return Err("初始密码至少 8 个字符".into()),
        None => passwords::random_password(),
    };
    let hashed = passwords::hash(&password).map_err(|_| "无法生成密码摘要")?;

    let existing: Option<(String, bool, Option<String>)> = sqlx::query_as(
        "SELECT m.member_id::text, m.password_hash IS NOT NULL, m.username
           FROM oams.workforce_members m
           JOIN oams.position_assignments a
             ON a.member_id = m.member_id AND a.status = 'active'
           JOIN oams.permission_grants g
             ON g.subject_type = 'position' AND g.position_id = a.position_id
          WHERE g.resource = 'workforce.grants' AND g.action = 'manage'
            AND g.scope_type = 'all' AND g.revoked_at IS NULL
          LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;
    if let Some((member, has_password, current_username)) = existing {
        if !adopt {
            return Err(
                "已有系统管理员，拒绝重复初始化；早期库可用 --adopt 接管还没设密码的管理员".into(),
            );
        }
        if has_password {
            return Err("现有管理员已经设过密码，不能用 --adopt 覆盖".into());
        }
        sqlx::query(
            "UPDATE oams.workforce_members
                SET username = $2, employee_code = $2, password_hash = $3,
                    password_updated_at = now(), must_change_password = true, updated_at = now()
              WHERE member_id = $1::text::uuid",
        )
        .bind(&member)
        .bind(&username)
        .bind(&hashed)
        .execute(pool)
        .await?;
        let reason = format!(
            "初始化接管：{current_username} 改为 {username}，首次登录必须设置密码",
            current_username = current_username.unwrap_or_default(),
        );
        sqlx::query(
            "INSERT INTO oams.workforce_audit_events
                (actor_member_id, event_type, subject_type, subject_id, reason)
             VALUES ($1::text::uuid, 'system.bootstrapped', 'member', $1::text::uuid, $2)",
        )
        .bind(&member)
        .bind(&reason)
        .execute(pool)
        .await?;
        println!("已接管现有管理员：{username}");
        print_initial_password(&username, &password);
        return Ok(());
    }

    let mut tx = pool.begin().await?;
    let org: String = sqlx::query_scalar(
        "INSERT INTO oams.org_units (org_code, name, unit_type)
         VALUES ($1, $2, 'company') RETURNING org_unit_id::text",
    )
    .bind(&org_code)
    .bind(&org_name)
    .fetch_one(&mut *tx)
    .await?;
    let member: String = sqlx::query_scalar(
        "INSERT INTO oams.workforce_members
            (employee_code, username, display_name, employment_status,
             password_hash, password_updated_at, must_change_password)
         VALUES ($1, $1, $2, 'active', $3, now(), true)
         RETURNING member_id::text",
    )
    .bind(&username)
    .bind(&name)
    .bind(&hashed)
    .fetch_one(&mut *tx)
    .await?;
    let position: String = sqlx::query_scalar(
        "INSERT INTO oams.positions (position_code, title, org_unit_id)
         VALUES ('SYSADMIN', 'System Administrator', $1::text::uuid)
         RETURNING position_id::text",
    )
    .bind(&org)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO oams.position_assignments
            (member_id, position_id, assignment_type, status, starts_at, reason)
         VALUES ($1::text::uuid, $2::text::uuid, 'primary', 'active', now(), 'initial system bootstrap')",
    )
    .bind(&member)
    .bind(&position)
    .execute(&mut *tx)
    .await?;
    for (resource, action) in [
        ("workforce.org_units", "read"),
        ("workforce.org_units", "manage"),
        ("workforce.members", "read"),
        ("workforce.members", "manage"),
        ("workforce.positions", "read"),
        ("workforce.positions", "manage"),
        ("workforce.assignments", "read"),
        ("workforce.assignments", "manage"),
        ("workforce.grants", "read"),
        ("workforce.grants", "manage"),
        ("workforce.work_items", "read"),
        ("workforce.work_items", "manage"),
        ("workforce.reports", "read"),
        ("workforce.reports", "submit"),
        ("workforce.interfaces", "read"),
        ("workforce.interfaces", "review"),
        ("workforce.interfaces", "review_company"),
        ("workforce.audit", "read"),
    ] {
        sqlx::query(
            "INSERT INTO oams.permission_grants
                (subject_type, position_id, resource, action, scope_type, effect, valid_from, reason)
             VALUES ('position', $1::text::uuid, $2, $3, 'all', 'allow', now(), 'initial system bootstrap')",
        )
        .bind(&position)
        .bind(resource)
        .bind(action)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
         VALUES ($1::text::uuid, 'system.bootstrapped', 'member', $1::text::uuid,
                 '初始化了第一位管理员', $2)",
    )
    .bind(&member)
    .bind(json!({"position_id": position, "org_unit_id": org}))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    println!("已创建系统管理员：{username}");
    print_initial_password(&username, &password);
    Ok(())
}

fn print_initial_password(username: &str, password: &str) {
    println!("账号：{username}");
    println!("初始密码：{password}");
    println!("这串初始密码只显示这一次；首次登录会要求设置你自己的新密码。");
}

fn router(pool: PgPool) -> Router {
    Router::new()
        .merge(session::routes())
        .merge(init::routes())
        .merge(identity::routes())
        .merge(scim::routes())
        .merge(org_sync::routes())
        .merge(passwords::routes())
        .merge(join::routes())
        .merge(embed::routes())
        .merge(announcements::routes())
        .merge(updates::routes())
        .route(
            "/system/run-schedule",
            axum::routing::post(schedule::run_once),
        )
        .route("/", get(pages::home))
        .route("/me", get(launchpad::page))
        .route("/me/layout", axum::routing::post(launchpad::save_layout))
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
        .route("/departments/{org}", get(pages::department_entry))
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
        .route(
            "/v1/interfaces/{id}",
            get(pages::api_definition).delete(reviews::api_delete_interface),
        )
        .route(
            "/v1/interfaces/{id}/revisions",
            axum::routing::post(reviews::api_revise_interface),
        )
        .route(
            "/v1/interfaces/{id}/withdraw",
            axum::routing::post(reviews::api_withdraw_interface),
        )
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
                    include_str!("../../static/oams-modules.css"),
                )
            }),
        )
        .route(
            "/static/oams-collab.css",
            get(|| async {
                (
                    [(axum::http::header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../../static/oams-collab.css"),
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
                    include_str!("../../static/vendor/htmx.min.js"),
                )
            }),
        )
        .route(
            "/static/oams-roster.css",
            get(|| async {
                (
                    [(axum::http::header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../../static/oams-roster.css"),
                )
            }),
        )
        .route(
            "/static/brand/logo.png",
            get(|| async {
                (
                    [(axum::http::header::CONTENT_TYPE, "image/png")],
                    include_bytes!("../../static/brand/logo.png").as_slice(),
                )
            }),
        )
        .route(
            "/static/brand/logo-login.png",
            get(|| async {
                (
                    [(axum::http::header::CONTENT_TYPE, "image/png")],
                    include_bytes!("../../static/brand/logo-login.png").as_slice(),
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
                    include_str!("../../static/wh-popover.js"),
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
                    include_str!("../../static/wh-select.js"),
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
                    include_str!("../../static/oams-table.js"),
                )
            }),
        )
        .route(
            "/static/oams-admin.js",
            get(|| async {
                (
                    [(
                        axum::http::header::CONTENT_TYPE,
                        "text/javascript; charset=utf-8",
                    )],
                    include_str!("../../static/oams-admin.js"),
                )
            }),
        )
        .route(
            "/static/oams-launchpad.js",
            get(|| async {
                (
                    [(
                        axum::http::header::CONTENT_TYPE,
                        "text/javascript; charset=utf-8",
                    )],
                    include_str!("../../static/oams-launchpad.js"),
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
            "/static/oams-embed-sdk.js",
            get(|| async {
                (
                    [(
                        axum::http::header::CONTENT_TYPE,
                        "text/javascript; charset=utf-8",
                    )],
                    include_str!("../../static/oams-embed-sdk.js"),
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
        .route("/systems", get(systems_ui::list))
        .route(
            "/systems/install",
            get(systems_ui::install_page)
                .post(systems_ui::install_submit)
                .layer(axum::extract::DefaultBodyLimit::max(
                    systems_ui::INSTALL_MAX_BYTES,
                )),
        )
        .route(
            "/systems/install/staged/{staged}",
            get(systems_ui::install_staged_page),
        )
        .route(
            "/systems/install/staged/{staged}/deploy",
            axum::routing::post(systems_ui::install_deploy),
        )
        .route(
            "/systems/install/staged/{staged}/discard",
            axum::routing::post(systems_ui::install_discard),
        )
        .route("/systems/{key}", get(systems_ui::detail))
        .route(
            "/systems/{key}/start",
            axum::routing::post(systems_ui::start),
        )
        .route("/systems/{key}/stop", axum::routing::post(systems_ui::stop))
        .route(
            "/systems/{key}/uninstall",
            axum::routing::post(systems_ui::uninstall),
        )
        .route(
            "/systems/{key}/rollback",
            axum::routing::post(systems_ui::rollback),
        )
        .route(
            "/systems/{key}/backup",
            axum::routing::post(systems_ui::backup),
        )
        .route(
            "/systems/{key}/version",
            axum::routing::post(systems_ui::switch_version),
        )
        .route(
            "/systems/{key}/department",
            axum::routing::post(systems_ui::switch_department),
        )
        .route(
            "/systems/{key}/backups/{file}",
            get(systems_ui::download_backup),
        )
        .route("/board", get(board::board))
        .route("/roster", get(info::roster))
        .route("/settings/help", get(info::help))
        .route(
            "/settings/external",
            get(external_admin::page).post(external_admin::save),
        )
        .route(
            "/settings/external/status",
            axum::routing::post(external_admin::status),
        )
        .route(
            "/settings/external/delete",
            axum::routing::post(external_admin::delete),
        )
        .route("/connect-guide", get(info::guide))
        .route("/connect-guide.json", get(info::guide_json))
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
        .route(
            "/departments/{org}/{page}/views",
            axum::routing::post(pages::save_view),
        )
        .route(
            "/departments/{org}/{page}/archive-draft",
            axum::routing::post(reviews::archive_draft),
        )
        .route("/reviews", get(reviews::queue))
        .route("/reviews/decided", get(reviews::decided))
        .route("/reviews/settings", get(page_access::list))
        .route(
            "/reviews/settings/company-review",
            axum::routing::post(page_access::save_company_review),
        )
        .route(
            "/reviews/settings/department-defaults",
            axum::routing::post(page_access::save_department_defaults),
        )
        .route(
            "/reviews/settings/{org}/{slug}/access",
            get(page_access::dialog).post(page_access::save),
        )
        .route(
            "/reviews/settings/{org}/{slug}/access/reset",
            axum::routing::post(page_access::reset_department_access),
        )
        .route("/reviews/{page}/preview", get(reviews::preview))
        .route("/reviews/{page}/thumb", get(reviews::thumb))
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
        .layer(axum::middleware::from_fn_with_state(
            pool.clone(),
            enforce_first_login_password,
        ))
        .layer(axum::middleware::from_fn_with_state(
            pool.clone(),
            enforce_initialized,
        ))
        .with_state(pool)
}

/// 库里还没有系统管理员时，任何入口都先带到首次启动初始化页。
async fn enforce_initialized(
    State(pool): State<PgPool>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let path = request.uri().path();
    let exempt = path == "/init" || path.starts_with("/static/") || path.starts_with("/health/");
    if !exempt && !init::initialized(&pool).await {
        return Redirect::to("/init").into_response();
    }
    next.run(request).await
}

/// 首次登录必须先设自己的密码：在拿到会话后、进入任何页面前拦到改密页。
async fn enforce_first_login_password(
    State(pool): State<PgPool>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let path = request.uri().path();
    let exempt = path == "/account/password"
        || path == "/logout"
        || path.starts_with("/static/")
        || path.starts_with("/health/");
    if !exempt
        && let Some(token) = session::cookie(request.headers())
        && session::password_change_required(&pool, token).await
    {
        return session::private(Redirect::to("/account/password?first=1"));
    }
    next.run(request).await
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
