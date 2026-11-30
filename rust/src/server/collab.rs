use super::{
    pages::{HUMAN_GRANTS, canonical_uuid, csrf},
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
use sqlx::PgPool;
use subtle::ConstantTimeEq;

const MESSAGES: &str = "
, thread AS (
    SELECT t.thread_id FROM oams.collab_threads t CROSS JOIN member m
    WHERE t.thread_id = $2::text::uuid AND t.kind = 'dm' AND t.status = 'active'
      AND m.member_id IN (t.member_a, t.member_b)
)
SELECT COALESCE(jsonb_agg(to_jsonb(message) ORDER BY message.seq)
       FILTER (WHERE message.message_id IS NOT NULL), '[]'::jsonb)::text
FROM thread LEFT JOIN LATERAL (
    SELECT m.message_id, m.seq, m.body, m.created_at, m.reply_to_seq,
           m.author_kind, m.agent_model, w.display_name AS author_name
    FROM oams.collab_messages m
    LEFT JOIN oams.workforce_members w ON w.member_id = m.author_id
    WHERE m.thread_id = thread.thread_id AND ($3::bigint IS NULL OR m.seq < $3)
    ORDER BY m.seq DESC LIMIT 30
) message ON true
GROUP BY thread.thread_id";

const AI_MEMBER: &str = "
WITH member AS (
    SELECT s.member_id FROM oams.workforce_sessions s
    JOIN oams.workforce_members m USING (member_id)
    JOIN oams.connected_apps a ON s.auth_provider = 'connected-app:' || a.app_id::text
    WHERE s.token_digest = $1 AND s.revoked_at IS NULL AND s.expires_at > now()
      AND m.employment_status = 'active' AND m.token_version = s.token_version
      AND a.status = 'active'
      AND EXISTS (SELECT 1 FROM oams.app_authorizations g
        WHERE g.app_id = a.app_id AND g.member_id = s.member_id AND g.revoked_at IS NULL
          AND g.valid_until > now() AND 'collab:read' = ANY(g.scopes))
)";

#[derive(Deserialize)]
pub(super) struct Cursor {
    before_seq: Option<i64>,
}

pub(super) async fn messages(
    State(pool): State<PgPool>,
    Path(thread): Path<String>,
    Query(cursor): Query<Cursor>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    read_messages(&pool, &thread, cursor, token, HUMAN_GRANTS).await
}

pub(super) async fn ai_messages(
    State(pool): State<PgPool>,
    Path(thread): Path<String>,
    Query(cursor): Query<Cursor>,
    headers: HeaderMap,
) -> Response {
    let Some((_, token)) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, token)| {
            scheme.eq_ignore_ascii_case("bearer") && super::session::valid_token(token)
        })
    else {
        return private(StatusCode::UNAUTHORIZED);
    };
    read_messages(&pool, &thread, cursor, token, AI_MEMBER).await
}

async fn read_messages(
    pool: &PgPool,
    thread: &str,
    cursor: Cursor,
    token: &str,
    member_query: &str,
) -> Response {
    if !canonical_uuid(thread) {
        return private(StatusCode::NOT_FOUND);
    }
    match sqlx::query_scalar::<_, String>(&format!("{member_query}{MESSAGES}"))
        .bind(digest(token))
        .bind(thread)
        .bind(cursor.before_seq)
        .fetch_optional(pool)
        .await
    {
        Ok(Some(body)) => match serde_json::from_str::<Value>(&body) {
            Ok(messages) => private(Json(messages)),
            Err(_) => private(StatusCode::INTERNAL_SERVER_ERROR),
        },
        Ok(None) => private(StatusCode::NOT_FOUND),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

#[derive(Deserialize)]
pub(super) struct MessageForm {
    csrf: String,
    body: String,
    client_msg_id: Option<String>,
}

pub(super) async fn send(
    State(pool): State<PgPool>,
    Path(thread): Path<String>,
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
    let body = input.body.trim();
    if body.is_empty() || body.chars().count() > 4000 || body.contains('\0') {
        return private(StatusCode::BAD_REQUEST);
    }
    let key = input
        .client_msg_id
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty());
    if key.is_some_and(|key| key.chars().count() > 100 || key.contains('\0')) {
        return private(StatusCode::BAD_REQUEST);
    }
    match store(&pool, token, &thread, body, key).await {
        Ok(Ok((status, seq))) => private((status, Json(json!({"seq": seq})))),
        Ok(Err(status)) => private(status),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

async fn store(
    pool: &PgPool,
    token: &str,
    thread: &str,
    body: &str,
    key: Option<&str>,
) -> Result<Result<(StatusCode, i64), StatusCode>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    // 先锁住会话，再用下一条语句读取序号，与 Python 的发送顺序一致。
    let lock = format!(
        "{HUMAN_GRANTS}
        SELECT m.member_id::text FROM oams.collab_threads t CROSS JOIN member m
        WHERE t.thread_id = $2::text::uuid AND t.kind = 'dm' AND t.status = 'active'
          AND m.member_id IN (t.member_a, t.member_b) FOR UPDATE OF t"
    );
    let Some(member) = sqlx::query_scalar::<_, String>(&lock)
        .bind(digest(token))
        .bind(thread)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(Err(StatusCode::NOT_FOUND));
    };

    if let Some(key) = key
        && let Some((seq, own)) = sqlx::query_as::<_, (i64, bool)>(
            "SELECT seq, COALESCE(author_id = $3::text::uuid, false) FROM oams.collab_messages
             WHERE thread_id = $1::text::uuid AND client_msg_id = $2",
        )
        .bind(thread)
        .bind(key)
        .bind(&member)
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
        "INSERT INTO oams.collab_messages (thread_id, seq, author_id, body, client_msg_id)
         SELECT $1::text::uuid, COALESCE(max(seq), 0) + 1, $2::text::uuid, $3, $4
         FROM oams.collab_messages WHERE thread_id = $1::text::uuid RETURNING seq",
    )
    .bind(thread)
    .bind(member)
    .bind(body)
    .bind(key)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Ok((StatusCode::CREATED, seq)))
}
