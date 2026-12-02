//! 网页外壳：顶栏（一级栏目）、底栏的开始面板（二级）、三级页签与动作区。
//!
//! 结构照搬 Python 的 base.html：顶栏只放一级栏目；「开始」面板里放当前一级下面的
//! 二级项；底栏那排是当前二级项底下固定的三级页面，由调用方按权限算好传进来。

use super::pages::escape_text;

pub const NAV_SECTIONS: [(&str, &str); 2] = [("/departments", "部门应用"), ("/collab", "协作室")];

/// 当前一级栏目下的二级导航。
pub fn rails(current: &str) -> Vec<(String, String, bool)> {
    [
        ("/departments", "部门页面"),
        ("/progress", "进度中心"),
        ("/board", "工作看板"),
        ("/reviews", "页面审核"),
        ("/apps", "连接 AI"),
        ("/collab", "协作室"),
        ("/admin/work-items", "工作项"),
        ("/admin/members", "成员"),
        ("/admin/positions", "岗位"),
        ("/admin/grants", "成员与权限"),
        ("/admin/audit", "审计"),
        ("/settings", "设置"),
        ("/activities", "活动"),
    ]
    .iter()
    .map(|(href, label)| (href.to_string(), label.to_string(), *href == current))
    .collect()
}

fn topbar() -> String {
    let mut links = String::new();
    for (href, label) in NAV_SECTIONS {
        links.push_str(&format!("<a href=\"{href}\">{label}</a>"));
    }
    format!(
        "<header class=\"topbar\"><a class=\"brand\" href=\"/departments\">OAMS</a><nav>{links}</nav><div class=\"who\"><form method=\"post\" action=\"/logout\" class=\"inline\"><button class=\"statusbar-action\" type=\"submit\">退出</button></form></div></header>"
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
    let has_rails = rails.iter().any(|(_, _, _)| true);
    let start = format!(
        "<button type=\"button\" class=\"start-btn\" id=\"start-btn\" aria-controls=\"start-panel\" aria-expanded=\"false\" aria-haspopup=\"true\" aria-label=\"开始\" title=\"开始\"{}><svg viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.6\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\" focusable=\"false\"><rect x=\"4\" y=\"4\" width=\"7\" height=\"7\" rx=\"1.6\"></rect><rect x=\"13\" y=\"4\" width=\"7\" height=\"7\" rx=\"1.6\"></rect><rect x=\"4\" y=\"13\" width=\"7\" height=\"7\" rx=\"1.6\"></rect><rect x=\"13\" y=\"13\" width=\"7\" height=\"7\" rx=\"1.6\"></rect></svg></button>",
        if has_rails { "" } else { " hidden" }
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

/// 一整页：顶栏 + 开始面板 + 内容 + 底栏。
pub fn page(
    title: &str,
    rails: &[(String, String, bool)],
    tabs: &[(String, String, bool)],
    actions: &[(String, String)],
    content: &str,
) -> String {
    format!(
        "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{} · OAMS</title><script src=\"/static/vendor/htmx.min.js?v=3\" defer></script><link rel=\"stylesheet\" href=\"/static/oams-modules.css?v=3\"><link rel=\"stylesheet\" href=\"/static/oams-collab.css?v=3\"><link rel=\"stylesheet\" href=\"/static/oams-roster.css?v=3\"><link rel=\"stylesheet\" href=\"/static/oams-shell.css?v=3\"></head><body>{}<main class=\"page-body\">{content}</main>{}{}<script>(function(){{var b=document.getElementById('start-btn'),p=document.getElementById('start-panel');if(!b||!p)return;b.addEventListener('click',function(e){{e.stopPropagation();var open=p.hidden;p.hidden=!open;b.setAttribute('aria-expanded',open?'true':'false');}});document.addEventListener('click',function(){{p.hidden=true;b.setAttribute('aria-expanded','false');}});}})();</script></body></html>",
        escape_text(title),
        topbar(),
        start_panel(rails),
        statusbar(rails, tabs, actions)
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
