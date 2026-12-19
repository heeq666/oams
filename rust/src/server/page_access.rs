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

/// 页面设置顶部「部门默认页面访问」的说明。口径：成员看本部门及下级部门（父看子），
/// 不是看上级部门；改文案时连同单测一起核对，避免和开关与规则不一致。
const POLICY_SUMMARY: &str = "开启后，成员默认只读本部门及下级部门负责的已上线页面：本部门成员能看本部门页面，父部门成员能看子部门页面，子部门成员不会因此看到父部门页面；公司根组织的页面可按下方开关对全部在职成员开放。默认不含编辑和参考，管理员可在每页「设置权限」里按页面自定义部门清单并覆盖默认规则。待启用、停用和离职成员不能登录。改动前已有的共享授权继续有效。";

const POWERS: &str = "
, powers AS (
    SELECT EXISTS (SELECT 1 FROM company_admin) AS admin,
      EXISTS (SELECT 1 FROM grants WHERE resource='workforce.interfaces' AND action='review'
              GROUP BY action HAVING NOT bool_or(effect='deny')) AS department,
      EXISTS (SELECT 1 FROM grants WHERE resource='workforce.interfaces' AND action='review_company'
              GROUP BY action HAVING NOT bool_or(effect='deny')) AS company
)";

#[derive(Clone)]
struct OrgRow {
    id: String,
    name: String,
    kind: String,
    active: bool,
    parent: Option<String>,
}

#[derive(Clone)]
struct CompanyPolicy {
    enabled: bool,
    include_descendants: bool,
    root_pages_readable: bool,
}

impl CompanyPolicy {
    fn disabled() -> Self {
        Self {
            enabled: false,
            include_descendants: true,
            root_pages_readable: true,
        }
    }
}

async fn org_rows(pool: &PgPool) -> Result<Vec<OrgRow>, sqlx::Error> {
    let rows: Vec<(String, String, String, String, Option<String>)> = sqlx::query_as(
        "SELECT org_unit_id::text, name, unit_type::text, status, parent_org_unit_id::text
           FROM oams.org_units
          ORDER BY (unit_type = 'company') DESC, org_code",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name, kind, status, parent)| OrgRow {
            id,
            name,
            kind,
            active: status == "active",
            parent,
        })
        .collect())
}

fn ancestor_ids(rows: &[OrgRow], id: &str) -> HashSet<String> {
    let parents: HashMap<&str, Option<&str>> = rows
        .iter()
        .map(|row| (row.id.as_str(), row.parent.as_deref()))
        .collect();
    let mut result = HashSet::new();
    let mut current = Some(id);
    while let Some(value) = current {
        if !result.insert(value.to_owned()) {
            break;
        }
        current = parents.get(value).copied().flatten();
    }
    result
}

async fn company_policy(pool: &PgPool) -> CompanyPolicy {
    let row: Option<(String, bool, bool, bool)> = sqlx::query_as(
        "SELECT o.org_unit_id::text,
                COALESCE(s.default_read, true),
                COALESCE(s.include_descendants, true),
                COALESCE(s.root_pages_readable, true)
           FROM oams.org_units o
           LEFT JOIN oams.department_page_settings s ON s.org_unit_id = o.org_unit_id
          WHERE o.unit_type = 'company' AND o.status = 'active'
          ORDER BY o.org_code LIMIT 1",
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    match row {
        Some((_org_id, enabled, include_descendants, root_pages_readable)) => CompanyPolicy {
            enabled,
            include_descendants,
            root_pages_readable,
        },
        None => CompanyPolicy::disabled(),
    }
}

async fn company_root(pool: &PgPool) -> Option<String> {
    sqlx::query_scalar::<_, String>(
        "SELECT org_unit_id::text FROM oams.org_units
          WHERE unit_type = 'company' AND status = 'active'
          ORDER BY org_code LIMIT 1",
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

/// 默认规则开启、页面还没有自定义时，管理员打开弹窗看到的就是这份「按部门座位」的初始清单：
/// 默认只读（本部门及父部门座位能看本部门页面；公司根页面按开关全员可看）加上原有共享授权。
/// 一旦保存，这份清单就成为该页面的自定义部门权限，不再随默认规则变化。
fn baseline_audience(
    rows: &[OrgRow],
    owner: &str,
    legacy: &[(String, bool, bool, bool)],
    policy: &CompanyPolicy,
) -> HashMap<String, (bool, bool, bool)> {
    let owner_is_company = rows
        .iter()
        .any(|row| row.id == owner && row.kind == "company");
    let owner_chain = ancestor_ids(rows, owner);
    let mut result = HashMap::new();
    for unit in rows.iter().filter(|row| row.active) {
        let chain = ancestor_ids(rows, &unit.id);
        let mut can_read = owner_is_company && policy.root_pages_readable;
        if owner_chain.contains(&unit.id) && (unit.id == owner || policy.include_descendants) {
            can_read = true;
        }
        let mut can_write = false;
        let mut can_base = false;
        for (target, read, write, base) in legacy {
            if chain.contains(target) {
                can_read |= *read;
                can_write |= *write;
                can_base |= *base;
            }
        }
        if can_write {
            can_read = true;
        }
        if can_read || can_write || can_base {
            result.insert(unit.id.clone(), (can_read, can_write, can_base));
        }
    }
    result
}

fn custom_audience(legacy: &[(String, bool, bool, bool)]) -> HashMap<String, (bool, bool, bool)> {
    let mut result = HashMap::new();
    for (target, read, write, base) in legacy {
        if *read || *write || *base {
            result.insert(target.clone(), (*read || *write, *write, *base));
        }
    }
    result
}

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
    let policy = company_policy(&pool).await;
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}{POWERS}
SELECT COALESCE((SELECT jsonb_agg(jsonb_build_array(
    name, org_name, org_code, slug, status, entry_count, audience_count, custom, can_edit)
  ORDER BY org_name, name)
FROM (
  SELECT i.name, o.name AS org_name, o.org_code, i.slug, i.status,
         (SELECT count(*) FROM oams.interface_entries e
           WHERE e.interface_id = i.interface_id AND e.status_entry = 'active') AS entry_count,
         (SELECT count(*) FROM oams.interface_access a
           WHERE a.owner_org_unit_id = i.org_unit_id AND a.slug = i.slug) AS audience_count,
         EXISTS (SELECT 1 FROM oams.interface_access_policies p
                  WHERE p.owner_org_unit_id = i.org_unit_id AND p.slug = i.slug) AS custom,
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
    type Row = (String, String, String, String, String, i64, i64, bool, bool);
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
        let checked = |value: bool| if value { " checked" } else { "" };
        content.push_str(&format!(
            "<section class=\"card\"><h2>部门默认页面访问</h2>\
             <p class=\"sub\">{POLICY_SUMMARY}</p>\
             <form method=\"post\" action=\"/reviews/settings/department-defaults\">\
             <input type=\"hidden\" name=\"csrf\" value=\"{}\">\
             <div class=\"scope-list\">\
             <label class=\"scope-row\"><input type=\"checkbox\" name=\"enabled\" value=\"1\"{}><span>开启部门成员默认只读查看</span></label>\
             <label class=\"scope-row\"><input type=\"checkbox\" name=\"include_descendants\" value=\"1\"{}><span>父部门成员可查看子部门页面</span></label>\
             <label class=\"scope-row\"><input type=\"checkbox\" name=\"root_pages_readable\" value=\"1\"{}><span>公司根组织页面所有在职成员可读</span></label></div>\
             <div class=\"form-row\"><button type=\"submit\">保存默认规则</button><span class=\"meta\">当前：{}。默认规则不写入任何岗位或人员授权；改动立即生效并记审计。</span></div></form></section>",
            escape_text(&csrf(token, ACCESS_FORM)),
            checked(policy.enabled),
            checked(policy.include_descendants),
            checked(policy.root_pages_readable),
            if policy.enabled { "已开启" } else { "未开启（保持原有权限规则）" }
        ));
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
        for (name, org, org_code, slug, status, entries, audience, custom, can_edit) in rows {
            let status_label = match status.as_str() {
                "active" => "已上线",
                "pending" => "待审核",
                _ => status.as_str(),
            };
            let scope = if policy.enabled {
                if custom {
                    if audience == 0 {
                        "自定义：不向部门开放".to_owned()
                    } else {
                        format!("自定义：{audience} 个部门")
                    }
                } else if audience == 0 {
                    "默认按部门只读".to_owned()
                } else {
                    format!("默认按部门只读 + {audience} 项额外共享")
                }
            } else if audience == 0 {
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
    let policy = company_policy(&pool).await;
    let policy_on = policy.enabled;
    let orgs = match org_rows(&pool).await {
        Ok(rows) => rows,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let current_rows: Vec<(String, bool, bool, bool)> = sqlx::query_as(
        "SELECT org_unit_id::text, can_read, can_write, can_base
           FROM oams.interface_access
          WHERE owner_org_unit_id = $1::text::uuid AND slug = $2
          ORDER BY org_unit_id",
    )
    .bind(&owner)
    .bind(&slug)
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let is_custom = if policy_on {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM oams.interface_access_policies
              WHERE owner_org_unit_id = $1::text::uuid AND slug = $2)",
        )
        .bind(&owner)
        .bind(&slug)
        .fetch_one(&pool)
        .await
        .unwrap_or(false)
    } else {
        false
    };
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
    let checked_map: HashMap<String, (bool, bool, bool)> = if policy_on {
        if is_custom {
            custom_audience(&current_rows)
        } else {
            baseline_audience(&orgs, &owner, &current_rows, &policy)
        }
    } else {
        custom_audience(&current_rows)
    };
    let form_token = csrf(token, ACCESS_FORM);
    let mut units_html = String::new();
    for unit in orgs.iter().filter(|unit| unit.active) {
        if !policy_on && unit.id == owner {
            units_html.push_str(&format!(
                "<tr><td><span>{}</span> <span class=\"pill success\">本部门</span></td><td colspan=\"3\" class=\"meta\">固定可查看、可编辑、可参考</td></tr>",
                escape_text(&unit.name)
            ));
            continue;
        }
        let is_company = unit.kind == "company";
        let allowed = admin || (!is_company && scoped.contains(&unit.id));
        let disabled = if allowed { "" } else { " disabled" };
        let checked = |value: bool| if value { " checked" } else { "" };
        let (can_read, can_write, can_base) = checked_map
            .get(&unit.id)
            .copied()
            .unwrap_or((false, false, false));
        let company = if is_company {
            "<span class=\"pill neutral\">全公司</span>"
        } else {
            ""
        };
        let owner_mark = if policy_on && unit.id == owner {
            " <span class=\"pill success\">本部门</span>"
        } else {
            ""
        };
        let reason = if allowed {
            if policy_on && unit.id == owner {
                "可自定义本部门权限".to_owned()
            } else {
                String::new()
            }
        } else if is_company {
            "只有系统管理员能修改全公司范围".to_owned()
        } else {
            "不在你的管理范围内".to_owned()
        };
        let id = &unit.id;
        let name_text = escape_text(&unit.name);
        units_html.push_str(&format!(
            "<tr><td><span>{name_text}</span>{owner_mark} {company}</td>\
             <td><input type=\"checkbox\" id=\"read-{id}\" name=\"read\" value=\"{id}\"{}{disabled}><label for=\"read-{id}\">可查看</label></td>\
             <td><input type=\"checkbox\" id=\"write-{id}\" name=\"write\" value=\"{id}\"{}{disabled}><label for=\"write-{id}\">可编辑</label></td>\
             <td><input type=\"checkbox\" id=\"base-{id}\" name=\"base\" value=\"{id}\"{}{disabled}><label for=\"base-{id}\">可参考</label></td>\
             <td class=\"meta\">{reason}</td></tr>",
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
    let mode_text = if policy_on {
        if is_custom {
            "当前：自定义部门权限（已覆盖默认按部门规则）。保存后按这张清单生效；之后新建立的部门不会自动加入，需要时再来勾选保存。"
        } else {
            "当前：默认按部门只读（查看已预填当前生效的部门清单）。修改并保存后会转为本页自定义部门权限，不再自动套用默认规则；不改默认请保持原样。"
        }
    } else {
        "当前：未开启部门默认访问，沿用原有权限规则。本部门固定具备查看、编辑、参考三项权限，其他部门按勾选共享。"
    };
    let save_label = if policy_on {
        if is_custom {
            "保存自定义部门权限"
        } else {
            "保存为自定义部门权限"
        }
    } else {
        "保存权限"
    };
    let encoded_org = url::form_urlencoded::byte_serialize(code.as_bytes()).collect::<String>();
    let encoded_slug = url::form_urlencoded::byte_serialize(slug.as_bytes()).collect::<String>();
    content.push_str(&format!(
        "<form method=\"post\" action=\"/reviews/settings/{encoded_org}/{encoded_slug}/access\" class=\"card\"><input type=\"hidden\" name=\"csrf\" value=\"{form_token}\"><p class=\"sub\">{mode_text} 这里设置查看、编辑与参考权限，不涉及审核：已上线的页面无需重新送审；保存后立刻生效并记审计。</p><table><thead><tr><th>部门</th><th>查看</th><th>编辑</th><th>参考</th><th>说明</th></tr></thead><tbody>{units_html}</tbody></table><div class=\"form-row\"><button type=\"submit\">{save_label}</button><span class=\"meta\">编辑会自动包含查看；可参考只允许当模板，不读取本页数据。</span></div></form>"
    ));
    if policy_on && is_custom && admin {
        content.push_str(&format!(
            "<form method=\"post\" action=\"/reviews/settings/{encoded_org}/{encoded_slug}/access/reset\" class=\"card\"><input type=\"hidden\" name=\"csrf\" value=\"{form_token}\"><div class=\"form-row\"><button type=\"submit\">恢复默认按部门规则</button><span class=\"meta\">清除本页自定义部门清单；之后重新按当前默认规则计算。</span></div></form>"
        ));
    }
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
    if company_policy(&pool).await.enabled {
        return save_department_custom(
            pool, token, &page_id, &name, &owner, &org_code, &slug, admin, pairs,
        )
        .await;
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

fn access_error_redirect(org_code: &str, slug: &str, message: &str) -> Response {
    private(Redirect::to(&format!(
        "/reviews/settings/{}/{}/access?error={}",
        url::form_urlencoded::byte_serialize(org_code.as_bytes()).collect::<String>(),
        url::form_urlencoded::byte_serialize(slug.as_bytes()).collect::<String>(),
        url::form_urlencoded::byte_serialize(message.as_bytes()).collect::<String>()
    )))
}

#[allow(clippy::too_many_arguments)]
async fn save_department_custom(
    pool: PgPool,
    token: &str,
    page_id: &str,
    name: &str,
    owner: &str,
    org_code: &str,
    slug: &str,
    admin: bool,
    pairs: Vec<(String, String)>,
) -> Response {
    let collect = |key: &str| -> HashSet<String> {
        pairs
            .iter()
            .filter(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
            .collect()
    };
    let read = collect("read");
    let write = collect("write");
    let base_set = collect("base");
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
    let orgs = match org_rows(&pool).await {
        Ok(rows) => rows,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let before: Vec<(String, bool, bool, bool)> = sqlx::query_as(
        "SELECT org_unit_id::text, can_read, can_write, can_base FROM oams.interface_access
         WHERE owner_org_unit_id=$1::text::uuid AND slug=$2 ORDER BY org_unit_id",
    )
    .bind(owner)
    .bind(slug)
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let is_custom = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM oams.interface_access_policies
          WHERE owner_org_unit_id=$1::text::uuid AND slug=$2)",
    )
    .bind(owner)
    .bind(slug)
    .fetch_one(&pool)
    .await
    .unwrap_or(false);
    let policy = company_policy(&pool).await;
    let baseline = baseline_audience(&orgs, owner, &before, &policy);
    let mut invalid: Option<String> = None;
    for id in read.iter().chain(write.iter()).chain(base_set.iter()) {
        let Some(unit) = orgs.iter().find(|unit| unit.active && &unit.id == id) else {
            invalid = Some("这些部门不在用，不能授权".to_owned());
            break;
        };
        if !admin && unit.kind == "company" {
            invalid = Some(format!("「{}」只有系统管理员能修改全公司范围", unit.name));
            break;
        }
        if !admin && !scoped.contains(id) {
            invalid = Some(format!("「{}」不在管理范围内", unit.name));
            break;
        }
    }
    if let Some(message) = invalid {
        return access_error_redirect(org_code, slug, &message);
    }
    let mut wanted: Vec<(String, bool, bool, bool)> = Vec::new();
    for unit in orgs.iter().filter(|unit| unit.active) {
        let editable = admin || scoped.contains(&unit.id);
        if editable {
            let can_write = write.contains(&unit.id);
            let can_read = read.contains(&unit.id) || can_write;
            let can_base = base_set.contains(&unit.id);
            if can_read || can_write || can_base {
                wanted.push((unit.id.clone(), can_read, can_write, can_base));
            }
        } else if !admin {
            // 管不到的部门不能让部门管理员保存时顺手撤掉：自定义时保留原行，默认时结转当时生效的清单。
            if is_custom {
                if let Some((_, can_read, can_write, can_base)) =
                    before.iter().find(|(id, _, _, _)| id == &unit.id)
                {
                    let can_read = *can_read || *can_write;
                    if can_read || *can_write || *can_base {
                        wanted.push((unit.id.clone(), can_read, *can_write, *can_base));
                    }
                }
            } else if let Some((can_read, can_write, can_base)) = baseline.get(&unit.id) {
                wanted.push((unit.id.clone(), *can_read, *can_write, *can_base));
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
    .bind(owner)
    .bind(slug)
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
        .bind(owner)
        .bind(slug)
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
    if sqlx::query(
        "INSERT INTO oams.interface_access_policies
           (owner_org_unit_id, slug, mode, updated_by, updated_at)
         VALUES ($1::text::uuid, $2, 'custom', NULLIF($3, '')::uuid, now())
         ON CONFLICT (owner_org_unit_id, slug)
         DO UPDATE SET mode = 'custom', updated_by = EXCLUDED.updated_by, updated_at = now()",
    )
    .bind(owner)
    .bind(slug)
    .bind(member.as_deref().unwrap_or(""))
    .execute(&mut *tx)
    .await
    .is_err()
    {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    if let Some(member) = member {
        let metadata = serde_json::json!({
            "owner_org_unit_id": owner,
            "slug": slug,
            "mode": "custom",
            "previous_mode": if is_custom { "custom" } else { "default" },
            "audience": wanted.iter().map(|(id, read, write, base)| serde_json::json!({
                "org_unit_id": id, "can_read": read, "can_write": write, "can_base": base
            })).collect::<Vec<_>>(),
            "before": before.iter().map(|(id, read, write, base)| serde_json::json!({
                "org_unit_id": id, "can_read": read, "can_write": write, "can_base": base
            })).collect::<Vec<_>>(),
        });
        let _ = sqlx::query(
            "INSERT INTO oams.workforce_audit_events
               (actor_member_id, event_type, subject_type, subject_id, reason, after_state, metadata)
             VALUES ($1::text::uuid, 'interface.access_changed', 'interface', $2::text::uuid, $3, $4, $4)",
        )
        .bind(&member)
        .bind(page_id)
        .bind(format!("把「{name}」的部门权限保存为自定义清单"))
        .bind(&metadata)
        .execute(&mut *tx)
        .await;
    }
    if tx.commit().await.is_err() {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    private(Redirect::to(&format!(
        "/reviews/settings?saved={}",
        url::form_urlencoded::byte_serialize(
            format!("「{name}」的部门权限已保存为自定义").as_bytes()
        )
        .collect::<String>()
    )))
}

pub(super) async fn reset_department_access(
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
    if !can_edit || !admin {
        return private(StatusCode::FORBIDDEN);
    }
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    let csrf_value = pairs
        .iter()
        .find(|(key, _)| key == "csrf")
        .map(|(_, value)| value.as_str())
        .unwrap_or("");
    let expected = csrf(token, ACCESS_FORM);
    if !bool::from(expected.as_bytes().ct_eq(csrf_value.as_bytes())) {
        return private(StatusCode::FORBIDDEN);
    }
    let (page_id, name, owner, _, _) = page;
    if !company_policy(&pool).await.enabled {
        return access_error_redirect(&org_code, &slug, "部门默认访问未开启，不能恢复默认规则");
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
    let before: Vec<(String, bool, bool, bool)> = sqlx::query_as(
        "SELECT org_unit_id::text, can_read, can_write, can_base FROM oams.interface_access
          WHERE owner_org_unit_id=$1::text::uuid AND slug=$2 ORDER BY org_unit_id",
    )
    .bind(&owner)
    .bind(&slug)
    .fetch_all(&mut *tx)
    .await
    .unwrap_or_default();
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
    if sqlx::query(
        "DELETE FROM oams.interface_access_policies
          WHERE owner_org_unit_id=$1::text::uuid AND slug=$2",
    )
    .bind(&owner)
    .bind(&slug)
    .execute(&mut *tx)
    .await
    .is_err()
    {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    if let Some(member) = member {
        let metadata = serde_json::json!({
            "owner_org_unit_id": owner,
            "slug": slug,
            "mode": "default",
            "previous_mode": "custom",
            "before": before.iter().map(|(id, read, write, base)| serde_json::json!({
                "org_unit_id": id, "can_read": read, "can_write": write, "can_base": base
            })).collect::<Vec<_>>(),
        });
        let _ = sqlx::query(
            "INSERT INTO oams.workforce_audit_events
               (actor_member_id, event_type, subject_type, subject_id, reason, after_state, metadata)
             VALUES ($1::text::uuid, 'interface.access_changed', 'interface', $2::text::uuid, $3, $4, $4)",
        )
        .bind(&member)
        .bind(&page_id)
        .bind(format!("把「{name}」恢复为默认按部门规则"))
        .bind(&metadata)
        .execute(&mut *tx)
        .await;
    }
    if tx.commit().await.is_err() {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    private(Redirect::to(&format!(
        "/reviews/settings?saved={}",
        url::form_urlencoded::byte_serialize(format!("「{name}」已恢复默认按部门规则").as_bytes())
            .collect::<String>()
    )))
}

pub(super) async fn save_department_defaults(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(Redirect::to("/login?next=/reviews/settings"));
    };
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
    let caps = super::shell::caps(&pool, token).await;
    if !caps.company {
        return private(StatusCode::FORBIDDEN);
    }
    let before = company_policy(&pool).await;
    let Some(root_id) = company_root(&pool).await else {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    };
    let enabled = value("enabled") == "1";
    let include_descendants = value("include_descendants") == "1";
    let root_pages_readable = value("root_pages_readable") == "1";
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
        "INSERT INTO oams.department_page_settings
           (org_unit_id, default_read, include_descendants, root_pages_readable, updated_by, updated_at)
         VALUES ($1::text::uuid, $2, $3, $4, NULLIF($5, '')::uuid, now())
         ON CONFLICT (org_unit_id) DO UPDATE
           SET default_read = EXCLUDED.default_read,
               include_descendants = EXCLUDED.include_descendants,
               root_pages_readable = EXCLUDED.root_pages_readable,
               updated_by = EXCLUDED.updated_by,
               updated_at = now()",
    )
    .bind(&root_id)
    .bind(enabled)
    .bind(include_descendants)
    .bind(root_pages_readable)
    .bind(member.as_deref().unwrap_or(""))
    .execute(&mut *tx)
    .await
    .is_err()
    {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    if let Some(member) = member {
        let metadata = serde_json::json!({
            "company_org_unit_id": root_id,
            "before": {
                "enabled": before.enabled,
                "include_descendants": before.include_descendants,
                "root_pages_readable": before.root_pages_readable,
            },
            "after": {
                "enabled": enabled,
                "include_descendants": include_descendants,
                "root_pages_readable": root_pages_readable,
            },
        });
        let _ = sqlx::query(
            "INSERT INTO oams.workforce_audit_events
               (actor_member_id, event_type, subject_type, subject_id, reason, after_state, metadata)
             VALUES ($1::text::uuid, 'interface.department_defaults_changed', 'org_unit', $2::text::uuid, $3, $4, $5)",
        )
        .bind(&member)
        .bind(&root_id)
        .bind(if enabled {
            "开启或调整了部门默认页面访问规则"
        } else {
            "关闭了部门默认页面访问规则"
        })
        .bind(metadata.get("after").cloned().unwrap_or_default())
        .bind(&metadata)
        .execute(&mut *tx)
        .await;
    }
    if tx.commit().await.is_err() {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    }
    let message = if enabled {
        "部门默认页面访问规则已保存"
    } else {
        "已关闭部门默认页面访问，恢复原有规则"
    };
    private(Redirect::to(&format!(
        "/reviews/settings?saved={}",
        url::form_urlencoded::byte_serialize(message.as_bytes()).collect::<String>()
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

#[cfg(test)]
mod tests {
    use super::{CompanyPolicy, OrgRow, POLICY_SUMMARY, baseline_audience, custom_audience};
    use std::collections::HashMap;

    fn tree() -> Vec<OrgRow> {
        let unit = |id: &str, kind: &str, parent: Option<&str>| OrgRow {
            id: id.to_owned(),
            name: id.to_owned(),
            kind: kind.to_owned(),
            active: true,
            parent: parent.map(str::to_owned),
        };
        vec![
            unit("root", "company", None),
            unit("p", "department", Some("root")),
            unit("c", "department", Some("p")),
            unit("d", "department", Some("root")),
            unit("e", "department", Some("d")),
        ]
    }

    #[test]
    fn default_audience_is_read_only_for_parent_chain_and_not_children() {
        let rows = tree();
        let policy = CompanyPolicy {
            enabled: true,
            include_descendants: true,
            root_pages_readable: true,
        };
        let audience = baseline_audience(&rows, "p", &[], &policy);
        let read: Vec<&str> = audience
            .iter()
            .filter(|(_, (can_read, _, _))| *can_read)
            .map(|(id, _)| id.as_str())
            .collect();
        assert_eq!(read.len(), 2);
        assert!(audience.contains_key("root") && audience.contains_key("p"));
        assert!(!audience.contains_key("c"));
        assert!(!audience.contains_key("d"));
        for (_, (_, can_write, can_base)) in audience {
            assert!(!can_write && !can_base);
        }
    }

    #[test]
    fn company_root_page_can_be_open_to_all_or_kept_to_root_members() {
        let rows = tree();
        let open = CompanyPolicy {
            enabled: true,
            include_descendants: true,
            root_pages_readable: true,
        };
        let audience = baseline_audience(&rows, "root", &[], &open);
        assert_eq!(audience.len(), 5);
        let closed = CompanyPolicy {
            enabled: true,
            include_descendants: true,
            root_pages_readable: false,
        };
        let audience = baseline_audience(&rows, "root", &[], &closed);
        assert_eq!(audience.keys().cloned().collect::<Vec<_>>(), vec!["root"]);
    }

    #[test]
    fn disabling_parent_to_child_keeps_only_own_department() {
        let rows = tree();
        let policy = CompanyPolicy {
            enabled: true,
            include_descendants: false,
            root_pages_readable: true,
        };
        let audience = baseline_audience(&rows, "p", &[], &policy);
        assert_eq!(audience.keys().cloned().collect::<Vec<_>>(), vec!["p"]);
    }

    #[test]
    fn legacy_shared_row_is_expanded_to_current_departments_and_custom_rows_are_exact() {
        let rows = tree();
        let policy = CompanyPolicy {
            enabled: true,
            include_descendants: true,
            root_pages_readable: true,
        };
        let legacy = vec![("p".to_owned(), true, true, false)];
        let baseline = baseline_audience(&rows, "d", &legacy, &policy);
        assert_eq!(baseline.get("p"), Some(&(true, true, false)));
        assert_eq!(baseline.get("c"), Some(&(true, true, false)));
        assert_eq!(baseline.get("d"), Some(&(true, false, false)));
        let exact: HashMap<_, _> = custom_audience(&legacy);
        assert_eq!(exact.len(), 1);
        assert_eq!(exact.get("p"), Some(&(true, true, false)));
    }

    #[test]
    fn settings_summary_says_own_and_lower_departments_not_parent_departments() {
        assert!(POLICY_SUMMARY.contains("只读本部门及下级部门负责的已上线页面"));
        assert!(!POLICY_SUMMARY.contains("上级部门负责"));
        assert!(POLICY_SUMMARY.contains("父部门成员能看子部门页面"));
        assert!(POLICY_SUMMARY.contains("子部门成员不会因此看到父部门页面"));
    }
}
