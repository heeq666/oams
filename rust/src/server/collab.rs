use super::{
    pages::{GRANT_CONTEXT, HUMAN_MEMBER, canonical_uuid, csrf},
    session::{cookie, digest, private},
};
use axum::{
    Form, Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use subtle::ConstantTimeEq;
use tokio::io::AsyncReadExt;
use tokio::time::{Duration, Instant, sleep};

const THREAD_ACCESS: &str = "
    FROM oams.collab_threads t CROSS JOIN member m
    LEFT JOIN oams.interfaces i ON i.interface_id = t.interface_id AND i.status = 'active'
    WHERE t.thread_id = $2::text::uuid AND t.status = 'active' AND t.kind = $3
      AND (CASE t.kind
        WHEN 'dm' THEN m.member_id IN (t.member_a, t.member_b)
        WHEN 'manage' THEN EXISTS (SELECT 1 FROM company_admin) OR t.org_unit_id IN (SELECT org_unit_id FROM administered)
        WHEN 'fill' THEN i.interface_id IS NOT NULL AND (
            EXISTS (SELECT 1 FROM company_admin) OR i.org_unit_id IN (SELECT org_unit_id FROM administered)
            OR i.position_id IN (SELECT position_id FROM assignments))
        ELSE false END)";

const COLLAB_GRANTS: &str = "
, company_admin AS (
    SELECT 1 FROM grants WHERE resource = 'workforce.grants' AND action = 'manage' AND scope_type = 'all'
    GROUP BY resource HAVING NOT bool_or(effect = 'deny')
), administered AS (
    SELECT o.org_unit_id FROM oams.org_units o
    WHERE EXISTS (
      SELECT 1 FROM grants WHERE action = 'manage' AND resource IN (
        'workforce.work_items', 'workforce.members', 'workforce.interfaces', 'workforce.positions',
        'workforce.assignments', 'workforce.org_units', 'workforce.grants')
      GROUP BY resource HAVING NOT bool_or(effect = 'deny'))
      AND (o.org_unit_id IN (SELECT org_unit_id FROM seats)
        OR EXISTS (SELECT 1 FROM grants WHERE scope_type = 'org_unit' AND scope_org_unit_id = o.org_unit_id
                   GROUP BY scope_org_unit_id HAVING NOT bool_or(effect = 'deny'))
        OR (o.status = 'active' AND o.unit_type <> 'company' AND NOT EXISTS (SELECT 1 FROM seats)
            AND EXISTS (SELECT 1 FROM grants WHERE scope_type = 'all' AND effect = 'allow')))
)";

const MESSAGE_BATCH: &str = "
SELECT COALESCE(jsonb_agg(to_jsonb(message) ORDER BY message.seq)
       FILTER (WHERE message.message_id IS NOT NULL), '[]'::jsonb)::text
FROM thread LEFT JOIN LATERAL (
    SELECT m.message_id, m.seq, m.body, m.created_at, m.reply_to_seq,
           m.author_kind, m.agent_model, w.display_name AS author_name,
           CASE WHEN f.file_id IS NULL THEN '[]'::jsonb ELSE jsonb_build_array(
               jsonb_build_object('file_id', f.file_id, 'filename', f.filename,
                   'content_type', f.content_type, 'byte_size', f.byte_size,
                   'url', $5::text || $3 || '/' || $2 || '/images/' || f.file_id::text))
           END AS attachments
    FROM oams.collab_messages m
    LEFT JOIN oams.workforce_members w ON w.member_id = m.author_id
    LEFT JOIN oams.collab_message_files f ON f.message_id = m.message_id AND f.thread_id = m.thread_id
    WHERE m.thread_id = thread.thread_id";

const MESSAGES_AFTER: &str = " AND m.seq > $4::bigint ORDER BY m.seq ASC";
const MESSAGES_BEFORE: &str = " AND m.seq < $4::bigint ORDER BY m.seq DESC";
const MESSAGES_LATEST: &str = " AND $4::bigint IS NULL ORDER BY m.seq DESC";
const MESSAGE_BATCH_END: &str = " LIMIT $6) message ON true GROUP BY thread.thread_id";

const AI_MEMBER: &str = "
WITH RECURSIVE member AS (
    SELECT s.member_id FROM oams.workforce_sessions s
    JOIN oams.workforce_members m USING (member_id)
    JOIN oams.connected_apps a ON s.auth_provider = 'connected-app:' || a.app_id::text
    WHERE s.token_digest = $1 AND s.revoked_at IS NULL AND s.expires_at > now()
      AND m.employment_status = 'active' AND m.token_version = s.token_version
      AND a.status = 'active'
      AND EXISTS (SELECT 1 FROM oams.app_authorizations g
        WHERE g.app_id = a.app_id AND g.member_id = s.member_id AND g.revoked_at IS NULL
          AND g.valid_until > now() AND ";

fn ai_member_query(send: bool) -> String {
    let scope = if send {
        "'collab:post'"
    } else {
        "'collab:read'"
    };
    format!("{AI_MEMBER}{scope} = ANY(g.scopes)))")
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let (scheme, token) = headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .split_once(' ')?;
    (scheme.eq_ignore_ascii_case("bearer") && super::session::valid_token(token)).then_some(token)
}

pub(super) async fn image(
    State(pool): State<PgPool>,
    Path(path): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    read_image(&pool, path, token, HUMAN_MEMBER).await
}

pub(super) async fn ai_image(
    State(pool): State<PgPool>,
    Path(path): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = bearer(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    read_image(&pool, path, token, &ai_member_query(false)).await
}

async fn read_image(
    pool: &PgPool,
    (kind, thread, file): (String, String, String),
    token: &str,
    member_query: &str,
) -> Response {
    if !canonical_uuid(&thread) || !canonical_uuid(&file) {
        return private(StatusCode::NOT_FOUND);
    }
    let query = format!("{member_query}{GRANT_CONTEXT}{COLLAB_GRANTS},
        thread AS (SELECT t.thread_id {THREAD_ACCESS})
        SELECT f.content_type, f.byte_size, f.sha256
        FROM oams.collab_message_files f JOIN thread USING (thread_id)
        JOIN oams.collab_messages msg ON msg.message_id = f.message_id AND msg.thread_id = f.thread_id
        WHERE f.file_id = $4::text::uuid");
    let (mime, size, expected) = match sqlx::query_as::<_, (String, i32, String)>(&query)
        .bind(digest(token))
        .bind(thread)
        .bind(kind)
        .bind(&file)
        .fetch_optional(pool)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return private(StatusCode::NOT_FOUND),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    if !matches!(mime.as_str(), "image/png" | "image/jpeg" | "image/webp")
        || !(1..=5_242_880).contains(&size)
    {
        return private(StatusCode::NOT_FOUND);
    }
    let directory = std::env::var_os("OAMS_UPLOAD_DIR")
        .filter(|value| !value.is_empty())
        .map_or_else(
            || std::path::PathBuf::from(".local-uploads"),
            std::path::PathBuf::from,
        );
    let Ok(source) = tokio::fs::File::open(directory.join(file.to_ascii_lowercase())).await else {
        return private(StatusCode::NOT_FOUND);
    };
    let mut bytes = Vec::with_capacity(size as usize);
    if source
        .take(size as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .is_err()
        || bytes.len() != size as usize
        || format!("{:x}", Sha256::digest(&bytes)) != expected
    {
        return private(StatusCode::NOT_FOUND);
    }
    private((
        [
            (header::CONTENT_TYPE, mime.as_str()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    ))
}

#[derive(Deserialize)]
pub(super) struct Cursor {
    before_seq: Option<i64>,
    after_seq: Option<i64>,
    limit: Option<i64>,
    wait_seconds: Option<u64>,
}

pub(super) async fn messages(
    State(pool): State<PgPool>,
    Path((kind, thread)): Path<(String, String)>,
    Query(cursor): Query<Cursor>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    read_messages(&pool, (&kind, &thread), cursor, token, HUMAN_MEMBER).await
}

pub(super) async fn ai_messages(
    State(pool): State<PgPool>,
    Path((kind, thread)): Path<(String, String)>,
    Query(cursor): Query<Cursor>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = bearer(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    read_messages(
        &pool,
        (&kind, &thread),
        cursor,
        token,
        &ai_member_query(false),
    )
    .await
}

async fn read_messages(
    pool: &PgPool,
    (kind, thread): (&str, &str),
    cursor: Cursor,
    token: &str,
    member_query: &str,
) -> Response {
    if !canonical_uuid(thread) {
        return private(StatusCode::NOT_FOUND);
    }
    let (order, boundary) = match (cursor.after_seq, cursor.before_seq) {
        (Some(seq), None) => (MESSAGES_AFTER, Some(seq)),
        (None, Some(seq)) => (MESSAGES_BEFORE, Some(seq)),
        (None, None) => (MESSAGES_LATEST, None),
        (Some(_), Some(_)) => return private(StatusCode::BAD_REQUEST),
    };
    if boundary.is_some_and(|seq| seq < 0) {
        return private(StatusCode::BAD_REQUEST);
    }
    let wait = cursor.wait_seconds.unwrap_or(0);
    if wait > 10 || (wait > 0 && cursor.after_seq.is_none()) {
        return private(StatusCode::BAD_REQUEST);
    }
    let query = format!(
        "{member_query}{GRANT_CONTEXT}{COLLAB_GRANTS}, thread AS (SELECT t.thread_id {THREAD_ACCESS}) {MESSAGE_BATCH}{order}{MESSAGE_BATCH_END}"
    );
    let prefix = if member_query == HUMAN_MEMBER {
        "/experimental/collab/"
    } else {
        "/experimental/ai/collab/"
    };
    let token_digest = digest(token);
    let deadline = Instant::now() + Duration::from_secs(wait);
    loop {
        let body = match sqlx::query_scalar::<_, String>(&query)
            .bind(&token_digest)
            .bind(thread)
            .bind(kind)
            .bind(boundary)
            .bind(prefix)
            .bind(cursor.limit.unwrap_or(30).clamp(1, 100))
            .fetch_optional(pool)
            .await
        {
            Ok(Some(body)) => body,
            Ok(None) => return private(StatusCode::NOT_FOUND),
            Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
        };
        let Ok(messages) = serde_json::from_str::<Vec<Value>>(&body) else {
            return private(StatusCode::INTERNAL_SERVER_ERROR);
        };
        let remaining = deadline.saturating_duration_since(Instant::now());
        if !messages.is_empty() || remaining.is_zero() {
            return private(Json(messages));
        }
        sleep(remaining.min(Duration::from_secs(1))).await;
    }
}

#[derive(Deserialize)]
pub(super) struct MessageForm {
    csrf: String,
    body: String,
    client_msg_id: Option<String>,
    reply_to_seq: Option<i64>,
}

#[derive(Deserialize)]
pub(super) struct AgentMessage {
    body: String,
    client_msg_id: Option<String>,
    agent_model: String,
    reply_to_seq: Option<i64>,
}

pub(super) async fn ai_send(
    State(pool): State<PgPool>,
    Path((kind, thread)): Path<(String, String)>,
    headers: HeaderMap,
    Json(input): Json<AgentMessage>,
) -> Response {
    let Some(token) = bearer(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    let model = input.agent_model.trim();
    if model.is_empty() || model.chars().count() > 120 || model.chars().any(char::is_control) {
        return private(StatusCode::BAD_REQUEST);
    }
    send_text(
        &pool,
        (&kind, &thread),
        token,
        &input.body,
        input.client_msg_id.as_deref(),
        Some(model),
        input.reply_to_seq,
    )
    .await
}

pub(super) async fn send(
    State(pool): State<PgPool>,
    Path((kind, thread)): Path<(String, String)>,
    headers: HeaderMap,
    Form(input): Form<MessageForm>,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    if !canonical_uuid(&thread) {
        return private(StatusCode::NOT_FOUND);
    }
    let expected = csrf(token, b"oams:collab-form:v1");
    if !bool::from(expected.as_bytes().ct_eq(input.csrf.as_bytes())) {
        return private(StatusCode::FORBIDDEN);
    }
    send_text(
        &pool,
        (&kind, &thread),
        token,
        &input.body,
        input.client_msg_id.as_deref(),
        None,
        input.reply_to_seq,
    )
    .await
}

async fn send_text(
    pool: &PgPool,
    thread: (&str, &str),
    token: &str,
    body: &str,
    key: Option<&str>,
    model: Option<&str>,
    reply_to_seq: Option<i64>,
) -> Response {
    if !canonical_uuid(thread.1) {
        return private(StatusCode::NOT_FOUND);
    }
    let body = body.trim();
    if body.is_empty() || body.chars().count() > 4000 || body.contains('\0') {
        return private(StatusCode::BAD_REQUEST);
    }
    let key = key.map(str::trim).filter(|key| !key.is_empty());
    if key.is_some_and(|key| key.chars().count() > 100 || key.contains('\0')) {
        return private(StatusCode::BAD_REQUEST);
    }
    match store(pool, token, thread, body, key, model, reply_to_seq).await {
        Ok(Ok((status, seq))) => private((status, Json(json!({"seq": seq})))),
        Ok(Err(status)) => private(status),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

async fn store(
    pool: &PgPool,
    token: &str,
    (kind, thread): (&str, &str),
    body: &str,
    key: Option<&str>,
    model: Option<&str>,
    reply_to_seq: Option<i64>,
) -> Result<Result<(StatusCode, i64), StatusCode>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    // 先锁住会话，再用下一条语句读取序号，与 Python 的发送顺序一致。
    let ai_query = model.map(|_| ai_member_query(true));
    let member_query = ai_query.as_deref().unwrap_or(HUMAN_MEMBER);
    let author_kind = if model.is_some() { "agent" } else { "human" };
    let lock = format!(
        "{member_query}{GRANT_CONTEXT}{COLLAB_GRANTS} SELECT m.member_id::text {THREAD_ACCESS} FOR UPDATE OF t"
    );
    let Some(member) = sqlx::query_scalar::<_, String>(&lock)
        .bind(digest(token))
        .bind(thread)
        .bind(kind)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(Err(StatusCode::NOT_FOUND));
    };

    if let Some(key) = key
        && let Some((seq, own)) = sqlx::query_as::<_, (i64, bool)>(
            "SELECT seq, COALESCE(author_id = $3::text::uuid AND author_kind = $4
                    AND agent_model IS NOT DISTINCT FROM $5, false) FROM oams.collab_messages
             WHERE thread_id = $1::text::uuid AND client_msg_id = $2",
        )
        .bind(thread)
        .bind(key)
        .bind(&member)
        .bind(author_kind)
        .bind(model)
        .fetch_optional(&mut *tx)
        .await?
    {
        return if own {
            Ok(Ok((StatusCode::OK, seq)))
        } else {
            Ok(Err(StatusCode::CONFLICT))
        };
    }
    let seq = sqlx::query_scalar::<_, i64>(
        "INSERT INTO oams.collab_messages (thread_id, seq, author_id, body, client_msg_id, author_kind, agent_model, reply_to_seq)
         SELECT $1::text::uuid, next.seq, $2::text::uuid, $3, $4, $5, $6, $7::bigint
         FROM (SELECT COALESCE(max(seq), 0) + 1 AS seq FROM oams.collab_messages WHERE thread_id = $1::text::uuid) next
         WHERE $7::bigint IS NULL OR EXISTS (
             SELECT 1 FROM oams.collab_messages WHERE thread_id = $1::text::uuid AND seq = $7
         ) RETURNING seq",
    )
    .bind(thread)
    .bind(member)
    .bind(body)
    .bind(key)
    .bind(author_kind)
    .bind(model)
    .bind(reply_to_seq)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(seq) = seq else {
        return Ok(Err(StatusCode::BAD_REQUEST));
    };
    tx.commit().await?;
    Ok(Ok((StatusCode::CREATED, seq)))
}
