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
    pub org_units: bool,
    pub positions: bool,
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
        org_units: can("workforce.org_units", "manage"),
        positions: can("workforce.positions", "read") || can("workforce.positions", "manage"),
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
    ("/me", "主页", "/me"),
    ("/board", "汇报中心", "/board"),
    ("/reviews", "页面管理", "/reviews"),
    ("/settings", "设置", "/settings"),
];

/// 图标路径：左栏与组织图标共用 Lucide 线性图标（24×24 视窗，具体描边由外层 SVG 设置）。
/// 组织图标的 60 个内置 key 可查看 `admin::ICON_GROUPS`；未知 key 在下方统一回退「文件」。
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
        "layout-grid" => {
            "<rect width=\"7\" height=\"7\" x=\"3\" y=\"3\" rx=\"1\" /><rect width=\"7\" height=\"7\" x=\"14\" y=\"3\" rx=\"1\" /><rect width=\"7\" height=\"7\" x=\"14\" y=\"14\" rx=\"1\" /><rect width=\"7\" height=\"7\" x=\"3\" y=\"14\" rx=\"1\" />"
        }
        "book-open" => {
            "<path d=\"M12 5v16\" /><path d=\"M20.001 19A2 2 0 0 0 22 17V5a2 2 0 0 0-1.999-2L16 3.002A5 5 0 0 0 12 5a5 5 0 0 0-4-2H4a2 2 0 0 0-2 2v12a2 2 0 0 0 1.999 2H8a5 5 0 0 1 4 2 5 5 0 0 1 4-2z\" />"
        }
        "message-circle" => {
            "<path d=\"M2.992 16.342a2 2 0 0 1 .094 1.167l-1.065 3.29a1 1 0 0 0 1.236 1.168l3.413-.998a2 2 0 0 1 1.099.092 10 10 0 1 0-4.777-4.719\" />"
        }
        "grip-vertical" => {
            "<circle cx=\"9\" cy=\"12\" r=\"1\" /><circle cx=\"9\" cy=\"5\" r=\"1\" /><circle cx=\"9\" cy=\"19\" r=\"1\" /><circle cx=\"15\" cy=\"12\" r=\"1\" /><circle cx=\"15\" cy=\"5\" r=\"1\" /><circle cx=\"15\" cy=\"19\" r=\"1\" />"
        }
        "search" => "<circle cx=\"11\" cy=\"11\" r=\"8\" /><path d=\"m21 21-4.3-4.3\" />",
        "chevron-down" => "<path d=\"m6 9 6 6 6-6\" />",
        "factory" => {
            "<path d=\"M12 16h.01\" /><path d=\"M16 16h.01\" /><path d=\"M3 19a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2V8.5a.5.5 0 0 0-.769-.422l-4.462 2.844A.5.5 0 0 1 15 10.5v-2a.5.5 0 0 0-.769-.422L9.77 10.922A.5.5 0 0 1 9 10.5V5a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2z\" /><path d=\"M8 16h.01\" />"
        }
        "warehouse" => {
            "<path d=\"M18 21V10a1 1 0 0 0-1-1H7a1 1 0 0 0-1 1v11\" /><path d=\"M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V8a2 2 0 0 1 1.132-1.803l7.95-3.974a2 2 0 0 1 1.837 0l7.948 3.974A2 2 0 0 1 22 8z\" /><path d=\"M6 13h12\" /><path d=\"M6 17h12\" />"
        }
        "package" => {
            "<path d=\"M11 21.73a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73z\" /><path d=\"M12 22V12\" /><polyline points=\"3.29 7 12 12 20.71 7\" /><path d=\"m7.5 4.27 9 5.15\" />"
        }
        "truck" => {
            "<path d=\"M14 18V6a2 2 0 0 0-2-2H4a2 2 0 0 0-2 2v11a1 1 0 0 0 1 1h2\" /><path d=\"M15 18H9\" /><path d=\"M19 18h2a1 1 0 0 0 1-1v-3.65a1 1 0 0 0-.22-.624l-3.48-4.35A1 1 0 0 0 17.52 8H14\" /><circle cx=\"17\" cy=\"18\" r=\"2\" /><circle cx=\"7\" cy=\"18\" r=\"2\" />"
        }
        "shopping-cart" => {
            "<path d=\"m2.05 2.05 1.099-.028a1 1 0 0 1 1.008.815l2.69 14.347A1 1 0 0 0 7.83 18H18\" /><path d=\"M4.563 5h16.435a1 1 0 0 1 .981 1.204l-1.026 6.226A2 2 0 0 1 18.962 14H6.25\" /><circle cx=\"18\" cy=\"20\" r=\"2\" /><circle cx=\"8\" cy=\"20\" r=\"2\" />"
        }
        "store" => {
            "<path d=\"M15 21v-5a1 1 0 0 0-1-1h-4a1 1 0 0 0-1 1v5\" /><path d=\"M17.774 10.31a1.12 1.12 0 0 0-1.549 0 2.5 2.5 0 0 1-3.451 0 1.12 1.12 0 0 0-1.548 0 2.5 2.5 0 0 1-3.452 0 1.12 1.12 0 0 0-1.549 0 2.5 2.5 0 0 1-3.77-3.248l2.889-4.184A2 2 0 0 1 7 2h10a2 2 0 0 1 1.653.873l2.895 4.192a2.5 2.5 0 0 1-3.774 3.244\" /><path d=\"M4 10.95V19a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-8.05\" />"
        }
        "receipt" => {
            "<path d=\"M12 17V7\" /><path d=\"M16 8h-6a2 2 0 0 0 0 4h4a2 2 0 0 1 0 4H8\" /><path d=\"M4 3a1 1 0 0 1 1-1 1.3 1.3 0 0 1 .7.2l.933.6a1.3 1.3 0 0 0 1.4 0l.934-.6a1.3 1.3 0 0 1 1.4 0l.933.6a1.3 1.3 0 0 0 1.4 0l.933-.6a1.3 1.3 0 0 1 1.4 0l.934.6a1.3 1.3 0 0 0 1.4 0l.933-.6A1.3 1.3 0 0 1 19 2a1 1 0 0 1 1 1v18a1 1 0 0 1-1 1 1.3 1.3 0 0 1-.7-.2l-.933-.6a1.3 1.3 0 0 0-1.4 0l-.934.6a1.3 1.3 0 0 1-1.4 0l-.933-.6a1.3 1.3 0 0 0-1.4 0l-.933.6a1.3 1.3 0 0 1-1.4 0l-.934-.6a1.3 1.3 0 0 0-1.4 0l-.933.6a1.3 1.3 0 0 1-.7.2 1 1 0 0 1-1-1z\" />"
        }
        "badge-check" => {
            "<path d=\"M3.85 8.62a4 4 0 0 1 4.78-4.77 4 4 0 0 1 6.74 0 4 4 0 0 1 4.78 4.78 4 4 0 0 1 0 6.74 4 4 0 0 1-4.77 4.78 4 4 0 0 1-6.75 0 4 4 0 0 1-4.78-4.77 4 4 0 0 1 0-6.76\" /><path d=\"m16 9-5.5 5.5L8 12\" />"
        }
        "boxes" => {
            "<path d=\"M2.97 12.92A2 2 0 0 0 2 14.63v3.24a2 2 0 0 0 .97 1.71l3 1.8a2 2 0 0 0 2.06 0L12 19v-5.5l-5-3z\" /><path d=\"m7 16.5-4.74-2.85\" /><path d=\"m7 16.5 5-3\" /><path d=\"M7 16.5v5.17\" /><path d=\"M12 13.5V19l3.97 2.38a2 2 0 0 0 2.06 0l3-1.8a2 2 0 0 0 .97-1.71v-3.24a2 2 0 0 0-.97-1.71L17 10.5z\" /><path d=\"m17 16.5-5-3\" /><path d=\"m17 16.5 4.74-2.85\" /><path d=\"M17 16.5v5.17\" /><path d=\"M7.97 4.42A2 2 0 0 0 7 6.13v4.37l5 3 5-3V6.13a2 2 0 0 0-.97-1.71l-3-1.8a2 2 0 0 0-2.06 0z\" /><path d=\"M12 8 7.26 5.15\" /><path d=\"m12 8 4.74-2.85\" /><path d=\"M12 13.5V8\" />"
        }
        "camera" => {
            "<path d=\"M13.997 4a2 2 0 0 1 1.76 1.05l.486.9A2 2 0 0 0 18.003 7H20a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V9a2 2 0 0 1 2-2h1.997a2 2 0 0 0 1.759-1.048l.489-.904A2 2 0 0 1 10.004 4z\" /><circle cx=\"12\" cy=\"13\" r=\"3\" />"
        }
        "clapperboard" => {
            "<path d=\"m12.296 3.464 3.02 3.956\" /><path d=\"M20.2 6 3 11l-.9-2.4c-.3-1.1.3-2.2 1.3-2.5l13.5-4c1.1-.3 2.2.3 2.5 1.3z\" /><path d=\"M3 11h18v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z\" /><path d=\"m6.18 5.276 3.1 3.899\" />"
        }
        "radio" => {
            "<path d=\"M16.247 7.761a6 6 0 0 1 0 8.478\" /><path d=\"M19.075 4.933a10 10 0 0 1 0 14.134\" /><path d=\"M4.925 19.067a10 10 0 0 1 0-14.134\" /><path d=\"M7.753 16.239a6 6 0 0 1 0-8.478\" /><circle cx=\"12\" cy=\"12\" r=\"2\" />"
        }
        "newspaper" => {
            "<path d=\"M15 18h-5\" /><path d=\"M18 14h-8\" /><path d=\"M4 22h16a2 2 0 0 0 2-2V4a2 2 0 0 0-2-2H8a2 2 0 0 0-2 2v16a2 2 0 0 1-4 0v-9a2 2 0 0 1 2-2h2\" /><rect width=\"8\" height=\"4\" x=\"10\" y=\"6\" rx=\"1\" />"
        }
        "palette" => {
            "<path d=\"M12 22a1 1 0 0 1 0-20 10 9 0 0 1 10 9 5 5 0 0 1-5 5h-2.25a1.75 1.75 0 0 0-1.4 2.8l.3.4a1.75 1.75 0 0 1-1.4 2.8z\" /><circle cx=\"13.5\" cy=\"6.5\" r=\".5\" fill=\"currentColor\" /><circle cx=\"17.5\" cy=\"10.5\" r=\".5\" fill=\"currentColor\" /><circle cx=\"6.5\" cy=\"12.5\" r=\".5\" fill=\"currentColor\" /><circle cx=\"8.5\" cy=\"7.5\" r=\".5\" fill=\"currentColor\" />"
        }
        "pen-tool" => {
            "<path d=\"m18 13-.654-4.736a4 4 0 0 0-2.756-3.266l-9.163-2.9a2 2 0 0 0-2.017.493l-.82.819a2 2 0 0 0-.492 2.017l2.9 9.163a4 4 0 0 0 3.266 2.756L13 18\" /><path d=\"M18.648 12.352a1.205 1.205 0 0 1 1.704 0l1.296 1.296a1.205 1.205 0 0 1 0 1.704l-6.296 6.296a1.205 1.205 0 0 1-1.704 0l-1.296-1.296a1.205 1.205 0 0 1 0-1.704z\" /><path d=\"m3 3 6.586 6.586\" /><circle cx=\"11\" cy=\"11\" r=\"2\" />"
        }
        "sparkles" => {
            "<path d=\"M11.017 2.814a1 1 0 0 1 1.966 0l1.051 5.558a2 2 0 0 0 1.594 1.594l5.558 1.051a1 1 0 0 1 0 1.966l-5.558 1.051a2 2 0 0 0-1.594 1.594l-1.051 5.558a1 1 0 0 1-1.966 0l-1.051-5.558a2 2 0 0 0-1.594-1.594l-5.558-1.051a1 1 0 0 1 0-1.966l5.558-1.051a2 2 0 0 0 1.594-1.594z\" /><path d=\"M20 2v4\" /><path d=\"M22 4h-4\" /><circle cx=\"4\" cy=\"20\" r=\"2\" />"
        }
        "code" => "<path d=\"m16 18 6-6-6-6\" /><path d=\"m8 6-6 6 6 6\" />",
        "cpu" => {
            "<path d=\"M12 20v2\" /><path d=\"M12 2v2\" /><path d=\"M17 20v2\" /><path d=\"M17 2v2\" /><path d=\"M2 12h2\" /><path d=\"M2 17h2\" /><path d=\"M2 7h2\" /><path d=\"M20 12h2\" /><path d=\"M20 17h2\" /><path d=\"M20 7h2\" /><path d=\"M7 20v2\" /><path d=\"M7 2v2\" /><rect x=\"4\" y=\"4\" width=\"16\" height=\"16\" rx=\"2\" /><rect x=\"8\" y=\"8\" width=\"8\" height=\"8\" rx=\"1\" />"
        }
        "database" => {
            "<ellipse cx=\"12\" cy=\"5\" rx=\"9\" ry=\"3\" /><path d=\"M3 5v14a9 3 0 0 0 18 0V5\" /><path d=\"M3 12a9 3 0 0 0 18 0\" />"
        }
        "chart-column" => {
            "<path d=\"M3 3v16a2 2 0 0 0 2 2h16\" /><path d=\"M18 17V9\" /><path d=\"M13 17V5\" /><path d=\"M8 17v-3\" />"
        }
        "trending-up" => "<path d=\"M16 7h6v6\" /><path d=\"m22 7-8.5 8.5-5-5L2 17\" />",
        "key-round" => {
            "<path d=\"M2.586 17.414A2 2 0 0 0 2 18.828V21a1 1 0 0 0 1 1h3a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h1a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h.172a2 2 0 0 0 1.414-.586l.814-.814a6.5 6.5 0 1 0-4-4z\" /><circle cx=\"16.5\" cy=\"7.5\" r=\".5\" fill=\"currentColor\" />"
        }
        "network" => {
            "<rect x=\"16\" y=\"16\" width=\"6\" height=\"6\" rx=\"1\" /><rect x=\"2\" y=\"16\" width=\"6\" height=\"6\" rx=\"1\" /><rect x=\"9\" y=\"2\" width=\"6\" height=\"6\" rx=\"1\" /><path d=\"M5 16v-3a1 1 0 0 1 1-1h12a1 1 0 0 1 1 1v3\" /><path d=\"M12 12V8\" />"
        }
        "user-plus" => {
            "<path d=\"M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2\" /><circle cx=\"9\" cy=\"7\" r=\"4\" /><line x1=\"19\" x2=\"19\" y1=\"8\" y2=\"14\" /><line x1=\"22\" x2=\"16\" y1=\"11\" y2=\"11\" />"
        }
        "id-card" => {
            "<path d=\"M13 19a4 4 0 0 0-8 0\" /><path d=\"M16 10h2\" /><path d=\"M16 14h2\" /><circle cx=\"9\" cy=\"12\" r=\"3\" /><rect x=\"2\" y=\"5\" width=\"20\" height=\"14\" rx=\"2\" />"
        }
        "graduation-cap" => {
            "<path d=\"M21.42 10.922a1 1 0 0 0-.019-1.838L12.83 5.18a2 2 0 0 0-1.66 0L2.6 9.08a1 1 0 0 0 0 1.832l8.57 3.908a2 2 0 0 0 1.66 0z\" /><path d=\"M22 10v6\" /><path d=\"M6 12.5V16a6 3 0 0 0 12 0v-3.5\" />"
        }
        "building-2" => {
            "<path d=\"M10 12h4\" /><path d=\"M10 8h4\" /><path d=\"M14 21v-3a2 2 0 0 0-4 0v3\" /><path d=\"M6 10H4a2 2 0 0 0-2 2v7a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2V9a2 2 0 0 0-2-2h-2\" /><path d=\"M6 21V5a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2v16\" />"
        }
        "landmark" => {
            "<path d=\"M10 18v-7\" /><path d=\"M11.119 2.205a2 2 0 0 1 1.762 0l7.84 3.846A.5.5 0 0 1 20.5 7h-17a.5.5 0 0 1-.22-.949z\" /><path d=\"M14 18v-7\" /><path d=\"M18 18v-7\" /><path d=\"M3 22h18\" /><path d=\"M6 18v-7\" />"
        }
        "calendar-days" => {
            "<path d=\"M8 2v3\" /><path d=\"M16 2v3\" /><rect x=\"3\" y=\"3\" width=\"18\" height=\"18\" rx=\"2\" /><path d=\"M3 9h18\" /><path d=\"M8 13h.01\" /><path d=\"M12 13h.01\" /><path d=\"M16 13h.01\" /><path d=\"M8 17h.01\" /><path d=\"M12 17h.01\" /><path d=\"M16 17h.01\" />"
        }
        "archive" => {
            "<rect width=\"20\" height=\"5\" x=\"2\" y=\"3\" rx=\"1\" /><path d=\"M4 8v11a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8\" /><path d=\"M10 12h4\" />"
        }
        "folder-open" => {
            "<path d=\"m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2\" />"
        }
        "headset" => {
            "<path d=\"M3 11h3a2 2 0 0 1 2 2v3a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2zm0 0a9 9 0 1 1 18 0m0 0v5a2 2 0 0 1-2 2h-1a2 2 0 0 1-2-2v-3a2 2 0 0 1 2-2z\" /><path d=\"M21 16v2a4 4 0 0 1-4 4h-5\" />"
        }
        "shield" => {
            "<path d=\"M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z\" />"
        }
        "scale" => {
            "<path d=\"M12 3v18\" /><path d=\"m19 8 3 8a5 5 0 0 1-6 0zV7\" /><path d=\"M3 7h1a17 17 0 0 0 8-2 17 17 0 0 0 8 2h1\" /><path d=\"m5 8 3 8a5 5 0 0 1-6 0zV7\" /><path d=\"M7 21h10\" />"
        }
        "heart-handshake" => {
            "<path d=\"M19.414 14.414C21 12.828 22 11.5 22 9.5a5.5 5.5 0 0 0-9.591-3.676.6.6 0 0 1-.818.001A5.5 5.5 0 0 0 2 9.5c0 2.3 1.5 4 3 5.5l5.535 5.362a2 2 0 0 0 2.879.052 2.12 2.12 0 0 0-.004-3 2.124 2.124 0 1 0 3-3 2.124 2.124 0 0 0 3.004 0 2 2 0 0 0 0-2.828l-1.881-1.882a2.41 2.41 0 0 0-3.409 0l-1.71 1.71a2 2 0 0 1-2.828 0 2 2 0 0 1 0-2.828l2.823-2.762\" />"
        }
        "utensils" => {
            "<path d=\"M3 2v7c0 1.1.9 2 2 2h4a2 2 0 0 0 2-2V2\" /><path d=\"M7 2v20\" /><path d=\"M21 15V2a5 5 0 0 0-5 5v6c0 1.1.9 2 2 2zm0 0v7\" />"
        }
        "car" => {
            "<path d=\"M19 17h2c.6 0 1-.4 1-1v-3c0-.9-.7-1.7-1.5-1.9C18.7 10.6 16 10 16 10s-1.3-1.4-2.2-2.3c-.5-.4-1.1-.7-1.8-.7H5c-.6 0-1.1.4-1.4.9l-1.4 2.9A3.7 3.7 0 0 0 2 12v4c0 .6.4 1 1 1h2\" /><circle cx=\"7\" cy=\"17\" r=\"2\" /><path d=\"M9 17h6\" /><circle cx=\"17\" cy=\"17\" r=\"2\" />"
        }
        "flag" => {
            "<path d=\"M4 22V4a1 1 0 0 1 .4-.8A6 6 0 0 1 8 2c3 0 5 2 7.333 2q2 0 3.067-.8A1 1 0 0 1 20 4v10a1 1 0 0 1-.4.8A6 6 0 0 1 16 16c-3 0-5-2-8-2a6 6 0 0 0-4 1.528\" />"
        }
        "presentation" => {
            "<path d=\"M2 3h20\" /><path d=\"M21 3v11a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V3\" /><path d=\"m7 21 5-5 5 5\" />"
        }
        "wrench" => {
            "<path d=\"M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.106-3.105c.32-.322.863-.22.983.218a6 6 0 0 1-8.259 7.057l-7.91 7.91a1 1 0 0 1-2.999-3l7.91-7.91a6 6 0 0 1 7.057-8.259c.438.12.54.662.219.984z\" />"
        }
        "zap" => {
            "<path d=\"M15.914 4a1.5 1.5 0 0 0-2.474-1.561l-9 9A1.5 1.5 0 0 0 5.5 14h4.002a.5.5 0 0 1 .471.666L8.086 20a1.5 1.5 0 0 0 2.475 1.56l9-9A1.5 1.5 0 0 0 18.5 10h-3.997a.5.5 0 0 1-.472-.667z\" />"
        }
        "leaf" => {
            "<path d=\"M11 20a10 10 0 0 0 10-10 25.9 25.9 0 0 0-1.04-7.281 1 1 0 0 0-1.755-.325C15.833 5.5 13 5.5 9.8 6.1A7 7 0 0 0 11 20\" /><path d=\"M2 21a5 5 0 0 1 2.911-4.544C7.613 15.212 8.351 15.24 11 13\" />"
        }
        "globe" => {
            "<circle cx=\"12\" cy=\"12\" r=\"10\" /><path d=\"M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20\" /><path d=\"M2 12h20\" />"
        }
        "map-pin" => {
            "<path d=\"M20 10c0 4.993-5.539 10.193-7.399 11.799a1 1 0 0 1-1.202 0C9.539 20.193 4 14.993 4 10a8 8 0 0 1 16 0\" /><circle cx=\"12\" cy=\"10\" r=\"3\" />"
        }
        "lightbulb" => {
            "<path d=\"M15 14c.2-1 .7-1.7 1.5-2.5 1-.9 1.5-2.2 1.5-3.5A6 6 0 0 0 6 8c0 1 .2 2.2 1.5 3.5.7.7 1.3 1.5 1.5 2.5\" /><path d=\"M9 18h6\" /><path d=\"M10 22h4\" />"
        }
        _ => {
            // 未知或历史遗留 key 一律回退「文件」，和 icon_label 保持同一口径。
            "<path d=\"M20 7h-3a2 2 0 0 1-2-2V2\" /><path d=\"M9 18a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h7l4 4v10a2 2 0 0 1-2 2Z\" /><path d=\"M3 7.6v12.8A1.6 1.6 0 0 0 4.6 22h9.8\" />"
        }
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
        "me" => &[
            ("/me", "我的", "user-round"),
            ("/progress", "公司总览", "gauge"),
            ("/departments", "部门页面", "files"),
            ("/progress/work-items", "工作项管理", "list-checks"),
        ],
        "departments" | "progress" | "reports" => &[
            ("/me", "我的", "user-round"),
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
            let on = if *label == "我的" {
                current == "/me" || current.starts_with("/me/")
            } else if *label == "成员与权限" {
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
        "me" | "departments" | "progress" | "reports" | "board" | "interfaces"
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

/// 登录后的默认首页是「我的」；没有会话信息时仍回旧部门入口作兜底。
/// 顶栏品牌链接、根地址 `/` 与登录后的默认落点共用这一份口径。
pub fn home_path(caps: &Caps) -> &'static str {
    if caps.display_name.is_empty() {
        "/departments"
    } else {
        "/me"
    }
}

fn topbar(current: &str, caps: &Caps, bare: bool) -> String {
    let home = home_path(caps);
    let mut links = String::new();
    for (href, label, prefix) in NAV_SECTIONS.iter() {
        // 「主页」栏目始终对登录会话显示，落点是二级页「我的」；汇报中心仍读工作项。
        let has_session = !caps.display_name.is_empty();
        let visible = match *href {
            "/me" => has_session,
            "/board" => caps.work_items,
            "/reviews" => caps.review,
            "/settings" => caps.admin(),
            _ => true,
        };
        if !visible {
            continue;
        }
        let target = *href;
        let on = if *prefix == "/settings" {
            current.starts_with("/settings")
                || current.starts_with("/admin")
                || current.starts_with("/setup")
                || current.starts_with("/systems")
                || current.starts_with("/system/update")
                || current == "/apps"
        } else if *prefix == "/me" {
            // 「主页」这一栏含「我的」、公司总览、部门页面与工作项管理。
            current.starts_with("/me")
                || current.starts_with("/progress")
                || current.starts_with("/reports")
                || current.starts_with("/departments")
        } else {
            current.starts_with(*prefix)
        };
        let class = if on { " class=\"on\"" } else { "" };
        let icon = if *href == "/me" {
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
    // 只有铺满嵌入页把顶栏改成合并岛；普通页面保持原来的三段式顶栏。
    // 嵌入页顶栏可以键盘聚焦，聚焦即展开；收起态的小横线只负责视觉与鼠标热区。
    let embed_attr = if bare {
        " tabindex=\"0\" data-embed-topbar=\"1\""
    } else {
        ""
    };
    let embed_line = if bare {
        "<span class=\"topbar-line\" aria-hidden=\"true\"></span>"
    } else {
        ""
    };
    format!(
        "<header class=\"topbar\" id=\"topbar\"{embed_attr}><span class=\"bar-glass\" aria-hidden=\"true\"></span><a class=\"brand\" href=\"{home}\" aria-label=\"OAMS 首页\"><img src=\"/static/brand/logo.png\" alt=\"\" height=\"30\"><span class=\"wordmark\">OAMS</span></a><nav class=\"bar-nav\" aria-label=\"主导航\">{links}</nav><div class=\"who\"><span class=\"who-role\">{role}</span><span class=\"account\"><button type=\"button\" class=\"avatar\" id=\"account\" data-wh-popover aria-controls=\"account-menu\" aria-expanded=\"false\" aria-haspopup=\"menu\" aria-label=\"账号菜单\" title=\"账号菜单\">{}</button></span></div>{embed_line}</header>",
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
    bare: bool,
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
    if !actions.is_empty() || bare {
        let mut links = String::new();
        for (href, label) in actions {
            links.push_str(&format!(
                "<a class=\"statusbar-action\" href=\"{}\">{}</a>",
                escape_text(href),
                escape_text(label)
            ));
        }
        if bare {
            // 只有铺满嵌入页有「刷新」：整页重载会重新签发一次性嵌入令牌并重新探活。
            links.push_str("<button type=\"button\" class=\"statusbar-action statusbar-refresh\" id=\"embed-refresh\" aria-label=\"刷新嵌入页\" title=\"刷新嵌入页\"><svg class=\"statusbar-refresh-ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\" focusable=\"false\"><path d=\"M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8\"></path><path d=\"M21 3v5h-5\"></path><path d=\"M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16\"></path><path d=\"M8 16H3v5\"></path></svg><span class=\"statusbar-refresh-label\">刷新</span></button>");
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

  // 嵌入页顶栏：默认收起成小横线；鼠标移到顶部或键盘聚焦时展开，停住/移开/失焦后自动收起。
  var embedTopbar = document.querySelector('html.bare-shell header.topbar');
  if (embedTopbar) {
    var TOPBAR_IDLE_MS = 2200;
    var topbarTimer = null;
    function accountPopoverOpen() {
      var menu = document.getElementById('account-menu');
      return !!(menu && !menu.hidden);
    }
    function focusInsideTopbar() {
      return embedTopbar.contains(document.activeElement);
    }
    function clearTopbarTimer() {
      if (topbarTimer) { window.clearTimeout(topbarTimer); topbarTimer = null; }
    }
    function scheduleTopbarClose(delay) {
      clearTopbarTimer();
      topbarTimer = window.setTimeout(function () {
        topbarTimer = null;
        // 键盘焦点还在顶栏里或账号菜单开着时先不收，稍后再试。
        if (focusInsideTopbar() || accountPopoverOpen()) {
          scheduleTopbarClose(delay == null ? 450 : Math.min(delay, 450));
          return;
        }
        root.classList.remove('topbar-open');
      }, delay == null ? TOPBAR_IDLE_MS : delay);
    }
    function openTopbar() {
      clearTopbarTimer();
      root.classList.add('topbar-open');
      scheduleTopbarClose(TOPBAR_IDLE_MS);
    }
    embedTopbar.addEventListener('pointerenter', openTopbar);
    embedTopbar.addEventListener('pointermove', function () {
      if (root.classList.contains('topbar-open')) scheduleTopbarClose(TOPBAR_IDLE_MS);
      else openTopbar();
    });
    embedTopbar.addEventListener('pointerleave', function () { scheduleTopbarClose(450); });
    embedTopbar.addEventListener('focusin', openTopbar);
    embedTopbar.addEventListener('focusout', function () {
      window.setTimeout(function () {
        if (!focusInsideTopbar()) {
          clearTopbarTimer();
          if (!accountPopoverOpen()) root.classList.remove('topbar-open');
          else scheduleTopbarClose(450);
        }
      }, 0);
    });
    embedTopbar.addEventListener('keydown', function (event) {
      if (event.key === 'Escape') {
        clearTopbarTimer();
        root.classList.remove('topbar-open');
        var active = document.activeElement;
        if (active && active !== embedTopbar && typeof active.blur === 'function') active.blur();
        embedTopbar.blur();
      }
    });
    // 账号菜单挂在 body 末尾：关闭菜单后若焦点也不在顶栏，自动收起。
    document.addEventListener('pointerdown', function (event) {
      if (!embedTopbar.contains(event.target)) {
        window.setTimeout(function () {
          if (!focusInsideTopbar() && !accountPopoverOpen()) root.classList.remove('topbar-open');
        }, 0);
      }
    }, true);
    document.addEventListener('keydown', function (event) {
      if (event.key === 'Escape') {
        window.setTimeout(function () {
          if (!focusInsideTopbar() && !accountPopoverOpen()) root.classList.remove('topbar-open');
        }, 0);
      }
    });
  }

  // 嵌入页底栏「刷新」：整页重载，重新签发一次性嵌入令牌并重新探活；不写任何存储状态。
  var embedRefresh = document.getElementById('embed-refresh');
  if (embedRefresh) {
    embedRefresh.addEventListener('click', function () {
      window.location.reload();
    });
    // 三级页面区可横向滚动：让当前页签尽量完整露出来，其余项仍可横滑查看。
    var tabsBox = document.getElementById('statusbar-tabs');
    var activeTab = tabsBox && tabsBox.querySelector('.statusbar-tab.on');
    if (tabsBox && activeTab) {
      window.requestAnimationFrame(function () {
        var tabRect = activeTab.getBoundingClientRect();
        var tabsRect = tabsBox.getBoundingClientRect();
        if (tabsRect.width <= 0) return;
        var shift = 0;
        if (tabRect.left < tabsRect.left) shift = -(tabsRect.left - tabRect.left);
        if (tabRect.width > tabsRect.width) shift = tabRect.left - tabsRect.left;
        else if (tabRect.right > tabsRect.right) shift = tabRect.right - tabsRect.right;
        if (shift) tabsBox.scrollLeft += shift;
      });
    }
  }

  // 顶栏滚动状态（普通页原胶囊；嵌入页合并岛只加深玻璃投影）。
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
        "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{title} · OAMS</title><link rel=\"stylesheet\" href=\"/static/oams-modules.css?v=13\"><link rel=\"stylesheet\" href=\"/static/oams-shell.css?v=41\"></head><body class=\"auth\">{content}</body></html>"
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
    let shell_class = if bare { " class=\"bare-shell\"" } else { "" };
    format!(
        "<!doctype html><html lang=\"zh-CN\"{shell_class}{dockable}><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{} · OAMS</title><script>try{{var d=document.documentElement;if(d.dataset.railDockable==='1'&&window.innerWidth>=1180&&localStorage.getItem('oams.start.docked')==='true'){{var o=sessionStorage.getItem('oams.start.open');if(o===null||o==='true'){{d.classList.add('rail-docked','rail-shown');}}}}}}catch(e){{}}</script><script src=\"/static/vendor/htmx.min.js?v=5\" defer></script><script src=\"/static/wh-popover.js?v=5\" defer></script><script src=\"/static/wh-select.js?v=5\" defer></script><script src=\"/static/oams-table.js?v=5\" defer></script><link rel=\"stylesheet\" href=\"/static/oams-modules.css?v=13\"><link rel=\"stylesheet\" href=\"/static/oams-collab.css?v=5\"><link rel=\"stylesheet\" href=\"/static/oams-roster.css?v=6\"><script src=\"/static/oams-admin.js?v=3\" defer></script><link rel=\"stylesheet\" href=\"/static/oams-shell.css?v=41\"></head><body>{}{}<div class=\"app-frame no-rail\"><main class=\"{main_class}\"><span class=\"bar-sentinel\" aria-hidden=\"true\"></span>{content}</main></div>{}{}{}{}{}{}{}</body></html>",
        escape_text(title),
        topbar(current, caps, bare),
        start_panel(rails),
        statusbar(current, rails, tabs, actions, bare),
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
        // 登录后的首页统一是「主页」栏目下的二级页「我的」；没有会话名时回旧部门入口。
        let mut caps = Caps::default();
        assert_eq!(home_path(&caps), "/departments");
        caps.display_name = "成员".to_owned();
        assert_eq!(home_path(&caps), "/me");
        caps.company = true;
        caps.work_items = true;
        caps.review = true;
        assert_eq!(home_path(&caps), "/me");
    }

    #[test]
    fn regular_member_topbar_shows_me_as_home() {
        let caps = Caps {
            display_name: "员工".to_owned(),
            ..Caps::default()
        };
        let html = super::topbar("/departments", &caps, false);
        assert!(html.contains("href=\"/me\" class=\"on\""));
        assert!(html.contains("主页</a>"));
        assert!(html.contains("height=\"30\""));
        assert!(!html.contains("topbar-line"));
        assert!(!html.contains("topbar-toggle"));
        assert!(!html.contains("tabindex=\"0\""));
        assert!(!html.contains("href=\"/reviews\""));
        assert!(!html.contains("href=\"/settings\""));
        let admin = Caps {
            company: true,
            work_items: true,
            display_name: "管理员".to_owned(),
            ..Caps::default()
        };
        let html = super::topbar("/me", &admin, false);
        assert!(html.contains("href=\"/me\" class=\"on\""));
        let progress = super::topbar("/progress", &admin, false);
        assert!(progress.contains("href=\"/me\" class=\"on\""));
        let embed = super::topbar("/progress", &admin, true);
        assert!(embed.contains("class=\"topbar-line\""));
        assert!(embed.contains("tabindex=\"0\""));
        assert!(embed.contains("data-embed-topbar=\"1\""));
        assert!(!embed.contains("topbar-toggle"));
    }

    #[test]
    fn me_is_second_level_under_home_column() {
        let items = rails("/me");
        let active: Vec<&str> = items
            .iter()
            .filter(|(_, _, on)| *on)
            .map(|(_, label, _)| label.as_str())
            .collect();
        assert_eq!(active, vec!["我的"]);
        let labels: Vec<&str> = items.iter().map(|(_, label, _)| label.as_str()).collect();
        assert_eq!(&labels[..3], &["我的", "公司总览", "部门页面"]);
        let progress = rails("/progress");
        assert!(progress.iter().any(|(_, label, on)| label == "我的" && !on));
        assert!(
            progress
                .iter()
                .any(|(_, label, on)| label == "公司总览" && *on)
        );
        let department = rails("/departments/abc");
        assert!(
            department
                .iter()
                .any(|(_, label, on)| label == "我的" && !on)
        );
    }

    #[test]
    fn embedded_topbar_expands_on_hover_and_auto_collapses() {
        assert!(super::SHELL_SCRIPT.contains("html.bare-shell header.topbar"));
        assert!(super::SHELL_SCRIPT.contains("pointerenter"));
        assert!(super::SHELL_SCRIPT.contains("pointerleave"));
        assert!(super::SHELL_SCRIPT.contains("topbar-open"));
        assert!(super::SHELL_SCRIPT.contains("scheduleTopbarClose"));
        assert!(super::SHELL_SCRIPT.contains("TOPBAR_IDLE_MS"));
        assert!(super::SHELL_SCRIPT.contains("pointermove"));
        assert!(!super::SHELL_SCRIPT.contains("oams.topbar.collapsed"));
        assert!(!super::SHELL_SCRIPT.contains("topbar-toggle"));
    }

    #[test]
    fn bare_page_gets_bare_shell_class_only_when_bare() {
        let caps = Caps {
            display_name: "管理员".to_owned(),
            company: true,
            ..Caps::default()
        };
        let embed = super::page_caps_bare("嵌入页", &[], &[], &[], "<div></div>", &caps);
        assert!(embed.contains("<html lang=\"zh-CN\" class=\"bare-shell\">"));
        assert!(!embed.contains("topbar-toggle"));
        assert!(embed.contains("id=\"embed-refresh\""));
        let normal = super::page_caps("普通页", &[], &[], &[], "<div></div>", &caps);
        assert!(normal.contains("<html lang=\"zh-CN\">"));
        assert!(!normal.contains("<html lang=\"zh-CN\" class=\"bare-shell\""));
        assert!(!normal.contains("data-embed-topbar"));
        assert!(!normal.contains("<span class=\"topbar-line\""));
        assert!(!normal.contains("id=\"embed-refresh\""));
    }

    #[test]
    fn embedded_refresh_button_only_rendered_for_bare_statusbar() {
        let tabs = vec![(
            "/departments/org/page".to_owned(),
            "嵌入页".to_owned(),
            true,
        )];
        let actions = vec![("/new".to_owned(), "＋ 新页面".to_owned())];
        let bare = super::statusbar("/departments/org/page", &[], &tabs, &actions, true);
        let action_at = bare.find("＋ 新页面").expect("action");
        let refresh_at = bare.find("id=\"embed-refresh\"").expect("refresh");
        assert!(refresh_at > action_at);
        assert!(bare.contains("type=\"button\""));
        assert!(bare.contains("aria-label=\"刷新嵌入页\""));
        assert!(bare.contains("title=\"刷新嵌入页\""));
        assert!(bare.contains("statusbar-refresh-label\">刷新</span>"));
        assert!(bare.contains("statusbar-refresh-ico"));
        let bare_empty = super::statusbar("/departments/org/page", &[], &tabs, &[], true);
        assert!(bare_empty.contains("id=\"embed-refresh\""));
        assert!(bare_empty.contains("statusbar-sep"));
        let normal = super::statusbar("/departments/org/page", &[], &tabs, &actions, false);
        assert!(!normal.contains("id=\"embed-refresh\""));
        assert!(!normal.contains("刷新嵌入页"));
        assert!(normal.contains("＋ 新页面"));
    }

    #[test]
    fn embedded_refresh_reloads_page_from_shell_script() {
        assert!(super::SHELL_SCRIPT.contains("getElementById('embed-refresh')"));
        assert!(super::SHELL_SCRIPT.contains("window.location.reload()"));
        assert!(super::SHELL_SCRIPT.contains("statusbar-tab.on"));
        assert!(!super::SHELL_SCRIPT.contains("oams.embed.refresh"));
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
