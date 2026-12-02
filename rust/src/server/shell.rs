//! 网页外壳：顶栏、左侧导航与内容区的同一份框架。
//!
//! 顶栏只放全站一级栏目；左栏放当前栏目的二级页面（部门页清单、协作会话）。

use super::pages::escape_text;

/// 外壳的一页：`title` 是页名，`sidebar` 是左栏 HTML（空则不画），`content` 是页面主体。
pub fn frame(title: &str, sidebar: &str, content: &str) -> String {
    let aside = if sidebar.is_empty() {
        String::new()
    } else {
        format!("<aside class=\"shell-side\">{sidebar}</aside>")
    };
    format!(
        "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{} · OAMS</title><script src=\"/static/vendor/htmx.min.js\" defer></script><link rel=\"stylesheet\" href=\"/static/oams-modules.css\"><link rel=\"stylesheet\" href=\"/static/oams-collab.css\"><link rel=\"stylesheet\" href=\"/static/oams-shell.css\"></head><body><header class=\"topbar\"><a class=\"brand\" href=\"/departments\">OAMS</a><nav><a href=\"/departments\">部门页面</a><a href=\"/progress\">进度</a><a href=\"/reviews\">审核</a><a href=\"/apps\">连接 AI</a><a href=\"/collab\">协作室</a></nav><form method=\"post\" action=\"/logout\" class=\"who\"><button class=\"shell-link\" type=\"submit\">退出</button></form></header><div class=\"shell-frame\">{aside}<main class=\"shell-main\">{content}</main></div></body></html>",
        escape_text(title)
    )
}

/// 把一页已有的 HTML（自带的 doctype 与 `<main>` 外壳）收进同一套顶栏。
///
/// 旧页面按自己的写法生成了整页，这里只取 `<main>` 里面的内容；取不到就原样放进去。
pub fn upgrade(html: &str, title: &str) -> String {
    let content = match (html.find("<main>"), html.rfind("</main>")) {
        (Some(start), Some(end)) if end > start => &html[start + 6..end],
        _ => html,
    };
    frame(title, "", content)
}

/// 左栏里的一组链接，`(href, 文本, 是否当前)`。
pub fn nav_list(heading: &str, items: &[(String, String, bool)]) -> String {
    let mut html = format!(
        "<section class=\"shell-side-group\"><h2>{}</h2><ul>",
        escape_text(heading)
    );
    for (href, label, current) in items {
        if *current {
            html.push_str(&format!(
                "<li><a class=\"is-current\" href=\"{}\" aria-current=\"page\">{}</a></li>",
                escape_text(href),
                escape_text(label)
            ));
        } else {
            html.push_str(&format!(
                "<li><a href=\"{}\">{}</a></li>",
                escape_text(href),
                escape_text(label)
            ));
        }
    }
    html.push_str("</ul></section>");
    html
}
