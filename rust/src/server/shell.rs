//! 网页外壳：顶栏（浮动胶囊）、底栏开始面板与三级页签、账号菜单。
//!
//! 结构与 Python 的 base.html 一致：顶栏只放一级栏目，开始面板里是当前栏目下的
//! 二级项，底栏那排是当前二级项底下固定的三级页面；浮层交给 wh-popover.js。

use super::pages::escape_text;

/// 顶栏一级栏目 `(href, 文本, 归属前缀)`。
const NAV_SECTIONS: [(&str, &str, &str); 4] = [
    ("/departments", "部门页面", "/departments"),
    ("/progress", "进度", "/progress"),
    ("/reviews", "审核", "/reviews"),
    ("/settings", "设置", "/settings"),
];

/// 左栏图标：与 Python 的 `_rail_icons.html` 同一份 Lucide 线条。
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
        "megaphone" => {
            "<path d=\"m3 11 18-5v12L3 14v-3z\" /><path d=\"M11.6 16.8a3 3 0 1 1-5.8-1.6\" />"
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
pub fn rails(current: &str) -> Vec<(String, String, bool)> {
    [
        ("/departments", "部门页面", "files"),
        ("/progress", "进度中心", "gauge"),
        ("/board", "工作看板", "clipboard-list"),
        ("/reviews", "页面审核", "clipboard-check"),
        ("/apps", "连接 AI", "monitor"),
        ("/collab", "协作室", "megaphone"),
        ("/admin/members", "成员", "users"),
        ("/admin/positions", "岗位", "briefcase"),
        ("/admin/work-items", "工作项", "list-checks"),
        ("/admin/grants", "成员与权限", "shield-check"),
        ("/admin/audit", "审计", "history"),
        ("/settings", "设置", "sliders-horizontal"),
        ("/activities", "活动", "megaphone"),
    ]
    .iter()
    .map(|(href, label, icon)| {
        (
            format!("{href}|{icon}"),
            label.to_string(),
            *href == current,
        )
    })
    .collect()
}

fn topbar(current: &str) -> String {
    let mut links = String::new();
    for (href, label, prefix) in NAV_SECTIONS.iter() {
        let on = if *prefix == "/settings" {
            current.starts_with("/settings")
                || current.starts_with("/admin")
                || current.starts_with("/setup")
        } else {
            current.starts_with(*prefix)
        };
        let class = if on { " class=\"on\"" } else { "" };
        links.push_str(&format!("<a href=\"{href}\"{class}>{label}</a>"));
    }
    format!(
        "<header class=\"topbar\" id=\"topbar\"><span class=\"bar-glass\" aria-hidden=\"true\"></span><a class=\"brand\" href=\"/departments\" aria-label=\"OAMS 首页\"><img src=\"/static/brand/logo.png\" alt=\"\" height=\"30\"><span class=\"wordmark\">OAMS</span></a><nav class=\"bar-nav\" aria-label=\"主导航\">{links}</nav><div class=\"who\"><span class=\"who-role\"></span><span class=\"account\"><button type=\"button\" class=\"avatar\" id=\"account\" data-wh-popover aria-controls=\"account-menu\" aria-expanded=\"false\" aria-haspopup=\"menu\" aria-label=\"账号菜单\" title=\"账号菜单\">O</button></span></div></header>"
    )
}

fn start_panel(rails: &[(String, String, bool)]) -> String {
    let mut items = String::new();
    for (href, label, on) in rails {
        let class = if *on { "start-item on" } else { "start-item" };
        let current = if *on { " aria-current=\"page\"" } else { "" };
        let (path, icon) = href.split_once('|').unwrap_or((href.as_str(), "files"));
        items.push_str(&format!(
            "<a class=\"{class}\" href=\"{}\"{current} aria-label=\"{}\" title=\"{}\"><svg class=\"rail-ico\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.6\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\" focusable=\"false\">{}</svg><span class=\"start-label\">{}</span></a>",
            escape_text(path),
            escape_text(label),
            escape_text(label),
            rail_icon(icon),
            escape_text(label)
        ));
    }
    format!(
        "<nav class=\"start-panel\" id=\"start-panel\" aria-label=\"开始\" hidden>{items}</nav>"
    )
}

fn statusbar(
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
    format!(
        "<div class=\"statusbar\" id=\"statusbar\">{start}<div class=\"statusbar-tabs\" id=\"statusbar-tabs\" aria-label=\"本栏目的页面\">{tab_links}</div>{tail}<div class=\"statusbar-right\"><a class=\"statusbar-roster\" href=\"/roster\"><span class=\"label\">花名册</span></a><a class=\"statusbar-roster\" href=\"/settings/help\"><span class=\"label\">使用文档</span></a></div></div>"
    )
}

fn account_menu() -> String {
    "<div class=\"wh-popover account-menu\" id=\"account-menu\" role=\"menu\" aria-label=\"账号\" hidden><a class=\"menu-item\" role=\"menuitem\" href=\"/apps\">连接 AI</a><a class=\"menu-item\" role=\"menuitem\" href=\"/settings/help\">使用文档</a><form method=\"post\" action=\"/logout\" class=\"inline\"><button type=\"submit\" class=\"menu-item\" role=\"menuitem\">退出登录</button></form></div>".to_owned()
}

const SHELL_SCRIPT: &str = "<script>(function(){var b=document.getElementById('start-btn'),p=document.getElementById('start-panel');if(b&&p){var close=function(){if(p.hidden)return;p.classList.remove('is-open');p.classList.add('is-closing');b.setAttribute('aria-expanded','false');window.setTimeout(function(){if(!p.classList.contains('is-open')){p.hidden=true;p.classList.remove('is-closing');}},170);};b.addEventListener('click',function(e){e.stopPropagation();if(p.hidden){p.hidden=false;p.classList.remove('is-closing');window.requestAnimationFrame(function(){p.classList.add('is-open');});b.setAttribute('aria-expanded','true');}else{close();}});document.addEventListener('mousedown',function(e){if(!p.hidden&&!p.contains(e.target)&&e.target!==b){close();}});document.addEventListener('keydown',function(e){if(e.key==='Escape'){close();}});}var bar=document.getElementById('topbar'),sentinel=document.querySelector('.bar-sentinel');if(bar&&sentinel&&('IntersectionObserver' in window)){var main=document.querySelector('.app-frame > main');var scroller=main&&main.scrollHeight>main.clientHeight+1?main:null;new IntersectionObserver(function(entries){for(var i=0;i<entries.length;i++){bar.classList.toggle('is-scrolled',!entries[i].isIntersecting);}},{root:scroller,threshold:0}).observe(sentinel);}})();</script>";

/// 登录页：不带顶栏与底栏，居中的一张卡（与 Python 的 login.html 同一套标记）。
pub fn auth_page(content: &str) -> String {
    format!(
        "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>登录 · OAMS</title><link rel=\"stylesheet\" href=\"/static/oams-modules.css?v=5\"><link rel=\"stylesheet\" href=\"/static/oams-shell.css?v=5\"></head><body class=\"auth\">{content}</body></html>"
    )
}

/// 一整页：顶栏 + 内容 + 开始面板 + 底栏 + 账号菜单。
pub fn page(
    title: &str,
    rails: &[(String, String, bool)],
    tabs: &[(String, String, bool)],
    actions: &[(String, String)],
    content: &str,
) -> String {
    let current = rails
        .iter()
        .find(|(_, _, on)| *on)
        .map(|(href, _, _)| href.split('|').next().unwrap_or(href.as_str()))
        .unwrap_or("");
    format!(
        "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{} · OAMS</title><script src=\"/static/vendor/htmx.min.js?v=5\" defer></script><script src=\"/static/wh-popover.js?v=5\" defer></script><script src=\"/static/wh-select.js?v=5\" defer></script><script src=\"/static/oams-table.js?v=5\" defer></script><link rel=\"stylesheet\" href=\"/static/oams-modules.css?v=5\"><link rel=\"stylesheet\" href=\"/static/oams-collab.css?v=5\"><link rel=\"stylesheet\" href=\"/static/oams-roster.css?v=5\"><link rel=\"stylesheet\" href=\"/static/oams-shell.css?v=5\"></head><body>{}{}<div class=\"app-frame no-rail\"><main class=\"page-body\"><span class=\"bar-sentinel\" aria-hidden=\"true\"></span>{content}</main></div>{}{}{}</body></html>",
        escape_text(title),
        topbar(current),
        start_panel(rails),
        statusbar(rails, tabs, actions),
        account_menu(),
        SHELL_SCRIPT
    )
}

/// 旧页面自带整页 HTML：取 `<main>` 里面的内容，套同一套外壳。
pub fn upgrade(html: &str, title: &str, current: &str) -> String {
    let content = match (html.find("<main>"), html.rfind("</main>")) {
        (Some(start), Some(end)) if end > start => &html[start + 6..end],
        _ => html,
    };
    page(title, &rails(current), &[], &[], content)
}
