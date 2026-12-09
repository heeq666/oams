//! 定时提醒与周报：每天 09:00（Asia/Shanghai）把条件提醒写进站内通知，
//! 每周一 09:00 生成一份部门周报公告。只跑一次靠 `oams.scheduled_jobs` 记账。

use serde::Deserialize;
use serde_json::Value;
use sqlx::PgPool;
use std::time::Duration;

const RUN_PURPOSE: &[u8] = b"oams:schedule-run:v1";

#[derive(Deserialize)]
pub(super) struct RunForm {
    csrf: String,
}

/// 启动后台循环。数据库没迁移好时静默跳过，不影响主服务。
pub fn spawn(pool: PgPool) {
    tokio::spawn(async move {
        loop {
            let _ = tick(&pool).await;
            tokio::time::sleep(Duration::from_secs(300)).await;
        }
    });
}

/// 手动跑一次（设置里的运维入口用）：不受 09:00 限制。
pub async fn run_now(pool: &PgPool) -> Result<(), sqlx::Error> {
    let (date, week): (String, String) = sqlx::query_as(
        "SELECT (now() AT TIME ZONE 'Asia/Shanghai')::date::text,
                to_char(now() AT TIME ZONE 'Asia/Shanghai', 'IYYY-IW')",
    )
    .fetch_one(pool)
    .await?;
    run_reminders(pool, &date).await?;
    run_weekly(pool, &week).await
}

async fn tick(pool: &PgPool) -> Result<(), sqlx::Error> {
    let (date, hour, weekday, week): (String, i32, i32, String) = sqlx::query_as(
        "SELECT (now() AT TIME ZONE 'Asia/Shanghai')::date::text,
                EXTRACT(HOUR FROM now() AT TIME ZONE 'Asia/Shanghai')::int4,
                EXTRACT(ISODOW FROM now() AT TIME ZONE 'Asia/Shanghai')::int4,
                to_char(now() AT TIME ZONE 'Asia/Shanghai', 'IYYY-IW')",
    )
    .fetch_one(pool)
    .await?;
    if hour < 9 {
        return Ok(());
    }
    if claim(pool, "reminder", &date).await? {
        run_reminders(pool, &date).await?;
    }
    if weekday == 1 && claim(pool, "weekly", &week).await? {
        run_weekly(pool, &week).await?;
    }
    Ok(())
}

/// 抢一次运行：同一个 key 只跑一次。
async fn claim(pool: &PgPool, job: &str, key: &str) -> Result<bool, sqlx::Error> {
    let rows = sqlx::query_scalar::<_, String>(
        "INSERT INTO oams.scheduled_jobs (job, last_run_key, last_run_at)
         VALUES ($1, $2, now())
         ON CONFLICT (job) DO UPDATE SET last_run_key = EXCLUDED.last_run_key,
             last_run_at = now()
           WHERE oams.scheduled_jobs.last_run_key <> EXCLUDED.last_run_key
         RETURNING job",
    )
    .bind(job)
    .bind(key)
    .fetch_optional(pool)
    .await?;
    Ok(rows.is_some())
}

struct PageRow {
    id: String,
    name: String,
    org: String,
    org_name: String,
    descriptor: Value,
}

async fn pages(pool: &PgPool) -> Vec<PageRow> {
    let rows: Vec<(String, String, String, String, String)> = sqlx::query_as(
        "SELECT i.interface_id::text, i.name, i.org_unit_id::text, o.name, i.descriptor::text
           FROM oams.interfaces i JOIN oams.org_units o USING (org_unit_id)
          WHERE i.status = 'active' AND o.status = 'active'
            AND jsonb_path_exists(i.descriptor, '$.modules.** ? (@.type == \"notice_rule\")')
          ORDER BY o.name, i.name",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    rows.into_iter()
        .filter_map(|(id, name, org, org_name, descriptor)| {
            Some(PageRow {
                id,
                name,
                org,
                org_name,
                descriptor: serde_json::from_str(&descriptor).ok()?,
            })
        })
        .collect()
}

async fn run_reminders(pool: &PgPool, date: &str) -> Result<(), sqlx::Error> {
    for page in pages(pool).await {
        let summaries = super::pages::notice_summaries(pool, &page.id, &page.descriptor).await;
        if summaries.is_empty() {
            continue;
        }
        let recipients: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT m.member_id::text
               FROM oams.workforce_members m
              WHERE m.employment_status = 'active'
                AND (EXISTS (SELECT 1 FROM oams.permission_grants g
                              WHERE g.subject_type = 'member' AND g.member_id = m.member_id
                                AND g.resource = 'workforce.grants' AND g.action = 'manage'
                                AND g.scope_type = 'all' AND g.revoked_at IS NULL)
                     OR EXISTS (SELECT 1 FROM oams.position_assignments a
                                  JOIN oams.positions p USING (position_id)
                                 WHERE a.member_id = m.member_id AND p.org_unit_id = $1::text::uuid
                                   AND p.status = 'active'
                                   AND a.status IN ('active', 'scheduled')
                                   AND a.starts_at <= now()
                                   AND (a.ends_at IS NULL OR now() < a.ends_at)))",
        )
        .bind(&page.org)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        for (index, (text, count)) in summaries.iter().enumerate() {
            let body = text.replace("{count}", &count.to_string());
            let title = format!("{} · {}", page.org_name, page.name);
            let link = format!("/departments/{}/{}", page.org, page.id);
            let dedupe = format!("reminder:{date}:{}:{index}", page.id);
            for member in &recipients {
                let _ = sqlx::query(
                    "INSERT INTO oams.notifications
                         (member_id, kind, title, body, link, dedupe_key)
                     VALUES ($1::text::uuid, 'reminder', $2, $3, $4, $5)
                     ON CONFLICT (member_id, dedupe_key) DO NOTHING",
                )
                .bind(member)
                .bind(&title)
                .bind(&body)
                .bind(&link)
                .bind(&dedupe)
                .execute(pool)
                .await;
            }
        }
    }
    Ok(())
}

async fn run_weekly(pool: &PgPool, week: &str) -> Result<(), sqlx::Error> {
    let rows: Vec<(String, String, i64, i64)> = sqlx::query_as(
        "SELECT o.name, o.org_unit_id::text,
                count(e.entry_id) FILTER (WHERE e.status_entry = 'active'
                    AND e.reported_at >= now() - interval '7 days'),
                count(e.entry_id) FILTER (WHERE e.status_entry = 'active'
                    AND e.status = 'blocked')
           FROM oams.org_units o
           LEFT JOIN oams.interfaces i ON i.org_unit_id = o.org_unit_id AND i.status = 'active'
           LEFT JOIN oams.interface_entries e ON e.interface_id = i.interface_id
          WHERE o.status = 'active' AND o.unit_type <> 'company'
          GROUP BY o.org_unit_id, o.name ORDER BY o.name",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    if rows.is_empty() {
        return Ok(());
    }
    let mut body = String::from("过去 7 天各部门的新增记录与当前阻塞：\n\n");
    for (name, _org, fresh, blocked) in rows {
        body.push_str(&format!(
            "- {name}：新增 {fresh} 条，当前阻塞 {blocked} 条\n"
        ));
    }
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM oams.announcements WHERE kind = 'company' AND title = $1)",
    )
    .bind(format!("部门周报 {week}"))
    .fetch_one(pool)
    .await?;
    if !exists {
        sqlx::query(
            "INSERT INTO oams.announcements (kind, title, body) VALUES ('company', $1, $2)",
        )
        .bind(format!("部门周报 {week}"))
        .bind(body)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// 公司管理员手动触发一次提醒与周报，用于验证和补跑。
pub(super) async fn run_once(
    axum::extract::State(pool): axum::extract::State<PgPool>,
    headers: axum::http::HeaderMap,
    axum::Form(form): axum::Form<RunForm>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let Some(token) = super::session::cookie(&headers) else {
        return axum::http::StatusCode::UNAUTHORIZED.into_response();
    };
    let caps = super::shell::caps(&pool, &token).await;
    if !caps.company {
        return axum::http::StatusCode::FORBIDDEN.into_response();
    }
    if form.csrf != super::pages::csrf(&token, RUN_PURPOSE) {
        return axum::http::StatusCode::FORBIDDEN.into_response();
    }
    match run_now(&pool).await {
        Ok(()) => axum::response::Redirect::to("/settings/announcements").into_response(),
        Err(_) => axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}
