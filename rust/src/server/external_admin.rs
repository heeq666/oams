//! 设置里的「外部数据源」：公司管理员登记只读日志接口，页面只能按名字引用。
//!
//! 登记项和环境变量 `OAMS_EXTERNAL_SOURCES` 走同一个结构；同名时环境变量优先，
//! 所以运维仍能在不改库的情况下覆盖某一条。

use axum::http::HeaderMap;
use axum::{
    extract::{Form, State},
    http::StatusCode,
    response::{Html, Redirect, Response},
};
use serde::Deserialize;
use serde_json::Value;
use sqlx::PgPool;

use super::pages::{csrf, escape_text};
use super::session::private;

const PURPOSE: &[u8] = b"oams:external-source:v1";

#[derive(Deserialize)]
pub(super) struct SourceForm {
    csrf: String,
    name: String,
    endpoint: String,
    tool: String,
    pages: String,
    #[serde(default)]
    query_arg: String,
    #[serde(default)]
    items_key: String,
    title_key: String,
    identifier_key: String,
    sections: String,
}

pub(super) async fn page(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = super::session::cookie(&headers) else {
        return private(Redirect::to("/login?next=/settings/external"));
    };
    let Some(admin) = super::admin::admin(&pool, &token).await else {
        return private(StatusCode::FORBIDDEN);
    };
    if !admin.company {
        return private(StatusCode::FORBIDDEN);
    }
    let rows: Vec<(String, String, String, Vec<String>, String, String)> = sqlx::query_as(
        "SELECT name, endpoint, tool, pages, status, sections::text
           FROM oams.external_sources ORDER BY name",
    )
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let mut table = String::from(
        "<table class=\"wh-table\"><thead><tr><th>名称</th><th>地址</th><th>工具</th><th>页面</th><th>状态</th><th></th></tr></thead><tbody>",
    );
    for (name, endpoint, tool, pages, status, _sections) in &rows {
        let next = if status == "active" {
            "disabled"
        } else {
            "active"
        };
        let label = if status == "active" {
            "停用"
        } else {
            "启用"
        };
        table.push_str(&format!(
            "<tr><td>{}</td><td class=\"meta\">{}</td><td>{}</td><td class=\"meta\">{}</td><td>{}</td><td><form method=\"post\" action=\"/settings/external/status\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"name\" value=\"{}\"><input type=\"hidden\" name=\"status\" value=\"{next}\"><button class=\"wh-btn-sm\" type=\"submit\">{label}</button></form> <form method=\"post\" action=\"/settings/external/delete\" class=\"inline\" onsubmit=\"return confirm('删除后引用它的页面会显示为未登记。确定删除？')\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"name\" value=\"{}\"><button class=\"wh-btn-sm\" type=\"submit\">删除</button></form></td></tr>",
            escape_text(name),
            escape_text(endpoint),
            escape_text(tool),
            escape_text(&pages.join("、")),
            if status == "active" { "启用" } else { "停用" },
            escape_text(&csrf(&token, PURPOSE)),
            escape_text(name),
            escape_text(&csrf(&token, PURPOSE)),
            escape_text(name),
        ));
    }
    if rows.is_empty() {
        table.push_str("<tr><td colspan=\"6\">还没有登记数据源。</td></tr>");
    }
    table.push_str("</tbody></table>");
    let heading = super::shell::back_title("外部数据源", "/settings", "返回设置");
    let content = format!(
        "<div class=\"pagehead\"><div>{heading}<p class=\"sub\">登记只读日志接口；页面只能按名字引用，不能自己带地址、工具或字段。</p></div></div>\
         <section class=\"card\">{table}</section>\
         <form method=\"post\" action=\"/settings/external\" class=\"card\">\
         <input type=\"hidden\" name=\"csrf\" value=\"{token}\">\
         <h2>登记或更新</h2>\
         <div class=\"form-row\">\
         <div class=\"field\"><label for=\"src-name\">名称</label><input id=\"src-name\" name=\"name\" maxlength=\"64\" required placeholder=\"erp-logs\"></div>\
         <div class=\"field wide\"><label for=\"src-endpoint\">接口地址</label><input id=\"src-endpoint\" name=\"endpoint\" maxlength=\"500\" required placeholder=\"https://example.com/mcp\"></div>\
         <div class=\"field\"><label for=\"src-tool\">工具名</label><input id=\"src-tool\" name=\"tool\" maxlength=\"120\" required placeholder=\"search_logs\"></div>\
         </div>\
         <div class=\"field wide\"><label for=\"src-pages\">允许的页面</label><input id=\"src-pages\" name=\"pages\" maxlength=\"1000\" required placeholder=\"IT/logs, COMPANY/overview\"><p class=\"field-help\">格式「部门代码/页面标识」，多个用逗号或空格分开。</p></div>\
         <div class=\"form-row\">\
         <div class=\"field\"><label for=\"src-query\">查询参数名</label><input id=\"src-query\" name=\"query_arg\" maxlength=\"40\" value=\"q\"></div>\
         <div class=\"field\"><label for=\"src-items\">结果数组字段</label><input id=\"src-items\" name=\"items_key\" maxlength=\"60\" value=\"items\"></div>\
         <div class=\"field\"><label for=\"src-title\">标题字段</label><input id=\"src-title\" name=\"title_key\" maxlength=\"60\" required value=\"title\"></div>\
         <div class=\"field\"><label for=\"src-id\">编号字段</label><input id=\"src-id\" name=\"identifier_key\" maxlength=\"60\" required value=\"code\"></div>\
         </div>\
         <div class=\"field wide\"><label for=\"src-sections\">展示分区（JSON）</label><textarea id=\"src-sections\" name=\"sections\" rows=\"6\" spellcheck=\"false\" required>{sections}</textarea><p class=\"field-help\">形如 {{\"main\":{{\"label\":\"基本信息\",\"columns\":[{{\"key\":\"status\",\"label\":\"状态\",\"kind\":\"text\"}}]}}}}。</p></div>\
         <button type=\"submit\">保存</button></form>",
        token = escape_text(&csrf(&token, PURPOSE)),
        sections = escape_text(EXAMPLE_SECTIONS),
    );
    let caps = super::shell::caps(&pool, &token).await;
    private(Html(super::shell::page_caps(
        "外部数据源",
        &super::shell::rails("/settings/external"),
        &[],
        &[],
        &content,
        &caps,
    )))
}

const EXAMPLE_SECTIONS: &str =
    r#"{"main":{"label":"基本信息","columns":[{"key":"status","label":"状态","kind":"text"}]}}"#;

pub(super) async fn save(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    Form(input): Form<SourceForm>,
) -> Response {
    let Some(token) = super::session::cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    let Some(admin) = super::admin::admin(&pool, &token).await else {
        return private(StatusCode::FORBIDDEN);
    };
    if !admin.company {
        return private(StatusCode::FORBIDDEN);
    }
    if input.csrf != csrf(&token, PURPOSE) {
        return private(StatusCode::FORBIDDEN);
    }
    let name = input.name.trim();
    let pages: Vec<String> = input
        .pages
        .split([',', '，', ' ', '\n', '\t'])
        .map(str::trim)
        .filter(|page| !page.is_empty() && page.matches('/').count() == 1)
        .map(str::to_owned)
        .collect();
    let sections = serde_json::from_str::<Value>(&input.sections)
        .ok()
        .filter(Value::is_object);
    let endpoint = input.endpoint.trim();
    let parsed = url::Url::parse(endpoint);
    let ok = !name.is_empty()
        && name.len() <= 64
        && !input.tool.trim().is_empty()
        && !pages.is_empty()
        && sections.is_some()
        && parsed.is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
        });
    if !ok {
        return private(Redirect::to("/settings/external?error=form"));
    }
    let query_arg = if input.query_arg.trim().is_empty() {
        "q"
    } else {
        input.query_arg.trim()
    };
    let items_key = if input.items_key.trim().is_empty() {
        "items"
    } else {
        input.items_key.trim()
    };
    let _ = sqlx::query(
        "INSERT INTO oams.external_sources
             (name, endpoint, tool, pages, query_arg, items_key, title_key,
              identifier_key, sections, created_by, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9::jsonb, $10::text::uuid, now())
         ON CONFLICT (name) DO UPDATE SET
             endpoint = EXCLUDED.endpoint, tool = EXCLUDED.tool, pages = EXCLUDED.pages,
             query_arg = EXCLUDED.query_arg, items_key = EXCLUDED.items_key,
             title_key = EXCLUDED.title_key, identifier_key = EXCLUDED.identifier_key,
             sections = EXCLUDED.sections, updated_at = now()",
    )
    .bind(name)
    .bind(endpoint)
    .bind(input.tool.trim())
    .bind(&pages)
    .bind(query_arg)
    .bind(items_key)
    .bind(input.title_key.trim())
    .bind(input.identifier_key.trim())
    .bind(input.sections.trim())
    .bind(&admin.member)
    .execute(&pool)
    .await;
    private(Redirect::to("/settings/external"))
}

#[derive(Deserialize)]
pub(super) struct ToggleForm {
    csrf: String,
    name: String,
    status: String,
}

pub(super) async fn status(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    Form(input): Form<ToggleForm>,
) -> Response {
    let Some(token) = super::session::cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    let Some(admin) = super::admin::admin(&pool, &token).await else {
        return private(StatusCode::FORBIDDEN);
    };
    if !admin.company || input.csrf != csrf(&token, PURPOSE) {
        return private(StatusCode::FORBIDDEN);
    }
    let status = if input.status == "active" {
        "active"
    } else {
        "disabled"
    };
    let _ =
        sqlx::query("UPDATE oams.external_sources SET status=$2, updated_at=now() WHERE name=$1")
            .bind(input.name.trim())
            .bind(status)
            .execute(&pool)
            .await;
    private(Redirect::to("/settings/external"))
}

#[derive(Deserialize)]
pub(super) struct NameForm {
    csrf: String,
    name: String,
}

pub(super) async fn delete(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    Form(input): Form<NameForm>,
) -> Response {
    let Some(token) = super::session::cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    let Some(admin) = super::admin::admin(&pool, &token).await else {
        return private(StatusCode::FORBIDDEN);
    };
    if !admin.company || input.csrf != csrf(&token, PURPOSE) {
        return private(StatusCode::FORBIDDEN);
    }
    let _ = sqlx::query("DELETE FROM oams.external_sources WHERE name=$1")
        .bind(input.name.trim())
        .execute(&pool)
        .await;
    private(Redirect::to("/settings/external"))
}
