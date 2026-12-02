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

/// 当前一级栏目下的二级导航。
pub fn rails(current: &str) -> Vec<(String, String, bool)> {
    [
        ("/departments", "部门页面"),
        ("/progress", "进度中心"),
        ("/board", "工作看板"),
        ("/reviews", "页面审核"),
        ("/apps", "连接 AI"),
        ("/collab", "协作室"),
        ("/admin/members", "成员"),
        ("/admin/positions", "岗位"),
        ("/admin/work-items", "工作项"),
        ("/admin/grants", "成员与权限"),
        ("/admin/audit", "审计"),
        ("/settings", "设置"),
        ("/activities", "活动"),
    ]
    .iter()
    .map(|(href, label)| (href.to_string(), label.to_string(), *href == current))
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
        items.push_str(&format!(
            "<a class=\"{class}\" href=\"{}\"{current}><span class=\"start-label\">{}</span></a>",
            escape_text(href),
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

const SHELL_SCRIPT: &str = "<script>(function(){var b=document.getElementById('start-btn'),p=document.getElementById('start-panel');if(b&&p){b.addEventListener('click',function(e){e.stopPropagation();var open=p.hidden;p.hidden=!open;b.setAttribute('aria-expanded',open?'true':'false');});document.addEventListener('click',function(){p.hidden=true;b.setAttribute('aria-expanded','false');});}var bar=document.getElementById('topbar'),sentinel=document.querySelector('.bar-sentinel');if(bar&&sentinel&&('IntersectionObserver' in window)){var main=document.querySelector('.app-frame > main');var scroller=main&&main.scrollHeight>main.clientHeight+1?main:null;new IntersectionObserver(function(entries){for(var i=0;i<entries.length;i++){bar.classList.toggle('is-scrolled',!entries[i].isIntersecting);}},{root:scroller,threshold:0}).observe(sentinel);}})();</script>";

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
        .map(|(href, _, _)| href.as_str())
        .unwrap_or("");
    format!(
        "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{} · OAMS</title><script src=\"/static/vendor/htmx.min.js?v=4\" defer></script><script src=\"/static/wh-popover.js?v=4\" defer></script><script src=\"/static/wh-select.js?v=4\" defer></script><script src=\"/static/oams-table.js?v=4\" defer></script><link rel=\"stylesheet\" href=\"/static/oams-modules.css?v=4\"><link rel=\"stylesheet\" href=\"/static/oams-collab.css?v=4\"><link rel=\"stylesheet\" href=\"/static/oams-roster.css?v=4\"><link rel=\"stylesheet\" href=\"/static/oams-shell.css?v=4\"></head><body>{}{}<div class=\"app-frame no-rail\"><main class=\"page-body\"><span class=\"bar-sentinel\" aria-hidden=\"true\"></span>{content}</main></div>{}{}{}</body></html>",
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
