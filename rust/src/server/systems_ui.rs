//! 系统托管管理页：看版本、部门安装、运行状态、日志，做启停、回滚、备份、卸载，
//! 并上传系统包完成首次安装或升级。
//!
//! 只有公司管理员能进：托管系统是公司级资源，不是某个部门自己的页面。

use axum::{
    extract::{Multipart, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use tokio::io::AsyncWriteExt;

use super::admin::{admin, denied, login_redirect};
use super::pages::{csrf, escape_text};
use super::release;
use super::runner;
use super::session::{cookie, private};
use super::systems;
use super::systems::Manifest;
use super::systems_stage;

const SYSTEMS_FORM: &[u8] = b"oams:systems-page:v1";

/// 上传的系统包大小上限。程序文件一般几十 MB，留足余量。
pub(super) const INSTALL_MAX_BYTES: usize = 256 * 1024 * 1024;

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

fn attr(value: &str) -> String {
    escape_text(value)
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn action_form(
    key: &str,
    token: &str,
    action: &str,
    label: &str,
    class: &str,
    display_name: &str,
    next: Option<&str>,
) -> String {
    let next_field = next
        .map(|path| {
            format!(
                "<input type=\"hidden\" name=\"next\" value=\"{}\">",
                attr(path)
            )
        })
        .unwrap_or_default();
    let launch = if action == "start" {
        let hint = if next.is_some() {
            "启动完成后会自动返回系统列表，请不要关闭页面。"
        } else {
            "启动完成后会自动返回系统详情，请不要关闭页面。"
        };
        format!(
            " data-launch-title=\"正在启动系统\" data-launch-name=\"{}\" data-launch-steps=\"启动服务并等待健康检查…\" data-launch-hint=\"{hint}\"",
            attr(display_name)
        )
    } else {
        String::new()
    };
    format!(
        "<form method=\"post\" action=\"/systems/{}/{action}\" class=\"inline\"{launch}><input type=\"hidden\" name=\"csrf\" value=\"{}\">{next_field}<button type=\"submit\" class=\"{class}\">{label}</button></form>",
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

pub(super) async fn list(
    State(pool): State<PgPool>,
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
    let rows = sqlx::query(
        "SELECT s.system_key, s.name, s.vendor, s.description, s.status AS system_status,
                COALESCE(d.status, 'none') AS deployment_status,
                v.version, d.runtime_kind, d.port, d.last_error,
                COALESCE((SELECT jsonb_agg(jsonb_build_array(o.org_code, o.name) ORDER BY o.org_code)
                   FROM oams.system_installations i
                   JOIN oams.org_units o USING (org_unit_id)
                  WHERE i.system_id = s.system_id AND i.status = 'active'), '[]'::jsonb)::text AS departments_json,
                CASE WHEN d.status = 'running' AND d.started_at IS NOT NULL
                     THEN EXTRACT(EPOCH FROM (now() - d.started_at))::bigint
                     ELSE NULL END AS uptime_seconds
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
    let version_rows = sqlx::query(
        "SELECT s.system_key, v.version
           FROM oams.system_versions v
           JOIN oams.systems s USING (system_id)
          ORDER BY v.created_at DESC",
    )
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let mut versions_by_key: HashMap<String, Vec<String>> = HashMap::new();
    for row in &version_rows {
        let key: String = row.get("system_key");
        let version: String = row.get("version");
        versions_by_key.entry(key).or_default().push(version);
    }
    let department_rows = sqlx::query(
        "SELECT org_code, name FROM oams.org_units
          WHERE status = 'active' AND unit_type <> 'company'
          ORDER BY name",
    )
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let departments: Vec<(String, String)> = department_rows
        .iter()
        .map(|row| (row.get("org_code"), row.get("name")))
        .collect();

    let form_token = escape_text(&csrf(token, SYSTEMS_FORM));
    let mut body = String::new();
    for row in &rows {
        let key: String = row.get("system_key");
        let name: String = row.get("name");
        let vendor: String = row.get("vendor");
        let deployment: String = row.get("deployment_status");
        let version: Option<String> = row.get("version");
        let port: Option<i32> = row.get("port");
        let uptime: Option<i64> = row.get("uptime_seconds");
        let key_url = escape_text(&key);
        let name_attr = attr(&name);
        let dept_json: String = row.get("departments_json");
        let current_depts: Vec<(String, String)> =
            serde_json::from_str(&dept_json).unwrap_or_default();
        let single_dept = if current_depts.len() == 1 {
            Some(current_depts[0].0.as_str())
        } else {
            None
        };

        let placeholder = if current_depts.is_empty() {
            "未归属（请选择）"
        } else if current_depts.len() > 1 {
            "多个部门（请选择）"
        } else {
            "请选择部门"
        };
        let mut dept_options = format!(
            "<option value=\"\" disabled{}>{placeholder}</option>",
            if single_dept.is_none() {
                " selected"
            } else {
                ""
            }
        );
        if let Some(code) = single_dept
            && !departments.iter().any(|(known, _)| known == code)
            && let Some((_, dept_name)) = current_depts.first()
        {
            dept_options.push_str(&format!(
                "<option value=\"{}\" selected>{}</option>",
                attr(code),
                escape_text(dept_name)
            ));
        }
        for (code, dept_name) in &departments {
            let selected = if single_dept == Some(code.as_str()) {
                " selected"
            } else {
                ""
            };
            dept_options.push_str(&format!(
                "<option value=\"{}\"{selected}>{}</option>",
                attr(code),
                escape_text(dept_name)
            ));
        }
        let dept_disabled = if departments.is_empty() {
            " disabled"
        } else {
            ""
        };
        let dept_form = format!(
            "<form method=\"post\" action=\"/systems/{key_url}/department\" class=\"sys-switch\"><input type=\"hidden\" name=\"csrf\" value=\"{form_token}\"><select name=\"department\" aria-label=\"切换归属部门\">{dept_options}</select><button type=\"submit\" class=\"btn btn-ghost btn-sm\"{dept_disabled}>切换</button></form>"
        );

        let all_versions = versions_by_key.get(&key).cloned().unwrap_or_default();
        let current_version = version.as_deref();
        let mut version_options = String::new();
        if current_version.is_none() {
            version_options.push_str("<option value=\"\" disabled selected>未部署</option>");
        }
        for known in &all_versions {
            let selected = if current_version == Some(known.as_str()) {
                " selected"
            } else {
                ""
            };
            let label = if selected.is_empty() {
                known.clone()
            } else {
                format!("{known}（当前）")
            };
            version_options.push_str(&format!(
                "<option value=\"{}\"{selected}>{}</option>",
                attr(known),
                escape_text(&label)
            ));
        }
        if all_versions.is_empty() {
            version_options.push_str("<option value=\"\" disabled selected>无已登记版本</option>");
        }
        let version_form = if all_versions.is_empty() {
            format!(
                "<div class=\"sys-switch\"><select name=\"version\" aria-label=\"切换版本\" disabled>{version_options}</select></div>"
            )
        } else {
            format!(
                "<form method=\"post\" action=\"/systems/{key_url}/version\" class=\"sys-switch\" data-launch-title=\"正在切换版本\" data-launch-name=\"{name_attr}\" data-launch-steps=\"停止当前服务…|准备所选版本的程序文件…|启动服务并等待健康检查…\" data-launch-hint=\"切换完成后会自动返回系统列表，端口和数据目录保持不变。\"><input type=\"hidden\" name=\"csrf\" value=\"{form_token}\"><select name=\"version\" aria-label=\"切换版本\">{version_options}</select><button type=\"submit\" class=\"btn btn-ghost btn-sm\">切换</button></form>"
            )
        };

        let mut status_cell = status_pill(&deployment);
        if let Some(port) = port {
            status_cell.push_str(&format!("<div class=\"meta\">端口 {port}</div>"));
        }
        let uptime_cell = if deployment == "running" {
            match uptime {
                Some(seconds) => format!(
                    "<span class=\"sys-uptime\">{}</span>",
                    escape_text(&uptime_text(seconds))
                ),
                None => "<span class=\"meta\">—</span>".to_owned(),
            }
        } else {
            "<span class=\"meta\">—</span>".to_owned()
        };

        let mut menu = format!("<a href=\"/systems/{key_url}\">查看详情</a>");
        if deployment != "none" {
            if deployment == "running" {
                menu.push_str(&action_form(
                    &key,
                    token,
                    "stop",
                    "停止",
                    "",
                    &name,
                    Some("/systems"),
                ));
            } else {
                menu.push_str(&action_form(
                    &key,
                    token,
                    "start",
                    "启动",
                    "",
                    &name,
                    Some("/systems"),
                ));
            }
            menu.push_str(&action_form(
                &key,
                token,
                "backup",
                "备份数据",
                "",
                &name,
                Some("/systems"),
            ));
            if all_versions.len() > 1 {
                menu.push_str(&action_form(
                    &key,
                    token,
                    "rollback",
                    "回滚上一版",
                    "",
                    &name,
                    Some("/systems"),
                ));
            }
            menu.push_str(&action_form(
                &key,
                token,
                "uninstall",
                "卸载运行时",
                "danger",
                &name,
                Some("/systems"),
            ));
        }
        let ops = format!(
            "<div class=\"sys-ops\"><a class=\"btn btn-ghost btn-sm\" href=\"/systems/{key_url}\">详情</a><details class=\"sys-more\"><summary class=\"btn btn-ghost btn-sm\">更多</summary><div class=\"sys-more-menu\">{menu}</div></details></div>"
        );
        body.push_str(&format!(
            "<tr><td><a class=\"link sys-cell-name\" href=\"/systems/{key_url}\">{name}</a><div class=\"meta\">{key} · {vendor}</div></td><td>{dept_form}</td><td>{version_form}</td><td>{status_cell}</td><td>{uptime_cell}</td><td>{ops}</td></tr>",
            name = escape_text(&name),
            key = escape_text(&key),
            vendor = escape_text(&vendor),
        ));
    }
    if body.is_empty() {
        body.push_str(
            "<tr><td colspan=\"6\" class=\"meta\">还没有登记的系统。点右上角「安装或升级系统」，上传系统压缩包完成安装。</td></tr>",
        );
    }
    let content = format!(
        "{LIST_STYLE}{LAUNCH_STYLE}<div class=\"pagehead\"><div><h1>系统托管</h1><p class=\"sub\">在 OAMS 里运行、打开、备份内部系统。安装或升级请上传系统包。</p></div><a class=\"btn\" href=\"/systems/install\">安装或升级系统</a></div>{}<div class=\"card\"><div class=\"sys-list-wrap\"><table class=\"wh-table sys-list\"><thead><tr><th>系统</th><th>归属部门</th><th>当前版本</th><th>状态</th><th>运行时间</th><th>操作</th></tr></thead><tbody>{body}</tbody></table></div></div>{}{LAUNCH_SCRIPT}{LIST_SCRIPT}",
        flash(&query),
        launch_overlay(),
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
            actions.push_str(&action_form(
                &key,
                token,
                "stop",
                "停止",
                "btn btn-ghost",
                &name,
                None,
            ));
        } else {
            actions.push_str(&action_form(
                &key, token, "start", "启动", "btn", &name, None,
            ));
        }
        actions.push_str(&action_form(
            &key,
            token,
            "backup",
            "备份数据",
            "btn btn-ghost",
            &name,
            None,
        ));
        actions.push_str(&action_form(
            &key,
            token,
            "rollback",
            "回滚上一版",
            "btn btn-ghost",
            &name,
            None,
        ));
        actions.push_str(&action_form(
            &key,
            token,
            "uninstall",
            "卸载运行时",
            "btn btn-danger",
            &name,
            None,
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
    }
    let backup_rows = format!(
        "<div class=\"sys-table-scroll\"><table class=\"wh-table\"><thead><tr><th>文件</th><th>大小</th></tr></thead><tbody>{backup_rows}</tbody></table></div>"
    );

    let content = format!(
        "{LAUNCH_STYLE}{HEAD_ACTIONS_STYLE}{DETAIL_STYLE}<div class=\"pagehead\"><div><h1>{}</h1><p class=\"sub\">{} · {} · {}</p></div><div class=\"sys-head-actions\"><a class=\"btn\" href=\"/systems\">返回系统列表</a><a class=\"btn-ghost\" href=\"/systems/install\">安装或升级</a></div></div>{}{}<div class=\"card\"><h2>运行</h2><div class=\"sys-table-scroll\"><table class=\"wh-table\"><tbody>{}</tbody></table></div></div><div class=\"card\"><h2>部门安装</h2><div class=\"sys-table-scroll\"><table class=\"wh-table\"><thead><tr><th>部门</th><th>名称</th><th>状态</th><th>安装时间</th></tr></thead><tbody>{}</tbody></table></div></div><div class=\"card\"><h2>版本</h2><div class=\"sys-table-scroll\"><table class=\"wh-table\"><thead><tr><th>版本</th><th>登记时间</th></tr></thead><tbody>{}</tbody></table></div></div><div class=\"card\"><h2>备份</h2>{}</div><div class=\"card\"><h2>最近审计</h2><div class=\"sys-table-scroll\"><table class=\"wh-table\"><thead><tr><th>时间</th><th>事件</th><th>说明</th></tr></thead><tbody>{}</tbody></table></div></div><div class=\"card\"><h2>日志（最后 60 行）</h2>{}</div>{}{LAUNCH_SCRIPT}",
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
        launch_overlay(),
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
    let field = |name: &str| -> &str {
        pairs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
            .unwrap_or("")
    };
    let result: Result<String, String> = match action {
        "start" => runner::start(&pool, key, Some(&admin.member)).await,
        "stop" => runner::stop(&pool, key, Some(&admin.member)).await,
        "uninstall" => runner::uninstall(&pool, key, Some(&admin.member)).await,
        "rollback" => runner::rollback(&pool, key, Some(&admin.member)).await,
        "version" => {
            let target = field("version");
            if target.is_empty() {
                Err("请选择要切换的版本".to_owned())
            } else {
                runner::switch_version(&pool, key, target, Some(&admin.member)).await
            }
        }
        "department" => {
            let target = field("department");
            if target.is_empty() {
                Err("请选择要切换的归属部门".to_owned())
            } else {
                systems::switch_department(&pool, key, target, Some(&admin.member)).await
            }
        }
        "backup" => runner::backup(&pool, key, None)
            .await
            .map(|path| format!("备份完成：{}", path.display())),
        _ => return private(StatusCode::NOT_FOUND),
    };
    let base = if field("next") == "/systems" {
        "/systems".to_owned()
    } else {
        format!(
            "/systems/{}",
            url::form_urlencoded::byte_serialize(key.as_bytes()).collect::<String>()
        )
    };
    let target = match result {
        Ok(message) => format!(
            "{base}?notice={}",
            url::form_urlencoded::byte_serialize(message.as_bytes()).collect::<String>()
        ),
        Err(error) => format!(
            "{base}?error={}",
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
    switch_version => "version",
    switch_department => "department",
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

fn encoded(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

fn install_redirect(key: Option<&str>, is_error: bool, message: &str) -> Response {
    let path = match key {
        Some(key) => format!("/systems/{}", encoded(key)),
        None => "/systems/install".to_owned(),
    };
    let param = if is_error { "error" } else { "notice" };
    let target = format!("{path}?{param}={}", encoded(&clip(message, 600)));
    private(Redirect::to(&target))
}

fn staged_redirect(id: &str, is_error: bool, message: &str) -> Response {
    let param = if is_error { "error" } else { "notice" };
    let target = format!(
        "/systems/install/staged/{id}?{param}={}",
        encoded(&clip(message, 600))
    );
    private(Redirect::to(&target))
}

fn form_token_ok(body: &[u8], token: &str) -> bool {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(body).into_owned().collect();
    let expected = csrf(token, SYSTEMS_FORM);
    pairs
        .iter()
        .any(|(name, value)| name == "csrf" && value == &expected)
}

async fn actor_username(pool: &PgPool, member_id: &str) -> Option<String> {
    sqlx::query_scalar(
        "SELECT username FROM oams.workforce_members
          WHERE member_id = $1::text::uuid AND employment_status = 'active'",
    )
    .bind(member_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

fn kv(rows: &mut String, label: &str, value: String) {
    rows.push_str(&format!(
        "<tr><th>{}</th><td>{value}</td></tr>",
        escape_text(label)
    ));
}

const INSTALL_STYLE: &str = "\
<style>\
.sys-steps{display:flex;gap:8px;list-style:none;padding:0;margin:0 0 18px;flex-wrap:wrap;font-size:13px;color:var(--muted)}\
.sys-steps li{display:flex;align-items:center;gap:8px;background:var(--card);border:1px solid var(--line);border-radius:var(--r-pill);padding:6px 14px 6px 7px}\
.sys-steps li b{display:inline-flex;align-items:center;justify-content:center;width:22px;height:22px;border-radius:50%;background:var(--subtle);color:var(--muted);font-size:12px;font-weight:600}\
.sys-steps li.active{color:var(--ink);border-color:var(--accent);font-weight:600}\
.sys-steps li.active b{background:var(--accent);color:var(--on-accent)}\
.sys-steps li.done{color:var(--done)}\
.sys-steps li.done b{background:var(--success-soft);color:var(--done)}\
.sys-drop{display:flex;flex-direction:column;align-items:center;justify-content:center;gap:8px;text-align:center;padding:46px 24px;border:2px dashed var(--line);border-radius:18px;background:var(--bg);cursor:pointer;transition:border-color .15s,background .15s;position:relative;margin:0}\
.sys-drop:hover{border-color:var(--muted);background:var(--card)}\
.sys-drop.over{border-color:var(--accent);background:var(--subtle)}\
.sys-drop.has-file{border-style:solid;border-color:var(--done);background:var(--success-soft)}\
.sys-file{position:absolute;width:1px;height:1px;opacity:0;pointer-events:none}\
.sys-drop-icon{display:inline-flex;width:46px;height:46px;align-items:center;justify-content:center;border-radius:50%;background:var(--card);border:1px solid var(--line);color:var(--ink-2)}\
.sys-drop-title{font-size:15px;font-weight:600;color:var(--ink)}\
.sys-drop-link{text-decoration:underline;text-underline-offset:3px}\
.sys-drop-hint{font-size:12px;color:var(--muted)}\
.sys-picked{font-size:13px;font-weight:600;color:var(--done)}\
.sys-picked.bad{color:var(--blocked)}\
.sys-upload-foot{display:flex;align-items:center;gap:12px;margin-top:16px;flex-wrap:wrap}\
.sys-upload-foot .meta{margin:0}\
.sys-review{display:grid;grid-template-columns:minmax(0,1.05fr) minmax(0,.95fr);gap:16px;margin-bottom:16px;align-items:start}\
.sys-review .card{margin:0;min-width:0}\
.sys-review .card h2{margin:0 0 10px;font-size:15px}\
.sys-hero{margin-bottom:16px}\
.sys-hero-top{display:flex;align-items:center;gap:10px;flex-wrap:wrap;margin-bottom:4px}\
.sys-hero-top h2{margin:0;font-size:20px;line-height:1.35}\
.sys-hero-meta{margin:0 0 8px;color:var(--muted);font-size:13px;display:flex;align-items:center;gap:8px;flex-wrap:wrap}\
.sys-hero-desc{margin:0 0 12px;color:var(--ink);font-size:13px;line-height:1.6;max-width:86ch}\
.sys-hero .sys-note{margin:0}\
.sys-kv{width:100%;border-collapse:collapse;font-size:13px;table-layout:auto}\
.sys-kv th{text-align:left;color:var(--muted);font-weight:400;font-size:13px;background:transparent;border-bottom:0;white-space:nowrap;overflow:visible;max-width:none;padding:7px 16px 7px 0;vertical-align:top;width:92px}\
.sys-kv td{padding:7px 0;line-height:1.55;word-break:break-word;white-space:normal;overflow:visible;max-width:none;vertical-align:top}\
.sys-kv td code{word-break:break-all}\
.sys-kv .pill{margin-left:0;flex:none}\
.sys-ver{display:inline-flex;align-items:center;gap:8px;flex-wrap:wrap}\
.sys-actions{display:flex;align-items:center;gap:12px;flex-wrap:wrap}\
.sys-actions form{margin:0}\
.sys-actions .meta{margin:0;flex:1 1 240px;min-width:0;line-height:1.5}\
.sys-note{background:var(--subtle);border-radius:var(--r-small);padding:10px 12px;font-size:13px;line-height:1.55;margin:0 0 8px}\
@media (max-width:860px){.sys-review{grid-template-columns:minmax(0,1fr)}}\
</style>";

const LAUNCH_STYLE: &str = r#"<style>
.sys-launch{position:fixed;inset:0;z-index:1000;display:grid;place-items:center;padding:24px;background:rgba(247,248,250,.72);backdrop-filter:blur(6px);-webkit-backdrop-filter:blur(6px);animation:sys-fade .18s ease-out}
.sys-launch[hidden]{display:none}
.sys-launch-card{width:min(400px,100%);background:var(--card);border:1px solid var(--line);border-radius:20px;padding:28px 28px 24px;text-align:center;box-shadow:0 24px 60px rgba(15,23,42,.14);animation:sys-pop .28s cubic-bezier(.2,.8,.2,1)}
.sys-launch-ring{width:46px;height:46px;margin:0 auto 16px;border-radius:50%;border:3px solid var(--line);border-top-color:var(--accent);animation:sys-spin .8s linear infinite}
.sys-launch-card h2{margin:0 0 4px;font-size:18px;line-height:1.4}
.sys-launch-name{margin:0 0 16px;font-size:13px;color:var(--muted)}
.sys-launch-track{height:4px;border-radius:999px;background:var(--line);overflow:hidden;margin:0 0 12px}
.sys-launch-track span{display:block;width:38%;height:100%;border-radius:inherit;background:var(--accent);animation:sys-slide 1.15s ease-in-out infinite}
.sys-launch-step{margin:0 0 6px;font-size:13px;font-weight:600;color:var(--ink);min-height:20px}
.sys-launch-hint{margin:0;font-size:12px;color:var(--muted);line-height:1.55}
@keyframes sys-fade{from{opacity:0}to{opacity:1}}
@keyframes sys-pop{from{opacity:0;transform:translateY(10px) scale(.97)}to{opacity:1;transform:none}}
@keyframes sys-spin{to{transform:rotate(360deg)}}
@keyframes sys-slide{0%{transform:translateX(-110%)}100%{transform:translateX(280%)}}
@media (prefers-reduced-motion:reduce){.sys-launch,.sys-launch-card,.sys-launch-ring,.sys-launch-track span{animation:none}.sys-launch-track span{width:100%;opacity:.45}}
</style>"#;

/// 系统页头右侧的操作组：返回列表与主操作并排，窄屏自动换行。
const HEAD_ACTIONS_STYLE: &str = "<style>.sys-head-actions{display:flex;align-items:center;justify-content:flex-end;gap:8px;flex-wrap:wrap}.sys-head-actions a{white-space:nowrap}</style>";

/// 详情页的长路径和宽表格不撑破页面：单元格允许折行，超宽表格在卡片内横向滚动。
const DETAIL_STYLE: &str = r#"<style>
.sys-table-scroll{overflow-x:auto;max-width:100%}
.sys-table-scroll .wh-table td{white-space:normal;overflow:visible;max-width:none;overflow-wrap:anywhere;word-break:break-word}
</style>"#;

const LAUNCH_SCRIPT: &str = r#"<script>
(function(){
  var overlay=document.getElementById('sys-launch');
  if(!overlay)return;
  var timer=null;
  var titleEl=document.getElementById('sys-launch-title');
  var nameEl=document.getElementById('sys-launch-name');
  var stepEl=document.getElementById('sys-launch-step');
  var hintEl=document.getElementById('sys-launch-hint');
  function hide(){overlay.hidden=true;if(timer){clearInterval(timer);timer=null;}}
  function show(title,name,steps,hint){
    titleEl.textContent=title||'正在处理';
    nameEl.textContent=name||'';
    nameEl.hidden=!name;
    hintEl.textContent=hint||'';
    var list=(steps||'').split('|').filter(Boolean);
    var step=0;
    stepEl.textContent=list[0]||'请稍候…';
    overlay.hidden=false;
    if(timer){clearInterval(timer);timer=null;}
    if(list.length>1){timer=setInterval(function(){step=Math.min(step+1,list.length-1);stepEl.textContent=list[step];if(step>=list.length-1){clearInterval(timer);timer=null;}},1500);}
  }
  window.addEventListener('pageshow',function(){
    hide();
    document.querySelectorAll('form[data-launch-title]').forEach(function(f){
      delete f.dataset.launching;
      f.querySelectorAll('button[type="submit"]').forEach(function(b){b.disabled=false;});
    });
  });
  document.addEventListener('submit',function(e){
    var form=e.target;
    if(!form||!form.matches||!form.matches('form[data-launch-title]'))return;
    if(form.dataset.launching==='1'){e.preventDefault();return;}
    form.dataset.launching='1';
    show(form.dataset.launchTitle,form.dataset.launchName,form.dataset.launchSteps,form.dataset.launchHint);
    form.querySelectorAll('button[type="submit"]').forEach(function(b){b.disabled=true;});
  });
  document.addEventListener('click',function(e){
    document.querySelectorAll('details.sys-more[open]').forEach(function(d){if(!d.contains(e.target))d.removeAttribute('open');});
  });
  document.addEventListener('keydown',function(e){
    if(e.key==='Escape'){document.querySelectorAll('details.sys-more[open]').forEach(function(d){d.removeAttribute('open');});}
  });
})();
</script>"#;

const LIST_STYLE: &str = r#"<style>
.sys-list-wrap{overflow-x:auto;overflow-y:visible;-webkit-overflow-scrolling:touch}
.sys-list{width:100%;min-width:560px;border-collapse:collapse;overflow:visible}
.sys-list th{overflow:visible;max-width:none;white-space:nowrap}
.sys-list td{overflow:visible;max-width:none;white-space:normal;vertical-align:middle;padding:10px 8px}
.sys-list .sys-cell-name{font-weight:600}
.sys-list .sys-cell-name a{font-weight:600}
.sys-switch{display:flex;align-items:center;gap:6px;flex-wrap:wrap;margin:0}
.sys-switch select{max-width:180px;height:30px;padding:0 8px;border:1px solid var(--line);border-radius:8px;background:var(--card);font-size:13px;color:var(--ink)}
.sys-switch button{height:30px;padding:0 12px;font-size:12px;white-space:nowrap}
.sys-uptime{font-variant-numeric:tabular-nums;color:var(--muted);font-size:12px;white-space:nowrap}
.sys-ops{display:flex;align-items:center;gap:8px;white-space:nowrap}
.sys-more{position:relative;display:inline-block}
.sys-more>summary{list-style:none;cursor:pointer;user-select:none;white-space:nowrap}
.sys-more>summary::-webkit-details-marker{display:none}
.sys-more>summary::after{content:" ▾";font-size:10px;opacity:.7}
.sys-more[open]>summary{border-color:var(--accent)}
.sys-more-menu{position:absolute;right:0;top:calc(100% + 6px);z-index:30;min-width:152px;background:var(--card);border:1px solid var(--line);border-radius:12px;box-shadow:0 14px 36px rgba(15,23,42,.14);padding:6px;display:flex;flex-direction:column;gap:2px}
.sys-more-menu a,.sys-more-menu button{display:flex;align-items:center;justify-content:flex-start;width:100%;height:32px;padding:0 10px;border:0;border-radius:8px;background:transparent;color:var(--ink);font-size:13px;font-weight:400;line-height:32px;text-decoration:none;text-align:left;white-space:nowrap}
.sys-more-menu a:hover,.sys-more-menu button:hover{background:var(--subtle);opacity:1}
.sys-more-menu button.danger,.sys-more-menu .danger{color:var(--blocked)}
.sys-more-menu form{margin:0}
.sys-more-menu.is-fixed{position:fixed;right:auto;top:auto;z-index:70}
</style>"#;

const LIST_SCRIPT: &str = r#"<script>
(function(){
  function closeMenus(){
    document.querySelectorAll('details.sys-more[open]').forEach(function(d){d.removeAttribute('open');});
  }
  function place(d){
    var m=d.querySelector('.sys-more-menu');
    if(!m)return;
    m.classList.add('is-fixed');
    var r=d.getBoundingClientRect();
    m.style.left='auto';
    m.style.right=Math.max(8,window.innerWidth-r.right)+'px';
    m.style.top=(r.bottom+6)+'px';
    var mr=m.getBoundingClientRect();
    if(mr.left<8){m.style.left='8px';m.style.right='auto';}
    if(mr.bottom>window.innerHeight-8){
      m.style.top=Math.max(8,r.top-mr.height-6)+'px';
    }
  }
  document.querySelectorAll('details.sys-more').forEach(function(d){
    d.addEventListener('toggle',function(){
      var m=d.querySelector('.sys-more-menu');
      if(!m)return;
      if(d.open){
        place(d);
      }else{
        m.classList.remove('is-fixed');
        m.style.left='';m.style.right='';m.style.top='';
      }
    });
  });
  window.addEventListener('resize',function(){
    document.querySelectorAll('details.sys-more[open]').forEach(place);
  });
  document.addEventListener('scroll',function(){closeMenus();},true);
})();
</script>"#;

const UPLOAD_ICON: &str = "<svg width=\"22\" height=\"22\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.8\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M12 16V4\"/><path d=\"m7 9 5-5 5 5\"/><path d=\"M4 16v3a1 1 0 0 0 1 1h14a1 1 0 0 0 1-1v-3\"/></svg>";

fn launch_overlay() -> &'static str {
    "<div class=\"sys-launch\" id=\"sys-launch\" hidden role=\"status\" aria-live=\"polite\"><div class=\"sys-launch-card\"><div class=\"sys-launch-ring\" aria-hidden=\"true\"></div><h2 id=\"sys-launch-title\"></h2><p class=\"sys-launch-name\" id=\"sys-launch-name\"></p><div class=\"sys-launch-track\" aria-hidden=\"true\"><span></span></div><p class=\"sys-launch-step\" id=\"sys-launch-step\"></p><p class=\"sys-launch-hint\" id=\"sys-launch-hint\"></p></div></div>"
}

fn uptime_text(seconds: i64) -> String {
    if seconds < 0 {
        return "—".to_owned();
    }
    let minutes = seconds / 60;
    if minutes < 1 {
        return "不到 1 分钟".to_owned();
    }
    let hours = minutes / 60;
    let days = hours / 24;
    if days > 0 {
        let rem = hours % 24;
        if rem > 0 {
            format!("{days} 天 {rem} 小时")
        } else {
            format!("{days} 天")
        }
    } else if hours > 0 {
        let rem = minutes % 60;
        if rem > 0 {
            format!("{hours} 小时 {rem} 分")
        } else {
            format!("{hours} 小时")
        }
    } else {
        format!("{minutes} 分钟")
    }
}

const INSTALL_SCRIPT: &str = r#"<script>
(function(){
  var drop=document.getElementById('sys-drop'),input=document.getElementById('sys-file'),picked=document.getElementById('sys-picked'),form=document.getElementById('sys-form'),status=document.getElementById('sys-status'),submit=document.getElementById('sys-submit');
  if(!drop||!input||!form)return;
  var allow=/\.(zip|tar\.gz|tgz)$/i;
  var idle='上传后先暂存并校验，暂不部署；核对信息后再确认部署。';
  function sizeText(n){return n>=1048576?(n/1048576).toFixed(1)+' MB':Math.max(1,Math.round(n/1024))+' KB';}
  function show(){
    var f=input.files&&input.files[0];
    if(!f){picked.hidden=true;picked.classList.remove('bad');drop.classList.remove('has-file');status.textContent=idle;return;}
    if(!allow.test(f.name)){picked.hidden=false;picked.classList.add('bad');picked.textContent=f.name+'：只支持 .zip、.tar.gz、.tgz';drop.classList.remove('has-file');input.value='';status.textContent=idle;return;}
    picked.hidden=false;picked.classList.remove('bad');picked.textContent=f.name+' · '+sizeText(f.size);
    drop.classList.add('has-file');status.textContent='点「上传并解析」后先暂存校验，暂不部署。';
  }
  input.addEventListener('change',show);
  ['dragenter','dragover'].forEach(function(t){drop.addEventListener(t,function(e){e.preventDefault();drop.classList.add('over');});});
  ['dragleave','dragend'].forEach(function(t){drop.addEventListener(t,function(e){if(e.target===drop)drop.classList.remove('over');});});
  drop.addEventListener('drop',function(e){e.preventDefault();drop.classList.remove('over');if(e.dataTransfer&&e.dataTransfer.files&&e.dataTransfer.files.length){try{input.files=e.dataTransfer.files;}catch(err){}show();}});
  form.addEventListener('submit',function(e){
    var f=input.files&&input.files[0];
    if(!f){e.preventDefault();return;}
    if(!allow.test(f.name)){e.preventDefault();show();return;}
    if(submit){submit.disabled=true;submit.textContent='正在上传并解析…';}
    if(status){status.textContent='正在上传、解压并校验清单，请稍候，不要关闭页面。';}
  });
  window.addEventListener('pageshow',function(){if(submit){submit.disabled=false;submit.textContent='上传并解析';}show();});
})();
</script>"#;

fn steps_html(step: u8) -> String {
    let mut out = String::from("<ol class=\"sys-steps\">");
    for (number, label) in [(1u8, "上传系统包"), (2, "解析校验"), (3, "确认部署")] {
        let class = if number == step {
            " class=\"active\""
        } else if number < step {
            " class=\"done\""
        } else {
            ""
        };
        let mark = if number < step {
            "✓".to_owned()
        } else {
            number.to_string()
        };
        out.push_str(&format!("<li{class}><b>{mark}</b>{label}</li>"));
    }
    out.push_str("</ol>");
    out
}

pub(super) async fn install_page(
    State(pool): State<PgPool>,
    Query(query): Query<Notice>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return login_redirect("/systems/install");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/systems/install");
    };
    if !admin.company {
        return denied("系统托管需要公司管理员权限。");
    }
    let content = format!(
        "{INSTALL_STYLE}\
         <div class=\"pagehead\"><div><h1>安装或升级系统</h1>\
         <p class=\"sub\">上传系统包后先解析校验并暂存，核对变更内容后再确认部署。</p></div>\
         <a class=\"btn-ghost\" href=\"/systems\">返回系统列表</a></div>{}{}\
         <div class=\"card\">\
         <form method=\"post\" action=\"/systems/install\" enctype=\"multipart/form-data\" id=\"sys-form\">\
         <input type=\"hidden\" name=\"csrf\" value=\"{}\">\
         <label class=\"sys-drop\" id=\"sys-drop\" for=\"sys-file\">\
         <input class=\"sys-file\" type=\"file\" id=\"sys-file\" name=\"package\" accept=\".zip,.tar.gz,.tgz\" required>\
         <span class=\"sys-drop-icon\" aria-hidden=\"true\">{UPLOAD_ICON}</span>\
         <span class=\"sys-drop-title\">把系统压缩包拖到这里，或<span class=\"sys-drop-link\">点击选择文件</span></span>\
         <span class=\"sys-drop-hint\">压缩包里要有 <code>oams-system.json</code>、页面描述和程序文件，放在包顶层或整体套一层文件夹</span>\
         <span class=\"sys-drop-hint\">支持 .zip、.tar.gz、.tgz，单个文件不超过 256 MB</span>\
         <span class=\"sys-picked\" id=\"sys-picked\" hidden></span>\
         </label>\
         <div class=\"sys-upload-foot\">\
         <button type=\"submit\" class=\"btn\" id=\"sys-submit\">上传并解析</button>\
         <span class=\"meta\" id=\"sys-status\">上传后先暂存并校验，暂不部署；核对信息后再确认部署。</span>\
         </div></form></div>\
         <p class=\"meta\">同一系统上传更高的版本号即为升级：端口和数据目录保留，旧版本保留在版本列表中，可回滚。首次安装登记清单声明的部门，并创建页面草稿。暂存包 24 小时未确认自动清理。</p>\
         {INSTALL_SCRIPT}",
        flash(&query),
        steps_html(1),
        escape_text(&csrf(token, SYSTEMS_FORM)),
    );
    let caps = super::shell::caps(&pool, token).await;
    private(Html(super::shell::page_at(
        "/systems",
        "安装或升级系统 · 系统托管",
        &super::shell::rails("/systems"),
        &tabs("/systems"),
        &[("/systems".to_owned(), "全部系统".to_owned())],
        &content,
        &caps,
    )))
}

pub(super) async fn install_submit(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return login_redirect("/systems/install");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/systems/install");
    };
    if !admin.company {
        return denied("系统托管需要公司管理员权限。");
    }
    let root = match systems_stage::staging_root() {
        Ok(root) => root,
        Err(error) => return install_redirect(None, true, &error),
    };
    if let Err(error) = tokio::fs::create_dir_all(&root).await {
        return install_redirect(None, true, &format!("建不了暂存目录：{error}"));
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let incoming = root.join(format!(".incoming-{}-{stamp}", std::process::id()));
    let expected = csrf(token, SYSTEMS_FORM);
    let outcome = receive_upload(&expected, &mut multipart, &incoming).await;
    match outcome {
        Ok((filename, size)) => {
            let archive = incoming.clone();
            let actor = admin.member.clone();
            let staged = tokio::task::spawn_blocking(move || {
                systems_stage::stage_upload(&archive, &filename, size, &actor)
            })
            .await;
            let _ = tokio::fs::remove_file(&incoming).await;
            match staged {
                Ok(Ok(id)) => private(Redirect::to(&format!("/systems/install/staged/{id}"))),
                Ok(Err(error)) => install_redirect(None, true, &error),
                Err(error) => install_redirect(None, true, &format!("解析任务失败：{error}")),
            }
        }
        Err(error) => {
            let _ = tokio::fs::remove_file(&incoming).await;
            install_redirect(None, true, &error)
        }
    }
}

/// 收下上传表单：校验表单令牌后把压缩包写到临时文件，返回原始文件名和字节数。
async fn receive_upload(
    expected_csrf: &str,
    multipart: &mut Multipart,
    target: &std::path::Path,
) -> Result<(String, u64), String> {
    let mut authorized = false;
    let mut saved: Option<(String, u64)> = None;
    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|error| format!("读取上传内容失败：{error}"))?
    {
        match field.name().unwrap_or_default() {
            "csrf" => {
                let value = field
                    .text()
                    .await
                    .map_err(|error| format!("读取表单令牌失败：{error}"))?;
                if value != expected_csrf {
                    return Err("表单已过期，请刷新页面后重试".to_owned());
                }
                authorized = true;
            }
            "package" => {
                if !authorized {
                    return Err("表单已过期，请刷新页面后重试".to_owned());
                }
                let filename = field.file_name().unwrap_or("package.zip").to_owned();
                if !systems_stage::allowed_archive(&filename) {
                    return Err("只支持 .zip 或 .tar.gz 系统压缩包".to_owned());
                }
                let mut file = tokio::fs::File::create(target)
                    .await
                    .map_err(|error| format!("保存上传文件失败：{error}"))?;
                let mut size: u64 = 0;
                while let Some(chunk) = field
                    .chunk()
                    .await
                    .map_err(|error| format!("上传中断：{error}"))?
                {
                    size += chunk.len() as u64;
                    file.write_all(&chunk)
                        .await
                        .map_err(|error| format!("写入上传文件失败：{error}"))?;
                }
                file.flush()
                    .await
                    .map_err(|error| format!("写入上传文件失败：{error}"))?;
                saved = Some((filename, size));
            }
            _ => {}
        }
    }
    if !authorized {
        return Err("表单已过期，请刷新页面后重试".to_owned());
    }
    saved.ok_or_else(|| "没有收到系统压缩包，请选择一个 .zip 或 .tar.gz 文件".to_owned())
}

struct Preview {
    action_label: &'static str,
    action_class: &'static str,
    action_note: String,
    current_port: Option<i32>,
}

async fn preview_action(pool: &PgPool, manifest: &Manifest) -> Result<Preview, String> {
    let key = &manifest.system.key;
    let version = &manifest.system.version;
    let versions: Vec<String> = sqlx::query_scalar(
        "SELECT v.version
           FROM oams.system_versions v
           JOIN oams.systems s USING (system_id)
          WHERE s.system_key = $1
          ORDER BY v.created_at",
    )
    .bind(key)
    .fetch_all(pool)
    .await
    .map_err(|error| format!("读取系统版本失败：{error}"))?;
    let current: Option<(String, String, i32)> = sqlx::query_as(
        "SELECT v.version, d.status, d.port
           FROM oams.system_deployments d
           JOIN oams.systems s USING (system_id)
           JOIN oams.system_versions v ON v.system_version_id = d.system_version_id
          WHERE s.system_key = $1",
    )
    .bind(key)
    .fetch_optional(pool)
    .await
    .map_err(|error| format!("读取当前部署失败：{error}"))?;
    let current_port = current.as_ref().map(|(_, _, port)| *port);
    let has_runtime = manifest.runtime.is_some();
    if !has_runtime && current.is_some() {
        return Err(
            "系统已有部署，但新版本清单未声明 runtime。网页升级不允许去掉运行时，请保留 runtime 后重新上传。"
                .to_owned(),
        );
    }
    if versions.is_empty() {
        return Ok(Preview {
            action_label: "首次安装",
            action_class: "success",
            action_note: if has_runtime {
                "系统尚未登记。本次为首次安装：登记系统与部门，创建页面草稿，随后启动服务。"
                    .to_owned()
            } else {
                "系统尚未登记。本次为首次安装：登记系统与部门，创建页面草稿；清单未声明 runtime，不启动服务。"
                    .to_owned()
            },
            current_port: None,
        });
    }
    if versions.iter().any(|known| known == version) {
        return Ok(Preview {
            action_label: if has_runtime {
                "重新部署"
            } else {
                "重新登记"
            },
            action_class: "neutral",
            action_note: if has_runtime {
                format!(
                    "版本 {version} 已登记且清单一致。本次重新部署该版本，端口和数据目录保持不变。"
                )
            } else {
                format!(
                    "版本 {version} 已登记且清单一致。本次重新登记该版本；清单未声明 runtime，不启动服务。"
                )
            },
            current_port,
        });
    }
    match &current {
        Some((running_version, status, port)) => {
            if release::newer(running_version, version) {
                Ok(Preview {
                    action_label: "降级",
                    action_class: "warning",
                    action_note: format!(
                        "当前运行版本为 {running_version}，此包版本更低（{version}）。本次从 {running_version} 降级到 {version}，端口 {port} 和数据目录保持不变，旧版本保留在版本列表中。"
                    ),
                    current_port,
                })
            } else if status == "running" {
                Ok(Preview {
                    action_label: "升级",
                    action_class: "success",
                    action_note: format!(
                        "当前运行版本为 {running_version}。本次升级到 {version}：停止当前服务后启动新版本，端口 {port} 和数据目录保持不变；旧版本保留在版本列表中，可回滚。"
                    ),
                    current_port,
                })
            } else {
                Ok(Preview {
                    action_label: "升级",
                    action_class: "success",
                    action_note: format!(
                        "当前版本为 {running_version}，服务未在运行。本次升级到 {version} 并启动新版本，端口 {port} 和数据目录保持不变；旧版本保留在版本列表中，可回滚。"
                    ),
                    current_port,
                })
            }
        }
        None => Ok(Preview {
            action_label: "登记新版本",
            action_class: "neutral",
            action_note: if has_runtime {
                format!(
                    "已登记版本 {}，版本 {version} 尚未部署。本次登记并部署该版本。",
                    versions.join("、")
                )
            } else {
                format!(
                    "已登记版本 {}，版本 {version} 尚未部署。本次登记该版本；清单未声明 runtime，不启动服务。",
                    versions.join("、")
                )
            },
            current_port,
        }),
    }
}

pub(super) async fn install_staged_page(
    State(pool): State<PgPool>,
    Path(staged): Path<String>,
    Query(query): Query<Notice>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return login_redirect("/systems/install");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/systems/install");
    };
    if !admin.company {
        return denied("系统托管需要公司管理员权限。");
    }
    let package = match systems_stage::load_staged(&staged) {
        Ok(package) => package,
        Err(error) => return install_redirect(None, true, &error),
    };
    let Some(actor) = actor_username(&pool, &admin.member).await else {
        return install_redirect(None, true, "当前账号不可用，不能安装系统");
    };
    // 试运行安装事务并整体回滚：部门冲突、版本摘要不同、页面冲突都在这一步提前报出来。
    let report =
        match systems::install(&pool, &package.manifest, &package.pages, &actor, true).await {
            Ok(report) => report,
            Err(error) => return install_redirect(None, true, &error.to_string()),
        };
    let preview = match preview_action(&pool, &package.manifest).await {
        Ok(preview) => preview,
        Err(error) => return install_redirect(None, true, &error),
    };
    let manifest = &package.manifest;
    let dept_label = |code: &str| -> String {
        match manifest
            .departments
            .iter()
            .find(|department| department.code == code)
        {
            Some(department) => {
                format!("{}（{}）", escape_text(code), escape_text(&department.name))
            }
            None => escape_text(code),
        }
    };
    let dept_list = |codes: &[String]| -> String {
        codes
            .iter()
            .map(|code| dept_label(code))
            .collect::<Vec<_>>()
            .join("、")
    };
    let page_label = |key: &str| -> String {
        match manifest.pages.iter().find(|page| page.interface_id == key) {
            Some(page) => format!("{}（{}）", escape_text(&page.name), escape_text(key)),
            None => escape_text(key),
        }
    };
    let page_list = |keys: &[String]| -> String {
        keys.iter()
            .map(|key| page_label(key))
            .collect::<Vec<_>>()
            .join("、")
    };

    let owner_text = manifest
        .owner_departments
        .iter()
        .map(|code| dept_label(code))
        .collect::<Vec<_>>()
        .join("、");
    let mut plan_rows = String::new();
    kv(&mut plan_rows, "归属部门", owner_text);
    if !report.created_departments.is_empty() {
        kv(
            &mut plan_rows,
            "新建部门",
            dept_list(&report.created_departments),
        );
    }
    if !report.installed_departments.is_empty() {
        kv(
            &mut plan_rows,
            "安装到部门",
            dept_list(&report.installed_departments),
        );
    }
    if !report.already_installed.is_empty() {
        kv(
            &mut plan_rows,
            "已安装部门",
            dept_list(&report.already_installed),
        );
    }
    if !report.created_pages.is_empty() {
        kv(
            &mut plan_rows,
            "新建页面草稿",
            page_list(&report.created_pages),
        );
    }
    if !report.existing_pages.is_empty() {
        kv(
            &mut plan_rows,
            "已存在页面",
            page_list(&report.existing_pages),
        );
    }
    if !manifest.pages.is_empty() {
        let pages_text = manifest
            .pages
            .iter()
            .map(|page| {
                format!(
                    "{}（{}）",
                    escape_text(&page.name),
                    escape_text(&page.interface_id)
                )
            })
            .collect::<Vec<_>>()
            .join("、");
        kv(&mut plan_rows, "清单页面", pages_text);
    } else {
        kv(&mut plan_rows, "页面", "无（清单未声明页面）".to_owned());
    }
    if !manifest.capabilities.is_empty() {
        kv(
            &mut plan_rows,
            "能力",
            escape_text(&manifest.capabilities.join("、")),
        );
    }

    let mut hero_meta = format!("<code>{}</code>", escape_text(&manifest.system.key));
    if !manifest.system.vendor.trim().is_empty() {
        hero_meta.push_str(&format!(
            "<span>·</span><span>{}</span>",
            escape_text(&manifest.system.vendor)
        ));
    }
    let hero_desc = if manifest.system.description.trim().is_empty() {
        String::new()
    } else {
        format!(
            "<p class=\"sys-hero-desc\">{}</p>",
            escape_text(&manifest.system.description)
        )
    };

    let runtime_html = if let Some(runtime) = &manifest.runtime {
        let kind = match runtime.kind.as_str() {
            "windows_service" => "Windows 服务（windows_service）",
            "process" => "普通进程（process）",
            "container" => "容器（container）",
            other => other,
        };
        let mut command_text = escape_text(runtime.command.as_deref().unwrap_or(""));
        for arg in &runtime.args {
            command_text.push(' ');
            command_text.push_str(&escape_text(arg));
        }
        let port_text = if let Some(port) = preview.current_port {
            format!("{port}（保留现有端口）")
        } else if let Some(port) = runtime.port.filter(|port| *port > 0) {
            format!("{port}（清单指定）")
        } else {
            "自动分配（18100 到 18199 之间的空闲端口）".to_owned()
        };
        let env_text = if runtime.env.is_empty() {
            "无".to_owned()
        } else {
            runtime.env.keys().cloned().collect::<Vec<_>>().join("、")
        };
        let mut limits = Vec::new();
        if let Some(memory) = runtime.memory_mb {
            limits.push(format!("内存 {memory} MB"));
        }
        if let Some(cpu) = runtime.cpu_percent {
            limits.push(format!("CPU {cpu}%"));
        }
        let limits_text = if limits.is_empty() {
            "未设置".to_owned()
        } else {
            format!(
                "{}<span class=\"meta\">（仅 Windows 服务运行时生效）</span>",
                escape_text(&limits.join("，"))
            )
        };
        let mut rows = String::new();
        kv(&mut rows, "运行时", escape_text(kind));
        kv(
            &mut rows,
            "启动命令",
            format!("<code>{command_text}</code>"),
        );
        kv(
            &mut rows,
            "健康检查",
            runtime
                .health_path
                .as_deref()
                .map(escape_text)
                .unwrap_or_else(|| "无".to_owned()),
        );
        kv(&mut rows, "端口", escape_text(&port_text));
        kv(&mut rows, "环境变量", escape_text(&env_text));
        kv(&mut rows, "资源限额", limits_text);
        format!("<table class=\"sys-kv\">{rows}</table>")
    } else {
        "<p class=\"sys-note\">清单没有声明 runtime：只登记系统和部门、创建页面草稿，不启动程序。</p>".to_owned()
    };

    let confirm_label = if manifest.runtime.is_some() {
        "确认部署并启动"
    } else {
        "确认安装"
    };
    let form_token = escape_text(&csrf(token, SYSTEMS_FORM));
    let (launch_title, launch_steps, launch_hint) = if manifest.runtime.is_some() {
        (
            "正在部署并启动",
            "写入系统登记信息…|准备程序目录并复制文件…|启动服务并等待健康检查…",
            "部署完成后会自动进入系统详情页，请不要关闭页面。",
        )
    } else {
        (
            "正在安装系统",
            "写入系统登记信息…|创建部门与页面草稿…",
            "安装完成后会自动进入系统详情页，请不要关闭页面。",
        )
    };
    let launch_name = format!("{} v{}", manifest.system.name, manifest.system.version);
    let launch_attrs = format!(
        " data-launch-title=\"{}\" data-launch-name=\"{}\" data-launch-steps=\"{}\" data-launch-hint=\"{}\"",
        attr(launch_title),
        attr(&launch_name),
        attr(launch_steps),
        attr(launch_hint)
    );
    let content = format!(
        "{INSTALL_STYLE}{LAUNCH_STYLE}{HEAD_ACTIONS_STYLE}\
         <div class=\"pagehead\"><div><h1>核对系统包</h1>\
         <p class=\"sub\">{} · {} · 已暂存并通过校验</p></div>\
         <div class=\"sys-head-actions\"><a class=\"btn-ghost\" href=\"/systems\">返回系统列表</a><a class=\"btn-ghost\" href=\"/systems/install\">重新选择</a></div></div>{}{}\
         <section class=\"card sys-hero\">\
         <div class=\"sys-hero-top\"><h2>{}</h2><span class=\"pill neutral\">v{}</span><span class=\"pill {}\">{}</span></div>\
         <div class=\"sys-hero-meta\">{}</div>{}\
         <p class=\"sys-note\">{}</p></section>\
         <div class=\"sys-review\">\
         <section class=\"card\"><h2>变更内容</h2><table class=\"sys-kv\">{plan_rows}</table></section>\
         <section class=\"card\"><h2>运行时</h2>{runtime_html}</section>\
         </div>\
         <div class=\"card sys-actions\">\
         <form method=\"post\" action=\"/systems/install/staged/{}/deploy\"{launch_attrs}><input type=\"hidden\" name=\"csrf\" value=\"{form_token}\"><button type=\"submit\" class=\"btn\">{confirm_label}</button></form>\
         <form method=\"post\" action=\"/systems/install/staged/{}/discard\"><input type=\"hidden\" name=\"csrf\" value=\"{form_token}\"><button type=\"submit\" class=\"btn btn-ghost\">取消</button></form>\
         <span class=\"meta\">确认后写入数据库并启动服务；取消则删除暂存包。</span>\
         </div>{}{LAUNCH_SCRIPT}",
        escape_text(&package.meta.filename),
        human_size(package.meta.size),
        flash(&query),
        steps_html(2),
        escape_text(&manifest.system.name),
        escape_text(&manifest.system.version),
        escape_text(preview.action_class),
        escape_text(preview.action_label),
        hero_meta,
        hero_desc,
        escape_text(&preview.action_note),
        escape_text(&staged),
        escape_text(&staged),
        launch_overlay(),
    );
    let caps = super::shell::caps(&pool, token).await;
    private(Html(super::shell::page_at(
        "/systems",
        "核对系统包 · 系统托管",
        &super::shell::rails("/systems"),
        &tabs("/systems"),
        &[("/systems".to_owned(), "全部系统".to_owned())],
        &content,
        &caps,
    )))
}

pub(super) async fn install_deploy(
    State(pool): State<PgPool>,
    Path(staged): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return login_redirect("/systems/install");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/systems/install");
    };
    if !admin.company {
        return denied("系统托管需要公司管理员权限。");
    }
    if !form_token_ok(&body, token) {
        return private(StatusCode::FORBIDDEN);
    }
    let package = match systems_stage::load_staged(&staged) {
        Ok(package) => package,
        Err(error) => return install_redirect(None, true, &error),
    };
    let Some(actor) = actor_username(&pool, &admin.member).await else {
        return staged_redirect(&staged, true, "当前账号不可用，不能安装系统");
    };
    let manifest = &package.manifest;
    let key = manifest.system.key.clone();
    let outcome: Result<String, String> = if manifest.runtime.is_none() {
        systems::install(&pool, manifest, &package.pages, &actor, false)
            .await
            .map(|report| {
                format!(
                    "系统 {} {} 已登记，部门和页面草稿已就绪（清单没有 runtime，未启动）",
                    report.system_key, report.version
                )
            })
            .map_err(|error| error.to_string())
    } else {
        runner::deploy_package(&pool, manifest, &package.pages, &package.root, &actor)
            .await
            .map(|summary| {
                format!(
                    "系统 {} {} 已部署并运行，端口 {}",
                    summary.system_key, summary.version, summary.port
                )
            })
    };
    match outcome {
        Ok(message) => {
            let _ = systems_stage::discard(&staged);
            install_redirect(Some(&key), false, &message)
        }
        Err(error) => staged_redirect(&staged, true, &error),
    }
}

pub(super) async fn install_discard(
    State(pool): State<PgPool>,
    Path(staged): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return login_redirect("/systems/install");
    };
    let Some(admin) = admin(&pool, token).await else {
        return login_redirect("/systems/install");
    };
    if !admin.company {
        return denied("系统托管需要公司管理员权限。");
    }
    if !form_token_ok(&body, token) {
        return private(StatusCode::FORBIDDEN);
    }
    match systems_stage::discard(&staged) {
        Ok(()) => install_redirect(None, false, "已取消，暂存包已删除"),
        Err(error) => staged_redirect(&staged, true, &error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_errors_are_clipped() {
        assert_eq!(clip("短消息", 10), "短消息");
        assert_eq!(clip("12345678901", 10), "1234567890…");
    }

    #[test]
    fn steps_mark_current_and_finished() {
        let first = steps_html(1);
        assert!(first.contains("class=\"active\"><b>1</b>上传系统包"));
        assert!(!first.contains("done"));
        let second = steps_html(2);
        assert!(second.contains("class=\"done\"><b>✓</b>"));
        assert!(second.contains("class=\"active\"><b>2</b>解析校验"));
    }

    #[test]
    fn form_tokens_are_checked() {
        let token = "secret-session-token";
        let good = csrf(token, SYSTEMS_FORM);
        let body = format!("csrf={good}&other=1");
        assert!(form_token_ok(body.as_bytes(), token));
        assert!(!form_token_ok(b"csrf=wrong&other=1", token));
        assert!(!form_token_ok(b"other=1", token));
        assert!(!form_token_ok(body.as_bytes(), "another-session"));
    }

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

    #[test]
    fn uptime_reads_naturally() {
        assert_eq!(uptime_text(30), "不到 1 分钟");
        assert_eq!(uptime_text(90), "1 分钟");
        assert_eq!(uptime_text(3600), "1 小时");
        assert_eq!(uptime_text(3660), "1 小时 1 分");
        assert_eq!(uptime_text(86400), "1 天");
        assert_eq!(uptime_text(90000), "1 天 1 小时");
    }
}
