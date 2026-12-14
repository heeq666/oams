//! 系统托管管理页：看版本、部门安装、运行状态、日志，并做启停、回滚、备份、卸载。
//!
//! 安装与升级仍走命令行（要读清单和程序包），网页只做已经落地之后的运维动作。
//! 只有公司管理员能进：托管系统是公司级资源，不是某个部门自己的页面。

use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use sqlx::{PgPool, Row};

use super::admin::{admin, denied, login_redirect};
use super::pages::{csrf, escape_text};
use super::runner;
use super::session::{cookie, private};

const SYSTEMS_FORM: &[u8] = b"oams:systems-page:v1";

#[derive(Deserialize, Default)]
pub(super) struct Notice {
    notice: Option<String>,
    error: Option<String>,
}

fn flash(query: &Notice) -> String {
    let mut out = String::new();
    if let Some(notice) = &query.notice {
        out.push_str(&format!(
            "<div class=\"flash\">{}</div>",
            escape_text(notice)
        ));
    }
    if let Some(error) = &query.error {
        out.push_str(&format!(
            "<div class=\"flash error\">{}</div>",
            escape_text(error)
        ));
    }
    out
}

fn status_pill(status: &str) -> String {
    let (class, label) = match status {
        "running" => ("success", "运行中"),
        "pending" => ("warning", "启动中"),
        "failed" => ("danger", "失败"),
        "stopped" => ("neutral", "已停止"),
        "none" => ("neutral", "未部署"),
        "active" => ("success", "启用"),
        "suspended" => ("warning", "停用"),
        "archived" => ("neutral", "归档"),
        other => ("neutral", other),
    };
    format!("<span class=\"pill {class}\">{}</span>", escape_text(label))
}

fn tabs(current: &str) -> Vec<(String, String, bool)> {
    vec![(
        "/systems".to_owned(),
        "系统列表".to_owned(),
        current == "/systems",
    )]
}

fn action_form(key: &str, token: &str, action: &str, label: &str, class: &str) -> String {
    format!(
        "<form method=\"post\" action=\"/systems/{}/{action}\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><button type=\"submit\" class=\"{class}\">{label}</button></form>",
        escape_text(key),
        escape_text(&csrf(token, SYSTEMS_FORM)),
    )
}

fn human_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    }
}

pub(super) async fn list(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = cookie(&headers) else {
        return login_redirect("/systems");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/systems");
    };
    if !admin.company {
        return denied("系统托管需要公司管理员权限。");
    }
    let rows = sqlx::query(
        "SELECT s.system_key, s.name, s.vendor, s.description, s.status AS system_status,
                COALESCE(d.status, 'none') AS deployment_status,
                v.version, d.runtime_kind, d.port, d.last_error,
                (SELECT count(*) FROM oams.system_versions sv
                  WHERE sv.system_id = s.system_id) AS versions,
                (SELECT string_agg(o.org_code, ', ' ORDER BY o.org_code)
                   FROM oams.system_installations i
                   JOIN oams.org_units o USING (org_unit_id)
                  WHERE i.system_id = s.system_id AND i.status = 'active') AS departments
           FROM oams.systems s
           LEFT JOIN oams.system_deployments d USING (system_id)
           LEFT JOIN oams.system_versions v ON v.system_version_id = d.system_version_id
          ORDER BY s.name",
    )
    .fetch_all(&pool)
    .await;
    let rows = match rows {
        Ok(rows) => rows,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let mut body = String::new();
    for row in &rows {
        let key: String = row.get("system_key");
        let name: String = row.get("name");
        let vendor: String = row.get("vendor");
        let deployment: String = row.get("deployment_status");
        let version: Option<String> = row.get("version");
        let port: Option<i32> = row.get("port");
        let departments: Option<String> = row.get("departments");
        let versions: i64 = row.get("versions");
        body.push_str(&format!(
            "<tr><td><a class=\"link\" href=\"/systems/{key_url}\">{name}</a><div class=\"meta\">{key} · {vendor}</div></td><td>{departments}</td><td>{versions}</td><td>{version}</td><td>{state}</td><td>{port}</td></tr>",
            key_url = escape_text(&key),
            name = escape_text(&name),
            key = escape_text(&key),
            vendor = escape_text(&vendor),
            departments = escape_text(departments.as_deref().unwrap_or("无")),
            versions = versions,
            version = escape_text(version.as_deref().unwrap_or("未部署")),
            state = status_pill(&deployment),
            port = port.map(|port| port.to_string()).unwrap_or_else(|| "无".to_owned()),
        ));
    }
    if body.is_empty() {
        body.push_str(
            "<tr><td colspan=\"6\" class=\"meta\">还没有登记的系统。先用命令行安装：<code>oams-server system deploy &lt;oams-system.json&gt; --as &lt;账号&gt;</code>。</td></tr>",
        );
    }
    let content = format!(
        "<div class=\"pagehead\"><div><h1>系统托管</h1><p class=\"sub\">在 OAMS 里运行、打开、备份内部系统。安装与升级用命令行 <code>oams-server system deploy</code>。</p></div></div><div class=\"card\"><table class=\"wh-table\"><thead><tr><th>系统</th><th>归属部门</th><th>版本数</th><th>当前版本</th><th>运行状态</th><th>端口</th></tr></thead><tbody>{body}</tbody></table></div>"
    );
    let caps = super::shell::caps(&pool, token).await;
    private(Html(super::shell::page_caps(
        "系统托管",
        &super::shell::rails("/systems"),
        &tabs("/systems"),
        &[],
        &content,
        &caps,
    )))
}

type DeploymentRow = (
    String,
    String,
    String,
    i32,
    Option<i32>,
    Option<String>,
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
);

pub(super) async fn detail(
    State(pool): State<PgPool>,
    Path(key): Path<String>,
    Query(query): Query<Notice>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return login_redirect("/systems");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/systems");
    };
    if !admin.company {
        return denied("系统托管需要公司管理员权限。");
    }
    let system: Option<(String, String, String, String, String)> = sqlx::query_as(
        "SELECT system_key, name, vendor, description, status
           FROM oams.systems WHERE system_key = $1",
    )
    .bind(&key)
    .fetch_optional(&pool)
    .await
    .ok()
    .flatten();
    let Some((key, name, vendor, description, _status)) = system else {
        return private(StatusCode::NOT_FOUND);
    };
    let deployment: Option<DeploymentRow> = sqlx::query_as(
        "SELECT d.status, v.version, d.runtime_kind, d.port, d.pid, d.last_error,
                d.release_dir, d.data_dir, d.log_path, d.env_path,
                to_char(d.started_at AT TIME ZONE 'Asia/Shanghai', 'YYYY-MM-DD HH24:MI'),
                to_char(d.stopped_at AT TIME ZONE 'Asia/Shanghai', 'YYYY-MM-DD HH24:MI')
           FROM oams.system_deployments d
           JOIN oams.systems s USING (system_id)
           JOIN oams.system_versions v USING (system_version_id)
          WHERE s.system_key = $1",
    )
    .bind(&key)
    .fetch_optional(&pool)
    .await
    .ok()
    .flatten();
    let versions: Vec<(String, String, bool)> = sqlx::query_as(
        "SELECT v.version,
                to_char(v.created_at AT TIME ZONE 'Asia/Shanghai', 'YYYY-MM-DD HH24:MI'),
                (d.system_version_id IS NOT NULL AND d.system_version_id = v.system_version_id)
           FROM oams.system_versions v
           JOIN oams.systems s USING (system_id)
           LEFT JOIN oams.system_deployments d USING (system_id)
          WHERE s.system_key = $1
          ORDER BY v.created_at DESC",
    )
    .bind(&key)
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let installations: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT o.org_code, o.name, i.status,
                to_char(i.installed_at AT TIME ZONE 'Asia/Shanghai', 'YYYY-MM-DD HH24:MI')
           FROM oams.system_installations i
           JOIN oams.org_units o USING (org_unit_id)
           JOIN oams.systems s USING (system_id)
          WHERE s.system_key = $1
          ORDER BY o.org_code",
    )
    .bind(&key)
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let events: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT event_type, COALESCE(reason, ''),
                to_char(occurred_at AT TIME ZONE 'Asia/Shanghai', 'MM-DD HH24:MI')
           FROM oams.workforce_audit_events
          WHERE subject_type = 'system'
            AND subject_id = (SELECT system_id FROM oams.systems WHERE system_key = $1)
          ORDER BY occurred_at DESC
          LIMIT 10",
    )
    .bind(&key)
    .fetch_all(&pool)
    .await
    .unwrap_or_default();

    let mut run_rows = String::new();
    let mut log_path = None;
    let mut data_dir = None;
    let mut running = false;
    let mut has_deployment = false;
    if let Some((
        status,
        version,
        runtime,
        port,
        pid,
        last_error,
        release,
        data,
        log,
        env,
        started,
        stopped,
    )) = &deployment
    {
        has_deployment = true;
        running = status == "running";
        log_path = Some(log.to_owned());
        data_dir = Some(data.to_owned());
        let row = |label: &str, value: String| format!("<tr><th>{label}</th><td>{value}</td></tr>");
        run_rows.push_str(&row("状态", status_pill(status)));
        run_rows.push_str(&row("版本", escape_text(version)));
        run_rows.push_str(&row("运行时", escape_text(runtime)));
        run_rows.push_str(&row("端口", port.to_string()));
        run_rows.push_str(&row(
            "PID",
            pid.map(|pid| pid.to_string())
                .unwrap_or_else(|| "服务托管".to_owned()),
        ));
        run_rows.push_str(&row(
            "程序目录",
            format!("<code>{}</code>", escape_text(release)),
        ));
        run_rows.push_str(&row(
            "数据目录",
            format!("<code>{}</code>", escape_text(data)),
        ));
        run_rows.push_str(&row(
            "环境文件",
            format!("<code>{}</code>", escape_text(env)),
        ));
        run_rows.push_str(&row("日志", format!("<code>{}</code>", escape_text(log))));
        run_rows.push_str(&row(
            "启动时间",
            escape_text(started.as_deref().unwrap_or("无")),
        ));
        run_rows.push_str(&row(
            "停止时间",
            escape_text(stopped.as_deref().unwrap_or("无")),
        ));
        if let Some(error) = last_error {
            run_rows.push_str(&row(
                "最近错误",
                format!("<span class=\"blocked\">{}</span>", escape_text(error)),
            ));
        }
    } else {
        run_rows.push_str("<tr><td class=\"meta\">这个系统还没有部署记录。</td></tr>");
    }

    let mut actions = String::new();
    if has_deployment {
        if running {
            actions.push_str(&action_form(&key, token, "stop", "停止", "btn btn-ghost"));
        } else {
            actions.push_str(&action_form(&key, token, "start", "启动", "btn"));
        }
        actions.push_str(&action_form(
            &key,
            token,
            "backup",
            "备份数据",
            "btn btn-ghost",
        ));
        actions.push_str(&action_form(
            &key,
            token,
            "rollback",
            "回滚上一版",
            "btn btn-ghost",
        ));
        actions.push_str(&action_form(
            &key,
            token,
            "uninstall",
            "卸载运行时",
            "btn btn-danger",
        ));
    }

    let mut version_rows = String::new();
    for (version, created, current) in &versions {
        let mark = if *current {
            " <span class=\"pill success\">当前</span>"
        } else {
            ""
        };
        version_rows.push_str(&format!(
            "<tr><td>{}{mark}</td><td>{}</td></tr>",
            escape_text(version),
            escape_text(created)
        ));
    }
    if version_rows.is_empty() {
        version_rows.push_str("<tr><td class=\"meta\" colspan=\"2\">还没有登记版本。</td></tr>");
    }

    let mut install_rows = String::new();
    for (code, name, status, at) in &installations {
        install_rows.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            escape_text(code),
            escape_text(name),
            status_pill(status),
            escape_text(at)
        ));
    }
    if install_rows.is_empty() {
        install_rows.push_str("<tr><td class=\"meta\" colspan=\"4\">还没有部门安装。</td></tr>");
    }

    let mut event_rows = String::new();
    for (event, reason, at) in &events {
        event_rows.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
            escape_text(at),
            escape_text(event),
            escape_text(reason)
        ));
    }
    if event_rows.is_empty() {
        event_rows.push_str("<tr><td class=\"meta\" colspan=\"3\">还没有审计记录。</td></tr>");
    }

    let log_tail = log_path
        .as_deref()
        .map(|path| runner::tail(std::path::Path::new(path), 60).unwrap_or_default())
        .unwrap_or_default();
    let log_text = if log_tail.is_empty() {
        "<p class=\"meta\">暂无日志。</p>".to_owned()
    } else {
        format!(
            "<pre style=\"max-height:360px;overflow:auto;white-space:pre-wrap\">{}</pre>",
            escape_text(&log_tail.join("\n"))
        )
    };

    let mut backup_rows = String::new();
    if let Some(data) = &data_dir {
        for (file, size) in backup_files(std::path::Path::new(data)) {
            backup_rows.push_str(&format!(
                "<tr><td><a class=\"link\" href=\"/systems/{key}/backups/{file_url}\">{file}</a></td><td>{size}</td></tr>",
                key = escape_text(&key),
                file_url = escape_text(&file),
                file = escape_text(&file),
                size = human_size(size),
            ));
        }
    }
    if backup_rows.is_empty() {
        backup_rows.push_str("<tr><td class=\"meta\" colspan=\"2\">还没有备份。</td></tr>");
    } else {
        backup_rows = format!(
            "<table class=\"wh-table\"><thead><tr><th>文件</th><th>大小</th></tr></thead><tbody>{backup_rows}</tbody></table>"
        );
    }

    let content = format!(
        "<div class=\"pagehead\"><div><h1>{}</h1><p class=\"sub\">{} · {} · {}</p></div></div>{}{}<div class=\"card\"><h2>运行</h2><table class=\"wh-table\"><tbody>{}</tbody></table></div><div class=\"card\"><h2>部门安装</h2><table class=\"wh-table\"><thead><tr><th>部门</th><th>名称</th><th>状态</th><th>安装时间</th></tr></thead><tbody>{}</tbody></table></div><div class=\"card\"><h2>版本</h2><table class=\"wh-table\"><thead><tr><th>版本</th><th>登记时间</th></tr></thead><tbody>{}</tbody></table></div><div class=\"card\"><h2>备份</h2>{}</div><div class=\"card\"><h2>最近审计</h2><table class=\"wh-table\"><thead><tr><th>时间</th><th>事件</th><th>说明</th></tr></thead><tbody>{}</tbody></table></div><div class=\"card\"><h2>日志（最后 60 行）</h2>{}</div>",
        escape_text(&name),
        escape_text(&key),
        escape_text(&vendor),
        escape_text(&description),
        flash(&query),
        if actions.is_empty() {
            String::new()
        } else {
            format!("<div class=\"card\"><h2>操作</h2><p>{actions}</p></div>")
        },
        run_rows,
        install_rows,
        version_rows,
        backup_rows,
        event_rows,
        log_text,
    );
    let caps = super::shell::caps(&pool, token).await;
    private(Html(super::shell::page_at(
        "/systems",
        &format!("{} · 系统托管", name),
        &super::shell::rails("/systems"),
        &tabs("/systems"),
        &[("/systems".to_owned(), "全部系统".to_owned())],
        &content,
        &caps,
    )))
}

/// 备份目录里的文件：`<数据目录>/../backups/*.tar.gz`。
fn backup_files(data_dir: &std::path::Path) -> Vec<(String, u64)> {
    let dir = data_dir
        .parent()
        .unwrap_or(std::path::Path::new("."))
        .join("backups");
    let mut files = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".tar.gz") {
                continue;
            }
            let size = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
            files.push((name, size));
        }
    }
    files.sort();
    files.reverse();
    files
}

fn valid_backup_name(name: &str) -> bool {
    !name.is_empty()
        && name.ends_with(".tar.gz")
        && !name.contains('/')
        && !name.contains('\\')
        && name != ".."
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
}

pub(super) async fn download_backup(
    State(pool): State<PgPool>,
    Path((key, file)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    let Some(admin) = admin(&pool, token).await else {
        return private(StatusCode::UNAUTHORIZED);
    };
    if !admin.company || !valid_backup_name(&file) {
        return private(StatusCode::NOT_FOUND);
    }
    let data_dir: Option<String> =
        sqlx::query_scalar("SELECT d.data_dir FROM oams.system_deployments d JOIN oams.systems s USING (system_id) WHERE s.system_key = $1")
            .bind(&key)
            .fetch_optional(&pool)
            .await
            .ok()
            .flatten();
    let Some(data_dir) = data_dir else {
        return private(StatusCode::NOT_FOUND);
    };
    let path = std::path::Path::new(&data_dir)
        .parent()
        .unwrap_or(std::path::Path::new("."))
        .join("backups")
        .join(&file);
    let bytes = match tokio::fs::read(&path).await {
        Ok(bytes) => bytes,
        Err(_) => return private(StatusCode::NOT_FOUND),
    };
    (
        [
            (header::CONTENT_TYPE, "application/gzip".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{file}\""),
            ),
            (header::CACHE_CONTROL, "private, no-store".to_owned()),
        ],
        bytes,
    )
        .into_response()
}

async fn post_action(
    pool: PgPool,
    headers: HeaderMap,
    key: &str,
    action: &str,
    body: &[u8],
) -> Response {
    let Some(token) = cookie(&headers) else {
        return login_redirect("/systems");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/systems");
    };
    if !admin.company {
        return denied("系统托管需要公司管理员权限。");
    }
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(body).into_owned().collect();
    let value = pairs
        .iter()
        .find(|(name, _)| name == "csrf")
        .map(|(_, value)| value.as_str())
        .unwrap_or("");
    if value != csrf(token, SYSTEMS_FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let result: Result<String, String> = match action {
        "start" => runner::start(&pool, key, Some(&admin.member)).await,
        "stop" => runner::stop(&pool, key, Some(&admin.member)).await,
        "uninstall" => runner::uninstall(&pool, key, Some(&admin.member)).await,
        "rollback" => runner::rollback(&pool, key, Some(&admin.member)).await,
        "backup" => runner::backup(&pool, key, None)
            .await
            .map(|path| format!("备份完成：{}", path.display())),
        _ => return private(StatusCode::NOT_FOUND),
    };
    let target = match result {
        Ok(message) => format!(
            "/systems/{}?notice={}",
            url::form_urlencoded::byte_serialize(key.as_bytes()).collect::<String>(),
            url::form_urlencoded::byte_serialize(message.as_bytes()).collect::<String>()
        ),
        Err(error) => format!(
            "/systems/{}?error={}",
            url::form_urlencoded::byte_serialize(key.as_bytes()).collect::<String>(),
            url::form_urlencoded::byte_serialize(error.as_bytes()).collect::<String>()
        ),
    };
    private(Redirect::to(&target))
}

macro_rules! action_handlers {
    ($($name:ident => $action:literal),* $(,)?) => {
        $(
            pub(super) async fn $name(
                State(pool): State<PgPool>,
                Path(key): Path<String>,
                headers: HeaderMap,
                body: axum::body::Bytes,
            ) -> Response {
                post_action(pool, headers, &key, $action, &body).await
            }
        )*
    };
}

action_handlers! {
    start => "start",
    stop => "stop",
    uninstall => "uninstall",
    rollback => "rollback",
    backup => "backup",
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_names_are_plain_files() {
        assert!(valid_backup_name("system-data-1700000000.tar.gz"));
        assert!(!valid_backup_name("../secrets.tar.gz"));
        assert!(!valid_backup_name("a/b.tar.gz"));
        assert!(!valid_backup_name("notes.txt"));
        assert!(!valid_backup_name(""));
    }

    #[test]
    fn status_pills_cover_known_states() {
        assert!(status_pill("running").contains("运行中"));
        assert!(status_pill("failed").contains("失败"));
        assert!(status_pill("weird").contains("weird"));
    }

    #[test]
    fn human_size_switches_units() {
        assert_eq!(human_size(2048), "2 KB");
        assert_eq!(human_size(3 * 1024 * 1024), "3.0 MB");
    }
}
