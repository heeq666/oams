//! 嵌入入口：签发一次性启动令牌，供托管系统换取“你是谁、哪个部门、哪一页”。
//!
//! 令牌是 32 字节随机数的十六进制原文，库里只存 SHA-256。它短期、一次性、
//! 绑定系统，不需要双方共享密钥：系统拿原文调 `POST /v1/embed/redeem` 即可。
//! 原文只经 `postMessage` 交给 iframe，不放进地址栏。

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
};
use rand::RngCore;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::HashMap;

const TOKEN_MINUTES: i64 = 10;

pub(super) fn routes() -> Router<PgPool> {
    Router::new().route("/v1/embed/redeem", post(redeem))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn hash(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

fn origin(url: &url::Url) -> (String, Option<String>, Option<u16>) {
    (
        url.scheme().to_owned(),
        url.host_str().map(str::to_owned),
        url.port_or_known_default(),
    )
}

/// 给这一页的嵌入地址签发令牌：只有地址确实是某个已部署系统的公开地址才给。
pub(super) async fn tokens_for(
    pool: &PgPool,
    urls: &[String],
    member: &str,
    interface: &str,
    org: &str,
) -> HashMap<String, String> {
    if urls.is_empty() {
        return HashMap::new();
    }
    let _ =
        sqlx::query("DELETE FROM oams.embed_tokens WHERE expires_at < now() - interval '1 hour'")
            .execute(pool)
            .await;
    let deployments: Vec<(String, String, i32)> = match sqlx::query_as(
        "SELECT s.system_id::text, s.system_key, d.port
           FROM oams.system_deployments d
           JOIN oams.systems s ON s.system_id = d.system_id",
    )
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(_) => return HashMap::new(),
    };
    let template = std::env::var("OAMS_SYSTEMS_PUBLIC_URL")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:{port}".to_owned());
    let mut tokens = HashMap::new();
    for url in urls {
        let Ok(target) = url::Url::parse(url) else {
            continue;
        };
        let target = origin(&target);
        for (system_id, key, port) in &deployments {
            let public = template
                .replace("{key}", key)
                .replace("{port}", &port.to_string());
            let Ok(public) = url::Url::parse(&public) else {
                continue;
            };
            if origin(&public) != target {
                continue;
            }
            match issue(pool, system_id, member, interface, org).await {
                Ok(token) => {
                    tokens.insert(url.clone(), token);
                }
                Err(error) => eprintln!("嵌入令牌写入失败：{error}"),
            }
            break;
        }
    }
    tokens
}

async fn issue(
    pool: &PgPool,
    system_id: &str,
    member_id: &str,
    interface_id: &str,
    org_unit_id: &str,
) -> Result<String, sqlx::Error> {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let token = hex(&bytes);
    sqlx::query(
        "INSERT INTO oams.embed_tokens (token_hash, system_id, member_id, interface_id, org_unit_id, expires_at)
         VALUES ($1, $2::uuid, $3::uuid, $4::uuid, $5::uuid, now() + make_interval(mins => $6))",
    )
    .bind(hash(&token))
    .bind(system_id)
    .bind(member_id)
    .bind(interface_id)
    .bind(org_unit_id)
    .bind(TOKEN_MINUTES as i32)
    .execute(pool)
    .await?;
    Ok(token)
}

#[derive(Deserialize)]
pub(super) struct RedeemInput {
    token: String,
}

type RedeemRow = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
);

async fn redeem(State(pool): State<PgPool>, Json(input): Json<RedeemInput>) -> Response {
    let token = input.token.trim();
    if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return not_found();
    }
    let row: Result<Option<RedeemRow>, sqlx::Error> = sqlx::query_as(
        "WITH consumed AS (
             UPDATE oams.embed_tokens t SET used_at = now()
              WHERE t.token_hash = $1 AND t.used_at IS NULL AND t.expires_at > now()
              RETURNING t.system_id, t.member_id, t.interface_id, t.org_unit_id, t.expires_at
         )
         SELECT s.system_key, m.member_id::text, m.display_name,
                o.org_code, o.name, i.slug, consumed.expires_at::text
           FROM consumed
           JOIN oams.systems s ON s.system_id = consumed.system_id
           JOIN oams.workforce_members m ON m.member_id = consumed.member_id
           LEFT JOIN oams.org_units o ON o.org_unit_id = consumed.org_unit_id
           LEFT JOIN oams.interfaces i ON i.interface_id = consumed.interface_id",
    )
    .bind(hash(token))
    .fetch_optional(&pool)
    .await;
    match row {
        Ok(Some((system, member, display, org_code, org_name, slug, expires))) => (
            StatusCode::OK,
            Json(json!({
                "system_key": system,
                "member": {"id": member, "display_name": display},
                "department": org_code.map(|code| json!({"code": code, "name": org_name.unwrap_or_default()})),
                "page": slug.map(|slug| json!({"slug": slug})),
                "expires_at": expires
            })),
        )
            .into_response(),
        Ok(None) => not_found(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({"detail": "令牌无效、已用过或已过期"})),
    )
        .into_response()
}
