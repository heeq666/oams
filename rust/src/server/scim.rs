//! SCIM 2.0 成员供给：HR / 身份目录把成员推给 OAMS，或从 OAMS 读成员。
//!
//! 令牌按身份提供商签发，只存 SHA-256 摘要；停用提供商即全部失效。
//! 成员仍由 OAMS 本地管理：SCIM 只建成员、改账号与姓名、启停状态，
//! 不建岗位、不授权、不按组写权限。组（Groups）只读，来自部门与在职岗位。
//!
//! 已实现：ServiceProviderConfig、用户增删改查、按 userName/active 过滤、
//! 组只读。批量、排序、ETag、密码同步不在范围内。

use super::identity::{Provider, base_url, guard, provider};
use super::pages::{csrf, escape_text};
use super::session::{digest, private};
use axum::{
    Router,
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Json, Redirect, Response},
    routing::{get, post},
};
use rand::RngCore;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::HashMap;

const FORM: &[u8] = b"oams:scim-form:v1";
const USER_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:User";
const GROUP_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:Group";
const LIST_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:ListResponse";
const ERROR_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:Error";
const PATCH_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:PatchOp";

pub(super) fn routes() -> Router<PgPool> {
    Router::new()
        .route("/settings/identity/{id}/scim", get(scim_page))
        .route("/settings/identity/{id}/scim-token", post(create_token))
        .route(
            "/settings/identity/{id}/scim-token/{token}/revoke",
            post(revoke_token),
        )
        .route("/scim/v2/{id}/ServiceProviderConfig", get(service_config))
        .route("/scim/v2/{id}/Schemas", get(schemas))
        .route("/scim/v2/{id}/Users", get(list_users).post(create_user))
        .route("/scim/v2/{id}/Bulk", post(bulk))
        .route(
            "/scim/v2/{id}/Users/{uid}",
            get(get_user)
                .put(replace_user)
                .patch(patch_user)
                .delete(delete_user),
        )
        .route("/scim/v2/{id}/Groups", get(list_groups))
        .route("/scim/v2/{id}/Groups/{gid}", get(get_group))
}

// ---- 令牌设置页 -----------------------------------------------------------

async fn scim_page(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (token, _) = match guard(&pool, &headers, "/settings/identity").await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let Some(row) = provider(&pool, &id).await else {
        return private(StatusCode::NOT_FOUND);
    };
    let tokens: Vec<(String, String, String, Option<String>)> = sqlx::query_as(
        "SELECT token_id::text, label,
                to_char(created_at AT TIME ZONE 'Asia/Shanghai', 'YYYY-MM-DD HH24:MI'),
                to_char(last_used_at AT TIME ZONE 'Asia/Shanghai', 'YYYY-MM-DD HH24:MI')
           FROM oams.identity_scim_tokens
          WHERE provider_id = $1::text::uuid AND revoked_at IS NULL
          ORDER BY created_at DESC",
    )
    .bind(&id)
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let base = format!("{}/scim/v2/{}", base_url(), row.provider_id);
    let mut list = String::new();
    if tokens.is_empty() {
        list.push_str("<p class=\"sub\">还没有有效的 SCIM 令牌。生成后只显示一次。</p>");
    } else {
        list.push_str("<table><thead><tr><th>用途</th><th>创建时间</th><th>最近使用</th><th></th></tr></thead><tbody>");
        for (token_id, label, created, used) in &tokens {
            list.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td class=\"actions\"><form method=\"post\" action=\"/settings/identity/{}/scim-token/{}/revoke\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><button type=\"submit\">撤销</button></form></td></tr>",
                escape_text(if label.is_empty() { "未命名" } else { label }),
                escape_text(created),
                escape_text(used.as_deref().unwrap_or("未使用")),
                escape_text(&id),
                escape_text(token_id),
                csrf(&token, FORM),
            ));
        }
        list.push_str("</tbody></table>");
    }
    let heading = super::shell::back_title(
        &format!("SCIM 2.0 · {}", escape_text(&row.name)),
        "/settings/identity",
        "返回身份提供商",
    );
    let content = format!(
        "<div class=\"wh-page-head\"><div>{heading}<p class=\"sub\">把下面这个 Base URL 和令牌填到 HR 或身份目录的 SCIM 连接里。</p></div></div>
        <section class=\"card\"><h2>连接信息</h2><div class=\"form-row\"><div class=\"field wide\"><label>Base URL</label><input value=\"{base}\" readonly></div></div><p class=\"sub\">支持 <code>GET/POST /Users</code>、<code>GET/PUT/PATCH/DELETE /Users/{{id}}</code>、<code>GET /Groups</code>、<code>GET /Groups/{{id}}</code>、<code>GET /ServiceProviderConfig</code>。鉴权方式：HTTP Bearer 令牌。</p></section>
        <section class=\"card\"><h2>生成令牌</h2><form method=\"post\" action=\"/settings/identity/{id}/scim-token\"><input type=\"hidden\" name=\"csrf\" value=\"{csrf}\"><div class=\"form-row\"><div class=\"field\"><label for=\"label\">用途</label><input id=\"label\" name=\"label\" maxlength=\"80\" placeholder=\"例如：HR 系统同步\"></div></div><div class=\"wh-page-actions\"><button type=\"submit\">生成</button></div></form></section>
        <section class=\"card\"><h2>有效令牌</h2>{list}</section>
        <section class=\"card\"><h2>边界</h2><p class=\"sub\">SCIM 只维护成员本身：账号、姓名、在职/停用。岗位、部门与权限仍要在 OAMS 里安排；组只读，来自部门和在职岗位。停用成员会立即吊销其登录会话。</p></section>",
        id = escape_text(&id),
        csrf = csrf(&token, FORM),
    );
    let caps = super::shell::caps(&pool, &token).await;
    private(Html(super::shell::page_caps(
        "SCIM 2.0",
        &super::shell::rails("/settings/identity"),
        &[],
        &[],
        &content,
        &caps,
    )))
}

async fn create_token(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (token, member) = match guard(&pool, &headers, "/settings/identity").await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let data = super::identity::pairs(&body);
    if super::identity::form_value(&data, "csrf") != csrf(&token, FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let Some(row) = provider(&pool, &id).await else {
        return private(StatusCode::NOT_FOUND);
    };
    let label = super::identity::form_value(&data, "label").to_owned();
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let plain = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, bytes);
    let stored = sqlx::query(
        "INSERT INTO oams.identity_scim_tokens (provider_id, label, token_digest, created_by)
         VALUES ($1::text::uuid, $2, $3, $4::text::uuid)",
    )
    .bind(&row.provider_id)
    .bind(&label)
    .bind(digest(&plain))
    .bind(&member)
    .execute(&pool)
    .await;
    if stored.is_err() {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    let _ = super::identity::audit(
        &pool,
        Some(&member),
        "identity_provider.scim_token_created",
        &row.provider_id,
        &format!("为「{}」生成了 SCIM 令牌", row.name),
        json!({"label": label}),
    )
    .await;
    let heading = super::shell::back_title(
        "SCIM 令牌已生成",
        &format!("/settings/identity/{}/scim", row.provider_id),
        "返回 SCIM 设置",
    );
    let content = format!(
        "<div class=\"wh-page-head\"><div>{heading}<p class=\"sub\">只显示这一次，请现在复制到 HR 或身份目录里。</p></div></div>
        <section class=\"card\"><div class=\"field wide\"><label>Bearer 令牌</label><input value=\"{plain}\" readonly autocomplete=\"off\"></div><p class=\"sub\">关闭页面后无法再次查看；丢失就撤销后重新生成。</p></section>",
        plain = escape_text(&plain),
    );
    let caps = super::shell::caps(&pool, &token).await;
    private(Html(super::shell::page_caps(
        "SCIM 令牌",
        &super::shell::rails("/settings/identity"),
        &[],
        &[],
        &content,
        &caps,
    )))
}

async fn revoke_token(
    State(pool): State<PgPool>,
    Path((id, token_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (token, member) = match guard(&pool, &headers, "/settings/identity").await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let data = super::identity::pairs(&body);
    if super::identity::form_value(&data, "csrf") != csrf(&token, FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let changed = sqlx::query(
        "UPDATE oams.identity_scim_tokens SET revoked_at = now()
          WHERE token_id = $1::text::uuid AND provider_id = $2::text::uuid AND revoked_at IS NULL",
    )
    .bind(&token_id)
    .bind(&id)
    .execute(&pool)
    .await
    .map(|done| done.rows_affected())
    .unwrap_or(0);
    if changed == 1 {
        let _ = super::identity::audit(
            &pool,
            Some(&member),
            "identity_provider.scim_token_revoked",
            &id,
            "撤销了一个 SCIM 令牌",
            json!({}),
        )
        .await;
    }
    private(Redirect::to(&format!("/settings/identity/{id}/scim")))
}

// ---- SCIM 鉴权与响应 -------------------------------------------------------

struct Auth {
    provider: Provider,
    actor: Option<String>,
}

fn scim_response(status: StatusCode, body: Value) -> Response {
    let mut response = (status, Json(body)).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/scim+json"),
    );
    private(response)
}

fn scim_error(status: StatusCode, detail: &str, scim_type: Option<&str>) -> Response {
    let mut body = json!({
        "schemas": [ERROR_SCHEMA],
        "detail": detail,
        "status": status.as_u16().to_string(),
    });
    if let Some(kind) = scim_type {
        body["scimType"] = json!(kind);
    }
    scim_response(status, body)
}

fn unauthorized(detail: &str) -> Response {
    let mut response = scim_error(StatusCode::UNAUTHORIZED, detail, None);
    response
        .headers_mut()
        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    response
}

#[allow(clippy::result_large_err)]
async fn authenticate(pool: &PgPool, id: &str, headers: &HeaderMap) -> Result<Auth, Response> {
    let Some(row) = provider(pool, id).await else {
        return Err(scim_error(StatusCode::NOT_FOUND, "身份提供商不存在", None));
    };
    if row.status != "active" {
        return Err(scim_error(StatusCode::FORBIDDEN, "身份提供商未启用", None));
    }
    let Some(token) = super::session::bearer(headers) else {
        return Err(unauthorized("需要 Bearer 令牌"));
    };
    let actor: Option<(String, Option<String>)> = sqlx::query_as(
        "UPDATE oams.identity_scim_tokens SET last_used_at = now()
          WHERE provider_id = $1::text::uuid AND token_digest = $2 AND revoked_at IS NULL
          RETURNING token_id::text, created_by::text",
    )
    .bind(&row.provider_id)
    .bind(digest(token))
    .fetch_optional(pool)
    .await
    .map_err(|_| scim_error(StatusCode::SERVICE_UNAVAILABLE, "数据库不可用", None))?;
    let Some((_, actor)) = actor else {
        return Err(unauthorized("SCIM 令牌无效或已撤销"));
    };
    Ok(Auth {
        provider: row,
        actor,
    })
}

// ---- 用户 -----------------------------------------------------------------

struct UserRow {
    member_id: String,
    username: String,
    display_name: String,
    status: String,
    created: String,
    updated: String,
}

fn user_resource(base: &str, row: &UserRow) -> Value {
    let active = row.status == "active";
    json!({
        "schemas": [USER_SCHEMA],
        "id": row.member_id,
        "userName": row.username,
        "name": { "formatted": row.display_name },
        "displayName": row.display_name,
        "active": active,
        "meta": {
            "resourceType": "User",
            "created": row.created,
            "lastModified": row.updated,
            "version": user_version(row),
            "location": format!("{base}/Users/{}", row.member_id),
        }
    })
}

const USER_SELECT: &str = "SELECT member_id::text, COALESCE(username, employee_code, ''),
        display_name, employment_status,
        to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'),
        to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')
   FROM oams.workforce_members";

async fn load_user(pool: &PgPool, uid: &str) -> Result<Option<UserRow>, sqlx::Error> {
    let found: Option<(String, String, String, String, String, String)> =
        sqlx::query_as(&format!("{USER_SELECT} WHERE member_id = $1::text::uuid"))
            .bind(uid)
            .fetch_optional(pool)
            .await?;
    Ok(found.map(|row| UserRow {
        member_id: row.0,
        username: row.1,
        display_name: row.2,
        status: row.3,
        created: row.4,
        updated: row.5,
    }))
}

#[derive(Deserialize)]
struct ListQuery {
    #[serde(rename = "startIndex")]
    start_index: Option<usize>,
    count: Option<usize>,
    filter: Option<String>,
    #[serde(rename = "sortBy")]
    sort_by: Option<String>,
    #[serde(rename = "sortOrder")]
    sort_order: Option<String>,
}

fn parse_filter(filter: &str) -> Option<(String, String)> {
    let value = filter.trim();
    let lower = value.to_ascii_lowercase();
    let at = lower.find(" eq ")?;
    let attr = value[..at].trim().to_ascii_lowercase();
    let rest = value[at + 4..].trim().trim_matches('"').trim();
    (!attr.is_empty() && !rest.is_empty()).then(|| (attr, rest.to_owned()))
}

async fn list_users(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<ListQuery>,
) -> Response {
    let auth = match authenticate(&pool, &id, &headers).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let base = format!("{}/scim/v2/{}", base_url(), auth.provider.provider_id);
    let start = query.start_index.unwrap_or(1).max(1);
    let count = query.count.unwrap_or(100).clamp(1, 200);
    let mut sql = format!(
        "{USER_SELECT} WHERE ($1 = '' OR lower(COALESCE(username, employee_code, '')) = lower($1))"
    );
    let mut filter_value = String::new();
    let mut active_filter: Option<bool> = None;
    if let Some(filter) = query
        .filter
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        let Some((attr, value)) = parse_filter(filter) else {
            return scim_error(
                StatusCode::BAD_REQUEST,
                "不支持的 filter 表达式",
                Some("invalidFilter"),
            );
        };
        match attr.as_str() {
            "username" => {
                filter_value = value;
            }
            "active" => match value.to_ascii_lowercase().as_str() {
                "true" => active_filter = Some(true),
                "false" => active_filter = Some(false),
                _ => {
                    return scim_error(
                        StatusCode::BAD_REQUEST,
                        "active 只能是 true 或 false",
                        Some("invalidFilter"),
                    );
                }
            },
            _ => {
                return scim_error(
                    StatusCode::BAD_REQUEST,
                    "只支持 userName 与 active 过滤",
                    Some("invalidFilter"),
                );
            }
        }
    }
    if let Some(active) = active_filter {
        sql.push_str(if active {
            " AND employment_status = 'active'"
        } else {
            " AND employment_status <> 'active'"
        });
    }
    let sort_column = match query
        .sort_by
        .as_deref()
        .map(|value| value.to_ascii_lowercase())
        .as_deref()
    {
        Some("username") => "COALESCE(username, employee_code, '')",
        Some("displayname") | Some("name.formatted") => "display_name",
        Some("meta.created") | Some("created") => "created_at",
        Some("meta.lastmodified") | Some("lastmodified") => "updated_at",
        _ => "display_name",
    };
    let order = if query.sort_order.as_deref().is_some_and(|value| {
        value.eq_ignore_ascii_case("descending") || value.eq_ignore_ascii_case("desc")
    }) {
        "DESC"
    } else {
        "ASC"
    };
    sql.push_str(&format!(
        " ORDER BY {sort_column} {order} LIMIT $2 OFFSET $3"
    ));
    let request = sqlx::query_as::<_, (String, String, String, String, String, String)>(&sql)
        .bind(&filter_value)
        .bind(count as i64)
        .bind((start - 1) as i64);
    let rows = match request.fetch_all(&pool).await {
        Ok(rows) => rows,
        Err(_) => return scim_error(StatusCode::SERVICE_UNAVAILABLE, "数据库不可用", None),
    };
    let resources: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            user_resource(
                &base,
                &UserRow {
                    member_id: row.0,
                    username: row.1,
                    display_name: row.2,
                    status: row.3,
                    created: row.4,
                    updated: row.5,
                },
            )
        })
        .collect();
    scim_response(
        StatusCode::OK,
        json!({
            "schemas": [LIST_SCHEMA],
            "totalResults": resources.len(),
            "startIndex": start,
            "itemsPerPage": resources.len(),
            "Resources": resources,
        }),
    )
}

#[derive(Deserialize)]
struct UserInput {
    #[serde(rename = "userName")]
    username: Option<String>,
    #[serde(rename = "displayName")]
    display_name: Option<String>,
    name: Option<NameInput>,
    active: Option<bool>,
    password: Option<String>,
}

#[derive(Deserialize)]
struct NameInput {
    formatted: Option<String>,
}

fn user_display(input: &UserInput) -> String {
    input
        .display_name
        .as_deref()
        .or_else(|| {
            input
                .name
                .as_ref()
                .and_then(|name| name.formatted.as_deref())
        })
        .unwrap_or("")
        .trim()
        .to_owned()
}

fn password_error(password: &str) -> Option<&'static str> {
    let length = password.chars().count();
    if !(8..=200).contains(&length) {
        return Some("密码长度需在 8 到 200 个字符之间");
    }
    None
}

#[allow(clippy::result_large_err)]
async fn set_password(
    pool: &PgPool,
    auth: &Auth,
    uid: &str,
    password: &str,
) -> Result<(), Response> {
    if let Some(error) = password_error(password) {
        return Err(scim_error(
            StatusCode::BAD_REQUEST,
            error,
            Some("invalidValue"),
        ));
    }
    let hash = super::passwords::hash(password)
        .map_err(|_| scim_error(StatusCode::SERVICE_UNAVAILABLE, "密码无法保存", None))?;
    let mut tx = pool
        .begin()
        .await
        .map_err(|_| scim_error(StatusCode::SERVICE_UNAVAILABLE, "数据库不可用", None))?;
    let changed = sqlx::query(
        "UPDATE oams.workforce_members
            SET password_hash = $2, token_version = token_version + 1, updated_at = now()
          WHERE member_id = $1::text::uuid",
    )
    .bind(uid)
    .bind(&hash)
    .execute(&mut *tx)
    .await
    .map(|done| done.rows_affected())
    .unwrap_or(0);
    if changed != 1 {
        return Err(scim_error(StatusCode::NOT_FOUND, "成员不存在", None));
    }
    let _ = sqlx::query(
        "UPDATE oams.workforce_sessions SET revoked_at = now()
          WHERE member_id = $1::text::uuid AND revoked_at IS NULL",
    )
    .bind(uid)
    .execute(&mut *tx)
    .await;
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason)
         VALUES ($1::text::uuid, 'scim.password_set', 'member', $2::text::uuid, 'SCIM 同步了成员密码')",
    )
    .bind(auth.actor.as_deref())
    .bind(uid)
    .execute(&mut *tx)
    .await;
    tx.commit()
        .await
        .map_err(|_| scim_error(StatusCode::SERVICE_UNAVAILABLE, "数据库不可用", None))
}

fn user_version(row: &UserRow) -> String {
    let digest = Sha256::digest(format!("{}:{}", row.member_id, row.updated).as_bytes());
    digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn user_etag(row: &UserRow) -> String {
    format!("W/\"{}\"", user_version(row))
}

fn attach_etag(mut response: Response, row: &UserRow) -> Response {
    if let Ok(value) = HeaderValue::from_str(&user_etag(row)) {
        response.headers_mut().insert(header::ETAG, value);
    }
    response
}

fn if_match_ok(headers: &HeaderMap, row: &UserRow) -> bool {
    let Some(value) = headers
        .get(header::IF_MATCH)
        .and_then(|value| value.to_str().ok())
    else {
        return true;
    };
    let current = user_version(row);
    value.split(',').any(|item| {
        let item = item.trim();
        item == "*"
            || item == user_etag(row)
            || item.trim_start_matches("W/").trim_matches('"') == current
            || item.trim_matches('"') == current
    })
}

#[allow(clippy::result_large_err)]
async fn create_core(pool: &PgPool, auth: &Auth, input: &UserInput) -> Result<UserRow, Response> {
    let username = input.username.as_deref().unwrap_or("").trim().to_owned();
    let display = user_display(input);
    if username.is_empty() {
        return Err(scim_error(
            StatusCode::BAD_REQUEST,
            "userName 必填",
            Some("invalidValue"),
        ));
    }
    if display.is_empty() {
        return Err(scim_error(
            StatusCode::BAD_REQUEST,
            "displayName 或 name.formatted 必填",
            Some("invalidValue"),
        ));
    }
    if username.len() > 40 || display.len() > 80 {
        return Err(scim_error(
            StatusCode::BAD_REQUEST,
            "账号最长 40 个字符，姓名最长 80 个字符",
            Some("invalidValue"),
        ));
    }
    let status = if input.active.unwrap_or(true) {
        "active"
    } else {
        "suspended"
    };
    let created: Option<String> = sqlx::query_scalar(
        "INSERT INTO oams.workforce_members (username, display_name, employment_status)
         VALUES ($1, $2, $3)
         ON CONFLICT DO NOTHING
         RETURNING member_id::text",
    )
    .bind(&username)
    .bind(&display)
    .bind(status)
    .fetch_optional(pool)
    .await
    .unwrap_or(None);
    let Some(member) = created else {
        return Err(scim_error(
            StatusCode::CONFLICT,
            "账号已存在",
            Some("uniqueness"),
        ));
    };
    if let Some(password) = input.password.as_deref()
        && let Err(response) = set_password(pool, auth, &member, password).await
    {
        return Err(response);
    }
    let _ = super::identity::audit(
        pool,
        auth.actor.as_deref(),
        "scim.user_created",
        &auth.provider.provider_id,
        &format!("SCIM 新建成员「{display}」"),
        json!({"member_id": member, "userName": username}),
    )
    .await;
    load_user(pool, &member)
        .await
        .ok()
        .flatten()
        .ok_or_else(|| {
            scim_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "成员已创建，但读取失败",
                None,
            )
        })
}

#[allow(clippy::result_large_err)]
async fn update_profile(
    pool: &PgPool,
    uid: &str,
    username: &str,
    display: &str,
) -> Result<(), Response> {
    if username.len() > 40 || display.len() > 80 {
        return Err(scim_error(
            StatusCode::BAD_REQUEST,
            "账号或姓名过长",
            Some("invalidValue"),
        ));
    }
    let changed = sqlx::query(
        "UPDATE oams.workforce_members
            SET username = $2, display_name = $3, updated_at = now()
          WHERE member_id = $1::text::uuid",
    )
    .bind(uid)
    .bind(username)
    .bind(display)
    .execute(pool)
    .await;
    match changed {
        Ok(done) if done.rows_affected() == 1 => Ok(()),
        Ok(_) => Err(scim_error(StatusCode::NOT_FOUND, "成员不存在", None)),
        Err(error)
            if error
                .as_database_error()
                .is_some_and(|db| db.is_unique_violation()) =>
        {
            Err(scim_error(
                StatusCode::CONFLICT,
                "账号已存在",
                Some("uniqueness"),
            ))
        }
        Err(_) => Err(scim_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "数据库不可用",
            None,
        )),
    }
}

#[allow(clippy::result_large_err)]
async fn set_active(pool: &PgPool, auth: &Auth, uid: &str, active: bool) -> Result<(), Response> {
    super::admin::change_member_status(
        pool,
        auth.actor.as_deref(),
        uid,
        if active { "active" } else { "suspended" },
        if active {
            "SCIM 启用成员"
        } else {
            "SCIM 停用成员"
        },
    )
    .await
    .map(|_| ())
    .map_err(|_| scim_error(StatusCode::SERVICE_UNAVAILABLE, "更新成员状态失败", None))
}

#[allow(clippy::result_large_err)]
async fn replace_core(
    pool: &PgPool,
    auth: &Auth,
    uid: &str,
    input: &UserInput,
) -> Result<UserRow, Response> {
    let username = input.username.as_deref().unwrap_or("").trim().to_owned();
    let display = user_display(input);
    if username.is_empty() || display.is_empty() {
        return Err(scim_error(
            StatusCode::BAD_REQUEST,
            "userName 与 displayName 必填",
            Some("invalidValue"),
        ));
    }
    update_profile(pool, uid, &username, &display).await?;
    if let Some(active) = input.active {
        set_active(pool, auth, uid, active).await?;
    }
    if let Some(password) = input.password.as_deref() {
        set_password(pool, auth, uid, password).await?;
    }
    load_user(pool, uid)
        .await
        .ok()
        .flatten()
        .ok_or_else(|| scim_error(StatusCode::NOT_FOUND, "成员不存在", None))
}

#[derive(Deserialize)]
struct PatchBody {
    #[serde(rename = "Operations")]
    operations: Option<Vec<PatchOperation>>,
}

#[derive(Deserialize)]
struct PatchOperation {
    op: String,
    path: Option<String>,
    value: Option<Value>,
}

#[allow(clippy::result_large_err)]
async fn patch_core(
    pool: &PgPool,
    auth: &Auth,
    uid: &str,
    operations: Vec<PatchOperation>,
) -> Result<UserRow, Response> {
    let Some(mut current) = load_user(pool, uid)
        .await
        .map_err(|_| scim_error(StatusCode::SERVICE_UNAVAILABLE, "数据库不可用", None))?
    else {
        return Err(scim_error(StatusCode::NOT_FOUND, "成员不存在", None));
    };
    let mut username = current.username.clone();
    let mut display = current.display_name.clone();
    let mut active = current.status == "active";
    let mut password: Option<String> = None;
    let mut profile_changed = false;
    for operation in operations {
        let op = operation.op.to_ascii_lowercase();
        if !matches!(op.as_str(), "add" | "replace") {
            return Err(scim_error(
                StatusCode::BAD_REQUEST,
                "只支持 add / replace",
                Some("invalidSyntax"),
            ));
        }
        let path = operation.path.as_deref().unwrap_or("").to_ascii_lowercase();
        match path.as_str() {
            "active" | "" => {
                if path.is_empty() {
                    if let Some(value) = operation.value.as_ref() {
                        if let Some(next) = value.get("active").and_then(Value::as_bool) {
                            active = next;
                        }
                        if let Some(next) = value.get("userName").and_then(Value::as_str) {
                            username = next.to_owned();
                            profile_changed = true;
                        }
                        if let Some(next) = value
                            .get("displayName")
                            .and_then(Value::as_str)
                            .or_else(|| value.pointer("/name/formatted").and_then(Value::as_str))
                        {
                            display = next.to_owned();
                            profile_changed = true;
                        }
                        if let Some(next) = value.get("password").and_then(Value::as_str) {
                            password = Some(next.to_owned());
                        }
                    }
                } else if let Some(next) = operation.value.as_ref().and_then(Value::as_bool) {
                    active = next;
                } else {
                    return Err(scim_error(
                        StatusCode::BAD_REQUEST,
                        "active 的值必须是布尔",
                        Some("invalidValue"),
                    ));
                }
            }
            "username" => {
                if let Some(next) = operation.value.as_ref().and_then(Value::as_str) {
                    username = next.to_owned();
                    profile_changed = true;
                }
            }
            "displayname" | "name.formatted" => {
                if let Some(next) = operation.value.as_ref().and_then(Value::as_str) {
                    display = next.to_owned();
                    profile_changed = true;
                }
            }
            "password" => {
                if let Some(next) = operation.value.as_ref().and_then(Value::as_str) {
                    password = Some(next.to_owned());
                } else {
                    return Err(scim_error(
                        StatusCode::BAD_REQUEST,
                        "password 的值必须是字符串",
                        Some("invalidValue"),
                    ));
                }
            }
            _ => {
                return Err(scim_error(
                    StatusCode::BAD_REQUEST,
                    "不支持的 path",
                    Some("invalidPath"),
                ));
            }
        }
    }
    if profile_changed {
        update_profile(pool, uid, &username, &display).await?;
    }
    if active != (current.status == "active") {
        set_active(pool, auth, uid, active).await?;
    }
    if let Some(password) = password.as_deref() {
        set_password(pool, auth, uid, password).await?;
    }
    match load_user(pool, uid).await {
        Ok(Some(row)) => {
            current = row;
            Ok(current)
        }
        Ok(None) => Err(scim_error(StatusCode::NOT_FOUND, "成员不存在", None)),
        Err(_) => Err(scim_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "数据库不可用",
            None,
        )),
    }
}

#[allow(clippy::result_large_err)]
async fn delete_core(pool: &PgPool, auth: &Auth, uid: &str) -> Result<(), Response> {
    set_active(pool, auth, uid, false).await
}

#[allow(clippy::result_large_err)]
fn parse_user(body: &Bytes) -> Result<UserInput, Response> {
    serde_json::from_slice(body).map_err(|_| {
        scim_error(
            StatusCode::BAD_REQUEST,
            "请求体不是有效的 JSON",
            Some("invalidSyntax"),
        )
    })
}

async fn create_user(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let auth = match authenticate(&pool, &id, &headers).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let input = match parse_user(&body) {
        Ok(value) => value,
        Err(response) => return response,
    };
    match create_core(&pool, &auth, &input).await {
        Ok(row) => {
            let base = format!("{}/scim/v2/{}", base_url(), auth.provider.provider_id);
            let mut response = scim_response(StatusCode::CREATED, user_resource(&base, &row));
            if let Ok(value) = HeaderValue::from_str(&format!("{base}/Users/{}", row.member_id)) {
                response.headers_mut().insert(header::LOCATION, value);
            }
            attach_etag(response, &row)
        }
        Err(response) => response,
    }
}

async fn get_user(
    State(pool): State<PgPool>,
    Path((id, uid)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let auth = match authenticate(&pool, &id, &headers).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    match load_user(&pool, &uid).await {
        Ok(Some(row)) => {
            let response = scim_response(
                StatusCode::OK,
                user_resource(
                    &format!("{}/scim/v2/{}", base_url(), auth.provider.provider_id),
                    &row,
                ),
            );
            attach_etag(response, &row)
        }
        Ok(None) => scim_error(StatusCode::NOT_FOUND, "成员不存在", None),
        Err(_) => scim_error(StatusCode::SERVICE_UNAVAILABLE, "数据库不可用", None),
    }
}

async fn replace_user(
    State(pool): State<PgPool>,
    Path((id, uid)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let auth = match authenticate(&pool, &id, &headers).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let input = match parse_user(&body) {
        Ok(value) => value,
        Err(response) => return response,
    };
    match load_user(&pool, &uid).await {
        Ok(Some(current)) if !if_match_ok(&headers, &current) => {
            return scim_error(
                StatusCode::PRECONDITION_FAILED,
                "版本已变化，请先读取最新成员",
                None,
            );
        }
        Ok(Some(_)) => {}
        Ok(None) => return scim_error(StatusCode::NOT_FOUND, "成员不存在", None),
        Err(_) => return scim_error(StatusCode::SERVICE_UNAVAILABLE, "数据库不可用", None),
    }
    match replace_core(&pool, &auth, &uid, &input).await {
        Ok(row) => {
            let response = scim_response(
                StatusCode::OK,
                user_resource(
                    &format!("{}/scim/v2/{}", base_url(), auth.provider.provider_id),
                    &row,
                ),
            );
            attach_etag(response, &row)
        }
        Err(response) => response,
    }
}

async fn patch_user(
    State(pool): State<PgPool>,
    Path((id, uid)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let auth = match authenticate(&pool, &id, &headers).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let patch: PatchBody = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => {
            return scim_error(
                StatusCode::BAD_REQUEST,
                "请求体不是有效的 JSON",
                Some("invalidSyntax"),
            );
        }
    };
    let Some(operations) = patch.operations else {
        return scim_error(
            StatusCode::BAD_REQUEST,
            "缺少 Operations",
            Some("invalidSyntax"),
        );
    };
    match load_user(&pool, &uid).await {
        Ok(Some(current)) if !if_match_ok(&headers, &current) => {
            return scim_error(
                StatusCode::PRECONDITION_FAILED,
                "版本已变化，请先读取最新成员",
                None,
            );
        }
        Ok(Some(_)) => {}
        Ok(None) => return scim_error(StatusCode::NOT_FOUND, "成员不存在", None),
        Err(_) => return scim_error(StatusCode::SERVICE_UNAVAILABLE, "数据库不可用", None),
    }
    match patch_core(&pool, &auth, &uid, operations).await {
        Ok(row) => {
            let response = scim_response(
                StatusCode::OK,
                user_resource(
                    &format!("{}/scim/v2/{}", base_url(), auth.provider.provider_id),
                    &row,
                ),
            );
            attach_etag(response, &row)
        }
        Err(response) => response,
    }
}

async fn delete_user(
    State(pool): State<PgPool>,
    Path((id, uid)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let auth = match authenticate(&pool, &id, &headers).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    match load_user(&pool, &uid).await {
        Ok(Some(current)) if !if_match_ok(&headers, &current) => {
            return scim_error(
                StatusCode::PRECONDITION_FAILED,
                "版本已变化，请先读取最新成员",
                None,
            );
        }
        Ok(Some(_)) => {}
        Ok(None) => return scim_error(StatusCode::NOT_FOUND, "成员不存在", None),
        Err(_) => return scim_error(StatusCode::SERVICE_UNAVAILABLE, "数据库不可用", None),
    }
    match delete_core(&pool, &auth, &uid).await {
        Ok(()) => private(StatusCode::NO_CONTENT),
        Err(response) => response,
    }
}

// ---- 批量 ----------------------------------------------------------------

#[derive(Deserialize)]
struct BulkBody {
    #[serde(rename = "Operations")]
    operations: Option<Vec<BulkOperation>>,
}

#[derive(Deserialize)]
struct BulkOperation {
    method: String,
    path: String,
    #[serde(rename = "bulkId")]
    bulk_id: Option<String>,
    data: Option<Value>,
}

fn substitute_bulk_ids(value: &mut Value, ids: &HashMap<String, String>) {
    match value {
        Value::String(text) => {
            if let Some(key) = text.strip_prefix("bulkId:")
                && let Some(id) = ids.get(key)
            {
                *text = id.clone();
            }
        }
        Value::Array(items) => {
            for item in items {
                substitute_bulk_ids(item, ids);
            }
        }
        Value::Object(map) => {
            for item in map.values_mut() {
                substitute_bulk_ids(item, ids);
            }
        }
        _ => {}
    }
}

async fn bulk(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let auth = match authenticate(&pool, &id, &headers).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let request: BulkBody = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => {
            return scim_error(
                StatusCode::BAD_REQUEST,
                "请求体不是有效的 JSON",
                Some("invalidSyntax"),
            );
        }
    };
    let operations = request.operations.unwrap_or_default();
    if operations.is_empty() {
        return scim_error(
            StatusCode::BAD_REQUEST,
            "Operations 不能为空",
            Some("invalidValue"),
        );
    }
    if operations.len() > 100 {
        return scim_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "单次批量最多 100 个操作",
            Some("tooMany"),
        );
    }
    let base = format!("{}/scim/v2/{}", base_url(), auth.provider.provider_id);
    let mut created: HashMap<String, String> = HashMap::new();
    let mut results = Vec::new();
    for operation in operations {
        let method = operation.method.to_ascii_uppercase();
        let mut path = operation.path.clone();
        for (key, id) in &created {
            path = path.replace(&format!("bulkId:{key}"), id);
        }
        let mut data = operation.data.clone().unwrap_or(Value::Null);
        substitute_bulk_ids(&mut data, &created);
        let target = path.trim_start_matches('/');
        let mut result = json!({
            "method": method,
            "path": path,
        });
        if let Some(bulk_id) = &operation.bulk_id {
            result["bulkId"] = json!(bulk_id);
        }
        let outcome: Result<(StatusCode, Option<Value>), Response> = match (method.as_str(), target)
        {
            ("POST", "Users") => match serde_json::from_value::<UserInput>(data) {
                Ok(input) => match create_core(&pool, &auth, &input).await {
                    Ok(row) => {
                        if let Some(bulk_id) = &operation.bulk_id {
                            created.insert(bulk_id.clone(), row.member_id.clone());
                        }
                        Ok((StatusCode::CREATED, Some(user_resource(&base, &row))))
                    }
                    Err(response) => Err(response),
                },
                Err(_) => Err(scim_error(
                    StatusCode::BAD_REQUEST,
                    "用户数据无效",
                    Some("invalidValue"),
                )),
            },
            ("PUT", _) if target.starts_with("Users/") => {
                let uid = &target[6..];
                match serde_json::from_value::<UserInput>(data) {
                    Ok(input) => match replace_core(&pool, &auth, uid, &input).await {
                        Ok(row) => Ok((StatusCode::OK, Some(user_resource(&base, &row)))),
                        Err(response) => Err(response),
                    },
                    Err(_) => Err(scim_error(
                        StatusCode::BAD_REQUEST,
                        "用户数据无效",
                        Some("invalidValue"),
                    )),
                }
            }
            ("PATCH", _) if target.starts_with("Users/") => {
                let uid = &target[6..];
                match serde_json::from_value::<PatchBody>(data) {
                    Ok(patch) => match patch.operations {
                        Some(operations) => match patch_core(&pool, &auth, uid, operations).await {
                            Ok(row) => Ok((StatusCode::OK, Some(user_resource(&base, &row)))),
                            Err(response) => Err(response),
                        },
                        None => Err(scim_error(
                            StatusCode::BAD_REQUEST,
                            "缺少 Operations",
                            Some("invalidSyntax"),
                        )),
                    },
                    Err(_) => Err(scim_error(
                        StatusCode::BAD_REQUEST,
                        "用户数据无效",
                        Some("invalidValue"),
                    )),
                }
            }
            ("DELETE", _) if target.starts_with("Users/") => {
                let uid = &target[6..];
                match delete_core(&pool, &auth, uid).await {
                    Ok(()) => Ok((StatusCode::NO_CONTENT, None)),
                    Err(response) => Err(response),
                }
            }
            _ => Err(scim_error(
                StatusCode::BAD_REQUEST,
                "批量只支持 /Users 的 POST/PUT/PATCH/DELETE",
                Some("invalidPath"),
            )),
        };
        match outcome {
            Ok((status, body)) => {
                result["status"] = json!(status.as_u16().to_string());
                if let Some(body) = body {
                    result["response"] = body;
                }
            }
            Err(response) => {
                let status = response.status();
                let body = axum::body::to_bytes(response.into_body(), 262_144)
                    .await
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                    .unwrap_or(Value::Null);
                result["status"] = json!(status.as_u16().to_string());
                if !body.is_null() {
                    result["response"] = body;
                }
            }
        }
        results.push(result);
    }
    scim_response(
        StatusCode::OK,
        json!({
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:BulkResponse"],
            "Operations": results,
        }),
    )
}

// ---- 组（只读） -----------------------------------------------------------

async fn list_groups(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let auth = match authenticate(&pool, &id, &headers).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let base = format!("{}/scim/v2/{}", base_url(), auth.provider.provider_id);
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT org_unit_id::text, name FROM oams.org_units
          WHERE status = 'active' ORDER BY name",
    )
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let resources: Vec<Value> = rows
        .into_iter()
        .map(|(group_id, name)| {
            json!({
                "schemas": [GROUP_SCHEMA],
                "id": group_id,
                "displayName": name,
                "meta": {
                    "resourceType": "Group",
                    "location": format!("{base}/Groups/{group_id}"),
                }
            })
        })
        .collect();
    scim_response(
        StatusCode::OK,
        json!({
            "schemas": [LIST_SCHEMA],
            "totalResults": resources.len(),
            "startIndex": 1,
            "itemsPerPage": resources.len(),
            "Resources": resources,
        }),
    )
}

async fn get_group(
    State(pool): State<PgPool>,
    Path((id, gid)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let auth = match authenticate(&pool, &id, &headers).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let base = format!("{}/scim/v2/{}", base_url(), auth.provider.provider_id);
    let group: Option<(String, String)> = sqlx::query_as(
        "SELECT org_unit_id::text, name FROM oams.org_units
          WHERE org_unit_id = $1::text::uuid AND status = 'active'",
    )
    .bind(&gid)
    .fetch_optional(&pool)
    .await
    .unwrap_or(None);
    let Some((group_id, name)) = group else {
        return scim_error(StatusCode::NOT_FOUND, "部门不存在", None);
    };
    let members: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT DISTINCT m.member_id::text, COALESCE(m.username, m.employee_code, ''), m.display_name
           FROM oams.positions p
           JOIN oams.position_assignments a ON a.position_id = p.position_id
           JOIN oams.workforce_members m ON m.member_id = a.member_id
          WHERE p.org_unit_id = $1::text::uuid AND a.status = 'active'
            AND m.employment_status = 'active'
          ORDER BY m.display_name",
    )
    .bind(&group_id)
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let members: Vec<Value> = members
        .into_iter()
        .map(|(member_id, username, display)| {
            json!({
                "value": member_id,
                "display": display,
                "$ref": format!("{base}/Users/{member_id}"),
                "userName": username,
            })
        })
        .collect();
    scim_response(
        StatusCode::OK,
        json!({
            "schemas": [GROUP_SCHEMA],
            "id": group_id,
            "displayName": name,
            "members": members,
            "meta": {
                "resourceType": "Group",
                "location": format!("{base}/Groups/{group_id}"),
            }
        }),
    )
}

// ---- 发现 -----------------------------------------------------------------

async fn service_config(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = authenticate(&pool, &id, &headers).await {
        return response;
    }
    scim_response(
        StatusCode::OK,
        json!({
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ServiceProviderConfig"],
            "documentationUri": "https://www.rfc-editor.org/rfc/rfc7644",
            "patch": {"supported": true},
            "bulk": {"supported": true, "maxOperations": 100, "maxPayloadSize": 1048576},
            "filter": {"supported": true, "maxResults": 200},
            "changePassword": {"supported": true},
            "sort": {"supported": false},
            "etag": {"supported": false},
            "authenticationSchemes": [{
                "type": "oauthbearertoken",
                "name": "Bearer Token",
                "description": "在 OAMS 的 SCIM 设置页生成",
                "specUri": "https://www.rfc-editor.org/rfc/rfc6750",
                "primary": true
            }]
        }),
    )
}

async fn schemas(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = authenticate(&pool, &id, &headers).await {
        return response;
    }
    scim_response(
        StatusCode::OK,
        json!({
            "schemas": [LIST_SCHEMA],
            "totalResults": 2,
            "startIndex": 1,
            "itemsPerPage": 2,
            "Resources": [
                {"id": USER_SCHEMA, "name": "User"},
                {"id": GROUP_SCHEMA, "name": "Group"}
            ]
        }),
    )
}

// 让 PATCH_SCHEMA 出现在文档里，避免“声明支持却找不到”的困惑。
#[allow(dead_code)]
const _PATCH_SCHEMA: &str = PATCH_SCHEMA;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_supported_filters() {
        assert_eq!(
            parse_filter("userName eq \"GA001\""),
            Some(("username".to_owned(), "GA001".to_owned()))
        );
        assert_eq!(
            parse_filter("active eq false"),
            Some(("active".to_owned(), "false".to_owned()))
        );
        assert_eq!(parse_filter("userName co \"GA\""), None);
        assert_eq!(parse_filter(""), None);
    }

    #[test]
    fn user_display_falls_back_to_name_formatted() {
        let input = UserInput {
            username: Some("u1".to_owned()),
            display_name: None,
            name: Some(NameInput {
                formatted: Some("张三".to_owned()),
            }),
            active: None,
            password: None,
        };
        assert_eq!(user_display(&input), "张三");
        let input = UserInput {
            username: None,
            display_name: Some("  李四  ".to_owned()),
            name: None,
            active: None,
            password: None,
        };
        assert_eq!(user_display(&input), "李四");
    }
}
