//! 部门进度汇报：成员给自己负责岗位上的工作项提交进展与依据。
//!
//! 这一屏在 Python 版里是 `/reports`，Rust 之前只做了 JSON 接口，浏览器里没有入口，
//! 结果是普通成员无法把进展写进公司进度中心。这里把表单补齐，写入与接口同一张表、
//! 同一套审计事件。

use super::pages::{GRANT_CONTEXT, HUMAN_MEMBER, csrf, escape_text};
use super::session::{cookie, digest, private};
use axum::{
    Form,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, Redirect, Response},
};
use serde::Deserialize;
use sqlx::PgPool;
use subtle::ConstantTimeEq;

const REPORT_FORM: &[u8] = b"oams:report-form:v1";

#[derive(Deserialize, Default)]
pub(super) struct ReportQuery {
    org: Option<String>,
    saved: Option<String>,
    error: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct ReportForm {
    csrf: String,
    #[serde(default)]
    progress_value: String,
    #[serde(default)]
    note: String,
    evidence: String,
}

type ItemRow = (
    String,         // work_item_id
    String,         // org_unit_id
    String,         // org name
    String,         // title
    String,         // status
    String,         // position title
    Option<i16>,    // progress
    Option<String>, // note
    Option<String>, // evidence
    Option<String>, // submitted_via
    Option<String>, // reported_at
);

pub(super) async fn page(
    State(pool): State<PgPool>,
    Query(query): Query<ReportQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(Redirect::to("/login?next=/reports"));
    };
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
, allowed AS (
    SELECT
      EXISTS (SELECT 1 FROM grants WHERE resource='workforce.work_items'
              AND action IN ('read','manage')
              GROUP BY action HAVING NOT bool_or(effect='deny')) AS can_read,
      EXISTS (SELECT 1 FROM grants WHERE resource='workforce.reports'
              AND action IN ('submit','manage')
              GROUP BY action HAVING NOT bool_or(effect='deny')) AS can_submit
)
SELECT (a.can_read AND a.can_submit)::text, COALESCE((
  SELECT jsonb_agg(jsonb_build_array(
      w.work_item_id::text, w.org_unit_id::text, o.name, w.title, w.status, p.title,
      r.progress_value, r.note, r.evidence, r.submitted_via,
      to_char(r.reported_at AT TIME ZONE 'Asia/Shanghai', 'YYYY-MM-DD HH24:MI'))
    ORDER BY o.name, p.title, w.updated_at DESC)
  FROM oams.work_items w
  JOIN oams.positions p USING (position_id)
  JOIN oams.org_units o ON o.org_unit_id = w.org_unit_id
  LEFT JOIN LATERAL (
      SELECT progress_value, note, evidence, submitted_via, reported_at
      FROM oams.work_item_reports
      WHERE work_item_id = w.work_item_id AND status = 'active'
      ORDER BY reported_at DESC, report_id DESC LIMIT 1
  ) r ON true
  WHERE w.status IN ('planned','in_progress','blocked')
    AND w.position_id IN (SELECT position_id FROM assignments)
), '[]'::jsonb)::text
FROM allowed a"
    );
    let found = sqlx::query_as::<_, (String, String)>(&sql)
        .bind(digest(token))
        .fetch_optional(&pool)
        .await;
    let (can, rows) = match found {
        Ok(Some(row)) => row,
        Ok(None) => return private(Redirect::to("/login?next=/reports")),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    if can != "true" {
        let rails = super::shell::main_rails(&pool, token, "/reports").await;
        let heading = super::shell::back_title("部门进度汇报", "/progress", "返回进度中心");
        let body = format!("{heading}<p class=\"sub\">汇报需要工作项查看和进度提交权限。</p>");
        return private(Html(super::shell::page_caps(
            "部门进度汇报",
            &rails,
            &[],
            &[],
            &body,
            &super::shell::caps(&pool, token).await,
        )));
    }
    let items: Vec<ItemRow> = serde_json::from_str(&rows).unwrap_or_default();
    let caps = super::shell::caps(&pool, token).await;

    let mut departments: Vec<(String, String)> = Vec::new();
    for item in &items {
        if !departments.iter().any(|(id, _)| id == &item.1) {
            departments.push((item.1.clone(), item.2.clone()));
        }
    }
    let requested = query.org.as_deref().unwrap_or("");
    let selected = departments
        .iter()
        .find(|(id, _)| id == requested)
        .map(|(id, _)| id.clone())
        .or_else(|| departments.first().map(|(id, _)| id.clone()))
        .unwrap_or_default();

    let heading = super::shell::back_title("部门进度汇报", "/progress", "返回进度中心");
    let mut content = format!(
        "<div class=\"pagehead\"><div>{heading}\
         <p class=\"sub\">选择负责的事项，填写进展与依据；提交后可在进度中心查看。</p></div>\
         <a class=\"btn ghost\" href=\"/progress\">查看进度中心 →</a></div>",
    );
    if query.saved.as_deref() == Some("1") {
        content.push_str("<div class=\"flash\">汇报已保存，进度中心已更新。</div>");
    }
    if query.error.is_some() {
        content.push_str(
            "<div class=\"flash error\">请检查进度（0–100）和依据；已完成事项不能再汇报。</div>",
        );
    }
    if departments.is_empty() {
        content.push_str(
            "<div class=\"card\"><p class=\"empty\">当前没有可汇报的工作项。请先由管理员建立工作项并分配岗位。</p></div>",
        );
    } else {
        let mut tabs = String::from("<nav class=\"orgnav\" aria-label=\"选择汇报部门\">");
        for (id, name) in &departments {
            let on = if *id == selected { " class=\"on\"" } else { "" };
            let current = if *id == selected {
                " aria-current=\"page\""
            } else {
                ""
            };
            tabs.push_str(&format!(
                "<a href=\"/reports?org={}\"{on}{current}>{}</a>",
                escape_text(id),
                escape_text(name)
            ));
        }
        tabs.push_str("</nav>");
        content.push_str(&tabs);
        let count = items.iter().filter(|item| item.1 == selected).count();
        content.push_str(&format!("<h2>待汇报事项 · {count}</h2>"));
        let form_token = csrf(token, REPORT_FORM);
        for item in items.iter().filter(|item| item.1 == selected) {
            let (id, _, _, title, status, position, progress, note, evidence, channel, at) = item;
            let status_label = match status.as_str() {
                "planned" => "计划中",
                "in_progress" => "进行中",
                "blocked" => "阻塞",
                _ => status.as_str(),
            };
            let channel_label = match channel.as_deref() {
                Some("agent") => "AI 助手",
                Some(_) => "本人",
                None => "",
            };
            content.push_str(&format!(
                "<section class=\"card report-item\"><div class=\"row1\"><strong>{}</strong><span class=\"badge{}\">{status_label}</span><span class=\"pos\">{}</span></div>",
                escape_text(title),
                if status == "blocked" { " blocked" } else { "" },
                escape_text(position)
            ));
            if let Some(at) = at {
                content.push_str(&format!(
                    "<p class=\"meta\">上次更新 {}{}{}</p>",
                    escape_text(at),
                    if channel_label.is_empty() {
                        String::new()
                    } else {
                        format!(" · {channel_label}")
                    },
                    progress
                        .map(|value| format!(" · {value}%"))
                        .unwrap_or_default()
                ));
                content.push_str(&format!(
                    "<p class=\"note\">{}</p><p class=\"evidence\">依据：{}</p>",
                    note.as_deref()
                        .map(escape_text)
                        .unwrap_or_else(|| "无进展说明".to_owned()),
                    evidence.as_deref().map(escape_text).unwrap_or_default()
                ));
            } else {
                content.push_str("<p class=\"meta\">还没有进度汇报</p>");
            }
            content.push_str(&format!(
                "<form method=\"post\" action=\"/reports/{}\"><input type=\"hidden\" name=\"csrf\" value=\"{form_token}\"><div class=\"field\"><label>本次完成工作</label><textarea name=\"note\" rows=\"2\" maxlength=\"4000\" placeholder=\"例如：已确认本周的交付计划\"></textarea></div><div class=\"form-row\"><div class=\"field\"><label>完成进度（可不填）</label><input name=\"progress_value\" type=\"number\" min=\"0\" max=\"100\" placeholder=\"0–100\"></div></div><div class=\"field\"><label>依据（必填）</label><textarea name=\"evidence\" rows=\"2\" maxlength=\"4000\" required placeholder=\"例如：会议纪要、已确认的交付物或负责人反馈\"></textarea></div><p class=\"sub\">AI 助手可协助整理文字；请核对事实与依据后提交。本页面的提交标记为人工提交。</p><button type=\"submit\">提交汇报</button></form></section>",
                escape_text(id)
            ));
        }
    }
    let rails = super::shell::main_rails(&pool, token, "/reports").await;
    private(Html(super::shell::page_caps(
        "部门进度汇报",
        &rails,
        &[],
        &[],
        &content,
        &caps,
    )))
}

pub(super) async fn submit(
    State(pool): State<PgPool>,
    Path(item): Path<String>,
    headers: HeaderMap,
    Form(form): Form<ReportForm>,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(Redirect::to("/login?next=/reports"));
    };
    let expected = csrf(token, REPORT_FORM);
    if !bool::from(expected.as_bytes().ct_eq(form.csrf.as_bytes())) {
        return private(StatusCode::FORBIDDEN);
    }
    let evidence = form.evidence.trim();
    let note = form.note.trim();
    if evidence.is_empty()
        || evidence.chars().count() > 4000
        || note.chars().count() > 4000
        || !canonical_item(&item)
    {
        return private(Redirect::to("/reports?error=invalid"));
    }
    let progress = match form.progress_value.trim() {
        "" => None,
        value => match value.parse::<i16>() {
            Ok(number) if (0..=100).contains(&number) => Some(number),
            _ => return private(Redirect::to("/reports?error=invalid")),
        },
    };
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
SELECT w.org_unit_id::text, m.member_id::text
FROM oams.work_items w CROSS JOIN member m
WHERE w.work_item_id = $2::text::uuid
  AND w.status IN ('planned','in_progress','blocked')
  AND w.position_id IN (SELECT position_id FROM assignments)
  AND EXISTS (SELECT 1 FROM grants WHERE resource='workforce.work_items'
              AND action IN ('read','manage'))
  AND EXISTS (SELECT 1 FROM grants WHERE resource='workforce.reports'
              AND action IN ('submit','manage'))
  AND NOT EXISTS (SELECT 1 FROM grants WHERE effect='deny'
                  AND resource IN ('workforce.work_items','workforce.reports'))"
    );
    let target = sqlx::query_as::<_, (String, String)>(&sql)
        .bind(digest(token))
        .bind(&item)
        .fetch_optional(&pool)
        .await;
    let (org, member) = match target {
        Ok(Some(row)) => row,
        Ok(None) => {
            return private(Redirect::to("/reports?error=invalid"));
        }
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let inserted = sqlx::query_scalar::<_, String>(
        "INSERT INTO oams.work_item_reports
           (work_item_id, reported_by_member_id, submitted_via, progress_value, note, evidence)
         VALUES ($1::text::uuid, $2::text::uuid, 'human', $3, NULLIF($4, ''), $5)
         RETURNING report_id::text",
    )
    .bind(&item)
    .bind(&member)
    .bind(progress)
    .bind(note)
    .bind(evidence)
    .fetch_one(&mut *tx)
    .await;
    let report = match inserted {
        Ok(report) => report,
        Err(_) => return private(StatusCode::UNPROCESSABLE_ENTITY),
    };
    if sqlx::query(
        "UPDATE oams.work_items SET updated_at = now() WHERE work_item_id = $1::text::uuid",
    )
    .bind(&item)
    .execute(&mut *tx)
    .await
    .is_err()
    {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    let after = serde_json::json!({
        "report_id": report,
        "work_item_id": item,
        "submitted_via": "human",
        "progress_value": progress,
        "note": if note.is_empty() { None } else { Some(note) },
        "evidence": evidence,
    });
    if sqlx::query(
        "INSERT INTO oams.workforce_audit_events
           (actor_member_id, event_type, subject_type, subject_id, reason, after_state)
         VALUES ($1::text::uuid, 'work_item_report.created', 'work_item_report',
                 $2::text::uuid, '通过 本人 提交了进展', $3)",
    )
    .bind(&member)
    .bind(&report)
    .bind(after)
    .execute(&mut *tx)
    .await
    .is_err()
    {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    if tx.commit().await.is_err() {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    private(Redirect::to(&format!(
        "/reports?org={}&saved=1",
        url::form_urlencoded::byte_serialize(org.as_bytes()).collect::<String>()
    )))
}

fn canonical_item(value: &str) -> bool {
    value.len() == 36
        && value.chars().enumerate().all(|(index, ch)| match index {
            8 | 13 | 18 | 23 => ch == '-',
            _ => ch.is_ascii_hexdigit(),
        })
}
