//! 网页外壳：顶栏（浮动胶囊）、底栏开始面板与三级页签、账号菜单。
//!
//! 结构与 Python 的 base.html 一致：顶栏只放一级栏目，开始面板里是当前栏目下的
//! 二级项，底栏那排是当前二级项底下固定的三级页面；浮层交给 wh-popover.js。

use super::pages::{GRANT_CONTEXT, HUMAN_MEMBER, escape_text};
use super::session::digest;
use sqlx::PgPool;

/// 当前会话能看到哪些栏目。导航用它过滤；权限本身仍由每个页面自己校验。
#[derive(Clone, Default)]
pub struct Caps {
    pub reports: bool,
    pub review: bool,
    pub company: bool,
    pub members: bool,
    pub org: bool,
    pub grants: bool,
    pub identity: bool,
    pub audit: bool,
    pub work_items: bool,
    pub display_name: String,
    pub position_title: String,
}

impl Caps {
    pub fn admin(&self) -> bool {
        self.company || self.members || self.org || self.grants || self.identity || self.audit
    }

    /// 是否至少有一项可见权限；用来区分「还没有被授权」和「有权限但暂时没有页面」。
    pub fn has_access(&self) -> bool {
        self.reports || self.review || self.work_items || self.admin()
    }

    fn allows(&self, label: &str) -> bool {
        match label {
            "公司总览" => self.work_items,
            "工作项管理" => self.work_items,
            "部门页面" => self.reports,
            "汇报汇总" => self.work_items,
            "待审核" | "页面设置" | "最近决定" | "页面审核" => self.review,
            "成员与权限" => self.members || self.grants,
            "组织架构" => self.org,
            "登录与身份" | "组织同步" => self.identity,
            "审计" => self.audit,
            "系统托管" => self.company,
            "连接 AI" => false,
            "公告管理" => self.company,
            _ => true,
        }
    }
}

/// 读取一次授权，算成导航开关。取不到会话时返回空能力（只剩公开页）。
pub async fn caps(pool: &PgPool, token: &str) -> Caps {
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
SELECT jsonb_build_object(
  'company', EXISTS (SELECT 1 FROM company_admin),
  'name', wm.display_name,
  'role', COALESCE((
      SELECT p.title FROM oams.position_assignments a
      JOIN oams.positions p USING (position_id)
      WHERE a.member_id = m.member_id AND a.status IN ('active', 'scheduled')
        AND a.starts_at <= now() AND (a.ends_at IS NULL OR now() < a.ends_at)
      ORDER BY (a.status = 'active') DESC, a.starts_at DESC LIMIT 1
  ), wm.display_name),
  'grants', COALESCE((SELECT jsonb_agg(jsonb_build_array(resource, action))
     FROM grants WHERE effect = 'allow'
       AND NOT EXISTS (SELECT 1 FROM grants d WHERE d.effect = 'deny')), '[]')
)::text
FROM member m JOIN oams.workforce_members wm USING (member_id)"
    );
    let Ok(Some(body)) = sqlx::query_scalar::<_, String>(&sql)
        .bind(digest(token))
        .fetch_optional(pool)
        .await
    else {
        return Caps::default();
    };
    let value: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
    let company = value["company"].as_bool().unwrap_or(false);
    let granted: Vec<(String, String)> =
        serde_json::from_value(value["grants"].clone()).unwrap_or_default();
    let can = |resource: &str, action: &str| {
        company
            || granted
                .iter()
                .any(|(res, act)| res == resource && (act == action || act == "manage"))
    };
    Caps {
        reports: can("workforce.reports", "read"),
        review: can("workforce.interfaces", "review"),
        company,
        members: can("workforce.members", "read") || can("workforce.members", "manage"),
        org: can("workforce.org_units", "manage")
            || can("workforce.positions", "read")
            || can("workforce.positions", "manage"),
        grants: can("workforce.grants", "manage"),
        identity: can("workforce.identity", "manage"),
        audit: can("workforce.audit", "read"),
        work_items: can("workforce.work_items", "read"),
        display_name: value["name"].as_str().unwrap_or("").to_owned(),
        position_title: value["role"].as_str().unwrap_or("").to_owned(),
    }
}

/// 顶栏一级栏目 `(href, 文本, 归属前缀)`。
const NAV_SECTIONS: [(&str, &str, &str); 4] = [
    ("/progress", "主页", "/progress"),
    ("/board", "汇报中心", "/board"),
    ("/reviews", "页面管理", "/reviews"),
    ("/settings", "设置", "/settings"),
];

/// 左栏图标：与 Python 的 `_rail_icons.html` 同一份 Lucide 线条。
pub fn icon_svg(key: &str) -> &'static str {
    rail_icon(key)
}

fn rail_icon(key: &str) -> &'static str {
    match key {
        "files" => {
            "<path d=\"M20 7h-3a2 2 0 0 1-2-2V2\" /><path d=\"M9 18a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h7l4 4v10a2 2 0 0 1-2 2Z\" /><path d=\"M3 7.6v12.8A1.6 1.6 0 0 0 4.6 22h9.8\" />"
        }
        "gauge" => "<path d=\"m12 14 4-4\" /><path d=\"M3.34 19a10 10 0 1 1 17.32 0\" />",
        "clipboard-list" => {
            "<rect width=\"8\" height=\"4\" x=\"8\" y=\"2\" rx=\"1\" ry=\"1\" /><path d=\"M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2\" /><path d=\"M12 11h4\" /><path d=\"M12 16h4\" /><path d=\"M8 11h.01\" /><path d=\"M8 16h.01\" />"
        }
        "clipboard-check" => {
            "<rect width=\"8\" height=\"4\" x=\"8\" y=\"2\" rx=\"1\" ry=\"1\" /><path d=\"M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2\" /><path d=\"m9 14 2 2 4-4\" />"
        }
        "monitor" => {
            "<rect width=\"20\" height=\"14\" x=\"2\" y=\"3\" rx=\"2\" /><line x1=\"8\" x2=\"16\" y1=\"21\" y2=\"21\" /><line x1=\"12\" x2=\"12\" y1=\"17\" y2=\"21\" />"
        }
        "users" => {
            "<path d=\"M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2\" /><circle cx=\"9\" cy=\"7\" r=\"4\" /><path d=\"M22 21v-2a4 4 0 0 0-3-3.87\" /><path d=\"M16 3.13a4 4 0 0 1 0 7.75\" />"
        }
        "user-round" => "<circle cx=\"12\" cy=\"8\" r=\"5\" /><path d=\"M20 21a8 8 0 0 0-16 0\" />",
        "briefcase" => {
            "<path d=\"M16 20V4a2 2 0 0 0-2-2h-4a2 2 0 0 0-2 2v16\" /><rect width=\"20\" height=\"14\" x=\"2\" y=\"6\" rx=\"2\" />"
        }
        "history" => {
            "<path d=\"M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8\" /><path d=\"M3 3v5h5\" /><path d=\"M12 7v5l4 2\" />"
        }
        "sliders-horizontal" => {
            "<line x1=\"21\" x2=\"14\" y1=\"4\" y2=\"4\" /><line x1=\"10\" x2=\"3\" y1=\"4\" y2=\"4\" /><line x1=\"21\" x2=\"12\" y1=\"12\" y2=\"12\" /><line x1=\"8\" x2=\"3\" y1=\"12\" y2=\"12\" /><line x1=\"21\" x2=\"16\" y1=\"20\" y2=\"20\" /><line x1=\"12\" x2=\"3\" y1=\"20\" y2=\"20\" /><line x1=\"14\" x2=\"14\" y1=\"2\" y2=\"6\" /><line x1=\"8\" x2=\"8\" y1=\"10\" y2=\"14\" /><line x1=\"16\" x2=\"16\" y1=\"18\" y2=\"22\" />"
        }
        "refresh-cw" => {
            "<path d=\"M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8\" /><path d=\"M21 3v5h-5\" /><path d=\"M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16\" /><path d=\"M8 16H3v5\" />"
        }
        "megaphone" => {
            "<path d=\"m3 11 18-5v12L3 14v-3z\" /><path d=\"M11.6 16.8a3 3 0 1 1-5.8-1.6\" />"
        }
        "server" => {
            "<rect width=\"20\" height=\"8\" x=\"2\" y=\"2\" rx=\"2\" ry=\"2\" /><rect width=\"20\" height=\"8\" x=\"2\" y=\"14\" rx=\"2\" ry=\"2\" /><line x1=\"6\" x2=\"6.01\" y1=\"6\" y2=\"6\" /><line x1=\"6\" x2=\"6.01\" y1=\"18\" y2=\"18\" />"
        }
        "shield-check" => {
            "<path d=\"M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z\" /><path d=\"m9 12 2 2 4-4\" />"
        }
        "list-checks" => {
            "<path d=\"m3 17 2 2 4-4\" /><path d=\"m3 7 2 2 4-4\" /><path d=\"M13 6h8\" /><path d=\"M13 12h8\" /><path d=\"M13 18h8\" />"
        }
        "wallet" => {
            "<path d=\"M19 7V4a1 1 0 0 0-1-1H5a2 2 0 0 0 0 4h15a1 1 0 0 1 1 1v4h-3a2 2 0 0 0 0 4h3a1 1 0 0 0 1-1v-2a1 1 0 0 0-1-1\" /><path d=\"M3 5v14a2 2 0 0 0 2 2h15a1 1 0 0 0 1-1v-4\" />"
        }
        _ => "<rect x=\"3\" y=\"3\" width=\"18\" height=\"18\" rx=\"2\" />",
    }
}

/// 当前一级栏目下的二级导航。
///
/// 与 Python `_shell_rail` 同一份口径：左栏只放「点开这一栏就能直接看到的那几屏」，
/// 别的栏目一项都不出。以前这里把全站十三项塞给每一页，点开「开始」像拿到一张
/// 站点地图，不是当前栏目的侧栏（见 docs/design/app-shell.md）。
pub fn rails(current: &str) -> Vec<(String, String, bool)> {
    let head = current.trim_matches('/').split('/').next().unwrap_or("");
    let items: &[(&str, &str, &str)] = match head {
        "departments" | "progress" | "reports" => &[
            ("/progress", "公司总览", "gauge"),
            ("/departments", "部门页面", "files"),
            ("/progress/work-items", "工作项管理", "list-checks"),
        ],
        "board" | "interfaces" => &[
            ("/board", "汇报汇总", "clipboard-list"),
            ("/departments", "部门页面", "files"),
        ],
        "reviews" => &[
            ("/reviews", "待审核", "clipboard-check"),
            ("/reviews/settings", "页面设置", "sliders-horizontal"),
            ("/reviews/decided", "最近决定", "history"),
        ],
        "activities" => &[("/activities", "活动", "megaphone")],
        "collab" => &[("/collab", "协作室", "megaphone")],
        "settings" | "admin" | "setup" | "apps" | "systems" | "system" => &[
            // 成员、邀请和权限合并成一个入口；组织架构管部门和岗位；登录、同步、审计各自独立。
            ("/admin/members", "成员与权限", "users"),
            ("/setup", "组织架构", "briefcase"),
            ("/settings/identity", "登录与身份", "user-round"),
            ("/settings/org-sync", "组织同步", "refresh-cw"),
            ("/admin/audit", "审计", "history"),
            ("/apps", "连接 AI", "monitor"),
            ("/systems", "系统托管", "server"),
            ("/settings/announcements", "公告管理", "megaphone"),
            ("/settings/external", "外部数据源", "database"),
        ],
        _ => &[],
    };
    items
        .iter()
        .map(|(href, label, icon)| {
            // /settings 只认自己：/settings/help 是另一项，不能被父项抢走高亮。
            let on = if *label == "成员与权限" {
                current.starts_with("/admin/members")
                    || current.starts_with("/admin/invitations")
                    || current.starts_with("/admin/grants")
            } else if *label == "组织架构" {
                current == "/setup" || current.starts_with("/admin/positions")
            } else if *href == "/progress" {
                current == "/progress"
            } else if *href == "/reviews" {
                current == "/reviews"
            } else if *href == "/reviews/settings" {
                current.starts_with("/reviews/settings")
            } else if *href == "/reviews/decided" {
                current.starts_with("/reviews/decided")
            } else if *href == "/departments" {
                current.starts_with("/departments")
            } else if *href == "/progress/work-items" {
                current == "/progress/work-items"
            } else if *href == "/settings" {
                current == "/settings"
            } else {
                current == *href || current.starts_with(&format!("{href}/"))
            };
            (format!("{href}|{icon}"), label.to_string(), on)
        })
        .collect()
}

/// 主页这一栏的侧栏：部门列成二级项，而不是一项「部门页面」。
///
/// 点一个部门就进它的第一张页面；这张部门页的页面在底栏，是三级项。
/// 其他栏目照旧用静态导航。
pub async fn main_rails(pool: &PgPool, token: &str, current: &str) -> Vec<(String, String, bool)> {
    let mut items = rails(current);
    let head = current.trim_matches('/').split('/').next().unwrap_or("");
    if !matches!(
        head,
        "departments" | "progress" | "reports" | "board" | "interfaces"
    ) {
        return items;
    }
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
         SELECT COALESCE(jsonb_agg(jsonb_build_array(
             o.org_unit_id::text, o.name, COALESCE(o.icon_key, 'files')) ORDER BY o.name), '[]')::text
         FROM oams.org_units o CROSS JOIN member m
         WHERE o.status = 'active' AND (
           (EXISTS (SELECT 1 FROM report_writer)
            AND (EXISTS (SELECT 1 FROM company_admin)
                 OR o.org_unit_id IN (SELECT org_unit_id FROM department_scope)))
           OR EXISTS (
             SELECT 1 FROM oams.interfaces i
             CROSS JOIN LATERAL oams.member_page_access(m.member_id, i.org_unit_id, i.slug) pa
             WHERE i.org_unit_id = o.org_unit_id AND i.status = 'active' AND pa.can_read
           )
         )"
    );
    let departments = sqlx::query_scalar::<_, String>(&sql)
        .bind(digest(token))
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .and_then(|body| serde_json::from_str::<Vec<(String, String, String)>>(&body).ok())
        .unwrap_or_default();
    if departments.is_empty() {
        return items;
    }
    items.retain(|(href, _, _)| !href.starts_with("/departments|"));
    let at = items
        .iter()
        .position(|(href, _, _)| href.starts_with("/progress|"))
        .map(|index| index + 1)
        .unwrap_or(0);
    for (offset, (id, name, icon)) in departments.into_iter().enumerate() {
        let on = current.starts_with(&format!("/departments/{id}"));
        items.insert(at + offset, (format!("/departments/{id}|{icon}"), name, on));
    }
    items
}

/// 成员能进的第一个部门，用于 /departments 的入口重定向。
pub async fn first_department(pool: &PgPool, token: &str) -> Option<String> {
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
         SELECT o.org_unit_id::text FROM oams.org_units o CROSS JOIN member m
         WHERE o.status = 'active' AND (
           EXISTS (
             SELECT 1 FROM oams.interfaces i
             CROSS JOIN LATERAL oams.member_page_access(m.member_id, i.org_unit_id, i.slug) pa
             WHERE i.org_unit_id = o.org_unit_id AND i.status = 'active' AND pa.can_read
           )
           OR (EXISTS (SELECT 1 FROM report_writer)
               AND (EXISTS (SELECT 1 FROM company_admin)
                    OR o.org_unit_id IN (SELECT org_unit_id FROM department_scope)))
         )
         ORDER BY EXISTS (
           SELECT 1 FROM oams.interfaces i
           CROSS JOIN LATERAL oams.member_page_access(m.member_id, i.org_unit_id, i.slug) pa
           WHERE i.org_unit_id = o.org_unit_id AND i.status = 'active' AND pa.can_read
         ) DESC, o.name
         LIMIT 1"
    );
    sqlx::query_scalar::<_, String>(&sql)
        .bind(digest(token))
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
}

/// 一个部门里第一个能打开的页面：先发布页，再自己的草稿/送审页，最后回新建页。
pub async fn first_department_path(pool: &PgPool, token: &str, org: &str) -> Option<String> {
    let sql = format!(
        "{HUMAN_MEMBER}{GRANT_CONTEXT}
         SELECT i.interface_id::text, i.status,
                (i.status = 'active' OR i.created_by IS NULL OR i.created_by = m.member_id) AS mine
         FROM oams.interfaces i CROSS JOIN member m
         CROSS JOIN LATERAL oams.member_page_access(m.member_id, i.org_unit_id, i.slug) pa
         WHERE i.org_unit_id = $2::text::uuid AND (
           (i.status = 'active' AND pa.can_read)
           OR (i.status IN ('draft', 'pending')
               AND (i.created_by IS NULL OR i.created_by = m.member_id)
               AND EXISTS (SELECT 1 FROM report_writer)
               AND (EXISTS (SELECT 1 FROM company_admin)
                    OR i.org_unit_id IN (SELECT org_unit_id FROM department_scope)))
         )
         ORDER BY (i.status = 'active') DESC, i.name
         LIMIT 1"
    );
    let row = sqlx::query_as::<_, (String, String, bool)>(&sql)
        .bind(digest(token))
        .bind(org)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()?;
    let (id, status, mine) = row;
    if !mine {
        return None;
    }
    Some(if status == "active" {
        format!("/departments/{org}/{id}")
    } else {
        format!("/departments/{org}/{id}/draft")
    })
}

/// 组织架构下的三级页：部门与岗位是一件事的两个视图。
pub fn org_tabs(current: &str) -> Vec<(String, String, bool)> {
    [("/setup", "部门"), ("/admin/positions", "岗位")]
        .iter()
        .map(|(href, label)| ((*href).to_owned(), (*label).to_owned(), current == *href))
        .collect()
}

/// 当前账号的首页：有公司总览权限进主页，其次页面管理、设置，其余进部门页面。
/// 顶栏品牌链接、根地址 `/` 与登录后的默认落点共用这一份口径。
pub fn home_path(caps: &Caps) -> &'static str {
    if caps.work_items {
        "/progress"
    } else if caps.review {
        "/reviews"
    } else if caps.admin() {
        "/settings"
    } else {
        "/departments"
    }
}

fn topbar(current: &str, caps: &Caps) -> String {
    let home = home_path(caps);
    let mut links = String::new();
    for (href, label, prefix) in NAV_SECTIONS.iter() {
        // 主页与汇报中心都读工作项；普通成员没有工作项权限时，主页落到部门页面。
        let has_session = !caps.display_name.is_empty();
        let visible = match *href {
            "/progress" => caps.work_items || has_session,
            "/board" => caps.work_items,
            "/reviews" => caps.review,
            "/settings" => caps.admin(),
            _ => true,
        };
        if !visible {
            continue;
        }
        let target = if *href == "/progress" && !caps.work_items {
            "/departments"
        } else {
            *href
        };
        let on = if *prefix == "/settings" {
            current.starts_with("/settings")
                || current.starts_with("/admin")
                || current.starts_with("/setup")
                || current.starts_with("/systems")
                || current.starts_with("/system/update")
                || current == "/apps"
        } else if *prefix == "/progress" {
            // 部门页面和公司总览、工作项管理同属「主页」这一栏的二级项。
            current.starts_with("/progress")
                || current.starts_with("/reports")
                || current.starts_with("/departments")
        } else {
            current.starts_with(*prefix)
        };
        let class = if on { " class=\"on\"" } else { "" };
        let icon = if *href == "/progress" {
            "<svg width=\"16\" height=\"16\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\"><path d=\"M3 10.5 12 3l9 7.5\"/><path d=\"M5.5 9.5V20h13V9.5\"/></svg>"
        } else {
            ""
        };
        links.push_str(&format!("<a href=\"{target}\"{class}>{icon}{label}</a>"));
    }
    let role = escape_text(&caps.position_title);
    let initial = caps
        .display_name
        .chars()
        .next()
        .map(|ch| ch.to_string())
        .filter(|ch| !ch.trim().is_empty())
        .unwrap_or_else(|| "O".to_owned());
    format!(
        "<header class=\"topbar\" id=\"topbar\"><span class=\"bar-glass\" aria-hidden=\"true\"></span><a class=\"brand\" href=\"{home}\" aria-label=\"OAMS 首页\"><img src=\"/static/brand/logo.png\" alt=\"\" height=\"30\"><span class=\"wordmark\">OAMS</span></a><nav class=\"bar-nav\" aria-label=\"主导航\">{links}</nav><div class=\"who\"><span class=\"who-role\">{role}</span><span class=\"account\"><button type=\"button\" class=\"avatar\" id=\"account\" data-wh-popover aria-controls=\"account-menu\" aria-expanded=\"false\" aria-haspopup=\"menu\" aria-label=\"账号菜单\" title=\"账号菜单\">{}</button></span></div></header>",
        escape_text(&initial)
    )
}

fn start_panel(rails: &[(String, String, bool)]) -> String {
    let mut items = String::new();
    for (href, label, on) in rails {
        let class = if *on { "start-item on" } else { "start-item" };
        let current = if *on { " aria-current=\"page\"" } else { "" };
        let (path, icon) = href.split_once('|').unwrap_or((href.as_str(), "files"));
        items.push_str(&format!(
            "<a class=\"{class}\" href=\"{}\"{current}><svg class=\"rail-ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.6\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\" focusable=\"false\">{}</svg><span class=\"start-label\">{}</span></a>",
            escape_text(path),
            rail_icon(icon),
            escape_text(label)
        ));
    }
    // 展开/收起：这一列最底下的一颗，和导航胶囊同一个位置语言。
    let dock = if rails.is_empty() {
        ""
    } else {
        "<button type=\"button\" class=\"rail-toggle\" id=\"rail-toggle\" aria-controls=\"start-panel\" aria-expanded=\"false\" aria-label=\"展开侧栏\"><svg viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.8\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\" focusable=\"false\"><rect x=\"3.5\" y=\"4.5\" width=\"17\" height=\"15\" rx=\"2.5\"></rect><path d=\"M9 4.5v15\"></path><g class=\"ico-expand\"><path d=\"M13.5 9.5 16 12l-2.5 2.5\"></path></g><g class=\"ico-collapse\"><path d=\"M16 9.5 13.5 12 16 14.5\"></path></g></svg><span class=\"rail-toggle-label\">展开侧栏</span></button>"
    };
    format!(
        "<nav class=\"start-panel\" id=\"start-panel\" aria-label=\"开始\" hidden>{items}{dock}</nav>"
    )
}

fn statusbar(
    current: &str,
    rails: &[(String, String, bool)],
    tabs: &[(String, String, bool)],
    actions: &[(String, String)],
) -> String {
    let start = format!(
        "<button type=\"button\" class=\"start-btn\" id=\"start-btn\" aria-controls=\"start-panel\" aria-expanded=\"false\" aria-haspopup=\"true\" aria-label=\"开始\" title=\"开始\"{}><svg viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.6\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\" focusable=\"false\"><rect x=\"4\" y=\"4\" width=\"7\" height=\"7\" rx=\"1.6\"></rect><rect x=\"13\" y=\"4\" width=\"7\" height=\"7\" rx=\"1.6\"></rect><rect x=\"4\" y=\"13\" width=\"7\" height=\"7\" rx=\"1.6\"></rect><rect x=\"13\" y=\"13\" width=\"7\" height=\"7\" rx=\"1.6\"></rect></svg></button>",
        if rails.is_empty() { " hidden" } else { "" }
    );
    let mut tab_links = String::new();
    for (href, label, on) in tabs {
        let class = if *on {
            "statusbar-tab on"
        } else {
            "statusbar-tab"
        };
        let current = if *on { " aria-current=\"page\"" } else { "" };
        tab_links.push_str(&format!(
            "<a class=\"{class}\" href=\"{}\"{current}><span class=\"label\">{}</span></a>",
            escape_text(href),
            escape_text(label)
        ));
    }
    let mut tail = String::new();
    if !actions.is_empty() {
        let mut links = String::new();
        for (href, label) in actions {
            links.push_str(&format!(
                "<a class=\"statusbar-action\" href=\"{}\">{}</a>",
                escape_text(href),
                escape_text(label)
            ));
        }
        tail = format!(
            "<span class=\"statusbar-sep\" aria-hidden=\"true\"></span><div class=\"statusbar-actions\">{links}</div>"
        );
    }
    // 底栏右侧只有花名册一颗（「使用文档」在账号菜单里，不占底栏）。
    let roster_on = if current.starts_with("/roster") {
        " on"
    } else {
        ""
    };
    let roster_current = if current.starts_with("/roster") {
        " aria-current=\"page\""
    } else {
        ""
    };
    // 公告和更新提示也是全站入口，和花名册同一列；公告点开是弹窗，不跳整页。
    let announce_on = if current.starts_with("/announcements")
        || current.starts_with("/settings/announcements")
    {
        " on"
    } else {
        ""
    };
    format!(
        "<div class=\"statusbar\" id=\"statusbar\">{start}<div class=\"statusbar-tabs\" id=\"statusbar-tabs\" aria-label=\"本栏目的页面\">{tab_links}</div>{tail}<div class=\"statusbar-right\"><span class=\"statusbar-version\" title=\"当前版本\">v{version}</span><span class=\"statusbar-slot\" id=\"update-slot\"></span><button type=\"button\" class=\"statusbar-roster{announce_on}\" id=\"announce-entry\" title=\"更新公告\" aria-label=\"更新公告\" aria-haspopup=\"dialog\" aria-controls=\"announce-panel\" aria-expanded=\"false\"><svg class=\"roster-ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\"><path d=\"M18 8A6 6 0 0 0 6 8c0 7-3 9-3 9h18s-3-2-3-9\"></path><path d=\"M13.73 21a2 2 0 0 1-3.46 0\"></path></svg><span class=\"label\">公告</span><span class=\"statusbar-dot\" id=\"announce-dot\" hidden></span></button><a class=\"statusbar-roster{roster_on}\" id=\"roster-entry\" href=\"/roster\" title=\"花名册\" aria-label=\"花名册\"{roster_current}><svg class=\"roster-ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\"><path d=\"M15 13a3 3 0 1 0-6 0\"></path><path d=\"M4 19.5v-15A2.5 2.5 0 0 1 6.5 2H19a1 1 0 0 1 1 1v18a1 1 0 0 1-1 1H6.5a1 1 0 0 1 0-5H20\"></path></svg><span class=\"label\">花名册</span></a></div></div><div class=\"wh-popover announce-panel\" id=\"announce-panel\" role=\"dialog\" aria-label=\"更新公告\" hidden></div><dialog class=\"update-dialog\" id=\"update-dialog\" aria-label=\"版本更新\"><div id=\"update-dialog-body\"></div></dialog>",
        version = escape_text(super::release::VERSION)
    )
}

fn account_menu(caps: &Caps) -> String {
    let head = if caps.display_name.is_empty() {
        String::new()
    } else {
        format!(
            "<div class=\"menu-head\"><div class=\"menu-name\">{}</div><div class=\"menu-role\">{}</div></div>",
            escape_text(&caps.display_name),
            escape_text(&caps.position_title)
        )
    };
    format!(
        "<div class=\"wh-popover account-menu\" id=\"account-menu\" role=\"menu\" aria-label=\"账号\" hidden>{head}<a class=\"menu-item\" role=\"menuitem\" href=\"/account/password\">修改密码</a><a class=\"menu-item\" role=\"menuitem\" href=\"/apps\">连接 AI</a><a class=\"menu-item\" role=\"menuitem\" href=\"/settings/help\">使用文档</a><form method=\"post\" action=\"/logout\" class=\"inline\"><button type=\"submit\" class=\"menu-item\" role=\"menuitem\">退出登录</button></form></div>"
    )
}

/// 外壳脚本：开始面板的开合、胶囊与停靠侧栏的互转、悬停胶囊。
///
/// 规矩：默认展开；显隐只由「开始」按钮决定，点别处、按 Esc、换页都不收起；
/// 展开/收起形态只由底栏「展开」按钮决定，记在 localStorage；面板收起时胶囊立刻消失。
const SHELL_SCRIPT: &str = r#"<script>
(function () {
  var OPEN_KEY = 'oams.start.open';
  var bar = document.getElementById('statusbar');
  var panel = document.getElementById('start-panel');
  var btn = document.getElementById('start-btn');
  if (!bar || !panel || !btn) return;
  function read(key, fallback) {
    try { var raw = sessionStorage.getItem(key); return raw === null ? fallback : JSON.parse(raw); }
    catch (e) { return fallback; }
  }
  function write(key, value) { try { sessionStorage.setItem(key, JSON.stringify(value)); } catch (e) {} }
  function itemList() { return Array.prototype.slice.call(panel.querySelectorAll('.start-item')); }
  var closeTimer = null;
  function finishClose() {
    if (closeTimer) { clearTimeout(closeTimer); closeTimer = null; }
    panel.classList.remove('is-open', 'is-closing');
    panel.hidden = true;
  }
  function open(focusFirst) {
    if (closeTimer) { clearTimeout(closeTimer); closeTimer = null; }
    panel.hidden = false;
    panel.classList.remove('is-closing');
    void panel.offsetWidth;
    panel.classList.add('is-open');
    document.documentElement.classList.add('rail-shown');
    if (wantsDock()) document.documentElement.classList.add('rail-docked');
    syncToggle();
    btn.setAttribute('aria-expanded', 'true');
    if (focusFirst) { var list = itemList(); if (list.length) list[0].focus(); }
  }
  function close() {
    if (panel.hidden && !panel.classList.contains('is-open')) return;
    panel.classList.remove('is-open');
    panel.classList.add('is-closing');
    document.documentElement.classList.remove('rail-shown');
    btn.setAttribute('aria-expanded', 'false');
    btn.focus();
    panel.dispatchEvent(new Event('oams-close'));
    write(OPEN_KEY, false);
    if (closeTimer) clearTimeout(closeTimer);
    closeTimer = setTimeout(finishClose, 200);
  }
  panel.addEventListener('transitionend', function (event) {
    if (event.target !== panel || event.propertyName !== 'opacity') return;
    if (panel.classList.contains('is-closing')) finishClose();
  });

  // 胶囊列 ↔ 停靠侧栏。显隐归「开始」，形态归「展开」，两个状态互不覆盖。
  // 展开时正文让出 208px；这一条只在 ≥1180 生效，窄屏保留胶囊。
  var DOCK_KEY = 'oams.start.docked';
  var DOCK_MIN = 1180;
  var toggle = document.getElementById('rail-toggle');
  var root = document.documentElement;
  function isDocked() { return root.classList.contains('rail-docked'); }
  function canDock() {
    return root.getAttribute('data-rail-dockable') === '1'
      && window.innerWidth >= DOCK_MIN;
  }
  function wantsDock() {
    try {
      return canDock() && window.innerWidth >= DOCK_MIN && localStorage.getItem(DOCK_KEY) === 'true';
    } catch (e) { return false; }
  }
  function saveDock(on) { try { localStorage.setItem(DOCK_KEY, on ? 'true' : 'false'); } catch (e) {} }
  function syncToggle() {
    if (!toggle) return;
    var on = isDocked();
    toggle.setAttribute('aria-expanded', on ? 'true' : 'false');
    toggle.setAttribute('aria-label', on ? '收起侧栏' : '展开侧栏');
    var text = toggle.querySelector('.rail-toggle-label');
    if (text) text.textContent = on ? '收起侧栏' : '展开侧栏';
  }
  // 量旧位置 → 换形态 → 量新位置 → 用 WAAPI 把每一颗从旧位置飞回新位置。
  // 宽度、圆角和文字的过渡交给 CSS，这里只补纵向，所以两条动画不互相覆盖。
  function applyDock(on, animate) {
    if (on === isDocked()) { syncToggle(); return; }
    if (on && !canDock()) return;
    if (window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches) {
      animate = false;
    }
    var list = itemList();
    var fly = list.slice();
    if (toggle) fly.push(toggle);
    var before = (animate && !panel.hidden && fly.length)
      ? fly.map(function (item) { return item.getBoundingClientRect(); })
      : null;
    root.classList.toggle('rail-docked', on);
    if (on) dismiss();
    syncToggle();
    if (!before) return;
    var after = fly.map(function (item) { return item.getBoundingClientRect(); });
    fly.forEach(function (item, i) {
      var dy = before[i].top - after[i].top;
      if (Math.abs(dy) < 1 || !item.animate) return;
      item.animate(
        [{ transform: 'translateY(' + dy + 'px)' }, { transform: 'translateY(0)' }],
        { duration: 300, delay: 20 + i * 16, easing: 'cubic-bezier(.16, 1, .3, 1)', fill: 'none' }
      );
    });
  }
  if (toggle) {
    toggle.addEventListener('click', function () {
      var next = !isDocked();
      saveDock(next);
      if (panel.hidden) { applyDock(next, false); open(false); return; }
      applyDock(next, true);
    });
    syncToggle();
  }
  var wide = window.innerWidth >= DOCK_MIN;
  window.addEventListener('resize', function () {
    var now = window.innerWidth >= DOCK_MIN;
    if (now === wide) return;
    wide = now;
    if (!now) { if (isDocked()) applyDock(false, false); }
    else if (wantsDock() && !panel.hidden) applyDock(true, false);
  });
  if (read(OPEN_KEY, true) && itemList().length) open(false);
  btn.addEventListener('click', function () {
    if (panel.classList.contains('is-open')) close();
    else { open(true); write(OPEN_KEY, true); }
  });
  btn.addEventListener('keydown', function (event) {
    if (event.key === 'ArrowUp' && !panel.classList.contains('is-open')) {
      event.preventDefault();
      open(true);
      write(OPEN_KEY, true);
    }
  });

  // 顶栏滚动后收成窄胶囊。
  var top = document.getElementById('topbar');
  var sentinel = document.querySelector('.bar-sentinel');
  if (top && sentinel && ('IntersectionObserver' in window)) {
    var main = document.querySelector('.app-frame > main');
    var scroller = main && main.scrollHeight > main.clientHeight + 1 ? main : null;
    new IntersectionObserver(function (entries) {
      for (var i = 0; i < entries.length; i++) top.classList.toggle('is-scrolled', !entries[i].isIntersecting);
    }, { root: scroller, threshold: 0 }).observe(sentinel);
  }

  // 协作室：入口按钮把面板拉进 #collab-host，再滑上来（照搬 Python 的载体逻辑）。
  var entry = document.getElementById('collab-entry');
  var badge = document.getElementById('collab-entry-count');
  var host = document.getElementById('collab-host');
  if (entry && badge) {
    var loadUnread = function () {
      fetch('/collab/unread.json', { headers: { Accept: 'application/json' } })
        .then(function (response) { return response.ok ? response.json() : null; })
        .then(function (data) {
          if (!data) return;
          badge.textContent = data.total > 0 ? String(data.total) : '';
          badge.setAttribute('aria-label', data.total > 0 ? ('未读 ' + data.total + ' 条') : '');
        })
        .catch(function () {});
    };
    loadUnread();
    window.setInterval(loadUnread, 30000);
  }
  if (entry && host) {
    var wantOpen = false;
    // 不能叫 panel：上面已经用 var panel 存了开始面板的节点，函数声明会被提升，
    // 把 DOM 节点覆盖成函数，随后 panel.querySelectorAll 就报错，开始面板再也打不开。
    function collabPanel() { return host.querySelector('.collab-panel'); }
    function reveal() { if (wantOpen) document.body.classList.add('collab-open'); }
    function markOpen(openState) {
      entry.setAttribute('aria-expanded', openState ? 'true' : 'false');
      entry.classList.toggle('is-hidden', openState);
    }
    function openCollab() {
      wantOpen = true;
      markOpen(true);
      if (!host.dataset.loaded) {
        host.dataset.loaded = '1';
        if (window.htmx) {
          window.htmx.ajax('GET', '/collab', { target: host, swap: 'innerHTML' }).then(function () {
            // 先让浏览器画出面板的收起态，再加 body 类，过渡才有起点。
            requestAnimationFrame(function () { requestAnimationFrame(reveal); });
            setTimeout(reveal, 120);
          });
        }
      } else {
        reveal();
      }
    }
    function closeCollab(refocus) {
      wantOpen = false;
      document.body.classList.remove('collab-open');
      markOpen(false);
      if (refocus) entry.focus();
    }
    function setView(p, view) {
      var directory = view === 'directory';
      p.dataset.collabView = directory ? 'directory' : 'threads';
      var toggle = p.querySelector('[data-collab-view-toggle]');
      if (toggle) {
        toggle.setAttribute('aria-pressed', directory ? 'true' : 'false');
        toggle.setAttribute('aria-label', directory ? '返回会话' : '通讯录');
        toggle.setAttribute('title', directory ? '返回会话' : '通讯录');
      }
      var field = p.querySelector('#collab-view');
      if (field) field.value = p.dataset.collabView;
      var threads = p.querySelector('#collab-thread-list');
      var people = p.querySelector('#collab-directory');
      if (threads) threads.hidden = directory;
      if (people) people.hidden = !directory;
      var input = p.querySelector('.collab-search input');
      if (input) {
        input.setAttribute('placeholder', directory ? '搜同事' : '搜索会话');
        input.setAttribute('aria-label', directory ? '搜同事' : '搜索会话');
        input.setAttribute('hx-target', directory ? '#collab-directory' : '#collab-thread-list');
        if (window.htmx) window.htmx.process(input);
      }
    }
    entry.addEventListener('click', function () {
      if (wantOpen) closeCollab(true); else openCollab();
    });
    host.addEventListener('click', function (event) {
      var p = collabPanel();
      if (!p) return;
      if (event.target.closest('[data-collab-close]')) { closeCollab(true); return; }
      var tall = event.target.closest('[data-collab-tall]');
      if (tall) {
        var isTall = p.classList.toggle('is-tall');
        tall.setAttribute('aria-pressed', isTall ? 'true' : 'false');
        tall.setAttribute('aria-label', isTall ? '还原高度' : '展开到顶');
        tall.setAttribute('title', isTall ? '还原高度' : '展开到顶');
        return;
      }
      if (event.target.closest('[data-collab-view-toggle]')) {
        setView(p, p.dataset.collabView === 'directory' ? 'threads' : 'directory');
        return;
      }
      if (event.target.closest('[data-collab-back]')) { p.classList.remove('is-thread'); return; }
      if (event.target.closest('.collab-row')) { p.classList.add('is-thread'); }
    });
    document.addEventListener('keydown', function (event) {
      if (event.key === 'Escape' && wantOpen) closeCollab(true);
    });
    document.addEventListener('mousedown', function (event) {
      if (!wantOpen) return;
      if (host.contains(event.target) || entry.contains(event.target)) return;
      closeCollab(false);
    });
  }

  // 共享胶囊：整条栏只有一个提示节点，跟着指针/焦点竖向滑动。
  var items = itemList();
  if (toggle) items.push(toggle);
  if (!items.length) return;
  var H = 30, PAD = 12, LEAVE = 75, MOVE = 430;
  function labelOf(index) {
    var item = items[index];
    var named = item.querySelector('.start-label, .rail-toggle-label');
    return ((named ? named.textContent : item.getAttribute('aria-label')) || '').trim();
  }
  var tip = document.createElement('div');
  tip.className = 'rail-tip';
  tip.setAttribute('role', 'tooltip');
  tip.setAttribute('aria-hidden', 'true');
  var track = document.createElement('div');
  track.className = 'rail-tip-track';
  tip.appendChild(track);
  document.body.appendChild(tip);
  var ruler = document.createElement('div');
  ruler.className = 'rail-tip-row';
  ruler.style.position = 'absolute';
  ruler.style.left = '-9999px';
  ruler.style.top = '0';
  ruler.style.visibility = 'hidden';
  document.body.appendChild(ruler);
  function textWidth(index) { ruler.textContent = labelOf(index); return ruler.offsetWidth; }
  var named = document.createElement('span');
  named.id = 'rail-tip-name';
  named.className = 'rail-sr';
  panel.appendChild(named);
  var rows = items.map(function () {
    var row = document.createElement('div');
    row.className = 'rail-tip-row';
    track.appendChild(row);
    return row;
  });
  var drawn = -1, leaveTimer = 0, tidyTimer = 0;
  function show(index) {
    if (panel.hidden) return;
    if (document.documentElement.classList.contains('rail-docked')) return;
    clearTimeout(leaveTimer);
    clearTimeout(tidyTimer);
    var label = labelOf(index);
    var boxes = items.map(function (item) { return item.getBoundingClientRect(); });
    var here = boxes[index];
    var width = textWidth(index) + PAD * 2;
    rows.forEach(function (row, i) { row.textContent = (i === index || i === drawn) ? labelOf(i) : ''; });
    var x = here.right + 7;
    var y = here.top + here.height / 2 - H / 2;
    boxes.forEach(function (one, i) {
      rows[i].style.left = PAD + 'px';
      rows[i].style.top = (one.top + one.height / 2 - H / 2) + 'px';
    });
    track.style.transform = 'translate3d(0,' + (-y) + 'px,0)';
    tip.style.width = width + 'px';
    tip.style.transform = 'translate3d(' + x + 'px,' + y + 'px,0)';
    tip.classList.add('on');
    tip.setAttribute('aria-hidden', 'false');
    named.textContent = label;
    if (drawn >= 0 && drawn !== index) items[drawn].removeAttribute('aria-describedby');
    items[index].setAttribute('aria-describedby', 'rail-tip-name');
    drawn = index;
    tidyTimer = setTimeout(function () {
      rows.forEach(function (row, i) { if (i !== drawn) row.textContent = ''; });
    }, MOVE);
  }
  function dismiss() {
    clearTimeout(leaveTimer);
    if (drawn < 0) return;
    items[drawn].removeAttribute('aria-describedby');
    tip.classList.remove('on');
    tip.setAttribute('aria-hidden', 'true');
    drawn = -1;
  }
  function leave() {
    if (panel.contains(document.activeElement)) return;
    clearTimeout(leaveTimer);
    leaveTimer = setTimeout(dismiss, LEAVE);
  }
  items.forEach(function (item, i) {
    item.addEventListener('pointerenter', function () { show(i); });
    item.addEventListener('pointerleave', leave);
    item.addEventListener('focus', function () { show(i); });
    item.addEventListener('blur', leave);
  });
  panel.addEventListener('keydown', function (event) {
    if (event.key === 'Escape') dismiss();
  });
  panel.addEventListener('scroll', dismiss, { passive: true });
  panel.addEventListener('oams-close', dismiss);
  window.addEventListener('resize', function () { if (drawn >= 0) show(drawn); });
})();
</script>"#;

/// 底栏上的公告未读点与「发现新版本」提示：只读 /api/version，不拦页面。
const VERSION_SCRIPT: &str = r#"<script>
(function () {
  function paint(view) {
    var dot = document.getElementById('announce-dot');
    if (dot) dot.hidden = !(view.unread_announcements > 0);
    var slot = document.getElementById('update-slot');
    if (!slot) return;
    slot.textContent = '';
    if (!view.latest || !view.update_available) return;
    var chip;
    if (view.can_update) {
      chip = document.createElement('button');
      chip.type = 'button';
      chip.setAttribute('aria-haspopup', 'dialog');
    } else {
      chip = document.createElement('a');
      chip.href = '/system/update';
    }
    chip.className = 'update-chip';
    chip.textContent = view.can_update
      ? '发现新版本 ' + view.version + ' → ' + view.latest.version
      : '新版本 ' + view.latest.version;
    slot.appendChild(chip);
  }
  function poll() {
    fetch('/api/version', { cache: 'no-store', headers: { Accept: 'application/json' } })
      .then(function (response) { return response.ok ? response.json() : null; })
      .then(function (view) { if (view) paint(view); })
      .catch(function () {});
  }
  poll();
  setInterval(poll, 60000);
  document.addEventListener('visibilitychange', function () { if (!document.hidden) poll(); });
})();
</script>"#;

/// 底栏「公告」弹窗：点开时按需取一次内容，打开就算读过。
const ANNOUNCE_SCRIPT: &str = r#"<script>
(function () {
  var btn = document.getElementById('announce-entry');
  var panel = document.getElementById('announce-panel');
  if (!btn || !panel) return;
  var loaded = false;
  var open = false;
  function setOpen(on) {
    open = on;
    panel.hidden = !on;
    btn.setAttribute('aria-expanded', on ? 'true' : 'false');
    if (on) load();
  }
  function load() {
    if (loaded) return;
    loaded = true;
    fetch('/announcements/panel', { headers: { Accept: 'text/html' } })
      .then(function (response) {
        if (!response.ok) throw new Error('bad');
        return response.text();
      })
      .then(function (html) {
        panel.innerHTML = html;
        var dot = document.getElementById('announce-dot');
        if (dot) dot.hidden = true;
        var close = panel.querySelector('.ann-panel-close');
        if (close) close.addEventListener('click', function () { setOpen(false); btn.focus(); });
        var first = panel.querySelector('a, button');
        if (first && open) first.focus();
      })
      .catch(function () {
        loaded = false;
        panel.innerHTML = '<p class="meta">公告加载失败，刷新后再试。</p>';
      });
  }
  btn.addEventListener('click', function () { setOpen(!open); });
  document.addEventListener('pointerdown', function (event) {
    if (!open) return;
    if (panel.contains(event.target) || btn.contains(event.target)) return;
    setOpen(false);
  });
  document.addEventListener('keydown', function (event) {
    if (open && event.key === 'Escape') { setOpen(false); btn.focus(); }
  });
})();
</script>"#;

/// 底栏「发现新版本」弹窗：读一次版本信息，点更新后原地轮询，新版本起来自动刷新。
const UPDATE_SCRIPT: &str = r#"<script>
(function () {
  var dialog = document.getElementById('update-dialog');
  var body = document.getElementById('update-dialog-body');
  var slot = document.getElementById('update-slot');
  if (!dialog || !body || !slot || !dialog.showModal) return;
  var loaded = false;
  var polling = null;
  function close() { if (dialog.open) dialog.close(); }
  function stopPolling() { if (polling) { clearInterval(polling); polling = null; } }
  function open() {
    if (!dialog.open) dialog.showModal();
    if (loaded) return;
    loaded = true;
    body.innerHTML = '<p class="update-hint">正在读取版本信息…</p>';
    fetch('/system/update/panel', { headers: { Accept: 'text/html' } })
      .then(function (response) {
        return response.text().then(function (text) {
          if (!response.ok) throw new Error(text || 'bad');
          return text;
        });
      })
      .then(function (html) { body.innerHTML = html; wire(); })
      .catch(function () {
        loaded = false;
        body.innerHTML = '<p class="update-hint">版本信息加载失败，刷新后再试。</p>';
      });
  }
  function wire() {
    var form = body.querySelector('[data-update-form]');
    if (!form) return;
    form.addEventListener('submit', function (event) {
      event.preventDefault();
      var button = form.querySelector('button[type="submit"]');
      var progress = body.querySelector('[data-update-progress]');
      if (button) { button.disabled = true; button.textContent = '正在更新…'; }
      if (progress) { progress.hidden = false; progress.textContent = '正在下载并校验新版本…'; }
      fetch('/system/update', {
        method: 'POST',
        body: new URLSearchParams(new FormData(form)),
        headers: { Accept: 'text/html' }
      }).catch(function () {});
      startPolling();
    });
  }
  function startPolling() {
    if (polling) return;
    var panel = body.querySelector('.update-panel');
    var target = panel ? panel.getAttribute('data-to') : '';
    polling = setInterval(function () {
      fetch('/api/version', { cache: 'no-store' })
        .then(function (response) { return response.json(); })
        .then(function (view) {
          var progress = body.querySelector('[data-update-progress]');
          if (progress && view.rolling && view.rolling.message) progress.textContent = view.rolling.message;
          if ((target && view.version === target) ||
              (view.rolling && view.rolling.status === 'failed')) {
            stopPolling();
            location.reload();
          }
        })
        .catch(function () {});
    }, 2000);
  }
  slot.addEventListener('click', function (event) {
    var chip = event.target.closest ? event.target.closest('.update-chip') : null;
    if (!chip || chip.tagName !== 'BUTTON') return;
    event.preventDefault();
    open();
  });
  dialog.addEventListener('click', function (event) {
    if (event.target === dialog || event.target.closest('[data-update-close]')) close();
  });
  dialog.addEventListener('close', stopPolling);
})();
</script>"#;

/// 框架返回规则：页面上的返回入口一律放在主标题文字左侧，做成圆形按钮，里面一颗向左箭头，
/// 整个圆和标题行一样高（`1.5em`，与 `h1.has-back` 行高一档：24 号标题旁是 36px）。
/// 黑色描边、透明底。`href` 是返回目标，`label` 是悬停提示与读屏名称（如「返回系统列表」）。
/// `title_html` 为已转义的标题 HTML 文本。外观和尺寸由 `static/oams-shell.css` 的
/// `h1.has-back` / `.page-back` 统一负责，随所在 h1 的字号缩放。
pub(super) fn back_title(title_html: &str, href: &str, label: &str) -> String {
    let escape_attr = |value: &str| {
        escape_text(value)
            .replace('"', "&quot;")
            .replace('\'', "&#39;")
    };
    let href = escape_attr(href);
    let label = escape_attr(label);
    format!(
        "<h1 class=\"has-back\"><a class=\"page-back\" href=\"{href}\" aria-label=\"{label}\" title=\"{label}\"><svg viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\"><path d=\"M19 12H5\"/><path d=\"m12 19-7-7 7-7\"/></svg></a><span class=\"page-title-text\">{title_html}</span></h1>"
    )
}

/// 登录页：不带顶栏与底栏，居中的一张卡（与 Python 的 login.html 同一套标记）。
pub fn auth_page(content: &str) -> String {
    auth_page_titled("登录", content)
}

/// 和登录页同一套外壳，只换浏览器标题（初始化页用）。
pub fn auth_page_titled(title: &str, content: &str) -> String {
    format!(
        "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{title} · OAMS</title><link rel=\"stylesheet\" href=\"/static/oams-modules.css?v=13\"><link rel=\"stylesheet\" href=\"/static/oams-shell.css?v=32\"></head><body class=\"auth\">{content}</body></html>"
    )
}

/// 一整页：顶栏 + 内容 + 开始面板 + 底栏 + 账号菜单；导航按这个人的能力过滤。
pub fn page_caps(
    title: &str,
    rails: &[(String, String, bool)],
    tabs: &[(String, String, bool)],
    actions: &[(String, String)],
    content: &str,
    caps: &Caps,
) -> String {
    let current = rails
        .iter()
        .find(|(_, _, on)| *on)
        .map(|(href, _, _)| href.split('|').next().unwrap_or(href.as_str()))
        .unwrap_or("");
    page_at(current, title, rails, tabs, actions, content, caps)
}

/// 同 `page_caps`，但主区按铺满页渲染：内容区不留白卡与内距，整块让给嵌入的外部系统。
pub fn page_caps_bare(
    title: &str,
    rails: &[(String, String, bool)],
    tabs: &[(String, String, bool)],
    actions: &[(String, String)],
    content: &str,
    caps: &Caps,
) -> String {
    let current = rails
        .iter()
        .find(|(_, _, on)| *on)
        .map(|(href, _, _)| href.split('|').next().unwrap_or(href.as_str()))
        .unwrap_or("");
    page_with(current, title, rails, tabs, actions, content, caps, true)
}

/// 同上，但高亮用调用方给的真实路径（左栏一项都不出的页面也能标出自己在哪儿）。
pub fn page_at(
    current: &str,
    title: &str,
    rails: &[(String, String, bool)],
    tabs: &[(String, String, bool)],
    actions: &[(String, String)],
    content: &str,
    caps: &Caps,
) -> String {
    page_with(current, title, rails, tabs, actions, content, caps, false)
}

fn page_with(
    current: &str,
    title: &str,
    rails: &[(String, String, bool)],
    tabs: &[(String, String, bool)],
    actions: &[(String, String)],
    content: &str,
    caps: &Caps,
    bare: bool,
) -> String {
    let rails: Vec<(String, String, bool)> = rails
        .iter()
        .filter(|(_, label, _)| caps.allows(label))
        .cloned()
        .collect();
    let rails = &rails[..];
    // 二级项至少一项就能展开；一列只有一两项时也允许停靠。
    let dockable = if rails.is_empty() {
        ""
    } else {
        " data-rail-dockable=\"1\""
    };
    // 铺满页：主区去掉内距、钉在顶栏与底栏之间，内容区整块交给嵌入系统。
    let main_class = if bare {
        "page-body is-bare"
    } else {
        "page-body"
    };
    format!(
        "<!doctype html><html lang=\"zh-CN\"{dockable}><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{} · OAMS</title><script>try{{var d=document.documentElement;if(d.dataset.railDockable==='1'&&window.innerWidth>=1180&&localStorage.getItem('oams.start.docked')==='true'){{var o=sessionStorage.getItem('oams.start.open');if(o===null||o==='true'){{d.classList.add('rail-docked','rail-shown');}}}}}}catch(e){{}}</script><script src=\"/static/vendor/htmx.min.js?v=5\" defer></script><script src=\"/static/wh-popover.js?v=5\" defer></script><script src=\"/static/wh-select.js?v=5\" defer></script><script src=\"/static/oams-table.js?v=5\" defer></script><link rel=\"stylesheet\" href=\"/static/oams-modules.css?v=13\"><link rel=\"stylesheet\" href=\"/static/oams-collab.css?v=5\"><link rel=\"stylesheet\" href=\"/static/oams-roster.css?v=6\"><script src=\"/static/oams-admin.js?v=1\" defer></script><link rel=\"stylesheet\" href=\"/static/oams-shell.css?v=32\"></head><body>{}{}<div class=\"app-frame no-rail\"><main class=\"{main_class}\"><span class=\"bar-sentinel\" aria-hidden=\"true\"></span>{content}</main></div>{}{}{}{}{}{}{}</body></html>",
        escape_text(title),
        topbar(current, caps),
        start_panel(rails),
        statusbar(current, rails, tabs, actions),
        "<button type=\"button\" class=\"collab-entry\" id=\"collab-entry\" title=\"协作室\" aria-label=\"协作室\" aria-haspopup=\"dialog\" aria-expanded=\"false\" aria-controls=\"collab-host\"><svg viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\"><path d=\"M2.992 16.342a2 2 0 0 1 .094 1.167l-1.065 3.29a1 1 0 0 0 1.236 1.168l3.413-.998a2 2 0 0 1 1.099.092 10 10 0 1 0-4.777-4.719\"></path></svg><span class=\"collab-entry-count\" id=\"collab-entry-count\"></span></button><div class=\"collab-host\" id=\"collab-host\" aria-live=\"polite\"></div>",
        account_menu(caps),
        SHELL_SCRIPT,
        VERSION_SCRIPT,
        ANNOUNCE_SCRIPT,
        UPDATE_SCRIPT
    )
}

/// 旧页面自带整页 HTML：取 `<main>` 里面的内容，套同一套外壳。
///
/// 只取 `<main>` 之间的内容：写在 `<main>` 外面的 `<style>`、`<link>` 会被丢掉，
/// 页面自己的样式要放在 `<main>` 里（外壳已经加载 shell / modules 两份 CSS）。
pub fn upgrade_caps(html: &str, title: &str, current: &str, caps: &Caps) -> String {
    let content = match (html.find("<main>"), html.rfind("</main>")) {
        (Some(start), Some(end)) if end > start => &html[start + 6..end],
        _ => html,
    };
    page_caps(title, &rails(current), &[], &[], content, caps)
}

/// 同 `upgrade_caps`，但侧栏由调用方给（主页那一栏要带部门）。
pub fn upgrade_caps_rails(
    html: &str,
    title: &str,
    rails: &[(String, String, bool)],
    caps: &Caps,
) -> String {
    let content = match (html.find("<main>"), html.rfind("</main>")) {
        (Some(start), Some(end)) if end > start => &html[start + 6..end],
        _ => html,
    };
    page_caps(title, rails, &[], &[], content, caps)
}

#[cfg(test)]
mod tests {
    use super::{Caps, home_path, rails};

    #[test]
    fn home_path_follows_permissions() {
        let mut caps = Caps::default();
        assert_eq!(home_path(&caps), "/departments");
        caps.company = true;
        assert_eq!(home_path(&caps), "/settings");
        caps.review = true;
        assert_eq!(home_path(&caps), "/reviews");
        caps.work_items = true;
        assert_eq!(home_path(&caps), "/progress");
    }

    #[test]
    fn regular_member_topbar_shows_home_to_department_pages() {
        let caps = Caps {
            display_name: "员工".to_owned(),
            ..Caps::default()
        };
        let html = super::topbar("/departments", &caps);
        assert!(html.contains("href=\"/departments\" class=\"on\""));
        assert!(html.contains("主页</a>"));
        assert!(!html.contains("href=\"/reviews\""));
        assert!(!html.contains("href=\"/settings\""));
        let admin = Caps {
            company: true,
            work_items: true,
            display_name: "管理员".to_owned(),
            ..Caps::default()
        };
        let html = super::topbar("/progress", &admin);
        assert!(html.contains("href=\"/progress\" class=\"on\""));
    }

    #[test]
    fn caps_without_any_grant_reports_no_access() {
        // 没有岗位也没有直接授权的成员：全部能力为空，部门页面应给出「等待安排」的说明。
        let caps = Caps::default();
        assert!(!caps.has_access());
        let caps = Caps {
            reports: true,
            ..Caps::default()
        };
        assert!(caps.has_access());
        let caps = Caps {
            company: true,
            ..Caps::default()
        };
        assert!(caps.has_access());
    }

    #[test]
    fn back_title_puts_round_arrow_link_before_title_text() {
        let html = super::back_title("系统托管", "/systems", "返回系统列表");
        assert!(
            html.starts_with("<h1 class=\"has-back\"><a class=\"page-back\" href=\"/systems\"")
        );
        assert!(html.contains("aria-label=\"返回系统列表\" title=\"返回系统列表\""));
        let link_end = html.find("</a>").expect("link closes");
        let title = html
            .find("<span class=\"page-title-text\">系统托管</span>")
            .expect("title span");
        assert!(link_end < title, "返回按钮必须在标题文字左侧");
        assert!(html.contains("stroke-width=\"2\"") && html.contains("M19 12H5"));
    }

    #[test]
    fn back_title_escapes_link_attributes() {
        let html = super::back_title("标题", "/x?a=1&b=\"2\"", "回到\"上一页\"");
        assert!(html.contains("href=\"/x?a=1&amp;b=&quot;2&quot;\""));
        assert!(html.contains("title=\"回到&quot;上一页&quot;\""));
    }

    /// 设置这一栏的每一页都必须带侧栏：新增页面时忘了归组，/systems 就是这样漏过一次。
    #[test]
    fn settings_sidebar_has_one_members_and_permissions_entry() {
        let items = rails("/admin/members");
        let labels: Vec<&str> = items.iter().map(|(_, label, _)| label.as_str()).collect();
        assert!(labels.contains(&"成员与权限"));
        assert!(!labels.contains(&"成员与邀请"));
        assert!(!labels.contains(&"权限"));
        assert!(
            !labels.contains(&"组织架构")
                || labels.iter().filter(|label| **label == "组织架构").count() == 1
        );
        for path in ["/admin/members", "/admin/invitations", "/admin/grants"] {
            let active: Vec<String> = rails(path)
                .into_iter()
                .filter(|(_, _, on)| *on)
                .map(|(_, label, _)| label)
                .collect();
            assert_eq!(active, vec!["成员与权限".to_owned()], "{path} 高亮不对");
        }
        let caps = Caps {
            members: true,
            ..Caps::default()
        };
        assert!(caps.allows("成员与权限"));
        let caps = Caps {
            grants: true,
            ..Caps::default()
        };
        assert!(caps.allows("成员与权限"));
        let caps = Caps::default();
        assert!(!caps.allows("成员与权限"));
    }

    #[test]
    fn every_settings_page_keeps_its_sidebar() {
        for path in [
            "/settings",
            "/admin/members",
            "/admin/invitations",
            "/admin/grants",
            "/settings/identity",
            "/admin/audit",
            "/apps",
            "/systems",
            "/system/update",
            "/systems/install",
            "/systems/install/staged/0123456789abcdef0123456789abcdef",
            "/systems/demo",
            "/settings/announcements",
            "/settings/external",
        ] {
            assert!(!rails(path).is_empty(), "{path} 没有侧栏");
        }
    }
}
