//! 页面管理 · 页面设置：每一页现在开给哪些部门看、填、当参考。
//!
//! Rust 之前只有打开页面时的权限判断，没有改权限的界面，跨部门共享只能靠直接改库。
//! 这一屏补上列表和权限弹窗，保存时按操作人的管理范围复核，并写审计。

use super::pages::{GRANT_CONTEXT, HUMAN_MEMBER, canonical_uuid, csrf, escape_text};
use super::session::{cookie, digest, private};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, Redirect, Response},
};
use serde::Deserialize;
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use subtle::ConstantTimeEq;

const ACCESS_FORM: &[u8] = b"oams:page-access:v1";

const POWERS: &str = "
, powers AS (
    SELECT EXISTS (SELECT 1 FROM company_admin) AS admin,
      EXISTS (SELECT 1 FROM grants WHERE resource='workforce.interfaces' AND action='review'
              GROUP BY action HAVING NOT bool_or(effect='deny')) AS department,
      EXISTS (SELECT 1 FROM grants WHERE resource='workforce.interfaces' AND action='review_company'
              GROUP BY action HAVING NOT bool_or(effect='deny')) AS company
)";

#[derive(Deserialize, Default)]
pub(super) struct SettingsQuery {
    saved: Option<String>,
    error: Option<String>,
}

pub(super) async fn list(
    State(pool): State<PgPool>,
    Query(query): Query<SettingsQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(Redirect::to("/login?next=/reviews/settings"));
    };
    let caps = super::shell::caps(&pool, token).await;
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}{POWERS}
SELECT COALESCE((SELECT jsonb_agg(jsonb_build_array(
    name, org_name, org_code, slug, status, entry_count, audience_count, can_edit)
  ORDER BY org_name, name)
FROM (
  SELECT i.name, o.name AS org_name, o.org_code, i.slug, i.status,
         (SELECT count(*) FROM oams.interface_entries e
           WHERE e.interface_id = i.interface_id AND e.status_entry = 'active') AS entry_count,
         (SELECT count(*) FROM oams.interface_access a
           WHERE a.owner_org_unit_id = i.org_unit_id AND a.slug = i.slug) AS audience_count,
         (p.admin OR (p.department AND i.org_unit_id IN (SELECT org_unit_id FROM department_scope))) AS can_edit
  FROM oams.interfaces i
  JOIN oams.org_units o USING (org_unit_id)
  CROSS JOIN powers p
  WHERE i.status IN ('active', 'pending')
    AND (p.admin OR (p.department AND i.org_unit_id IN (SELECT org_unit_id FROM department_scope)))
) pages), '[]'::jsonb)::text
FROM powers"
    );
    let rows = match sqlx::query_scalar::<_, String>(&sql)
        .bind(digest(token))
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(rows)) => rows,
        Ok(None) => return private(Redirect::to("/login?next=/reviews/settings")),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    type Row = (String, String, String, String, String, i64, i64, bool);
    let rows: Vec<Row> = serde_json::from_str(&rows).unwrap_or_default();
    let heading = super::shell::back_title("页面设置", "/reviews", "返回页面管理");
    let mut content = format!(
        "{heading}<p class=\"sub\">管得到的每一页，连它现在开给了哪些部门。点「设置权限」改查看、编辑与参考范围。</p>",
    );
    if let Some(message) = query.saved.as_deref().filter(|value| !value.is_empty()) {
        content.push_str(&format!(
            "<div class=\"flash\">{}</div>",
            escape_text(message)
        ));
    }
    if let Some(message) = query.error.as_deref().filter(|value| !value.is_empty()) {
        content.push_str(&format!(
            "<div class=\"flash error\">{}</div>",
            escape_text(message)
        ));
    }
    if caps.company {
        let departments: Vec<(String, String, bool)> = sqlx::query_as(
            "SELECT o.org_unit_id::text, o.name, COALESCE(s.company_review, true)
               FROM oams.org_units o
               LEFT JOIN oams.review_settings s USING (org_unit_id)
              WHERE o.status = 'active' AND o.unit_type <> 'company'
              ORDER BY o.name",
        )
        .fetch_all(&pool)
        .await
        .unwrap_or_default();
        if !departments.is_empty() {
            content.push_str("<section class=\"card\"><h2>评审层级</h2><p class=\"sub\">部门主管通过后，是否还要公司管理员再签一次。关闭后，跨部门页面也只由部门签。</p><table class=\"wh-table\"><thead><tr><th>部门</th><th>公司复审</th><th></th></tr></thead><tbody>");
            for (org, name, company_review) in departments {
                content.push_str(&format!(
                    "<tr><td>{}</td><td><form method=\"post\" action=\"/reviews/settings/company-review\" class=\"form-row\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"org_unit_id\" value=\"{}\"><select name=\"company_review\"><option value=\"true\"{}>需要</option><option value=\"false\"{}>不需要</option></select><button type=\"submit\">保存</button></form></td><td></td></tr>",
                    escape_text(&name),
                    escape_text(&csrf(&token, ACCESS_FORM)),
                    escape_text(&org),
                    if company_review { " selected" } else { "" },
                    if company_review { "" } else { " selected" },
                ));
            }
            content.push_str("</tbody></table></section>");
        }
    }
    if rows.is_empty() {
        content.push_str("<p class=\"empty\">当前没有可管理的页面。</p>");
    } else {
        content.push_str("<table class=\"wh-table\"><thead><tr><th>页面</th><th>部门</th><th>状态</th><th>条目</th><th>可见范围</th><th></th></tr></thead><tbody>");
        for (name, org, org_code, slug, status, entries, audience, can_edit) in rows {
            let status_label = match status.as_str() {
                "active" => "已上线",
                "pending" => "待审核",
                _ => status.as_str(),
            };
            let scope = if audience == 0 {
                "仅本部门".to_owned()
            } else {
                format!("本部门 + {audience} 个部门")
            };
            let action = if can_edit {
                format!(
                    "<a class=\"link\" href=\"/reviews/settings/{}/{}/access\">设置权限</a>",
                    url::form_urlencoded::byte_serialize(org_code.as_bytes()).collect::<String>(),
                    url::form_urlencoded::byte_serialize(slug.as_bytes()).collect::<String>()
                )
            } else {
                String::new()
            };
            content.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{status_label}</td><td>{entries}</td><td>{}</td><td>{action}</td></tr>",
                escape_text(&name),
                escape_text(&org),
                escape_text(&scope)
            ));
        }
        content.push_str("</tbody></table>");
    }
    private(Html(super::shell::page_caps(
        "页面设置",
        &super::shell::rails("/reviews/settings"),
        &[],
        &[],
        &content,
        &caps,
    )))
}

type PageRow = (String, String, String, String, String); // id, name, org_unit_id, org_name, org_code

async fn resolve_page(
    pool: &PgPool,
    token: &str,
    org_code: &str,
    slug: &str,
) -> Result<Option<(PageRow, bool, bool)>, sqlx::Error> {
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}{POWERS}
SELECT i.interface_id::text, i.name, i.org_unit_id::text, o.name, o.org_code,
       (p.admin OR (p.department AND i.org_unit_id IN (SELECT org_unit_id FROM department_scope))) AS can_edit,
       p.admin
FROM oams.interfaces i
JOIN oams.org_units o USING (org_unit_id)
CROSS JOIN powers p
WHERE o.org_code = $2 AND i.slug = $3 AND i.status <> 'archived'
ORDER BY (i.status = 'active') DESC, i.version_no DESC
LIMIT 1"
    );
    sqlx::query_as::<_, (String, String, String, String, String, bool, bool)>(&sql)
        .bind(digest(token))
        .bind(org_code)
        .bind(slug)
        .fetch_optional(pool)
        .await
        .map(|row| {
            row.map(|(id, name, org, org_name, code, edit, admin)| {
                ((id, name, org, org_name, code), edit, admin)
            })
        })
}

pub(super) async fn dialog(
    State(pool): State<PgPool>,
    Path((org_code, slug)): Path<(String, String)>,
    Query(query): Query<SettingsQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(Redirect::to("/login?next=/reviews/settings"));
    };
    let caps = super::shell::caps(&pool, token).await;
    let (page, can_edit, admin) = match resolve_page(&pool, token, &org_code, &slug).await {
        Ok(Some(row)) => row,
        Ok(None) => return denied(&caps, "没有这一页，或者它还没有可管理的版本。"),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    if !can_edit {
        return denied(
            &caps,
            "只有系统管理员或该部门的部门管理员能改这一页的可见范围。",
        );
    }
    let (page_id, name, owner, org_name, code) = page;
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}{POWERS}
SELECT
  (SELECT COALESCE((SELECT jsonb_agg(jsonb_build_array(org_unit_id::text, name, unit_type, can_read, can_write, can_base, owner)
     ORDER BY (unit_type = 'company') DESC, org_code)
  FROM (
    SELECT u.org_unit_id, u.name, u.unit_type::text AS unit_type, u.org_code,
           (u.org_unit_id = $2::text::uuid) AS owner,
           COALESCE(a.can_read, u.org_unit_id = $2::text::uuid) AS can_read,
           COALESCE(a.can_write, u.org_unit_id = $2::text::uuid) AS can_write,
           COALESCE(a.can_base, u.org_unit_id = $2::text::uuid) AS can_base
    FROM oams.org_units u
    LEFT JOIN oams.interface_access a
      ON a.owner_org_unit_id = $2::text::uuid AND a.slug = $3 AND a.org_unit_id = u.org_unit_id
    WHERE u.status = 'active'
  ) units), '[]'::jsonb)::text),
  COALESCE((SELECT jsonb_agg(org_unit_id::text) FROM department_scope), '[]'::jsonb)::text
FROM powers"
    );
    let (units_json, scoped_json) = match sqlx::query_as::<_, (String, String)>(&sql)
        .bind(digest(token))
        .bind(&owner)
        .bind(&slug)
        .fetch_one(&pool)
        .await
    {
        Ok(row) => row,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let units: Vec<(String, String, String, bool, bool, bool, bool)> =
        serde_json::from_str(&units_json).unwrap_or_default();
    let scoped: HashSet<String> = serde_json::from_str(&scoped_json).unwrap_or_default();
    let form_token = csrf(token, ACCESS_FORM);
    let mut rows = String::new();
    for (id, unit_name, unit_type, can_read, can_write, can_base, is_owner) in units {
        if is_owner {
            rows.push_str(&format!(
                "<tr><td><span>{}</span> <span class=\"pill success\">本部门</span></td><td colspan=\"3\" class=\"meta\">固定可查看、可编辑、可参考</td></tr>",
                escape_text(&unit_name)
            ));
            continue;
        }
        let is_company = unit_type == "company";
        let allowed = admin || (!is_company && scoped.contains(&id));
        let disabled = if allowed { "" } else { " disabled" };
        let checked = |value: bool| if value { " checked" } else { "" };
        let company = if is_company {
            "<span class=\"pill neutral\">全公司</span>"
        } else {
            ""
        };
        let reason = if allowed {
            String::new()
        } else if is_company {
            "只有系统管理员能开给全公司".to_owned()
        } else {
            "不在你的管理范围内".to_owned()
        };
        rows.push_str(&format!(
            "<tr><td><span>{}</span> {company}</td>\
             <td><input type=\"checkbox\" id=\"read-{id}\" name=\"read\" value=\"{id}\"{}{disabled}><label for=\"read-{id}\">可查看</label></td>\
             <td><input type=\"checkbox\" id=\"write-{id}\" name=\"write\" value=\"{id}\"{}{disabled}><label for=\"write-{id}\">可编辑</label></td>\
             <td><input type=\"checkbox\" id=\"base-{id}\" name=\"base\" value=\"{id}\"{}{disabled}><label for=\"base-{id}\">可参考</label></td>\
             <td class=\"meta\">{reason}</td></tr>",
            escape_text(&unit_name),
            checked(can_read),
            checked(can_write),
            checked(can_base)
        ));
    }
    let heading = super::shell::back_title(
        &format!("「{}」的可见范围", escape_text(&name)),
        "/reviews/settings",
        "返回页面设置",
    );
    let mut content = format!(
        "<div class=\"pagehead\"><div>{heading}<p class=\"sub\">{}</p></div></div>",
        escape_text(&org_name)
    );
    if let Some(message) = query.error.as_deref().filter(|value| !value.is_empty()) {
        content.push_str(&format!(
            "<div class=\"flash error\">{}</div>",
            escape_text(message)
        ));
    }
    content.push_str(&format!(
        "<form method=\"post\" action=\"/reviews/settings/{}/{}/access\" class=\"card\"><input type=\"hidden\" name=\"csrf\" value=\"{form_token}\"><p class=\"sub\">这里设置查看、编辑与参考权限，不涉及审核：已上线的页面无需重新送审。本部门始终具备三项权限。</p><table><thead><tr><th>部门</th><th>查看</th><th>编辑</th><th>参考</th><th>说明</th></tr></thead><tbody>{rows}</tbody></table><div class=\"form-row\"><button type=\"submit\">保存权限</button><span class=\"meta\">保存后立刻生效，审计会记一条「改了可见范围」。</span></div></form>",
        url::form_urlencoded::byte_serialize(code.as_bytes()).collect::<String>(),
        url::form_urlencoded::byte_serialize(slug.as_bytes()).collect::<String>()
    ));
    let _ = page_id;
    private(Html(super::shell::page_caps(
        "页面权限",
        &super::shell::rails("/reviews/settings"),
        &[],
        &[],
        &content,
        &caps,
    )))
}

pub(super) async fn save(
    State(pool): State<PgPool>,
    Path((org_code, slug)): Path<(String, String)>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(Redirect::to("/login?next=/reviews/settings"));
    };
    let (page, can_edit, admin) = match resolve_page(&pool, token, &org_code, &slug).await {
        Ok(Some(row)) => row,
        Ok(None) => return private(StatusCode::NOT_FOUND),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    if !can_edit {
        return private(StatusCode::FORBIDDEN);
    }
    let (page_id, name, owner, _, _) = page;
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let value = |name: &str| {
        pairs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
            .unwrap_or("")
    };
    let expected = csrf(token, ACCESS_FORM);
    if !bool::from(expected.as_bytes().ct_eq(value("csrf").as_bytes())) {
        return private(StatusCode::FORBIDDEN);
    }
    let collect = |key: &str| -> HashSet<String> {
        pairs
            .iter()
            .filter(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
            .collect()
    };
    let read = collect("read");
    let write = collect("write");
    let base = collect("base");
    let scoped_sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
SELECT COALESCE((SELECT jsonb_agg(org_unit_id::text) FROM department_scope), '[]'::jsonb)::text
FROM member LIMIT 1"
    );
    let scoped_json = sqlx::query_scalar::<_, String>(&scoped_sql)
        .bind(digest(token))
        .fetch_optional(&pool)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| "[]".to_owned());
    let scoped: HashSet<String> = serde_json::from_str(&scoped_json).unwrap_or_default();
    let before: Vec<(String, bool, bool, bool)> = sqlx::query_as(
        "SELECT org_unit_id::text, can_read, can_write, can_base FROM oams.interface_access
         WHERE owner_org_unit_id=$1::text::uuid AND slug=$2 ORDER BY org_unit_id",
    )
    .bind(&owner)
    .bind(&slug)
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let known: HashMap<String, (String, String)> = sqlx::query_as::<_, (String, String, String)>(
        "SELECT org_unit_id::text, name, unit_type::text FROM oams.org_units WHERE status='active'",
    )
    .fetch_all(&pool)
    .await
    .map(|rows| {
        rows.into_iter()
            .map(|(id, name, kind)| (id, (name, kind)))
            .collect()
    })
    .unwrap_or_default();
    let mut wanted: Vec<(String, bool, bool, bool)> = Vec::new();
    let mut invalid = None;
    for id in read.iter().chain(write.iter()).chain(base.iter()) {
        if *id == owner {
            continue;
        }
        let Some((unit_name, kind)) = known.get(id) else {
            invalid = Some("这些部门不在用，不能授权".to_owned());
            break;
        };
        let is_company = kind == "company";
        if !admin && (is_company || !scoped.contains(id)) {
            invalid = Some(format!("「{unit_name}」不在管理范围内"));
            break;
        }
        if wanted.iter().any(|(existing, _, _, _)| existing == id) {
            continue;
        }
        let can_write = write.contains(id);
        wanted.push((
            id.clone(),
            read.contains(id) || can_write,
            can_write,
            base.contains(id),
        ));
    }
    if let Some(message) = invalid {
        return private(Redirect::to(&format!(
            "/reviews/settings/{}/{}/access?error={}",
            url::form_urlencoded::byte_serialize(org_code.as_bytes()).collect::<String>(),
            url::form_urlencoded::byte_serialize(slug.as_bytes()).collect::<String>(),
            url::form_urlencoded::byte_serialize(message.as_bytes()).collect::<String>()
        )));
    }
    if !admin {
        // 管不到的部门原样保留：部门管理员保存一次，不能顺手撤掉系统管理员开出去的权限。
        for (id, can_read, can_write, can_base) in &before {
            if !scoped.contains(id) && !wanted.iter().any(|(wanted_id, ..)| wanted_id == id) {
                wanted.push((id.clone(), *can_read, *can_write, *can_base));
            }
        }
    }
    let member = sqlx::query_scalar::<_, String>(
        "SELECT member_id::text FROM oams.workforce_sessions
         WHERE token_digest=$1 AND revoked_at IS NULL AND expires_at>now()",
    )
    .bind(digest(token))
    .fetch_optional(&pool)
    .await
    .ok()
    .flatten();
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    if sqlx::query(
        "DELETE FROM oams.interface_access WHERE owner_org_unit_id=$1::text::uuid AND slug=$2",
    )
    .bind(&owner)
    .bind(&slug)
    .execute(&mut *tx)
    .await
    .is_err()
    {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    for (id, can_read, can_write, can_base) in &wanted {
        if sqlx::query(
            "INSERT INTO oams.interface_access
               (owner_org_unit_id, slug, org_unit_id, can_read, can_write, can_base, granted_by)
             VALUES ($1::text::uuid, $2, $3::text::uuid, $4, $5, $6, $7::text::uuid)",
        )
        .bind(&owner)
        .bind(&slug)
        .bind(id)
        .bind(can_read)
        .bind(can_write)
        .bind(can_base)
        .bind(member.as_deref().unwrap_or(""))
        .execute(&mut *tx)
        .await
        .is_err()
        {
            return private(StatusCode::SERVICE_UNAVAILABLE);
        }
    }
    if let Some(member) = member {
        let metadata = serde_json::json!({
            "owner_org_unit_id": owner,
            "slug": slug,
            "audience": wanted.iter().map(|(id, read, write, base)| serde_json::json!({
                "org_unit_id": id, "can_read": read, "can_write": write, "can_base": base
            })).collect::<Vec<_>>(),
        });
        let _ = sqlx::query(
            "INSERT INTO oams.workforce_audit_events
               (actor_member_id, event_type, subject_type, subject_id, reason, after_state, metadata)
             VALUES ($1::text::uuid, 'interface.access_changed', 'interface', $2::text::uuid, $3, $4, $5)",
        )
        .bind(&member)
        .bind(&page_id)
        .bind(format!("改了「{name}」的可见范围"))
        .bind(&metadata)
        .bind(&metadata)
        .execute(&mut *tx)
        .await;
    }
    if tx.commit().await.is_err() {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    private(Redirect::to(&format!(
        "/reviews/settings?saved={}",
        url::form_urlencoded::byte_serialize(format!("「{name}」的权限已保存").as_bytes())
            .collect::<String>()
    )))
}

fn denied(caps: &super::shell::Caps, message: &str) -> Response {
    let heading = super::shell::back_title("没有权限", "/reviews/settings", "返回页面设置");
    let body = format!("{heading}<p class=\"sub\">{}</p>", escape_text(message));
    private(Html(super::shell::page_caps(
        "没有权限",
        &super::shell::rails("/reviews/settings"),
        &[],
        &[],
        &body,
        caps,
    )))
}

#[derive(serde::Deserialize)]
pub(super) struct ReviewSettingForm {
    csrf: String,
    org_unit_id: String,
    company_review: String,
}

/// 保存部门评审层级：只给公司管理员。
pub(super) async fn save_company_review(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    axum::Form(input): axum::Form<ReviewSettingForm>,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    if input.csrf != csrf(&token, ACCESS_FORM) || !canonical_uuid(&input.org_unit_id) {
        return private(StatusCode::FORBIDDEN);
    }
    let caps = super::shell::caps(&pool, &token).await;
    if !caps.company {
        return private(StatusCode::FORBIDDEN);
    }
    let enabled = input.company_review == "true";
    let _ = sqlx::query(
        "INSERT INTO oams.review_settings (org_unit_id, company_review, updated_at)
         VALUES ($1::text::uuid, $2, now())
         ON CONFLICT (org_unit_id) DO UPDATE SET company_review = EXCLUDED.company_review,
             updated_at = now()",
    )
    .bind(&input.org_unit_id)
    .bind(enabled)
    .execute(&pool)
    .await;
    private(Redirect::to("/reviews/settings"))
}
