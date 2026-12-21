//! 目录同步：从外部身份源（如账号中心）拉取部门与人员，维护本地组织、成员和任职。
//!
//! 边界：
//! - 外部源只提供「组织与人员是谁、在哪个部门、担任什么职务」；
//! - 同步创建的岗位不附带任何权限授权，权限仍由 OAMS 本地岗位授权决定；
//! - 成员外部身份使用身份提供商的 provider_id + tenant_id + 稳定 sub 绑定，不靠姓名猜测；
//! - 同步令牌用 OAMS_SECRET_KEY 加密后落库，页面只写不回显。

use super::identity::{Provider, open_secret, pairs, provider, seal_secret};
use super::pages::{csrf, escape_text};
use super::session::private;
use axum::{
    Router,
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, Redirect, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Duration;

const FORM: &[u8] = b"oams:org-sync:v1";
const PLACEHOLDER_TITLE: &str = "未填写职务";
const PAGE_LIMIT: usize = 200;
const MAX_PAGES: usize = 100;
const MAX_BODY: usize = 8 * 1024 * 1024;
const API_PATH: &str = "/api/org-sync/v1/directory";

pub(super) fn routes() -> Router<PgPool> {
    Router::new()
        .route("/settings/org-sync", get(page))
        .route("/settings/org-sync/save", post(save))
        .route("/settings/org-sync/{id}/sync", post(sync_now))
        .route("/settings/org-sync/{id}/toggle", post(toggle))
}

#[derive(Clone)]
struct SourceRow {
    source_id: String,
    provider_id: String,
    name: String,
    base_url: String,
    token_ciphertext: String,
    root_org_unit_id: Option<String>,
    interval_minutes: i32,
    enabled: bool,
    cursor: Option<String>,
    title_aliases: BTreeMap<String, String>,
    observed_titles: BTreeMap<String, u64>,
    last_status: String,
    last_error: Option<String>,
    last_attempt_at: Option<String>,
    last_sync_at: Option<String>,
    last_summary: Value,
}

type SourceRecord = (
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    i32,
    bool,
    Option<String>,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
);

type RunRecord = (String, String, Option<String>, String, Option<String>);
type ExistingSourceRecord = (
    String,
    String,
    String,
    Option<String>,
    String,
    Option<String>,
);

const SOURCE_COLUMNS: &str = "source_id::text, provider_id::text, name, base_url, token_ciphertext,
    root_org_unit_id::text, interval_minutes, enabled, cursor, title_aliases::text, observed_titles::text,
    last_status, last_error,
    to_char(last_attempt_at AT TIME ZONE 'Asia/Shanghai', 'YYYY-MM-DD HH24:MI'),
    to_char(last_sync_at AT TIME ZONE 'Asia/Shanghai', 'YYYY-MM-DD HH24:MI'),
    last_summary::text";

fn source_from_record(row: SourceRecord) -> SourceRow {
    SourceRow {
        source_id: row.0,
        provider_id: row.1,
        name: row.2,
        base_url: row.3,
        token_ciphertext: row.4,
        root_org_unit_id: row.5,
        interval_minutes: row.6,
        enabled: row.7,
        cursor: row.8,
        title_aliases: serde_json::from_str(&row.9).unwrap_or_default(),
        observed_titles: serde_json::from_str(&row.10).unwrap_or_default(),
        last_status: row.11,
        last_error: row.12,
        last_attempt_at: row.13,
        last_sync_at: row.14,
        last_summary: serde_json::from_str(&row.15).unwrap_or_else(|_| json!({})),
    }
}

async fn load_source(pool: &PgPool, id: &str) -> Option<SourceRow> {
    let sql = format!(
        "SELECT {SOURCE_COLUMNS} FROM oams.directory_sync_sources WHERE source_id = $1::text::uuid"
    );
    sqlx::query_as::<_, SourceRecord>(&sql)
        .bind(id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .map(source_from_record)
}

async fn load_sources(pool: &PgPool) -> Result<Vec<SourceRow>, sqlx::Error> {
    let sql =
        format!("SELECT {SOURCE_COLUMNS} FROM oams.directory_sync_sources ORDER BY created_at");
    let rows: Vec<SourceRecord> = sqlx::query_as(&sql).fetch_all(pool).await?;
    Ok(rows.into_iter().map(source_from_record).collect())
}

// ---- 后台定时同步 ---------------------------------------------------------

/// 启动后台同步循环。迁移还没跑上的库会静默跳过，不影响主服务。
pub fn spawn(pool: PgPool) {
    tokio::spawn(async move {
        loop {
            if let Err(error) = tick(&pool).await {
                // 表不存在时（迁移失败）不刷屏；其余错误留给手动同步页排查。
                let text = error.to_string();
                if !text.contains("does not exist") {
                    eprintln!("目录同步定时任务：{text}");
                }
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
}

async fn tick(pool: &PgPool) -> Result<(), sqlx::Error> {
    let due: Vec<String> = sqlx::query_scalar(
        "SELECT source_id::text FROM oams.directory_sync_sources
          WHERE enabled = true
            AND (last_status <> 'running' OR last_attempt_at IS NULL
                 OR last_attempt_at < now() - interval '10 minutes')
            AND (last_attempt_at IS NULL
                 OR last_attempt_at + make_interval(mins => interval_minutes) <= now())
          ORDER BY last_attempt_at NULLS FIRST
          LIMIT 5",
    )
    .fetch_all(pool)
    .await?;
    for id in due {
        let _ = run_source(pool, &id, None, false).await;
    }
    Ok(())
}

// ---- 接口数据 -------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct DirectoryPayload {
    #[serde(default, alias = "schemaVersion")]
    schema_version: Option<u32>,
    #[serde(default)]
    full: bool,
    #[serde(default, alias = "nextCursor")]
    next_cursor: Option<String>,
    #[serde(default, alias = "hasMore")]
    has_more: bool,
    #[serde(default)]
    departments: Vec<DirectoryDepartment>,
    #[serde(default)]
    users: Vec<DirectoryUser>,
}

#[derive(Debug, Clone, Deserialize)]
struct DirectoryDepartment {
    #[serde(alias = "externalId")]
    external_id: String,
    #[serde(default, alias = "parentExternalId")]
    parent_external_id: Option<String>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct DirectoryUser {
    #[serde(alias = "externalId")]
    external_id: String,
    #[serde(default)]
    username: Option<String>,
    #[serde(default, alias = "displayName")]
    display_name: String,
    #[serde(default)]
    status: Option<String>,
    #[serde(default, alias = "departmentExternalIds")]
    department_external_ids: Vec<String>,
    #[serde(default, alias = "jobTitle")]
    job_title: Option<String>,
    /// 账号加入/建账日期，可选：ISO 8601 UTC（如 2026-12-21T08:30:00Z）或 YYYY-MM-DD。
    #[serde(default, alias = "joinedAt")]
    joined_at: Option<String>,
}

struct Fetched {
    departments: Vec<DirectoryDepartment>,
    users: Vec<DirectoryUser>,
    cursor: Option<String>,
    full: bool,
    pages: usize,
}

#[derive(Debug, Clone)]
struct DepartmentDirectory {
    external_id: String,
    parent_external_id: Option<String>,
    name: String,
    status: String,
}

fn directory_url(base: &str, cursor: Option<&str>, limit: usize) -> Result<url::Url, String> {
    let joined = format!("{}{}", base.trim_end_matches('/'), API_PATH);
    let mut url = url::Url::parse(&joined).map_err(|_| "目录接口地址无效".to_owned())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("目录接口地址必须是 http 或 https，且不能包含账号口令".to_owned());
    }
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("limit", &limit.to_string());
        if let Some(cursor) = cursor.map(str::trim).filter(|value| !value.is_empty()) {
            query.append_pair("cursor", cursor);
        }
    }
    Ok(url)
}

fn clip(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out
}

fn clip_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn parse_date_part(raw: &str) -> Option<(i64, u32, u32)> {
    let bytes = raw.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let year = raw[0..4].parse::<i64>().ok()?;
    let month = raw[5..7].parse::<u32>().ok()?;
    let day = raw[8..10].parse::<u32>().ok()?;
    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    Some((year, month, day))
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let mp = (i64::from(month) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn parse_time_and_offset(raw: &str) -> Option<(i64, i64)> {
    let (time_part, offset_seconds) = match raw.strip_suffix('Z').or_else(|| raw.strip_suffix('z'))
    {
        Some(time) => (time, 0i64),
        None => {
            let index = raw.rfind(|c| c == '+' || c == '-')?;
            let (time, offset) = raw.split_at(index);
            let bytes = offset.as_bytes();
            let (hours, minutes) = match bytes.len() {
                5 if bytes[3] != b':' => (
                    offset[1..3].parse::<i64>().ok()?,
                    offset[3..5].parse::<i64>().ok()?,
                ),
                6 if bytes[3] == b':' => (
                    offset[1..3].parse::<i64>().ok()?,
                    offset[4..6].parse::<i64>().ok()?,
                ),
                _ => return None,
            };
            if hours > 23 || minutes > 59 {
                return None;
            }
            let sign = if bytes[0] == b'-' { -1 } else { 1 };
            (time, sign * (hours * 3600 + minutes * 60))
        }
    };
    let mut parts = time_part.split(':');
    let hours = parts.next()?.parse::<i64>().ok()?;
    let minutes = parts.next()?.parse::<i64>().ok()?;
    let seconds_part = parts.next()?;
    if parts.next().is_some() || hours > 23 || minutes > 59 {
        return None;
    }
    let seconds_text = seconds_part.split('.').next()?;
    let fraction = seconds_part.strip_prefix(seconds_text).unwrap_or("");
    if !fraction.is_empty()
        && (!fraction.starts_with('.')
            || fraction.len() < 2
            || !fraction[1..].bytes().all(|byte| byte.is_ascii_digit()))
    {
        return None;
    }
    if seconds_text.len() != 2 || !seconds_text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let seconds = seconds_text.parse::<i64>().ok()?;
    if seconds > 59 {
        return None;
    }
    Some((hours * 3600 + minutes * 60 + seconds, offset_seconds))
}

/// 把目录接口的人员加入日期归一成 `YYYY-MM-DD`。
///
/// 接受 `YYYY-MM-DD` 或 ISO 8601 时间戳；时间戳按 Asia/Shanghai（UTC+8）日历日取日期，
/// 与列表时区口径一致。空值/缺失返回 `None`，不拿同步时间冒充加入日期。
fn parse_joined_date(raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(raw) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    if let Some((year, month, day)) = parse_date_part(raw) {
        return Ok(Some(format!("{year:04}-{month:02}-{day:02}")));
    }
    let invalid = || format!("无法解析 joined_at：{raw}");
    let (date_part, time_part) = raw
        .split_once(|c| matches!(c, 'T' | 't' | ' '))
        .ok_or_else(invalid)?;
    let (year, month, day) = parse_date_part(date_part).ok_or_else(invalid)?;
    let (seconds_of_day, offset_seconds) = parse_time_and_offset(time_part).ok_or_else(invalid)?;
    let local_seconds = days_from_civil(year, month, day) * 86_400 + seconds_of_day;
    let shanghai_days = (local_seconds - offset_seconds + 8 * 3_600).div_euclid(86_400);
    let (year, month, day) = civil_from_days(shanghai_days);
    Ok(Some(format!("{year:04}-{month:02}-{day:02}")))
}

fn db_error(error: sqlx::Error) -> String {
    format!("数据库操作失败：{error}")
}

async fn fetch_directory(
    source: &SourceRow,
    token: &str,
    force_full: bool,
) -> Result<Fetched, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "无法创建网络客户端".to_owned())?;
    let mut cursor_in = if force_full {
        None
    } else {
        source.cursor.clone()
    };
    let initial_cursor = cursor_in.clone();
    let mut departments: Vec<DirectoryDepartment> = Vec::new();
    let mut dept_index: HashMap<String, usize> = HashMap::new();
    let mut users: Vec<DirectoryUser> = Vec::new();
    let mut user_index: HashMap<String, usize> = HashMap::new();
    let mut full = false;
    let mut pages = 0usize;
    let final_cursor: Option<String>;
    loop {
        pages += 1;
        if pages > MAX_PAGES {
            return Err(format!("目录接口翻页超过 {MAX_PAGES} 页，已停止"));
        }
        let url = directory_url(&source.base_url, cursor_in.as_deref(), PAGE_LIMIT)?;
        let response = client
            .get(url)
            .header(header::ACCEPT, "application/json")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::USER_AGENT, "OAMS-directory-sync/1")
            .send()
            .await
            .map_err(|e| format!("连不上目录接口：{}", clip(&e.to_string(), 160)))?;
        let status = response.status();
        if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
            return Err(format!(
                "目录接口返回重定向（HTTP {}），请填写最终地址",
                status.as_u16()
            ));
        }
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(format!(
                "目录接口返回 HTTP {}：{}",
                status.as_u16(),
                clip(body.trim(), 200)
            ));
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|_| "读取目录接口响应失败".to_owned())?;
        if bytes.len() > MAX_BODY {
            return Err("目录接口响应超过 8 MB 上限".to_owned());
        }
        let payload: DirectoryPayload = serde_json::from_slice(&bytes)
            .map_err(|error| format!("目录接口返回的数据无法解析：{error}"))?;
        if let Some(version) = payload.schema_version
            && version != 1
        {
            return Err(format!("不支持的目录接口版本：{version}"));
        }
        if payload.full {
            full = true;
        }
        for dept in payload.departments {
            let key = dept.external_id.trim().to_owned();
            if let Some(index) = dept_index.get(&key).copied() {
                departments[index] = dept;
            } else {
                let index = departments.len();
                dept_index.insert(key, index);
                departments.push(dept);
            }
        }
        for user in payload.users {
            let key = user.external_id.trim().to_owned();
            if let Some(index) = user_index.get(&key).copied() {
                users[index] = user;
            } else {
                let index = users.len();
                user_index.insert(key, index);
                users.push(user);
            }
        }
        let next = payload
            .next_cursor
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        if payload.has_more {
            let Some(next) = next else {
                return Err("目录接口声明还有下一页，但没有返回 next_cursor".to_owned());
            };
            if cursor_in.as_deref() == Some(next.as_str()) {
                return Err("目录接口返回了相同的游标，已停止翻页".to_owned());
            }
            cursor_in = Some(next);
        } else {
            final_cursor = next.or(cursor_in);
            break;
        }
    }
    Ok(Fetched {
        departments,
        users,
        cursor: final_cursor,
        full: full || initial_cursor.is_none(),
        pages,
    })
}

// ---- 同步入口 -------------------------------------------------------------

#[derive(Default)]
struct Summary {
    dept_created: i64,
    dept_updated: i64,
    dept_deactivated: i64,
    dept_root_mapped: i64,
    member_created: i64,
    member_updated: i64,
    member_status_changed: i64,
    member_identities_linked: i64,
    member_sessions_revoked: i64,
    position_created: i64,
    assignment_created: i64,
    assignment_ended: i64,
    title_blank: i64,
}

impl Summary {
    fn to_json(&self, pages: usize, full: bool) -> Value {
        json!({
            "departments": {
                "created": self.dept_created,
                "updated": self.dept_updated,
                "deactivated": self.dept_deactivated,
                "root_mapped": self.dept_root_mapped,
            },
            "members": {
                "created": self.member_created,
                "updated": self.member_updated,
                "status_changed": self.member_status_changed,
                "identities_linked": self.member_identities_linked,
                "sessions_revoked": self.member_sessions_revoked,
            },
            "positions": {"created": self.position_created},
            "assignments": {"created": self.assignment_created, "ended": self.assignment_ended},
            "titles": {"blank": self.title_blank},
            "pages": pages,
            "full": full,
        })
    }

    fn sentence(&self) -> String {
        format!(
            "部门 新建 {} / 更新 {} / 停用 {}；成员 新建 {} / 更新 {} / 状态变更 {}；岗位 新建 {}；任职 新增 {} / 结束 {}",
            self.dept_created,
            self.dept_updated,
            self.dept_deactivated,
            self.member_created,
            self.member_updated,
            self.member_status_changed,
            self.position_created,
            self.assignment_created,
            self.assignment_ended
        )
    }
}

async fn mark_failed(pool: &PgPool, source_id: &str, run_id: &str, message: &str) {
    let clipped = clip(message, 1000);
    let _ = sqlx::query(
        "UPDATE oams.directory_sync_runs SET status = 'error', finished_at = now(), error = $2
          WHERE run_id = $1::text::uuid",
    )
    .bind(run_id)
    .bind(&clipped)
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "UPDATE oams.directory_sync_sources
            SET last_status = 'error', last_error = $2, updated_at = now()
          WHERE source_id = $1::text::uuid",
    )
    .bind(source_id)
    .bind(&clipped)
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (event_type, subject_type, subject_id, reason, metadata)
         VALUES ('directory_sync.failed', 'directory_sync', $1::text::uuid, $2, $3::jsonb)",
    )
    .bind(source_id)
    .bind(format!("目录同步失败：{clipped}"))
    .bind(json!({"error": clipped}).to_string())
    .execute(pool)
    .await;
}

async fn run_source(
    pool: &PgPool,
    source_id: &str,
    actor: Option<&str>,
    force_full: bool,
) -> Result<Value, String> {
    let source = load_source(pool, source_id)
        .await
        .ok_or_else(|| "同步配置不存在".to_owned())?;
    if !source.enabled {
        return Err("同步配置已停用，请先启用后再同步".to_owned());
    }
    let Some(provider_row) = provider(pool, &source.provider_id).await else {
        return Err("关联的身份提供商不存在".to_owned());
    };
    let claimed: Option<String> = sqlx::query_scalar(
        "UPDATE oams.directory_sync_sources
            SET last_status = 'running', last_attempt_at = now(), last_error = NULL, updated_at = now()
          WHERE source_id = $1::text::uuid
            AND (last_status <> 'running' OR last_attempt_at IS NULL
                 OR last_attempt_at < now() - interval '10 minutes')
          RETURNING source_id::text",
    )
    .bind(source_id)
    .fetch_optional(pool)
    .await
    .map_err(db_error)?;
    if claimed.is_none() {
        return Err("这个同步源正在同步中，请稍后再试".to_owned());
    }
    let run_id: String = sqlx::query_scalar(
        "INSERT INTO oams.directory_sync_runs (source_id) VALUES ($1::text::uuid) RETURNING run_id::text",
    )
    .bind(source_id)
    .fetch_one(pool)
    .await
    .map_err(db_error)?;

    let outcome: Result<Value, String> = async {
        let token = open_secret(&source.token_ciphertext)
            .ok_or_else(|| "同步令牌无法解密，请重新填写令牌后再保存".to_owned())?;
        let fetched = fetch_directory(&source, &token, force_full).await?;
        apply_payload(pool, &source, &provider_row, &fetched, &run_id, actor).await
    }
    .await;
    match outcome {
        Ok(summary) => Ok(summary),
        Err(message) => {
            mark_failed(pool, source_id, &run_id, &message).await;
            Err(message)
        }
    }
}

// ---- 文本归一与职务映射 ---------------------------------------------------

fn normalize_text(value: &str) -> String {
    let mapped: String = value
        .chars()
        .map(|c| match c {
            '\u{3000}' | '\u{00A0}' => ' ',
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            _ => c,
        })
        .collect();
    mapped.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn canonical_title(
    raw: &str,
    observed: &BTreeSet<String>,
    aliases: &BTreeMap<String, String>,
) -> String {
    if raw.is_empty() {
        return PLACEHOLDER_TITLE.to_owned();
    }
    if let Some(canonical) = aliases.get(raw) {
        return canonical.clone();
    }
    // 仅当「X」与「X员」两种写法都出现时，才把「X员」归并到「X」；单独出现「管理员」不会变成「管理」。
    if let Some(base) = raw.strip_suffix('员')
        && base.chars().count() >= 2
        && observed.contains(base)
    {
        return base.to_owned();
    }
    raw.to_owned()
}

fn parse_aliases(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut aliases = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((raw, canonical)) = line.split_once('=').or_else(|| line.split_once('＝')) else {
            return Err("职务别名每行写成「原写法=标准职务」".to_owned());
        };
        let raw = normalize_text(raw);
        let canonical = normalize_text(canonical);
        if raw.is_empty() || canonical.is_empty() {
            return Err("职务别名的两边都不能为空".to_owned());
        }
        aliases.insert(raw, canonical);
    }
    Ok(aliases)
}

fn format_aliases(aliases: &BTreeMap<String, String>) -> String {
    aliases
        .iter()
        .map(|(raw, canonical)| format!("{raw}={canonical}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn map_member_status(raw: &str) -> Result<&'static str, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "active" => Ok("active"),
        "pending_activation" | "pending" => Ok("pending"),
        "suspended" => Ok("suspended"),
        "departed" | "terminated" | "offboarded" => Ok("departed"),
        other => Err(format!("不支持的账号状态：{other}")),
    }
}

fn map_org_status(raw: Option<&str>) -> Result<&'static str, String> {
    match raw.unwrap_or("active").trim().to_ascii_lowercase().as_str() {
        "" | "active" | "enabled" => Ok("active"),
        "inactive" | "disabled" | "archived" | "停用" => Ok("inactive"),
        other => Err(format!("不支持的部门状态：{other}")),
    }
}

fn hex_digest(input: &str, bytes: usize) -> String {
    let digest = Sha256::digest(input.as_bytes());
    digest[..bytes]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn generated_org_code(source_id: &str, external_id: &str) -> String {
    format!(
        "SYNC-{}",
        hex_digest(&format!("{source_id}:{external_id}"), 6).to_uppercase()
    )
}

fn generated_position_code(source_id: &str, org_unit_id: &str, title: &str) -> String {
    format!(
        "POS-SYNC-{}",
        hex_digest(&format!("{source_id}:{org_unit_id}:{title}"), 6).to_uppercase()
    )
}

async fn audit(
    conn: &mut PgConnection,
    actor: Option<&str>,
    event: &str,
    subject_type: &str,
    subject_id: &str,
    reason: &str,
    metadata: Value,
) -> Result<(), String> {
    sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason, metadata)
         VALUES ($1::text::uuid, $2, $3, $4::text::uuid, $5, $6::jsonb)",
    )
    .bind(actor)
    .bind(event)
    .bind(subject_type)
    .bind(subject_id)
    .bind(reason)
    .bind(metadata.to_string())
    .execute(&mut *conn)
    .await
    .map_err(db_error)?;
    Ok(())
}

// ---- 同步落库 -------------------------------------------------------------

async fn apply_payload(
    pool: &PgPool,
    source: &SourceRow,
    provider_row: &Provider,
    fetched: &Fetched,
    run_id: &str,
    actor: Option<&str>,
) -> Result<Value, String> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    let summary = async {
        let conn = &mut *tx;
        let mut summary = Summary::default();
        let source_system = source.provider_id.as_str();
        let tenant_id = provider_row.tenant_id.as_str();

        // 现有外部部门映射。
        let existing_refs: Vec<(String, String)> = sqlx::query_as(
            "SELECT external_id, org_unit_id::text FROM oams.org_unit_external_refs
              WHERE source_system = $1",
        )
        .bind(source_system)
        .fetch_all(&mut *conn)
        .await
        .map_err(db_error)?;
        let mut ext_to_org: HashMap<String, String> = existing_refs.iter().cloned().collect();
        let mut org_to_ext: HashMap<String, String> = existing_refs
            .iter()
            .map(|(ext, org)| (org.clone(), ext.clone()))
            .collect();

        // 根组织：配置了就把外部顶层部门挂到它下面；如果外部返回的顶层就是根组织本身，直接映射到它。
        let root: Option<(String, String)> = if let Some(root_id) = &source.root_org_unit_id {
            let row: Option<(String, String)> = sqlx::query_as(
                "SELECT org_unit_id::text, name FROM oams.org_units WHERE org_unit_id = $1::text::uuid",
            )
            .bind(root_id)
            .fetch_optional(&mut *conn)
            .await
            .map_err(db_error)?;
            let Some(row) = row else {
                return Err("配置的根组织不存在".to_owned());
            };
            Some(row)
        } else {
            None
        };

        // 校验并整理部门输入。
        let mut departments: Vec<DepartmentDirectory> = Vec::new();
        for dept in &fetched.departments {
            let external_id = dept.external_id.trim().to_owned();
            if external_id.is_empty() || external_id.chars().count() > 200 {
                return Err("部门编号 external_id 不能为空且最长 200 个字符".to_owned());
            }
            let name = normalize_text(&dept.name);
            if name.is_empty() || name.chars().count() > 120 {
                return Err(format!("部门 {external_id} 的名称不能为空且最长 120 个字符"));
            }
            let status = map_org_status(dept.status.as_deref())?.to_owned();
            let parent = dept
                .parent_external_id
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned);
            departments.push(DepartmentDirectory {
                external_id,
                parent_external_id: parent,
                name,
                status,
            });
        }

        // 逐层处理部门：父级先落库，循环或缺失上级直接报错。
        let mut pending: Vec<DepartmentDirectory> = departments.clone();
        let mut seen_departments: HashSet<String> = HashSet::new();
        let mut progress = true;
        while !pending.is_empty() && progress {
            progress = false;
            let mut next_pending = Vec::new();
            for dept in pending {
                let parent_id: Option<String> = if let Some(parent_ext) = &dept.parent_external_id {
                    if let Some(org_id) = ext_to_org.get(parent_ext) {
                        Some(org_id.clone())
                    } else {
                        // 上级可能还在待处理列表里。
                        if departments.iter().any(|d| &d.external_id == parent_ext)
                            && !seen_departments.contains(parent_ext)
                        {
                            next_pending.push(dept);
                            continue;
                        }
                        return Err(format!(
                            "部门「{}」（{}）的上级 {} 不存在",
                            dept.name, dept.external_id, parent_ext
                        ));
                    }
                } else {
                    // 顶层部门：如果名称与配置的根组织相同，认为它就是根组织本身。
                    if let Some((root_id, root_name)) = &root
                        && dept.name == normalize_text(root_name)
                    {
                        if let Some(other) = org_to_ext.get(root_id)
                            && other != &dept.external_id
                        {
                            return Err(format!(
                                "根组织「{}」已绑定外部部门 {}，不能再绑定 {}",
                                root_name, other, dept.external_id
                            ));
                        }
                        sqlx::query(
                            "INSERT INTO oams.org_unit_external_refs (org_unit_id, source_system, external_id)
                             VALUES ($1::text::uuid, $2, $3)
                             ON CONFLICT (source_system, external_id)
                             DO UPDATE SET org_unit_id = EXCLUDED.org_unit_id",
                        )
                        .bind(root_id)
                        .bind(source_system)
                        .bind(&dept.external_id)
                        .execute(&mut *conn)
                        .await
                        .map_err(db_error)?;
                        ext_to_org.insert(dept.external_id.clone(), root_id.clone());
                        org_to_ext.insert(root_id.clone(), dept.external_id.clone());
                        seen_departments.insert(dept.external_id.clone());
                        summary.dept_root_mapped += 1;
                        progress = true;
                        continue;
                    }
                    root.as_ref().map(|(id, _)| id.clone())
                };
                if let Some(parent_id) = &parent_id
                    && parent_id == &dept.external_id
                {
                    return Err(format!("部门「{}」不能以自己为上级", dept.name));
                }
                let existing_org_id = ext_to_org.get(&dept.external_id).cloned();
                if let Some(org_id) = existing_org_id {
                    // 根组织只做映射，不改根组织的名称、编号与状态。
                    if root.as_ref().is_some_and(|(root_id, _)| root_id == &org_id) {
                        seen_departments.insert(dept.external_id.clone());
                        progress = true;
                        continue;
                    }
                    let current: Option<(String, Option<String>, String)> = sqlx::query_as(
                        "SELECT name, parent_org_unit_id::text, status FROM oams.org_units
                          WHERE org_unit_id = $1::text::uuid",
                    )
                    .bind(&org_id)
                    .fetch_optional(&mut *conn)
                    .await
                    .map_err(db_error)?;
                    let Some((old_name, old_parent, old_status)) = current else {
                        return Err(format!("部门 {} 映射的组织已不存在", dept.external_id));
                    };
                    if let Some(parent_id) = &parent_id
                        && would_cycle(&mut *conn, &org_id, parent_id).await?
                    {
                        return Err(format!("部门「{}」移动后会形成循环", dept.name));
                    }
                    if old_name != dept.name
                        || old_parent != parent_id
                        || old_status != dept.status
                    {
                        sqlx::query(
                            "UPDATE oams.org_units
                                SET name = $2, parent_org_unit_id = $3::text::uuid,
                                    status = $4, updated_at = now()
                              WHERE org_unit_id = $1::text::uuid",
                        )
                        .bind(&org_id)
                        .bind(&dept.name)
                        .bind(parent_id.as_deref())
                        .bind(&dept.status)
                        .execute(&mut *conn)
                        .await
                        .map_err(db_error)?;
                        audit(
                            &mut *conn,
                            actor,
                            "org_unit.directory_updated",
                            "org_unit",
                            &org_id,
                            &format!("目录同步：更新部门「{}」", dept.name),
                            json!({
                                "source_id": source.source_id,
                                "external_id": dept.external_id,
                                "before": {"name": old_name, "parent_org_unit_id": old_parent, "status": old_status},
                                "after": {"name": dept.name, "parent_org_unit_id": parent_id, "status": dept.status},
                            }),
                        )
                        .await?;
                        summary.dept_updated += 1;
                    }
                } else {
                    let code = generated_org_code(&source.source_id, &dept.external_id);
                    let created: Result<String, sqlx::Error> = sqlx::query_scalar(
                        "INSERT INTO oams.org_units
                            (org_code, name, parent_org_unit_id, unit_type, status)
                         VALUES ($1, $2, NULLIF($3, '')::text::uuid, 'department', $4)
                         RETURNING org_unit_id::text",
                    )
                    .bind(&code)
                    .bind(&dept.name)
                    .bind(parent_id.as_deref().unwrap_or(""))
                    .bind(&dept.status)
                    .fetch_one(&mut *conn)
                    .await;
                    let org_id = created.map_err(|error| {
                        format!("新建部门「{}」失败：{error}", dept.name)
                    })?;
                    sqlx::query(
                        "INSERT INTO oams.org_unit_external_refs (org_unit_id, source_system, external_id)
                         VALUES ($1::text::uuid, $2, $3)",
                    )
                    .bind(&org_id)
                    .bind(source_system)
                    .bind(&dept.external_id)
                    .execute(&mut *conn)
                    .await
                    .map_err(db_error)?;
                    ext_to_org.insert(dept.external_id.clone(), org_id.clone());
                    org_to_ext.insert(org_id.clone(), dept.external_id.clone());
                    audit(
                        &mut *conn,
                        actor,
                        "org_unit.directory_created",
                        "org_unit",
                        &org_id,
                        &format!("目录同步：新建部门「{}」", dept.name),
                        json!({
                            "source_id": source.source_id,
                            "external_id": dept.external_id,
                            "parent_org_unit_id": parent_id,
                            "status": dept.status,
                        }),
                    )
                    .await?;
                    summary.dept_created += 1;
                }
                seen_departments.insert(dept.external_id.clone());
                progress = true;
            }
            pending = next_pending;
        }
        if !pending.is_empty() {
            let names: Vec<String> = pending.iter().map(|d| d.external_id.clone()).collect();
            return Err(format!("部门树存在循环或缺失上级：{}", names.join("、")));
        }

        // 完整快照里不再出现的已同步部门，标记为停用；根组织本身不动。
        if fetched.full && !seen_departments.is_empty() {
            let missing: Vec<(String, String)> = sqlx::query_as(
                "SELECT r.external_id, r.org_unit_id::text
                   FROM oams.org_unit_external_refs r
                   JOIN oams.org_units o ON o.org_unit_id = r.org_unit_id
                  WHERE r.source_system = $1 AND o.status = 'active'
                    AND ($2::text IS NULL OR r.org_unit_id <> $2::text::uuid)
                  ORDER BY r.external_id",
            )
            .bind(source_system)
            .bind(source.root_org_unit_id.as_deref())
            .fetch_all(&mut *conn)
            .await
            .map_err(db_error)?;
            for (external_id, org_id) in missing {
                if seen_departments.contains(&external_id) {
                    continue;
                }
                sqlx::query(
                    "UPDATE oams.org_units SET status = 'inactive', updated_at = now()
                      WHERE org_unit_id = $1::text::uuid",
                )
                .bind(&org_id)
                .execute(&mut *conn)
                .await
                .map_err(db_error)?;
                audit(
                    &mut *conn,
                    actor,
                    "org_unit.directory_updated",
                    "org_unit",
                    &org_id,
                    &format!("目录同步：完整快照不再包含部门 {external_id}，标记停用"),
                    json!({"source_id": source.source_id, "external_id": external_id}),
                )
                .await?;
                summary.dept_deactivated += 1;
            }
        }

        // 观察到的全部职务写法（含历史已同步成员），用于同义归并。
        let existing_titles: Vec<(String,)> = sqlx::query_as(
            "SELECT COALESCE(m.external_job_title, '')
               FROM oams.member_external_identities i
               JOIN oams.workforce_members m USING (member_id)
              WHERE i.provider = $1 AND i.tenant_id = $2 AND i.status = 'active'",
        )
        .bind(&provider_row.provider_id)
        .bind(tenant_id)
        .fetch_all(&mut *conn)
        .await
        .map_err(db_error)?;
        let mut observed: BTreeSet<String> = BTreeSet::new();
        for (title,) in existing_titles {
            let normalized = normalize_text(&title);
            if !normalized.is_empty() {
                observed.insert(normalized);
            }
        }
        for user in &fetched.users {
            let normalized = normalize_text(user.job_title.as_deref().unwrap_or(""));
            if !normalized.is_empty() {
                observed.insert(normalized);
            }
        }

        // 处理人员。
        for user in &fetched.users {
            let external_id = user.external_id.trim().to_owned();
            if external_id.is_empty() || external_id.chars().count() > 200 {
                return Err("成员编号 external_id 不能为空且最长 200 个字符".to_owned());
            }
            let display_name = normalize_text(&user.display_name);
            if display_name.is_empty() {
                return Err(format!("成员 {external_id} 的姓名为空"));
            }
            let display_name = clip_chars(&display_name, 80);
            let status = map_member_status(user.status.as_deref().unwrap_or(""))?;
            let raw_title = normalize_text(user.job_title.as_deref().unwrap_or(""));
            let external_title: Option<String> = if raw_title.is_empty() {
                None
            } else {
                Some(raw_title.clone())
            };
            if raw_title.is_empty() {
                summary.title_blank += 1;
            }
            let joined_date = parse_joined_date(user.joined_at.as_deref()).map_err(|message| {
                format!("成员「{display_name}」（{external_id}）的{message}")
            })?;

            // 只按 provider + tenant + 稳定 subject 绑定，不按姓名或手机号猜配。
            let linked: Option<(String, String, String, String, String, String)> = sqlx::query_as(
                "SELECT i.member_id::text, i.status, m.employment_status, m.display_name,
                        COALESCE(m.external_job_title, ''),
                        COALESCE(to_char(m.joined_at, 'YYYY-MM-DD'), '')
                   FROM oams.member_external_identities i
                   JOIN oams.workforce_members m USING (member_id)
                  WHERE i.provider = $1 AND i.tenant_id = $2 AND i.subject_id = $3
                  LIMIT 1",
            )
            .bind(&provider_row.provider_id)
            .bind(tenant_id)
            .bind(&external_id)
            .fetch_optional(&mut *conn)
            .await
            .map_err(db_error)?;

            let member_id = if let Some((
                member_id,
                identity_status,
                old_status,
                old_name,
                old_title,
                old_joined,
            )) = linked
            {
                if identity_status != "active" {
                    sqlx::query(
                        "UPDATE oams.member_external_identities
                            SET status = 'active', revoked_at = NULL
                          WHERE provider = $1 AND tenant_id = $2 AND subject_id = $3",
                    )
                    .bind(&provider_row.provider_id)
                    .bind(tenant_id)
                    .bind(&external_id)
                    .execute(&mut *conn)
                    .await
                    .map_err(db_error)?;
                    audit(
                        &mut *conn,
                        actor,
                        "member.identity_linked",
                        "member",
                        &member_id,
                        &format!("目录同步：重新绑定外部身份 {external_id}"),
                        json!({"source_id": source.source_id, "subject": external_id}),
                    )
                    .await?;
                    summary.member_identities_linked += 1;
                }
                let joined_changed = joined_date
                    .as_deref()
                    .is_some_and(|date| date != old_joined);
                if old_name != display_name
                    || old_title != external_title.as_deref().unwrap_or("")
                    || joined_changed
                {
                    let effective_joined = joined_date.clone().unwrap_or_else(|| old_joined.clone());
                    sqlx::query(
                        "UPDATE oams.workforce_members
                            SET display_name = $2, external_job_title = $3,
                                joined_at = COALESCE($4::text::date, joined_at), updated_at = now()
                          WHERE member_id = $1::text::uuid",
                    )
                    .bind(&member_id)
                    .bind(&display_name)
                    .bind(&external_title)
                    .bind(joined_date.as_deref())
                    .execute(&mut *conn)
                    .await
                    .map_err(db_error)?;
                    audit(
                        &mut *conn,
                        actor,
                        "member.directory_updated",
                        "member",
                        &member_id,
                        &format!("目录同步：更新成员「{display_name}」"),
                        json!({
                            "source_id": source.source_id,
                            "external_id": external_id,
                            "before": {
                                "display_name": old_name,
                                "job_title": old_title,
                                "joined_at": old_joined,
                            },
                            "after": {
                                "display_name": display_name,
                                "job_title": external_title,
                                "joined_at": effective_joined,
                            },
                        }),
                    )
                    .await?;
                    summary.member_updated += 1;
                }
                if old_status != status {
                    let revoked = set_member_status_tx(
                        &mut *conn,
                        &member_id,
                        status,
                        &format!("目录同步：状态由 {old_status} 变为 {status}"),
                        json!({
                            "source_id": source.source_id,
                            "external_id": external_id,
                            "previous_status": old_status,
                            "after_status": status,
                        }),
                    )
                    .await?;
                    summary.member_status_changed += 1;
                    summary.member_sessions_revoked += revoked;
                }
                member_id
            } else {
                let username =
                    pick_username(&mut *conn, user.username.as_deref(), &external_id, provider_row)
                        .await?;
                let created: String = sqlx::query_scalar(
                    "INSERT INTO oams.workforce_members
                        (username, display_name, employment_status, external_job_title, joined_at, departed_at)
                     VALUES ($1, $2, $3, $4, $5::text::date,
                             CASE WHEN $3 = 'departed' THEN CURRENT_DATE ELSE NULL END)
                     RETURNING member_id::text",
                )
                .bind(&username)
                .bind(&display_name)
                .bind(status)
                .bind(&external_title)
                .bind(joined_date.as_deref())
                .fetch_one(&mut *conn)
                .await
                .map_err(db_error)?;
                sqlx::query(
                    "INSERT INTO oams.member_external_identities
                        (member_id, provider, tenant_id, subject_id, status)
                     VALUES ($1::text::uuid, $2, $3, $4, 'active')",
                )
                .bind(&created)
                .bind(&provider_row.provider_id)
                .bind(tenant_id)
                .bind(&external_id)
                .execute(&mut *conn)
                .await
                .map_err(db_error)?;
                audit(
                    &mut *conn,
                    actor,
                    "member.directory_created",
                    "member",
                    &created,
                    &format!("目录同步：新建成员「{display_name}」（{status}）"),
                    json!({
                        "source_id": source.source_id,
                        "external_id": external_id,
                        "status": status,
                        "job_title": external_title,
                        "joined_at": joined_date,
                    }),
                )
                .await?;
                audit(
                    &mut *conn,
                    actor,
                    "member.identity_linked",
                    "member",
                    &created,
                    &format!("目录同步：绑定外部身份 {external_id}"),
                    json!({"source_id": source.source_id, "subject": external_id}),
                )
                .await?;
                summary.member_created += 1;
                summary.member_identities_linked += 1;
                created
            };

            // 已离职成员：结束所有同步岗位的任职，不再安排新任职。
            let mut desired_departments: Vec<String> = Vec::new();
            let mut seen_orgs: HashSet<String> = HashSet::new();
            let mut dept_ids: Vec<String> = user
                .department_external_ids
                .iter()
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
                .collect();
            dept_ids.sort();
            dept_ids.dedup();
            for dept_ext in &dept_ids {
                let Some(org_id) = ext_to_org.get(dept_ext) else {
                    return Err(format!(
                        "成员「{display_name}」（{external_id}）所属部门 {dept_ext} 不存在"
                    ));
                };
                if seen_orgs.insert(org_id.clone()) {
                    desired_departments.push(org_id.clone());
                }
            }

            let mut desired_positions: Vec<String> = Vec::new();
            if status != "departed" {
                let canonical = canonical_title(&raw_title, &observed, &source.title_aliases);
                for org_id in &desired_departments {
                    let position_id = ensure_synced_position(
                        &mut *conn,
                        source,
                        org_id,
                        &canonical,
                        &mut summary,
                        actor,
                    )
                    .await?;
                    if !desired_positions.contains(&position_id) {
                        desired_positions.push(position_id);
                    }
                }
            }
            reconcile_assignments(
                &mut *conn,
                source,
                actor,
                &member_id,
                &display_name,
                &desired_positions,
                &canonical_title(&raw_title, &observed, &source.title_aliases),
                &mut summary,
            )
            .await?;
        }

        // 同步岗位的启用/停用：有人任职就启用，无人任职则停用（避免别名调整后留下一堆空岗）。
        sqlx::query(
            "WITH holders AS (
                SELECT sp.position_id,
                       EXISTS (SELECT 1 FROM oams.position_assignments a
                                WHERE a.position_id = sp.position_id
                                  AND a.status IN ('active', 'scheduled')
                                  AND a.starts_at <= now()
                                  AND (a.ends_at IS NULL OR now() < a.ends_at)) AS occupied
                  FROM oams.directory_sync_positions sp
                 WHERE sp.source_id = $1::text::uuid
             )
             UPDATE oams.positions p
                SET status = CASE WHEN h.occupied THEN 'active' ELSE 'inactive' END,
                    updated_at = now()
               FROM holders h
              WHERE p.position_id = h.position_id
                AND p.status <> CASE WHEN h.occupied THEN 'active' ELSE 'inactive' END",
        )
        .bind(&source.source_id)
        .execute(&mut *conn)
        .await
        .map_err(db_error)?;

        // 统计当前职务写法分布，供页面展示映射来源。
        let current_titles: Vec<String> = sqlx::query_scalar(
            "SELECT COALESCE(m.external_job_title, '')
               FROM oams.member_external_identities i
               JOIN oams.workforce_members m USING (member_id)
              WHERE i.provider = $1 AND i.tenant_id = $2 AND i.status = 'active'",
        )
        .bind(&provider_row.provider_id)
        .bind(tenant_id)
        .fetch_all(&mut *conn)
        .await
        .map_err(db_error)?;
        let mut observed_counts: BTreeMap<String, u64> = BTreeMap::new();
        for title in current_titles {
            *observed_counts.entry(title).or_default() += 1;
        }
        let observed_json = serde_json::to_string(&observed_counts).unwrap_or_else(|_| "{}".to_owned());
        let summary_json = summary.to_json(fetched.pages, fetched.full);
        let sentence = summary.sentence();

        sqlx::query(
            "UPDATE oams.directory_sync_runs
                SET status = 'ok', finished_at = now(), mode = $2, summary = $3::jsonb
              WHERE run_id = $1::text::uuid",
        )
        .bind(run_id)
        .bind(if fetched.full { "full" } else { "incremental" })
        .bind(summary_json.to_string())
        .execute(&mut *conn)
        .await
        .map_err(db_error)?;
        sqlx::query(
            "UPDATE oams.directory_sync_sources
                SET last_status = 'ok', last_sync_at = now(), last_error = NULL,
                    cursor = $2, last_summary = $3::jsonb, observed_titles = $4::jsonb,
                    updated_at = now()
              WHERE source_id = $1::text::uuid",
        )
        .bind(&source.source_id)
        .bind(fetched.cursor.as_deref())
        .bind(summary_json.to_string())
        .bind(&observed_json)
        .execute(&mut *conn)
        .await
        .map_err(db_error)?;
        audit(
            &mut *conn,
            actor,
            "directory_sync.completed",
            "directory_sync",
            &source.source_id,
            &format!("目录同步「{}」完成：{sentence}", source.name),
            json!({
                "source_id": source.source_id,
                "provider_id": source.provider_id,
                "mode": if fetched.full { "full" } else { "incremental" },
                "summary": summary_json,
            }),
        )
        .await?;
        let _ = sqlx::query(
            "DELETE FROM oams.directory_sync_runs
              WHERE source_id = $1::text::uuid
                AND run_id NOT IN (
                    SELECT run_id FROM oams.directory_sync_runs
                     WHERE source_id = $1::text::uuid
                     ORDER BY started_at DESC LIMIT 50
                )",
        )
        .bind(&source.source_id)
        .execute(&mut *conn)
        .await;
        Ok::<Value, String>(json!({
            "sentence": sentence,
            "summary": summary_json,
            "observed_titles": observed_counts,
        }))
    }
    .await;
    match summary {
        Ok(value) => {
            tx.commit().await.map_err(db_error)?;
            Ok(value)
        }
        Err(error) => Err(error),
    }
}

async fn would_cycle(
    conn: &mut PgConnection,
    org_id: &str,
    new_parent: &str,
) -> Result<bool, String> {
    if org_id == new_parent {
        return Ok(true);
    }
    let mut current = Some(new_parent.to_owned());
    let mut steps = 0usize;
    while let Some(parent) = current {
        if parent == org_id {
            return Ok(true);
        }
        steps += 1;
        if steps > 1000 {
            return Ok(true);
        }
        let next: Option<Option<String>> = sqlx::query_scalar(
            "SELECT parent_org_unit_id::text FROM oams.org_units WHERE org_unit_id = $1::text::uuid",
        )
        .bind(&parent)
        .fetch_optional(&mut *conn)
        .await
        .map_err(db_error)?;
        current = next.flatten();
    }
    Ok(false)
}

async fn pick_username(
    conn: &mut PgConnection,
    preferred: Option<&str>,
    external_id: &str,
    provider_row: &Provider,
) -> Result<String, String> {
    let usable = |value: &str| {
        let length = value.chars().count();
        (1..=40).contains(&length) && !value.chars().any(|c| c.is_control())
    };
    let mut candidates: Vec<String> = Vec::new();
    if let Some(preferred) = preferred {
        let normalized = normalize_text(preferred);
        if usable(&normalized) {
            candidates.push(normalized);
        }
    }
    let external = normalize_text(external_id);
    if usable(&external) {
        candidates.push(external);
    }
    for bytes in [8usize, 16usize] {
        candidates.push(format!(
            "u-{}",
            hex_digest(
                &format!(
                    "{}:{}:{}",
                    provider_row.provider_id, provider_row.tenant_id, external_id
                ),
                bytes
            )
        ));
    }
    for candidate in candidates {
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM oams.workforce_members WHERE lower(username) = lower($1))")
                .bind(&candidate)
                .fetch_one(&mut *conn)
                .await
                .map_err(db_error)?;
        if !exists {
            return Ok(candidate);
        }
    }
    Err(format!("无法为成员 {external_id} 生成唯一账号"))
}

async fn set_member_status_tx(
    conn: &mut PgConnection,
    member_id: &str,
    new_status: &str,
    reason: &str,
    metadata: Value,
) -> Result<i64, String> {
    sqlx::query(
        "UPDATE oams.workforce_members
            SET employment_status = $2::text,
                departed_at = CASE WHEN $2::text = 'departed' THEN COALESCE(departed_at, CURRENT_DATE)
                                   WHEN $2::text IN ('active', 'pending') THEN NULL
                                   ELSE departed_at END,
                token_version = token_version + 1,
                updated_at = now()
          WHERE member_id = $1::text::uuid",
    )
    .bind(member_id)
    .bind(new_status)
    .execute(&mut *conn)
    .await
    .map_err(db_error)?;
    let revoked = sqlx::query(
        "UPDATE oams.workforce_sessions SET revoked_at = now()
          WHERE member_id = $1::text::uuid AND revoked_at IS NULL",
    )
    .bind(member_id)
    .execute(&mut *conn)
    .await
    .map_err(db_error)?
    .rows_affected() as i64;
    if new_status == "departed" {
        sqlx::query(
            "UPDATE oams.permission_grants SET revoked_at = now()
              WHERE subject_type = 'member' AND member_id = $1::text::uuid AND revoked_at IS NULL",
        )
        .bind(member_id)
        .execute(&mut *conn)
        .await
        .map_err(db_error)?;
        sqlx::query(
            "UPDATE oams.position_assignments
                SET status = 'ended',
                    ends_at = GREATEST(now(), starts_at + interval '1 microsecond'),
                    ended_at = now()
              WHERE member_id = $1::text::uuid AND status = 'active'",
        )
        .bind(member_id)
        .execute(&mut *conn)
        .await
        .map_err(db_error)?;
        sqlx::query(
            "UPDATE oams.position_assignments SET status = 'cancelled'
              WHERE member_id = $1::text::uuid AND status = 'scheduled'",
        )
        .bind(member_id)
        .execute(&mut *conn)
        .await
        .map_err(db_error)?;
    }
    audit(
        &mut *conn,
        None,
        "member.status_changed",
        "member",
        member_id,
        reason,
        metadata,
    )
    .await?;
    Ok(revoked)
}

async fn ensure_synced_position(
    conn: &mut PgConnection,
    source: &SourceRow,
    org_unit_id: &str,
    canonical_title: &str,
    summary: &mut Summary,
    actor: Option<&str>,
) -> Result<String, String> {
    let existing: Option<String> = sqlx::query_scalar(
        "SELECT position_id::text FROM oams.directory_sync_positions
          WHERE source_id = $1::text::uuid AND org_unit_id = $2::text::uuid AND canonical_title = $3",
    )
    .bind(&source.source_id)
    .bind(org_unit_id)
    .bind(canonical_title)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db_error)?;
    if let Some(position_id) = existing {
        sqlx::query(
            "UPDATE oams.positions SET title = $2, status = 'active', updated_at = now()
              WHERE position_id = $1::text::uuid
                AND (title <> $2 OR status <> 'active')",
        )
        .bind(&position_id)
        .bind(canonical_title)
        .execute(&mut *conn)
        .await
        .map_err(db_error)?;
        return Ok(position_id);
    }
    let code = generated_position_code(&source.source_id, org_unit_id, canonical_title);
    let created: String = sqlx::query_scalar(
        "INSERT INTO oams.positions (position_code, title, org_unit_id, status)
         VALUES ($1, $2, $3::text::uuid, 'active')
         RETURNING position_id::text",
    )
    .bind(&code)
    .bind(canonical_title)
    .bind(org_unit_id)
    .fetch_one(&mut *conn)
    .await
    .map_err(|error| format!("新建同步岗位「{canonical_title}」失败：{error}"))?;
    sqlx::query(
        "INSERT INTO oams.directory_sync_positions (source_id, org_unit_id, canonical_title, position_id)
         VALUES ($1::text::uuid, $2::text::uuid, $3, $4::text::uuid)",
    )
    .bind(&source.source_id)
    .bind(org_unit_id)
    .bind(canonical_title)
    .bind(&created)
    .execute(&mut *conn)
    .await
    .map_err(db_error)?;
    audit(
        &mut *conn,
        actor,
        "position.directory_created",
        "position",
        &created,
        &format!("目录同步：新建岗位「{canonical_title}」"),
        json!({
            "source_id": source.source_id,
            "org_unit_id": org_unit_id,
            "title": canonical_title,
        }),
    )
    .await?;
    summary.position_created += 1;
    Ok(created)
}

#[allow(clippy::too_many_arguments)]
async fn reconcile_assignments(
    conn: &mut PgConnection,
    source: &SourceRow,
    actor: Option<&str>,
    member_id: &str,
    display_name: &str,
    desired_positions: &[String],
    canonical_title: &str,
    summary: &mut Summary,
) -> Result<(), String> {
    let desired: HashSet<String> = desired_positions.iter().cloned().collect();
    let current: Vec<(String, String)> = sqlx::query_as(
        "SELECT a.assignment_id::text, a.position_id::text
           FROM oams.position_assignments a
           JOIN oams.directory_sync_positions sp
             ON sp.position_id = a.position_id AND sp.source_id = $1::text::uuid
          WHERE a.member_id = $2::text::uuid
            AND a.status IN ('active', 'scheduled')
            AND a.starts_at <= now()
            AND (a.ends_at IS NULL OR now() < a.ends_at)",
    )
    .bind(&source.source_id)
    .bind(member_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_error)?;
    let mut active_positions: HashSet<String> = HashSet::new();
    for (assignment_id, position_id) in &current {
        if desired.contains(position_id) {
            active_positions.insert(position_id.clone());
            continue;
        }
        sqlx::query(
            "UPDATE oams.position_assignments
                SET status = 'ended',
                    ends_at = GREATEST(now(), starts_at + interval '1 microsecond'),
                    ended_at = now()
              WHERE assignment_id = $1::text::uuid",
        )
        .bind(assignment_id)
        .execute(&mut *conn)
        .await
        .map_err(db_error)?;
        audit(
            &mut *conn,
            actor,
            "assignment.directory_ended",
            "member",
            member_id,
            &format!("目录同步：结束成员「{display_name}」不再对应的任职"),
            json!({"source_id": source.source_id, "assignment_id": assignment_id, "position_id": position_id}),
        )
        .await?;
        summary.assignment_ended += 1;
    }
    let mut member_has_primary: bool = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM oams.position_assignments
             WHERE member_id = $1::text::uuid AND assignment_type = 'primary'
               AND status IN ('active', 'scheduled')
               AND (ends_at IS NULL OR ends_at > now())
        )",
    )
    .bind(member_id)
    .fetch_one(&mut *conn)
    .await
    .map_err(db_error)?;
    for position_id in desired_positions {
        if active_positions.contains(position_id) {
            continue;
        }
        let position_has_primary: bool = sqlx::query_scalar(
            "SELECT EXISTS (
                SELECT 1 FROM oams.position_assignments
                 WHERE position_id = $1::text::uuid AND assignment_type = 'primary'
                   AND status IN ('active', 'scheduled')
                   AND (ends_at IS NULL OR ends_at > now())
            )",
        )
        .bind(position_id)
        .fetch_one(&mut *conn)
        .await
        .map_err(db_error)?;
        let assignment_type = if !member_has_primary && !position_has_primary {
            member_has_primary = true;
            "primary"
        } else {
            "concurrent"
        };
        let assignment_id: String = sqlx::query_scalar(
            "INSERT INTO oams.position_assignments
                (member_id, position_id, assignment_type, status, starts_at, reason, created_by)
             VALUES ($1::text::uuid, $2::text::uuid, $3, 'active', now(), $4, $5::text::uuid)
             RETURNING assignment_id::text",
        )
        .bind(member_id)
        .bind(position_id)
        .bind(assignment_type)
        .bind(format!("目录同步：{}", canonical_title))
        .bind(actor)
        .fetch_one(&mut *conn)
        .await
        .map_err(|error| format!("为成员「{display_name}」安排任职失败：{error}"))?;
        audit(
            &mut *conn,
            actor,
            "assignment.directory_created",
            "member",
            member_id,
            &format!("目录同步：为「{display_name}」安排「{canonical_title}」任职"),
            json!({
                "source_id": source.source_id,
                "assignment_id": assignment_id,
                "position_id": position_id,
                "assignment_type": assignment_type,
            }),
        )
        .await?;
        summary.assignment_created += 1;
    }
    Ok(())
}

// ---- 设置页面 -------------------------------------------------------------

#[derive(Deserialize, Default)]
pub(super) struct View {
    saved: Option<String>,
    error: Option<String>,
    sync: Option<String>,
    edit: Option<String>,
}

fn attr(value: &str) -> String {
    escape_text(value)
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn error_message(code: &str) -> &'static str {
    match code {
        "token" => "首次保存必须填写服务令牌。",
        "secret" => "服务器尚未配置 OAMS_SECRET_KEY，无法加密保存令牌。",
        "url" => "目录接口地址必须是 http 或 https 根地址，不能带账号、查询参数或片段。",
        "provider" => "请选择有效的身份提供商。",
        "interval" => "同步间隔需在 1 到 1440 分钟之间。",
        "root" => "配置的根组织不存在。",
        "aliases" => "职务别名每行写成「原写法=标准职务」，两边都不能为空。",
        "provider_missing" => "选中的身份提供商不存在。",
        "form" => "同步配置填写不完整。",
        _ => "操作未完成，请检查填写内容。",
    }
}

pub(super) async fn page(
    State(pool): State<PgPool>,
    Query(view): Query<View>,
    headers: HeaderMap,
) -> Response {
    let (token, _member) = match super::identity::guard(&pool, &headers, "/settings/org-sync").await
    {
        Ok(value) => value,
        Err(response) => return response,
    };
    let providers = super::identity::providers(&pool).await.unwrap_or_default();
    let sources = load_sources(&pool).await.unwrap_or_default();
    let orgs: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT org_unit_id::text, org_code, name, unit_type
           FROM oams.org_units WHERE status = 'active'
          ORDER BY (unit_type <> 'company'), org_code",
    )
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let edit = view
        .edit
        .as_deref()
        .and_then(|id| sources.iter().find(|source| source.source_id == id));

    let mut content = String::from(
        "<div class=\"wh-page-head\"><div><h1>组织同步</h1><p class=\"sub\">从账号中心等外部身份源定时拉取组织架构与全部人员，维护本地的部门和成员。同步只建立组织关系与任职，不自动授予业务权限。</p></div></div>",
    );
    let csrf_value = csrf(&token, FORM);
    if view.saved.is_some() {
        content.push_str("<div class=\"flash\">同步配置已保存。</div>");
    }
    if let Some(code) = view.error.as_deref() {
        content.push_str(&format!(
            "<div class=\"flash error\">{}</div>",
            escape_text(error_message(code))
        ));
    }
    if view.sync.as_deref() == Some("ok") {
        content.push_str("<div class=\"flash\">同步完成，结果见下方来源卡片与最近运行记录。</div>");
    } else if view.sync.as_deref() == Some("error") {
        let detail = view
            .edit
            .as_deref()
            .and_then(|id| sources.iter().find(|source| source.source_id == id))
            .and_then(|source| source.last_error.as_deref())
            .unwrap_or("请检查下方来源状态和配置；停用的配置需先启用。");
        content.push_str(&format!(
            "<div class=\"flash error\">同步未完成：{}</div>",
            escape_text(detail)
        ));
    }

    // 配置表单（新增或更新同一个身份提供商的配置）。
    let selected_provider = edit
        .map(|source| source.provider_id.clone())
        .or_else(|| providers.first().map(|p| p.provider_id.clone()))
        .unwrap_or_default();
    let mut provider_options = String::new();
    for provider_row in &providers {
        let selected = if provider_row.provider_id == selected_provider {
            " selected"
        } else {
            ""
        };
        provider_options.push_str(&format!(
            "<option value=\"{}\"{}>{}（{}）</option>",
            attr(&provider_row.provider_id),
            selected,
            escape_text(&provider_row.name),
            match provider_row.status.as_str() {
                "active" => "已启用",
                "disabled" => "已停用",
                _ => "草稿",
            }
        ));
    }
    if providers.is_empty() {
        provider_options.push_str("<option value=\"\">请先在「登录与身份」新建身份提供商</option>");
    }
    let selected_root = edit
        .and_then(|source| source.root_org_unit_id.clone())
        .or_else(|| {
            let companies: Vec<&(String, String, String, String)> = orgs
                .iter()
                .filter(|(_, _, _, kind)| kind == "company")
                .collect();
            if companies.len() == 1 {
                Some(companies[0].0.clone())
            } else {
                None
            }
        })
        .unwrap_or_default();
    let mut root_options = String::from("<option value=\"\">（无：顶层部门作为根）</option>");
    for (id, code, name, kind) in &orgs {
        let selected = if id == &selected_root {
            " selected"
        } else {
            ""
        };
        root_options.push_str(&format!(
            "<option value=\"{}\"{}>{} · {}{}</option>",
            attr(id),
            selected,
            escape_text(name),
            escape_text(code),
            if kind == "company" {
                "（公司）"
            } else {
                ""
            }
        ));
    }
    let source_name = edit.map(|s| s.name.as_str()).unwrap_or("");
    let base_url = edit.map(|s| s.base_url.as_str()).unwrap_or("");
    let interval = edit
        .map(|s| s.interval_minutes.to_string())
        .unwrap_or_else(|| "15".to_owned());
    let aliases = edit
        .map(|s| format_aliases(&s.title_aliases))
        .unwrap_or_default();
    let enabled = edit.map(|s| s.enabled).unwrap_or(true);
    let token_placeholder = if edit.is_some() {
        "已配置；留空保持不变"
    } else {
        "账号中心签发的同步服务令牌"
    };
    content.push_str(&format!(
        "<section class=\"card\"><h2>同步配置</h2><p class=\"sub\">每个身份提供商对应一份配置。再次保存同一提供商即更新配置；服务令牌只写不回显，轮换时重新填写并保存即可。</p>\
         <form method=\"post\" action=\"/settings/org-sync/save\">\
         <input type=\"hidden\" name=\"csrf\" value=\"{csrf_value}\">\
         <div class=\"form-row\">\
         <div class=\"field\"><label for=\"sync-name\">名称</label><input id=\"sync-name\" name=\"name\" maxlength=\"80\" value=\"{}\" placeholder=\"例如：账号中心\"></div>\
         <div class=\"field\"><label for=\"sync-provider\">身份提供商</label><select id=\"sync-provider\" name=\"provider_id\" required>{provider_options}</select></div>\
         <div class=\"field wide\"><label for=\"sync-base\">目录接口地址</label><input id=\"sync-base\" name=\"base_url\" maxlength=\"500\" value=\"{}\" placeholder=\"https://account.example.com\" required><p class=\"field-help\">填写根地址，OAMS 请求 根地址{api_path}，使用 Bearer 令牌读取。</p></div>\
         </div>\
         <div class=\"form-row\">\
         <div class=\"field wide\"><label for=\"sync-token\">服务令牌</label><input id=\"sync-token\" name=\"token\" type=\"password\" maxlength=\"500\" autocomplete=\"new-password\" placeholder=\"{}\"></div>\
         <div class=\"field\"><label for=\"sync-interval\">同步间隔（分钟）</label><input id=\"sync-interval\" name=\"interval_minutes\" type=\"number\" min=\"1\" max=\"1440\" value=\"{}\"></div>\
         <div class=\"field\"><label for=\"sync-enabled\">状态</label><select id=\"sync-enabled\" name=\"enabled\"><option value=\"1\"{}>启用</option><option value=\"0\"{}>停用</option></select></div>\
         </div>\
         <div class=\"form-row\">\
         <div class=\"field\"><label for=\"sync-root\">归属根组织</label><select id=\"sync-root\" name=\"root_org_unit_id\">{root_options}</select><p class=\"field-help\">外部顶层部门会挂到这个组织下；若外部返回的顶层就是它，则直接对应为它本身。</p></div>\
         <div class=\"field wide\"><label for=\"sync-aliases\">职务别名（每行一条）</label><textarea id=\"sync-aliases\" name=\"title_aliases\" rows=\"4\" spellcheck=\"false\" placeholder=\"质检员=质检\">{}</textarea><p class=\"field-help\">写「外部原写法=统一岗位名」。留空时，只有「X」与「X员」两种写法同时出现才自动归并为「X」；空职务归入「{placeholder}」；其余按原样建岗位。同步岗位不带任何权限授权。</p></div>\
         </div>\
         <div class=\"wh-page-actions\"><button type=\"submit\">保存配置</button></div>\
         </form></section>",
        escape_text(source_name),
        escape_text(base_url),
        token_placeholder,
        escape_text(&interval),
        if enabled { " selected" } else { "" },
        if enabled { "" } else { " selected" },
        escape_text(&aliases),
        api_path = API_PATH,
        placeholder = PLACEHOLDER_TITLE,
    ));

    for source in &sources {
        content.push_str(&source_card(&pool, source, &providers, &csrf_value).await);
    }
    if sources.is_empty() {
        content.push_str("<section class=\"card\"><p class=\"sub\">还没有目录同步配置。先在上方保存一份，再点「立即同步」进行首次全量同步。</p></section>");
    }

    let caps = super::shell::caps(&pool, &token).await;
    private(Html(super::shell::page_caps(
        "组织同步",
        &super::shell::rails("/settings/org-sync"),
        &[],
        &[],
        &content,
        &caps,
    )))
}

fn summary_text(summary: &Value) -> String {
    let get = |path: &[&str]| -> i64 {
        let mut value = summary;
        for key in path {
            value = &value[*key];
        }
        value.as_i64().unwrap_or(0)
    };
    format!(
        "部门 新建 {} / 更新 {} / 停用 {}；成员 新建 {} / 更新 {} / 状态变更 {}；岗位 新建 {}；任职 新增 {} / 结束 {}",
        get(&["departments", "created"]),
        get(&["departments", "updated"]),
        get(&["departments", "deactivated"]),
        get(&["members", "created"]),
        get(&["members", "updated"]),
        get(&["members", "status_changed"]),
        get(&["positions", "created"]),
        get(&["assignments", "created"]),
        get(&["assignments", "ended"]),
    )
}

async fn source_card(
    pool: &PgPool,
    source: &SourceRow,
    providers: &[Provider],
    csrf_value: &str,
) -> String {
    let provider_name = providers
        .iter()
        .find(|p| p.provider_id == source.provider_id)
        .map(|p| p.name.as_str())
        .unwrap_or("未知提供商");
    let status = match source.last_status.as_str() {
        "ok" => "正常",
        "running" => "同步中",
        "error" => "失败",
        _ => "未同步",
    };
    let sync_button = if source.enabled {
        format!(
            "<form method=\"post\" action=\"/settings/org-sync/{}/sync\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><button type=\"submit\">立即同步</button></form> \
             <form method=\"post\" action=\"/settings/org-sync/{}/sync\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"full\" value=\"1\"><button type=\"submit\" class=\"ghost\">完整同步</button></form> ",
            attr(&source.source_id),
            attr(csrf_value),
            attr(&source.source_id),
            attr(csrf_value)
        )
    } else {
        String::new()
    };
    let mut card = format!(
        "<section class=\"card\"><div class=\"wh-page-head\"><div><h2>{}</h2><p class=\"sub\">身份提供商：{} · 接口：{} · 每 {} 分钟 · {}</p></div><div class=\"wh-page-actions\">\
         {}<form method=\"post\" action=\"/settings/org-sync/{}/toggle\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"enabled\" value=\"{}\"><button type=\"submit\">{}</button></form> \
         <a class=\"page-link\" href=\"/settings/org-sync?edit={}\">编辑</a></div></div>",
        escape_text(&source.name),
        escape_text(provider_name),
        escape_text(&source.base_url),
        source.interval_minutes,
        if source.enabled {
            "已启用"
        } else {
            "已停用"
        },
        sync_button,
        attr(&source.source_id),
        attr(csrf_value),
        if source.enabled { "0" } else { "1" },
        if source.enabled { "停用" } else { "启用" },
        attr(&source.source_id),
    );
    if let Some(error) = source.last_error.as_deref()
        && source.last_status == "error"
    {
        card.push_str(&format!(
            "<div class=\"flash error\">上次同步失败：{}</div>",
            escape_text(error)
        ));
    }
    card.push_str(&format!(
        "<p class=\"meta\">最近一次成功：{} · 最近尝试：{} · 当前状态：{}</p>",
        escape_text(source.last_sync_at.as_deref().unwrap_or("从未")),
        escape_text(source.last_attempt_at.as_deref().unwrap_or("从未")),
        status,
    ));
    if !source
        .last_summary
        .as_object()
        .is_some_and(|obj| obj.is_empty())
    {
        card.push_str(&format!(
            "<p>最近一次结果：{}</p>",
            escape_text(&summary_text(&source.last_summary))
        ));
    }

    // 职务映射透明展示：哪种写法归到哪个岗位、依据是什么、有多少人。
    if !source.observed_titles.is_empty() {
        let observed_set: BTreeSet<String> = source
            .observed_titles
            .keys()
            .filter(|title| !title.is_empty())
            .cloned()
            .collect();
        let mut rows: Vec<(String, u64, String, &'static str)> = source
            .observed_titles
            .iter()
            .map(|(raw, count)| {
                let canonical = canonical_title(raw, &observed_set, &source.title_aliases);
                let method = if raw.is_empty() {
                    "空项占位"
                } else if source.title_aliases.contains_key(raw) {
                    "人工别名"
                } else if &canonical != raw {
                    "自动归并"
                } else {
                    "原样"
                };
                (raw.clone(), *count, canonical, method)
            })
            .collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        card.push_str("<h3>最近一次职务映射</h3><table class=\"wh-table\"><thead><tr><th>外部原写法</th><th>归入岗位</th><th>处理方式</th><th>人数</th></tr></thead><tbody>");
        for (raw, count, canonical, method) in rows {
            card.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                escape_text(if raw.is_empty() { "（空）" } else { &raw }),
                escape_text(&canonical),
                method,
                count
            ));
        }
        card.push_str("</tbody></table>");
    }

    // 最近运行记录。
    let runs: Vec<RunRecord> = sqlx::query_as(
        "SELECT to_char(started_at AT TIME ZONE 'Asia/Shanghai', 'MM-DD HH24:MI'),
                status, mode, summary::text, error
           FROM oams.directory_sync_runs
          WHERE source_id = $1::text::uuid
          ORDER BY started_at DESC LIMIT 5",
    )
    .bind(&source.source_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    if !runs.is_empty() {
        card.push_str("<h3>最近运行</h3><table class=\"wh-table\"><thead><tr><th>开始时间</th><th>结果</th><th>方式</th><th>摘要</th></tr></thead><tbody>");
        for (started, run_status, mode, summary, error) in runs {
            let label = match run_status.as_str() {
                "ok" => "成功",
                "error" => "失败",
                _ => "进行中",
            };
            let detail = if run_status == "ok" {
                let value: Value = serde_json::from_str(&summary).unwrap_or_else(|_| json!({}));
                summary_text(&value)
            } else {
                error.unwrap_or_default()
            };
            card.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                escape_text(&started),
                label,
                match mode.as_deref() {
                    Some("full") => "完整",
                    Some("incremental") => "增量",
                    _ => "—",
                },
                escape_text(&detail),
            ));
        }
        card.push_str("</tbody></table>");
    }
    card.push_str("</section>");
    card
}

pub(super) async fn save(State(pool): State<PgPool>, headers: HeaderMap, body: Bytes) -> Response {
    let (token, member) = match super::identity::guard(&pool, &headers, "/settings/org-sync").await
    {
        Ok(value) => value,
        Err(response) => return response,
    };
    let pairs = pairs(&body);
    if super::identity::form_value(&pairs, "csrf") != csrf(&token, FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    let provider_id = super::identity::form_value(&pairs, "provider_id").to_owned();
    let Some(provider_row) = provider(&pool, &provider_id).await else {
        return private(Redirect::to("/settings/org-sync?error=provider"));
    };
    let base_url = super::identity::form_value(&pairs, "base_url")
        .trim()
        .to_owned();
    let parsed_base = url::Url::parse(&base_url).ok();
    let url_ok = parsed_base.as_ref().is_some_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
    });
    if !url_ok || base_url.chars().count() > 500 {
        return private(Redirect::to("/settings/org-sync?error=url"));
    }
    let interval: i32 = super::identity::form_value(&pairs, "interval_minutes")
        .parse()
        .unwrap_or(0);
    if !(1..=1440).contains(&interval) {
        return private(Redirect::to("/settings/org-sync?error=interval"));
    }
    let root_org = super::identity::form_value(&pairs, "root_org_unit_id")
        .trim()
        .to_owned();
    let root_org = if root_org.is_empty() {
        None
    } else {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM oams.org_units WHERE org_unit_id = $1::text::uuid AND status = 'active')",
        )
        .bind(&root_org)
        .fetch_one(&pool)
        .await
        .unwrap_or(false);
        if !exists {
            return private(Redirect::to("/settings/org-sync?error=root"));
        }
        Some(root_org)
    };
    let aliases = match parse_aliases(super::identity::form_value(&pairs, "title_aliases")) {
        Ok(value) => value,
        Err(_) => return private(Redirect::to("/settings/org-sync?error=aliases")),
    };
    let aliases_json = serde_json::to_string(&aliases).unwrap_or_else(|_| "{}".to_owned());
    let name_input = super::identity::form_value(&pairs, "name").trim();
    let name = if name_input.is_empty() {
        provider_row.name.clone()
    } else {
        clip_chars(name_input, 80)
    };
    let enabled = super::identity::form_value(&pairs, "enabled") != "0";
    let token_input = super::identity::form_value(&pairs, "token").trim();
    let existing: Option<ExistingSourceRecord> = sqlx::query_as(
        "SELECT source_id::text, token_ciphertext, base_url, cursor, title_aliases::text,
                root_org_unit_id::text
           FROM oams.directory_sync_sources WHERE provider_id = $1::text::uuid",
    )
    .bind(&provider_id)
    .fetch_optional(&pool)
    .await
    .ok()
    .flatten();
    let token_ciphertext = if !token_input.is_empty() {
        match seal_secret(token_input) {
            Ok(value) => value,
            Err(_) => return private(Redirect::to("/settings/org-sync?error=secret")),
        }
    } else if let Some((_, existing_token, _, _, _, _)) = &existing {
        existing_token.clone()
    } else {
        return private(Redirect::to("/settings/org-sync?error=token"));
    };
    // 改了接口地址、根组织或职务别名后，下次必须重新完整拉取，否则增量接口不会重发未变化的部门/人员。
    let cursor =
        existing
            .as_ref()
            .and_then(|(_, _, old_base, old_cursor, old_aliases, old_root)| {
                let aliases_same = serde_json::from_str::<BTreeMap<String, String>>(old_aliases)
                    .is_ok_and(|value| value == aliases);
                let same = old_base.trim_end_matches('/') == base_url.trim_end_matches('/')
                    && old_root.as_deref() == root_org.as_deref()
                    && aliases_same;
                if same { old_cursor.clone() } else { None }
            });
    let saved: Result<String, sqlx::Error> = sqlx::query_scalar(
        "INSERT INTO oams.directory_sync_sources
            (provider_id, name, base_url, token_ciphertext, root_org_unit_id,
             interval_minutes, enabled, cursor, title_aliases, created_by)
         VALUES ($1::text::uuid, $2, $3, $4, $5::text::uuid, $6, $7, $8, $9::jsonb, $10::text::uuid)
         ON CONFLICT (provider_id) DO UPDATE SET
             name = EXCLUDED.name, base_url = EXCLUDED.base_url,
             token_ciphertext = EXCLUDED.token_ciphertext,
             root_org_unit_id = EXCLUDED.root_org_unit_id,
             interval_minutes = EXCLUDED.interval_minutes,
             enabled = EXCLUDED.enabled, cursor = EXCLUDED.cursor,
             title_aliases = EXCLUDED.title_aliases, updated_at = now()
         RETURNING source_id::text",
    )
    .bind(&provider_id)
    .bind(&name)
    .bind(base_url.trim_end_matches('/'))
    .bind(&token_ciphertext)
    .bind(root_org.as_deref())
    .bind(interval)
    .bind(enabled)
    .bind(cursor.as_deref())
    .bind(&aliases_json)
    .bind(&member)
    .fetch_one(&pool)
    .await;
    let Ok(source_id) = saved else {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    };
    let _ = sqlx::query(
        "INSERT INTO oams.workforce_audit_events
            (actor_member_id, event_type, subject_type, subject_id, reason, metadata)
         VALUES ($1::text::uuid, 'directory_sync.saved', 'directory_sync', $2::text::uuid, $3, $4::jsonb)",
    )
    .bind(&member)
    .bind(&source_id)
    .bind(format!("保存了目录同步配置「{name}」"))
    .bind(
        json!({
            "provider_id": provider_id,
            "base_url": base_url,
            "interval_minutes": interval,
            "enabled": enabled,
            "root_org_unit_id": root_org,
            "title_aliases": aliases,
            "token_changed": !token_input.is_empty(),
        })
        .to_string(),
    )
    .execute(&pool)
    .await;
    private(Redirect::to(&format!(
        "/settings/org-sync?saved=1&edit={source_id}"
    )))
}

pub(super) async fn toggle(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (token, member) = match super::identity::guard(&pool, &headers, "/settings/org-sync").await
    {
        Ok(value) => value,
        Err(response) => return response,
    };
    let pairs = pairs(&body);
    if super::identity::form_value(&pairs, "csrf") != csrf(&token, FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    if !super::pages::canonical_uuid(&id) {
        return private(StatusCode::NOT_FOUND);
    }
    let enabled = super::identity::form_value(&pairs, "enabled") == "1";
    let changed: Option<(String,)> = sqlx::query_as(
        "UPDATE oams.directory_sync_sources SET enabled = $2, updated_at = now()
          WHERE source_id = $1::text::uuid RETURNING name",
    )
    .bind(&id)
    .bind(enabled)
    .fetch_optional(&pool)
    .await
    .ok()
    .flatten();
    if let Some((name,)) = changed {
        let _ = sqlx::query(
            "INSERT INTO oams.workforce_audit_events
                (actor_member_id, event_type, subject_type, subject_id, reason, metadata)
             VALUES ($1::text::uuid, 'directory_sync.saved', 'directory_sync', $2::text::uuid, $3, $4::jsonb)",
        )
        .bind(&member)
        .bind(&id)
        .bind(format!(
            "{}了目录同步「{name}」",
            if enabled { "启用" } else { "停用" }
        ))
        .bind(json!({"enabled": enabled}).to_string())
        .execute(&pool)
        .await;
        private(Redirect::to(&format!("/settings/org-sync?edit={id}")))
    } else {
        private(StatusCode::NOT_FOUND)
    }
}

pub(super) async fn sync_now(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (token, member) = match super::identity::guard(&pool, &headers, "/settings/org-sync").await
    {
        Ok(value) => value,
        Err(response) => return response,
    };
    let pairs = pairs(&body);
    if super::identity::form_value(&pairs, "csrf") != csrf(&token, FORM) {
        return private(StatusCode::FORBIDDEN);
    }
    if !super::pages::canonical_uuid(&id) {
        return private(StatusCode::NOT_FOUND);
    }
    let force_full = super::identity::form_value(&pairs, "full") == "1";
    match run_source(&pool, &id, Some(&member), force_full).await {
        Ok(_) => private(Redirect::to(&format!(
            "/settings/org-sync?sync=ok&edit={id}"
        ))),
        Err(_) => private(Redirect::to(&format!(
            "/settings/org-sync?sync=error&edit={id}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(values: &[&str]) -> BTreeSet<String> {
        values.iter().map(|value| normalize_text(value)).collect()
    }

    #[test]
    fn normalizes_fullwidth_and_whitespace() {
        assert_eq!(normalize_text("　质检员   "), "质检员");
        assert_eq!(normalize_text("Ａ　Ｂ"), "A B");
        assert_eq!(normalize_text("\t收发货\n"), "收发货");
    }

    #[test]
    fn merges_yuan_variants_only_when_both_forms_exist() {
        let observed = titles(&["质检", "质检员", "收发货", "收发货员", "管理员"]);
        let aliases = BTreeMap::new();
        assert_eq!(canonical_title("质检员", &observed, &aliases), "质检");
        assert_eq!(canonical_title("质检", &observed, &aliases), "质检");
        assert_eq!(canonical_title("收发货员", &observed, &aliases), "收发货");
        // 只出现「管理员」时不能擅自变成「管理」。
        assert_eq!(canonical_title("管理员", &observed, &aliases), "管理员");
        // 「质检师」不触发「员」归并。
        assert_eq!(canonical_title("质检师", &observed, &aliases), "质检师");
    }

    #[test]
    fn manual_aliases_override_auto_merge_and_blank_uses_placeholder() {
        let observed = titles(&["质检", "质检员", "仓管"]);
        let aliases = parse_aliases("质检员=高级质检\n仓管＝仓储管理员").unwrap();
        assert_eq!(canonical_title("质检员", &observed, &aliases), "高级质检");
        assert_eq!(canonical_title("仓管", &observed, &aliases), "仓储管理员");
        assert_eq!(canonical_title("", &observed, &aliases), PLACEHOLDER_TITLE);
        assert_eq!(canonical_title("收发货", &observed, &aliases), "收发货");
    }

    #[test]
    fn rejects_malformed_aliases() {
        assert!(parse_aliases("没有等号").is_err());
        assert!(parse_aliases("=质检").is_err());
        assert!(parse_aliases("质检=").is_err());
        assert!(parse_aliases("# 注释\n\n质检员=质检").is_ok());
    }

    #[test]
    fn maps_account_center_statuses() {
        assert_eq!(map_member_status("active").unwrap(), "active");
        assert_eq!(map_member_status("pending_activation").unwrap(), "pending");
        assert_eq!(map_member_status("suspended").unwrap(), "suspended");
        assert_eq!(map_member_status("departed").unwrap(), "departed");
        assert!(map_member_status("unknown").is_err());
        assert_eq!(map_org_status(Some("active")).unwrap(), "active");
        assert_eq!(map_org_status(Some("inactive")).unwrap(), "inactive");
        assert_eq!(map_org_status(None).unwrap(), "active");
        assert!(map_org_status(Some("weird")).is_err());
    }

    #[test]
    fn generated_codes_are_stable_and_distinct() {
        let a = generated_org_code("src-1", "dept-1");
        assert_eq!(a, generated_org_code("src-1", "dept-1"));
        assert_ne!(a, generated_org_code("src-1", "dept-2"));
        assert!(a.starts_with("SYNC-"));
        let p = generated_position_code("src-1", "org-1", "质检");
        assert_eq!(p, generated_position_code("src-1", "org-1", "质检"));
        assert_ne!(p, generated_position_code("src-1", "org-2", "质检"));
        assert!(p.starts_with("POS-SYNC-"));
    }

    #[test]
    fn builds_directory_url_with_cursor() {
        let url = directory_url("https://account.example.com/", Some("abc"), 200).unwrap();
        assert_eq!(url.path(), "/api/org-sync/v1/directory");
        assert_eq!(url.query(), Some("limit=200&cursor=abc"));
        let url = directory_url("https://account.example.com", None, 200).unwrap();
        assert_eq!(url.query(), Some("limit=200"));
        assert!(directory_url("ftp://x", None, 200).is_err());
        assert!(directory_url("not a url", None, 200).is_err());
    }

    #[test]
    fn parses_directory_payload() {
        let payload: DirectoryPayload = serde_json::from_str(
            r#"{
                "schema_version": 1,
                "full": true,
                "next_cursor": "c1",
                "has_more": false,
                "departments": [{"external_id":"d1","parent_external_id":null,"name":"仓储部","status":"active"}],
                "users": [{"external_id":"u1","display_name":"张三","status":"pending_activation","department_external_ids":["d1"],"job_title":"质检员"}]
            }"#,
        )
        .unwrap();
        assert_eq!(payload.schema_version, Some(1));
        assert!(payload.full);
        assert_eq!(payload.departments[0].external_id, "d1");
        assert_eq!(payload.users[0].department_external_ids, vec!["d1"]);
        assert_eq!(payload.users[0].joined_at, None);
    }

    #[test]
    fn parses_joined_at_dates_and_iso_timestamps_in_shanghai() {
        assert_eq!(parse_joined_date(None).unwrap(), None);
        assert_eq!(parse_joined_date(Some("  ")).unwrap(), None);
        assert_eq!(
            parse_joined_date(Some("2024-03-15")).unwrap(),
            Some("2024-03-15".to_owned())
        );
        assert_eq!(
            parse_joined_date(Some("2024-03-15T08:30:00Z")).unwrap(),
            Some("2024-03-15".to_owned())
        );
        // UTC 16:00 已是上海次日 00:00。
        assert_eq!(
            parse_joined_date(Some("2024-03-15T16:00:00Z")).unwrap(),
            Some("2024-03-16".to_owned())
        );
        assert_eq!(
            parse_joined_date(Some("2024-03-15T15:59:59.999Z")).unwrap(),
            Some("2024-03-15".to_owned())
        );
        assert_eq!(
            parse_joined_date(Some("2024-03-15T23:30:00+08:00")).unwrap(),
            Some("2024-03-15".to_owned())
        );
        assert_eq!(
            parse_joined_date(Some("2024-02-28T20:00:00-05:00")).unwrap(),
            Some("2024-02-29".to_owned())
        );
        assert_eq!(
            parse_joined_date(Some("2024-12-31T23:59:59+0800")).unwrap(),
            Some("2024-12-31".to_owned())
        );
    }

    #[test]
    fn rejects_malformed_joined_at_values() {
        for value in [
            "2024-02-30",
            "2024-13-01",
            "not-a-date",
            "2024-03-15T",
            "2024-03-15T25:00:00Z",
            "2024-03-15T08:30:00",
            "2024-03-15T08:30:00+25:00",
            "2024-03-15T08:30:00.Z",
        ] {
            assert!(
                parse_joined_date(Some(value)).is_err(),
                "应拒绝非法日期：{value}"
            );
        }
    }

    #[test]
    fn deserializes_joined_at_and_camel_case_alias() {
        let payload: DirectoryPayload = serde_json::from_str(
            r#"{
                "schema_version": 1,
                "full": false,
                "users": [
                    {"external_id":"u1","display_name":"张三","status":"active","department_external_ids":[],"job_title":"","joined_at":"2024-03-15T08:30:00Z"},
                    {"external_id":"u2","display_name":"李四","status":"active","department_external_ids":[],"job_title":"","joinedAt":"2024-04-01T00:00:00Z"}
                ]
            }"#,
        )
        .unwrap();
        assert_eq!(
            payload.users[0].joined_at.as_deref(),
            Some("2024-03-15T08:30:00Z")
        );
        assert_eq!(
            payload.users[1].joined_at.as_deref(),
            Some("2024-04-01T00:00:00Z")
        );
    }
}
