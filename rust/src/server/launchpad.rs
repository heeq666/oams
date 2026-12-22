//! 「我的」启动台：按当前成员权限汇总页面、系统与功能入口。
//!
//! - 入口清单一律服务端生成并过滤权限，没权限的入口不下发到页面。
//! - 常用按成员账号保存有序入口键（`oams.member_launchpad_layouts`），换设备一致。
//! - 自定义只动「常用」；「全部入口」始终列全当前能打开的页面、系统和功能。
//! - 保存时保留已失权入口的旧位置：成员失权后入口消失，权限恢复后回到原位置。

use super::pages::{GRANT_CONTEXT, HUMAN_MEMBER, csrf, escape_text};
use super::session::{cookie, digest, private};
use super::shell::{Caps, icon_svg};
use axum::{
    Json,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use subtle::ConstantTimeEq;

const LAYOUT_PURPOSE: &[u8] = b"oams:launchpad-layout:v1";
const MAX_FAVORITES: usize = 64;
const DEFAULT_FAVORITES: usize = 8;
const DEFAULT_OWN_PAGES: usize = 2;
const DEFAULT_FEATURES: usize = 5;

#[derive(Clone)]
struct Item {
    key: String,
    title: String,
    kind: &'static str,
    source: String,
    href: String,
    icon: String,
    rank: u32,
    own: bool,
}

impl Item {
    fn kind_label(&self) -> &'static str {
        match self.kind {
            "page" => "页面",
            "system" => "系统",
            _ => "功能",
        }
    }

    fn meta(&self) -> String {
        self.source.clone()
    }

    fn search_text(&self) -> String {
        format!("{} {} {}", self.title, self.source, self.kind_label()).to_lowercase()
    }
}

struct FeatureDef {
    key: &'static str,
    title: &'static str,
    href: &'static str,
    icon: &'static str,
    rank: u32,
}

/// 固定功能入口。顺序用于「全部入口」与首次预置的优先级；可见性只看现有权限判断。
const FEATURES: &[FeatureDef] = &[
    FeatureDef {
        key: "fn:overview",
        title: "公司总览",
        href: "/progress",
        icon: "gauge",
        rank: 10,
    },
    FeatureDef {
        key: "fn:work-items",
        title: "工作项管理",
        href: "/progress/work-items",
        icon: "list-checks",
        rank: 12,
    },
    FeatureDef {
        key: "fn:reviews",
        title: "待审核",
        href: "/reviews",
        icon: "clipboard-check",
        rank: 20,
    },
    FeatureDef {
        key: "fn:members",
        title: "成员与权限",
        href: "/admin/members",
        icon: "users",
        rank: 30,
    },
    FeatureDef {
        key: "fn:announcements",
        title: "公告",
        href: "/announcements",
        icon: "newspaper",
        rank: 40,
    },
    FeatureDef {
        key: "fn:roster",
        title: "花名册",
        href: "/roster",
        icon: "id-card",
        rank: 42,
    },
    FeatureDef {
        key: "fn:collab",
        title: "协作室",
        href: "/collab",
        icon: "message-circle",
        rank: 44,
    },
    FeatureDef {
        key: "fn:board",
        title: "汇报汇总",
        href: "/board",
        icon: "presentation",
        rank: 46,
    },
    FeatureDef {
        key: "fn:docs",
        title: "使用文档",
        href: "/settings/help",
        icon: "book-open",
        rank: 48,
    },
    FeatureDef {
        key: "fn:ai",
        title: "连接 AI",
        href: "/apps",
        icon: "sparkles",
        rank: 50,
    },
    FeatureDef {
        key: "fn:review-settings",
        title: "页面设置",
        href: "/reviews/settings",
        icon: "sliders-horizontal",
        rank: 60,
    },
    FeatureDef {
        key: "fn:review-decided",
        title: "最近决定",
        href: "/reviews/decided",
        icon: "history",
        rank: 62,
    },
    FeatureDef {
        key: "fn:org",
        title: "组织架构",
        href: "/setup",
        icon: "building-2",
        rank: 64,
    },
    FeatureDef {
        key: "fn:positions",
        title: "岗位",
        href: "/admin/positions",
        icon: "briefcase",
        rank: 66,
    },
    FeatureDef {
        key: "fn:identity",
        title: "登录与身份",
        href: "/settings/identity",
        icon: "key-round",
        rank: 68,
    },
    FeatureDef {
        key: "fn:org-sync",
        title: "组织同步",
        href: "/settings/org-sync",
        icon: "refresh-cw",
        rank: 70,
    },
    FeatureDef {
        key: "fn:audit",
        title: "审计",
        href: "/admin/audit",
        icon: "shield-check",
        rank: 72,
    },
    FeatureDef {
        key: "fn:systems",
        title: "系统托管",
        href: "/systems",
        icon: "server",
        rank: 74,
    },
    FeatureDef {
        key: "fn:announce-admin",
        title: "公告管理",
        href: "/settings/announcements",
        icon: "megaphone",
        rank: 76,
    },
    FeatureDef {
        key: "fn:external",
        title: "外部数据源",
        href: "/settings/external",
        icon: "database",
        rank: 78,
    },
    FeatureDef {
        key: "fn:password",
        title: "修改密码",
        href: "/account/password",
        icon: "key-round",
        rank: 95,
    },
];

/// 功能入口是否对当前成员可见；每一项都沿用目标页面现有的权限口径。
fn feature_visible(key: &str, caps: &Caps) -> bool {
    match key {
        "fn:overview" | "fn:work-items" | "fn:board" => caps.work_items,
        "fn:reviews" | "fn:review-settings" | "fn:review-decided" => caps.review,
        "fn:members" => caps.members || caps.grants,
        "fn:org" => caps.org_units,
        "fn:positions" => caps.positions,
        "fn:identity" | "fn:org-sync" => caps.identity,
        "fn:audit" => caps.audit,
        "fn:systems" | "fn:announce-admin" | "fn:external" => caps.company,
        "fn:ai" | "fn:announcements" | "fn:roster" | "fn:collab" | "fn:docs" | "fn:password" => {
            true
        }
        _ => false,
    }
}

/// 页面/系统的预设图标：按名称里的业务词给一枚精选 Lucide 图标，找不到时用兜底图标。
fn preset_icon(kind: &str, text: &str, fallback: Option<&str>) -> String {
    const RULES: &[(&[&str], &str)] = &[
        (
            &[
                "财务", "报销", "发票", "预算", "薪酬", "工资", "付款", "收款", "finance",
                "invoice", "expense",
            ],
            "wallet",
        ),
        (&["采购", "供应商", "purchase", "procure"], "shopping-cart"),
        (
            &["仓库", "库存", "物料", "inventory", "stock", "warehouse"],
            "warehouse",
        ),
        (&["生产", "制造", "factory", "production"], "factory"),
        (&["质检", "质量", "验收", "quality"], "badge-check"),
        (&["物流", "运输", "truck", "shipment"], "truck"),
        (&["门店", "store", "shop"], "store"),
        (
            &["客服", "客户", "工单", "售后", "crm", "support", "helpdesk"],
            "headset",
        ),
        (&["研发", "开发", "代码", "工程", "code", "dev"], "code"),
        (
            &["报表", "分析", "指标", "chart", "report", "analytic", "bi"],
            "chart-column",
        ),
        (&["数据", "database", "data"], "database"),
        (
            &["安全", "权限", "合规", "audit", "security", "compliance"],
            "shield-check",
        ),
        (
            &["培训", "学习", "课程", "training", "learn"],
            "graduation-cap",
        ),
        (
            &[
                "排班", "日程", "会议", "周会", "纪要", "日历", "calendar", "schedule", "meeting",
            ],
            "calendar-days",
        ),
        (&["档案", "合同", "archive", "contract"], "archive"),
        (
            &["资料", "文档", "手册", "folder", "document"],
            "folder-open",
        ),
        (
            &["汇报", "周报", "日报", "报告", "presentation"],
            "presentation",
        ),
        (&["审核", "审批", "待办", "approve"], "clipboard-check"),
        (
            &["台账", "记录", "明细", "清单", "ledger", "record"],
            "clipboard-list",
        ),
        (
            &["看板", "总览", "概览", "dashboard", "overview", "board"],
            "gauge",
        ),
        (
            &["人事", "招聘", "员工", "成员", "花名册", "hr", "people"],
            "users",
        ),
        (
            &["团队", "项目", "任务", "task", "project", "todo"],
            "list-checks",
        ),
        (
            &["公告", "资讯", "新闻", "通知", "news", "notice"],
            "newspaper",
        ),
        (&["智能", "助手", "agent", "ai"], "sparkles"),
        (
            &[
                "账号", "身份", "登录", "凭证", "account", "login", "identity", "sso",
            ],
            "user-round",
        ),
        (&["官网", "网站", "门户", "portal", "website"], "globe"),
    ];
    let lower = text.to_lowercase();
    for (words, icon) in RULES {
        if words.iter().any(|word| lower.contains(word)) {
            return (*icon).to_owned();
        }
    }
    if kind == "system" {
        "layout-grid".to_owned()
    } else {
        fallback.unwrap_or("files").to_owned()
    }
}

fn valid_icon_key(key: &str) -> bool {
    matches!(
        key,
        "files"
            | "briefcase"
            | "wallet"
            | "monitor"
            | "users"
            | "user-round"
            | "megaphone"
            | "shield-check"
            | "list-checks"
            | "sliders-horizontal"
            | "history"
            | "clipboard-list"
            | "clipboard-check"
            | "gauge"
            | "factory"
            | "warehouse"
            | "package"
            | "truck"
            | "shopping-cart"
            | "store"
            | "receipt"
            | "badge-check"
            | "boxes"
            | "camera"
            | "clapperboard"
            | "radio"
            | "newspaper"
            | "palette"
            | "pen-tool"
            | "sparkles"
            | "code"
            | "cpu"
            | "server"
            | "database"
            | "chart-column"
            | "trending-up"
            | "key-round"
            | "network"
            | "user-plus"
            | "id-card"
            | "graduation-cap"
            | "building-2"
            | "landmark"
            | "calendar-days"
            | "archive"
            | "folder-open"
            | "headset"
            | "shield"
            | "scale"
            | "heart-handshake"
            | "utensils"
            | "car"
            | "flag"
            | "presentation"
            | "wrench"
            | "zap"
            | "leaf"
            | "globe"
            | "map-pin"
            | "lightbulb"
            | "layout-grid"
            | "book-open"
            | "message-circle"
    )
}

struct PageRow {
    org_id: String,
    interface_id: String,
    slug: String,
    name: String,
    org_name: String,
    icon: String,
}

/// 按当前成员权限生成入口清单（页面、系统、功能），只读数据库。
async fn catalog_for(pool: &PgPool, token: &str, caps: &Caps) -> Result<Vec<Item>, sqlx::Error> {
    let mut features: Vec<Item> = FEATURES
        .iter()
        .filter(|feature| feature_visible(feature.key, caps))
        .map(|feature| Item {
            key: feature.key.to_owned(),
            title: feature.title.to_owned(),
            kind: "feature",
            source: String::new(),
            href: feature.href.to_owned(),
            icon: feature.icon.to_owned(),
            rank: feature.rank,
            own: false,
        })
        .collect();
    features.sort_by(|a, b| (a.rank, &a.title).cmp(&(b.rank, &b.title)));

    let page_sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
         SELECT COALESCE(jsonb_agg(jsonb_build_array(
             i.org_unit_id::text, i.interface_id::text, i.slug, i.name,
             o.name, COALESCE(o.icon_key, 'files')
         ) ORDER BY o.name, i.name, i.interface_id), '[]'::jsonb)::text
         FROM oams.interfaces i
         JOIN oams.org_units o ON o.org_unit_id = i.org_unit_id
         CROSS JOIN member m
         CROSS JOIN LATERAL oams.member_page_access(m.member_id, i.org_unit_id, i.slug) pa
         WHERE i.status = 'active' AND o.status = 'active' AND pa.can_read"
    );
    let page_raw = sqlx::query_scalar::<_, String>(&page_sql)
        .bind(digest(token))
        .fetch_optional(pool)
        .await?
        .unwrap_or_else(|| "[]".to_owned());
    let page_rows: Vec<(String, String, String, String, String, String)> =
        serde_json::from_str(&page_raw).unwrap_or_default();
    let page_rows: Vec<PageRow> = page_rows
        .into_iter()
        .map(
            |(org_id, interface_id, slug, name, org_name, icon)| PageRow {
                org_id,
                interface_id,
                slug,
                name,
                org_name,
                icon,
            },
        )
        .collect();

    // 当前成员任职所在部门：首次预置常用时优先挑本部门页面。
    let seat_sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
         SELECT COALESCE(jsonb_agg(org_unit_id::text), '[]'::jsonb)::text
         FROM (SELECT DISTINCT org_unit_id FROM seats) s"
    );
    let seats: HashSet<String> = sqlx::query_scalar::<_, String>(&seat_sql)
        .bind(digest(token))
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
        .unwrap_or_default()
        .into_iter()
        .collect();

    // 已安装托管系统的清单页面：同一部门、同一页面标识的已发布页面归类为「系统」。
    let system_rows: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT s.system_key, s.name, i.org_unit_id::text,
                COALESCE((
                    SELECT v.manifest->'pages' FROM oams.system_versions v
                    WHERE v.system_id = s.system_id
                    ORDER BY (v.system_version_id = (
                        SELECT d.system_version_id FROM oams.system_deployments d
                        WHERE d.system_id = s.system_id
                    )) DESC NULLS LAST, v.created_at DESC
                    LIMIT 1
                ), '[]'::jsonb)::text
           FROM oams.systems s
           JOIN oams.system_installations i ON i.system_id = s.system_id AND i.status = 'active'
          WHERE s.status = 'active'",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    let mut system_pages: HashMap<(String, String), (String, String)> = HashMap::new();
    for (system_key, system_name, org_id, pages_raw) in system_rows {
        let pages: Vec<Value> = serde_json::from_str(&pages_raw).unwrap_or_default();
        for page in pages {
            if let Some(interface_id) = page.get("interface_id").and_then(Value::as_str) {
                system_pages.insert(
                    (org_id.clone(), interface_id.to_owned()),
                    (system_name.clone(), system_key.clone()),
                );
            }
        }
    }

    let mut page_items: Vec<Item> = Vec::new();
    for row in page_rows {
        let key = format!("page:{}:{}", row.org_id, row.slug);
        let own = seats.contains(&row.org_id);
        let system = system_pages.get(&(row.org_id.clone(), row.slug.clone()));
        let (kind, source, icon) = match system {
            Some((system_name, _system_key)) => {
                let text = format!("{} {}", system_name, row.name);
                (
                    "system",
                    system_name.clone(),
                    preset_icon("system", &text, Some("layout-grid")),
                )
            }
            None => {
                let fallback = if valid_icon_key(&row.icon) {
                    row.icon.as_str()
                } else {
                    "files"
                };
                (
                    "page",
                    row.org_name.clone(),
                    preset_icon("page", &row.name, Some(fallback)),
                )
            }
        };
        let href = format!("/departments/{}/{}", row.org_id, row.interface_id);
        page_items.push(Item {
            key,
            title: row.name,
            kind,
            source,
            href,
            icon,
            rank: 0,
            own,
        });
    }
    // 本部门页面优先，其次按部门名、页面名；保持同一成员每次打开的顺序一致。
    page_items.sort_by(|a, b| {
        (!a.own, &a.source, &a.title, &a.key).cmp(&(!b.own, &b.source, &b.title, &b.key))
    });

    let mut items: Vec<Item> = Vec::with_capacity(page_items.len() + features.len());
    items.extend(page_items);
    items.extend(features);
    Ok(items)
}

fn push_default_key(keys: &mut Vec<String>, key: &str) {
    if keys.len() < DEFAULT_FAVORITES && !keys.iter().any(|seen| seen == key) {
        keys.push(key.to_owned());
    }
}

fn default_keys(catalog: &[Item]) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    // 先放最多两个本部门页面，再按优先级放常用功能，最后用其他页面/系统补满 8 个。
    for item in catalog
        .iter()
        .filter(|item| item.kind == "page" && item.own)
        .take(DEFAULT_OWN_PAGES)
    {
        push_default_key(&mut keys, &item.key);
    }
    let mut features_added = 0;
    for item in catalog.iter().filter(|item| item.kind == "feature") {
        if features_added >= DEFAULT_FEATURES {
            break;
        }
        let before = keys.len();
        push_default_key(&mut keys, &item.key);
        if keys.len() > before {
            features_added += 1;
        }
    }
    for item in catalog
        .iter()
        .filter(|item| item.kind == "page" || item.kind == "system")
    {
        push_default_key(&mut keys, &item.key);
    }
    keys
}

/// 保存布局时把当前可见的入口按新顺序填回旧清单的可见槽位，失权入口留在原位。
fn merge_layout(old: &[String], incoming: &[String], visible: &HashSet<String>) -> Vec<String> {
    let mut next = incoming.iter();
    let mut out: Vec<String> = Vec::new();
    for key in old {
        if visible.contains(key) {
            if let Some(replacement) = next.next()
                && !out.contains(replacement)
            {
                out.push(replacement.clone());
            }
        } else if key.len() <= 200 && !out.contains(key) {
            out.push(key.clone());
        }
    }
    for key in next {
        if !out.contains(key) {
            out.push(key.clone());
        }
    }
    out
}

fn parse_keys(raw: &str) -> Option<Vec<String>> {
    let value: Value = serde_json::from_str(raw).ok()?;
    let array = value.as_array()?;
    let mut keys: Vec<String> = Vec::new();
    for item in array {
        let key = item.as_str()?;
        if key.is_empty() || key.len() > 200 || key.contains('\0') {
            continue;
        }
        if !keys.iter().any(|seen| seen == key) {
            keys.push(key.to_owned());
        }
    }
    Some(keys)
}

async fn load_saved(pool: &PgPool, member: &str) -> Result<Option<Vec<String>>, sqlx::Error> {
    let raw: Option<String> = sqlx::query_scalar(
        "SELECT favorite_keys::text FROM oams.member_launchpad_layouts
          WHERE member_id = $1::text::uuid",
    )
    .bind(member)
    .fetch_optional(pool)
    .await?;
    Ok(raw.and_then(|value| parse_keys(&value)))
}

fn attr(value: &str) -> String {
    escape_text(value)
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn card_main(item: &Item) -> String {
    let meta = item.meta();
    let meta_html = if meta.is_empty() {
        String::new()
    } else {
        format!("<span class=\"lp-card-meta\">{}</span>", escape_text(&meta))
    };
    format!(
        "<span class=\"lp-icon\" aria-hidden=\"true\"><svg viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">{}</svg></span>\
         <span class=\"lp-card-text\"><span class=\"lp-card-title\">{}</span>{}</span>",
        icon_svg(&item.icon),
        escape_text(&item.title),
        meta_html
    )
}

/// 「全部入口」的类型筛选：只在存在多种入口时出现，数量为零的类型不占按钮。
fn filters_html(catalog: &[Item]) -> String {
    let present: Vec<(&str, &str)> = [("page", "页面"), ("system", "系统"), ("feature", "功能")]
        .into_iter()
        .filter(|(kind, _)| catalog.iter().any(|item| item.kind == *kind))
        .collect();
    if present.len() <= 1 {
        return String::new();
    }
    let mut html = String::from(
        "<div class=\"lp-filters\" role=\"group\" aria-label=\"按类型筛选\">\
         <button type=\"button\" class=\"lp-filter is-active\" data-filter=\"all\" aria-pressed=\"true\">全部</button>",
    );
    for (kind, label) in present {
        html.push_str(&format!(
            "<button type=\"button\" class=\"lp-filter\" data-filter=\"{kind}\" aria-pressed=\"false\">{label}</button>"
        ));
    }
    html.push_str("</div>");
    html
}

fn favorite_card(item: &Item, index: usize, total: usize) -> String {
    let title = attr(&item.title);
    let key = attr(&item.key);
    let up_disabled = if index == 0 { " disabled" } else { "" };
    let down_disabled = if index + 1 >= total { " disabled" } else { "" };
    let controls = format!(
        "<button type=\"button\" class=\"lp-control\" data-act=\"up\" data-key=\"{key}\" aria-label=\"前移：{title}\"{up_disabled}>前移</button>\
         <button type=\"button\" class=\"lp-control\" data-act=\"down\" data-key=\"{key}\" aria-label=\"后移：{title}\"{down_disabled}>后移</button>\
         <button type=\"button\" class=\"lp-control lp-control-remove\" data-act=\"remove\" data-key=\"{key}\" aria-label=\"从常用移除：{title}\">移除</button>"
    );
    format!(
        "<div class=\"lp-card\" data-key=\"{key}\" data-kind=\"{}\" data-search=\"{}\">\
         <a class=\"lp-card-main\" href=\"{}\" aria-label=\"打开：{title}\">{}</a>\
         <span class=\"lp-drag-handle\" title=\"拖动排序\" aria-hidden=\"true\" hidden><svg viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">{}</svg></span>\
         <div class=\"lp-card-controls\" hidden>{controls}</div>\
         </div>",
        item.kind,
        attr(&item.search_text()),
        attr(&item.href),
        card_main(item),
        icon_svg("grip-vertical")
    )
}

fn catalog_card(item: &Item, favorite: bool) -> String {
    let title = attr(&item.title);
    let key = attr(&item.key);
    let toggle_text = if favorite {
        "移出常用"
    } else {
        "加到常用"
    };
    let pressed = if favorite { "true" } else { "false" };
    format!(
        "<div class=\"lp-card\" data-key=\"{key}\" data-kind=\"{}\" data-search=\"{}\">\
         <a class=\"lp-card-main\" href=\"{}\" aria-label=\"打开：{title}\">{}</a>\
         <div class=\"lp-card-controls\" hidden><button type=\"button\" class=\"lp-control lp-toggle\" data-act=\"toggle\" data-key=\"{key}\" data-favorite=\"{pressed}\" aria-label=\"{toggle_text}：{title}\">{toggle_text}</button></div>\
         </div>",
        item.kind,
        attr(&item.search_text()),
        attr(&item.href),
        card_main(item)
    )
}

fn embed_json(value: &Value) -> String {
    serde_json::to_string(value)
        .unwrap_or_else(|_| "null".to_owned())
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
}

/// GET /me：个人启动台。
pub(super) async fn page(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(Redirect::to("/login?next=/me"));
    };
    let sql = format!("{HUMAN_MEMBER} SELECT member_id::text FROM member");
    let member = match sqlx::query_scalar::<_, String>(&sql)
        .bind(digest(token))
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(member)) => member,
        Ok(None) => return private(Redirect::to("/login?next=/me")),
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let caps = super::shell::caps(&pool, token).await;
    let catalog = match catalog_for(&pool, token, &caps).await {
        Ok(items) => items,
        Err(_) => return private(StatusCode::SERVICE_UNAVAILABLE),
    };
    let visible: HashSet<String> = catalog.iter().map(|item| item.key.clone()).collect();
    let saved = load_saved(&pool, &member).await.ok().flatten();
    let favorite_keys: Vec<String> = match saved {
        Some(keys) => keys
            .into_iter()
            .filter(|key| visible.contains(key))
            .collect(),
        None => default_keys(&catalog),
    };
    let by_key: HashMap<&str, &Item> = catalog
        .iter()
        .map(|item| (item.key.as_str(), item))
        .collect();
    let favorites: Vec<&Item> = favorite_keys
        .iter()
        .filter_map(|key| by_key.get(key.as_str()).copied())
        .collect();
    let favorite_set: HashSet<&str> = favorites.iter().map(|item| item.key.as_str()).collect();

    let back_href = if caps.work_items {
        "/progress"
    } else {
        "/departments"
    };
    let heading = super::shell::back_title("我的", back_href, "返回主页");
    let mut content = String::from("<div class=\"lp-shell\">");
    content.push_str(&format!(
        "<div class=\"pagehead lp-head\"><div>{heading}\
         <p class=\"sub\">常用入口点开即用。</p></div></div>"
    ));
    content.push_str(&format!(
        "<div class=\"lp-toolbar\">\
         <label class=\"lp-search\" for=\"lp-search\"><svg viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">{}</svg>\
         <input id=\"lp-search\" type=\"search\" placeholder=\"搜索入口\" aria-label=\"搜索入口\" autocomplete=\"off\" spellcheck=\"false\"></label>\
         <div class=\"lp-toolbar-actions\">\
         <button type=\"button\" id=\"lp-reset\" class=\"lp-btn\" hidden>恢复默认</button>\
         <button type=\"button\" id=\"lp-edit\" class=\"lp-btn\" aria-pressed=\"false\">整理</button>\
         </div></div>\
         <div class=\"lp-status-row\" id=\"lp-status-row\" hidden><span class=\"lp-status\" id=\"lp-status\" role=\"status\" aria-live=\"polite\"></span><button type=\"button\" class=\"lp-link-btn\" id=\"lp-retry\" hidden>重试</button></div>",
        icon_svg("search")
    ));
    content.push_str(
        "<div class=\"lp-tip\" id=\"lp-tip\" hidden>拖动卡片，或用「前移」「后移」调整；在全部入口点「加到常用」或「移出常用」，改完点「完成」。</div>",
    );

    // 常用
    let mut cards = String::new();
    for (index, item) in favorites.iter().enumerate() {
        cards.push_str(&favorite_card(item, index, favorites.len()));
    }
    let fav_empty_text = if favorites.is_empty() {
        "常用里还没有入口。点「整理」，从下面的全部入口里添加。"
    } else {
        "常用里没有匹配的入口。"
    };
    let fav_empty_hidden = if favorites.is_empty() { "" } else { " hidden" };
    content.push_str(&format!(
        "<section class=\"lp-section\" aria-labelledby=\"lp-fav-title\">\
         <div class=\"lp-section-head\"><h2 id=\"lp-fav-title\">常用</h2><span class=\"lp-count\" id=\"lp-fav-count\">{}</span></div>\
         <div class=\"lp-grid\" id=\"lp-favorites\">{cards}</div>\
         <div class=\"lp-empty\" id=\"lp-fav-empty\"{fav_empty_hidden}>{fav_empty_text}</div>\
         </section>",
        favorites.len()
    ));

    // 全部入口：按 页面 / 系统 / 功能 折叠分组；搜索、筛选或整理时由脚本展开。
    let mut groups = String::new();
    for (kind, label) in [("page", "页面"), ("system", "系统"), ("feature", "功能")] {
        let items: Vec<&Item> = catalog.iter().filter(|item| item.kind == kind).collect();
        if items.is_empty() {
            continue;
        }
        let mut group_cards = String::new();
        for item in &items {
            group_cards.push_str(&catalog_card(
                item,
                favorite_set.contains(item.key.as_str()),
            ));
        }
        let group_id = format!("lp-group-{kind}");
        groups.push_str(&format!(
            "<div class=\"lp-group\" data-group=\"{kind}\">\
             <h3 class=\"lp-group-title\"><button type=\"button\" class=\"lp-group-toggle\" data-group=\"{kind}\" aria-expanded=\"false\" aria-controls=\"{group_id}\">\
             <span class=\"lp-chevron\" aria-hidden=\"true\"><svg viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">{}</svg></span>\
             <span>{label}</span> <span class=\"lp-count\">{}</span></button></h3>\
             <div class=\"lp-grid lp-catalog-grid\" id=\"{group_id}\" data-kind=\"{kind}\" hidden>{group_cards}</div>\
             </div>",
            icon_svg("chevron-down"),
            items.len()
        ));
    }
    let catalog_empty_text = if catalog.is_empty() {
        "当前账号还没有可用的页面或功能，请联系管理员开通。"
    } else {
        "没有找到匹配的入口，换个关键词或筛选试试。"
    };
    let filters = filters_html(&catalog);
    let catalog_empty_hidden = if catalog.is_empty() { "" } else { " hidden" };
    content.push_str(&format!(
        "<section class=\"lp-section lp-catalog\" aria-labelledby=\"lp-all-title\">\
         <div class=\"lp-section-head lp-catalog-head\"><h2 id=\"lp-all-title\">全部入口</h2><span class=\"lp-count\" id=\"lp-catalog-count\">{}</span>{filters}</div>\
         <div id=\"lp-catalog-groups\">{groups}</div>\
         <div class=\"lp-empty\" id=\"lp-catalog-empty\"{catalog_empty_hidden}>{catalog_empty_text}</div>\
         </section>",
        catalog.len()
    ));
    content.push_str("</div>");

    let items_json: Vec<Value> = catalog
        .iter()
        .map(|item| {
            json!({
                "key": item.key,
                "title": item.title,
                "kind": item.kind,
                "kind_label": item.kind_label(),
                "source": item.source,
                "meta": item.meta(),
                "href": item.href,
                "icon_svg": icon_svg(&item.icon),
                "search": item.search_text(),
            })
        })
        .collect();
    let state = json!({
        "favorite_keys": favorites.iter().map(|item| item.key.clone()).collect::<Vec<_>>(),
        "items": items_json,
        "csrf": csrf(token, LAYOUT_PURPOSE),
        "grip_svg": icon_svg("grip-vertical"),
    });
    content.push_str(&format!(
        "<script type=\"application/json\" id=\"lp-state\">{}</script>\
         <script src=\"/static/oams-launchpad.js?v=2\" defer></script>",
        embed_json(&state)
    ));

    let rails = super::shell::main_rails(&pool, token, "/me").await;
    private(Html(super::shell::page_caps(
        "我的",
        &rails,
        &[],
        &[],
        &content,
        &caps,
    )))
}

fn json_error(status: StatusCode, message: &str) -> Response {
    private((status, Json(json!({ "error": message }))).into_response())
}

/// POST /me/layout：保存常用顺序（`{"keys":[...]}`）或恢复默认（`{"reset":true}`）。
pub(super) async fn save_layout(
    State(pool): State<PgPool>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "登录已过期，请重新登录");
    };
    let member_sql = format!("{HUMAN_MEMBER} SELECT member_id::text FROM member");
    let member = match sqlx::query_scalar::<_, String>(&member_sql)
        .bind(digest(token))
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(member)) => member,
        Ok(None) => return json_error(StatusCode::UNAUTHORIZED, "登录已过期，请重新登录"),
        Err(_) => return json_error(StatusCode::SERVICE_UNAVAILABLE, "暂时无法保存，请稍后重试"),
    };
    let expected = csrf(token, LAYOUT_PURPOSE);
    let provided = headers
        .get("x-csrf-token")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    if !bool::from(expected.as_bytes().ct_eq(provided.as_bytes())) {
        return json_error(StatusCode::FORBIDDEN, "请求已失效，请刷新页面后再试");
    }
    let input: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => return json_error(StatusCode::BAD_REQUEST, "请求内容不是有效的布局数据"),
    };
    let caps = super::shell::caps(&pool, token).await;
    let catalog = match catalog_for(&pool, token, &caps).await {
        Ok(items) => items,
        Err(_) => return json_error(StatusCode::SERVICE_UNAVAILABLE, "暂时无法保存，请稍后重试"),
    };
    if input.get("reset").and_then(Value::as_bool) == Some(true) {
        if sqlx::query("DELETE FROM oams.member_launchpad_layouts WHERE member_id = $1::text::uuid")
            .bind(&member)
            .execute(&pool)
            .await
            .is_err()
        {
            return json_error(StatusCode::SERVICE_UNAVAILABLE, "暂时无法保存，请稍后重试");
        }
        return private(Json(
            json!({ "ok": true, "reset": true, "keys": default_keys(&catalog) }),
        ));
    }
    let Some(array) = input.get("keys").and_then(Value::as_array) else {
        return json_error(StatusCode::BAD_REQUEST, "缺少常用入口顺序");
    };
    if array.len() > MAX_FAVORITES {
        return json_error(StatusCode::BAD_REQUEST, "常用入口数量超出上限");
    }
    let mut incoming: Vec<String> = Vec::new();
    for value in array {
        let Some(key) = value.as_str() else {
            return json_error(StatusCode::BAD_REQUEST, "常用入口格式不正确");
        };
        if key.is_empty()
            || key.len() > 200
            || key.contains('\0')
            || incoming.iter().any(|seen| seen == key)
        {
            return json_error(StatusCode::BAD_REQUEST, "常用入口格式不正确");
        }
        incoming.push(key.to_owned());
    }
    let visible: HashSet<String> = catalog.iter().map(|item| item.key.clone()).collect();
    if incoming.iter().any(|key| !visible.contains(key)) {
        return json_error(StatusCode::CONFLICT, "入口清单有变化，请刷新页面后再试");
    }
    let old = match load_saved(&pool, &member).await {
        Ok(value) => value,
        Err(_) => return json_error(StatusCode::SERVICE_UNAVAILABLE, "暂时无法保存，请稍后重试"),
    };
    let merged = match old {
        Some(old) => merge_layout(&old, &incoming, &visible),
        None => incoming.clone(),
    };
    let Ok(encoded) = serde_json::to_string(&merged) else {
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "暂时无法保存，请稍后重试",
        );
    };
    let saved = sqlx::query(
        "INSERT INTO oams.member_launchpad_layouts (member_id, favorite_keys, updated_at)
         VALUES ($1::text::uuid, $2::jsonb, now())
         ON CONFLICT (member_id) DO UPDATE
         SET favorite_keys = EXCLUDED.favorite_keys, updated_at = now()",
    )
    .bind(&member)
    .bind(encoded)
    .execute(&pool)
    .await;
    if saved.is_err() {
        return json_error(StatusCode::SERVICE_UNAVAILABLE, "暂时无法保存，请稍后重试");
    }
    private(Json(json!({ "ok": true, "keys": incoming })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(key: &str, kind: &'static str, own: bool) -> Item {
        Item {
            key: key.to_owned(),
            title: key.to_owned(),
            kind,
            source: String::new(),
            href: "/x".to_owned(),
            icon: "files".to_owned(),
            rank: 0,
            own,
        }
    }

    #[test]
    fn preset_icons_cover_common_systems_and_pages() {
        assert_eq!(
            preset_icon("system", "账号中心 account-center", None),
            "user-round"
        );
        assert_eq!(preset_icon("system", "演示留言板", None), "layout-grid");
        assert_eq!(preset_icon("page", "报销制度", Some("files")), "wallet");
        assert_eq!(
            preset_icon("page", "质检周报", Some("files")),
            "badge-check"
        );
        assert_eq!(
            preset_icon("page", "部门周会纪要", Some("monitor")),
            "calendar-days"
        );
        assert_eq!(preset_icon("page", "未命中词", Some("factory")), "factory");
        assert_eq!(
            preset_icon("page", "未知部门图标", Some("not-an-icon")),
            "not-an-icon"
        );
        assert!(valid_icon_key("layout-grid") && valid_icon_key("book-open"));
        assert!(!valid_icon_key("not-an-icon"));
    }

    #[test]
    fn feature_visibility_follows_caps() {
        let member = Caps {
            display_name: "员工".to_owned(),
            ..Caps::default()
        };
        assert!(feature_visible("fn:announcements", &member));
        assert!(feature_visible("fn:collab", &member));
        assert!(!feature_visible("fn:overview", &member));
        assert!(!feature_visible("fn:members", &member));
        assert!(!feature_visible("fn:systems", &member));
        let admin = Caps {
            display_name: "管理员".to_owned(),
            company: true,
            work_items: true,
            review: true,
            members: true,
            org_units: true,
            positions: true,
            identity: true,
            audit: true,
            ..Caps::default()
        };
        assert!(feature_visible("fn:overview", &admin));
        assert!(feature_visible("fn:systems", &admin));
        assert!(feature_visible("fn:org", &admin));
        let positions_only = Caps {
            display_name: "岗位查看".to_owned(),
            positions: true,
            ..Caps::default()
        };
        assert!(feature_visible("fn:positions", &positions_only));
        assert!(!feature_visible("fn:org", &positions_only));
    }

    #[test]
    fn default_favorites_are_two_own_pages_then_five_features_then_fill() {
        let catalog = vec![
            item("page:1:p1", "page", true),
            item("page:1:p2", "page", true),
            item("page:1:p3", "page", true),
            item("sys:1", "system", false),
            item("fn:a", "feature", false),
            item("fn:b", "feature", false),
            item("fn:c", "feature", false),
            item("fn:d", "feature", false),
            item("fn:e", "feature", false),
            item("fn:f", "feature", false),
        ];
        let keys = default_keys(&catalog);
        assert_eq!(
            keys,
            vec![
                "page:1:p1",
                "page:1:p2",
                "fn:a",
                "fn:b",
                "fn:c",
                "fn:d",
                "fn:e",
                "page:1:p3"
            ]
        );
        assert_eq!(keys.len(), 8);
    }

    #[test]
    fn merge_layout_keeps_hidden_keys_in_their_slots() {
        let old: Vec<String> = ["a", "hidden", "b", "c"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let visible: HashSet<String> = ["a", "b", "c"].iter().map(|s| s.to_string()).collect();
        let incoming: Vec<String> = ["c", "a", "b"].iter().map(|s| s.to_string()).collect();
        assert_eq!(
            merge_layout(&old, &incoming, &visible),
            vec!["c", "hidden", "a", "b"]
        );
        // 移除了一个可见项，失权项仍留在原槽位；新增项补在末尾。
        let incoming: Vec<String> = ["b", "a", "new"].iter().map(|s| s.to_string()).collect();
        let visible2: HashSet<String> = ["a", "b", "c", "new"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            merge_layout(&old, &incoming, &visible2),
            vec!["b", "hidden", "a", "new"]
        );
        // 若另一项也失权，保留原位，新增项补在末尾。
        let visible3: HashSet<String> = ["a", "b", "new"].iter().map(|s| s.to_string()).collect();
        assert_eq!(
            merge_layout(&old, &incoming, &visible3),
            vec!["b", "hidden", "a", "c", "new"]
        );
    }

    #[test]
    fn keys_parse_dedupes_and_rejects_non_arrays() {
        assert_eq!(
            parse_keys(r#"["a","a","b"]"#),
            Some(vec!["a".to_owned(), "b".to_owned()])
        );
        assert_eq!(parse_keys(r#"{"a":1}"#), None);
        assert_eq!(parse_keys(r#"["a",1]"#), None);
    }

    #[test]
    fn cards_escape_text_and_keep_accessibility_labels() {
        let mut tricky = item("page:1:p\"<", "page", false);
        tricky.title = "<b>制度</b> & \"x\"".to_owned();
        tricky.source = "部门 <A>".to_owned();
        tricky.href = "/departments/1/2".to_owned();
        let html = favorite_card(&tricky, 0, 2);
        assert!(html.contains("data-key=\"page:1:p&quot;&lt;\""));
        assert!(html.contains("aria-label=\"打开：&lt;b&gt;制度&lt;/b&gt; &amp; &quot;x&quot;\""));
        assert!(html.contains("aria-label=\"前移：&lt;b&gt;制度&lt;/b&gt; &amp; &quot;x&quot;\""));
        assert!(html.contains(" disabled>前移</button>"));
        assert!(!html.contains(" disabled>后移</button>"));
        assert!(html.contains("aria-label=\"从常用移除"));
        let catalog = catalog_card(&tricky, false);
        assert!(catalog.contains("aria-label=\"加到常用："));
        assert!(catalog.contains("加到常用</button>"));
        let catalog_fav = catalog_card(&tricky, true);
        assert!(catalog_fav.contains("移出常用</button>"));
        assert!(catalog_fav.contains("data-favorite=\"true\""));
    }

    #[test]
    fn cards_keep_only_title_and_meaningful_source() {
        let mut feature = item("fn:overview", "feature", false);
        feature.title = "公司总览".to_owned();
        let rendered = favorite_card(&feature, 0, 1);
        assert!(rendered.contains("lp-card-title\">公司总览</span>"));
        assert!(!rendered.contains("lp-card-meta"));
        assert!(!rendered.contains("lp-card-tag"));
        assert!(!rendered.contains("OAMS 功能"));

        let mut page = item("page:1:p1", "page", false);
        page.source = "IT部门".to_owned();
        let rendered = catalog_card(&page, false);
        assert!(rendered.contains("lp-card-meta\">IT部门</span>"));
        assert!(!rendered.contains("lp-card-tag"));
    }

    #[test]
    fn filters_skip_empty_kinds_and_single_kind_lists() {
        let feature = item("fn:a", "feature", false);
        let page = item("page:1:p1", "page", false);
        let system = item("page:1:s1", "system", false);
        assert!(filters_html(&[]).is_empty());
        assert!(filters_html(std::slice::from_ref(&feature)).is_empty());
        let mixed = filters_html(&[page.clone(), feature.clone()]);
        assert!(mixed.contains("data-filter=\"all\""));
        assert!(mixed.contains("data-filter=\"page\""));
        assert!(mixed.contains("data-filter=\"feature\""));
        assert!(!mixed.contains("data-filter=\"system\""));
        let all = filters_html(&[page, feature, system]);
        assert!(all.contains("data-filter=\"system\""));
    }

    #[test]
    fn embedded_state_escapes_script_breaking_characters() {
        let encoded = embed_json(&json!({"title": "</script><script>alert(1)</script>"}));
        assert!(!encoded.contains("</script>"));
        assert!(encoded.contains("\\u003c/script\\u003e"));
        let parsed: Value = serde_json::from_str(&encoded).expect("still valid json");
        assert_eq!(parsed["title"], "</script><script>alert(1)</script>");
    }
}
