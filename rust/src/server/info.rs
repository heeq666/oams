//! 只读的信息页：花名册、使用文档、AI 接入指南。

use super::pages::{HUMAN_MEMBER, escape_text};
use super::session::{digest, private};
use axum::{
    extract::State,
    http::{HeaderMap, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use sqlx::PgPool;
use std::collections::BTreeMap;

const ROSTER_FROM: &str = "
FROM oams.workforce_members m
LEFT JOIN LATERAL (
  SELECT p.title, o.name AS org_name, o.org_code
    FROM oams.position_assignments a
    JOIN oams.positions p USING (position_id)
    JOIN oams.org_units o USING (org_unit_id)
   WHERE a.member_id = m.member_id
     AND a.status IN ('active', 'scheduled')
     AND a.starts_at <= now()
     AND (a.ends_at IS NULL OR now() < a.ends_at)
   ORDER BY a.starts_at DESC LIMIT 1) pa ON true
WHERE EXISTS (SELECT 1 FROM member)";

/// 花名册：在册的人按部门分组；只要登录就能看，不另要权限。
pub(super) async fn roster(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = super::session::cookie(&headers) else {
        return private(Redirect::to("/login?next=/roster"));
    };
    let sql = format!(
        "{HUMAN_MEMBER} SELECT COALESCE(jsonb_agg(jsonb_build_array(
            m.member_id::text, COALESCE(m.username, m.employee_code), m.display_name, m.employment_status,
            COALESCE(pa.title, ''), COALESCE(pa.org_name, ''))
            ORDER BY (m.employment_status <> 'active'), pa.org_code NULLS LAST, m.display_name),
            '[]')::text {ROSTER_FROM}"
    );
    let body = sqlx::query_scalar::<_, String>(&sql)
        .bind(digest(token))
        .fetch_optional(&pool)
        .await
        .ok()
        .flatten();
    let Some(body) = body else {
        return private(Redirect::to("/login?next=/roster"));
    };
    let rows: Vec<(String, Option<String>, String, String, String, String)> =
        serde_json::from_str(&body).unwrap_or_default();
    let mut groups: BTreeMap<String, Vec<(String, String, String, bool)>> = BTreeMap::new();
    for (_member_id, code, name, status, title, org) in rows {
        let org = if org.is_empty() {
            "还没归到部门".to_owned()
        } else {
            org
        };
        let on = status == "active";
        groups.entry(org).or_default().push((
            name,
            code.unwrap_or_default(),
            if title.is_empty() {
                "还没分配岗位".to_owned()
            } else {
                title
            },
            on,
        ));
    }
    let mut table = String::from(
        "<h1>花名册</h1><p class=\"sub\">全公司在册 <span id=\"roster-total\"></span> 人，按部门排。要找人先看部门，再顺着名字往下看。</p><div class=\"roster-search\"><input type=\"search\" id=\"roster-q\" class=\"roster-q\" autocomplete=\"off\" placeholder=\"搜姓名、账号、部门、岗位\" aria-label=\"在花名册里搜\"></div><table class=\"roster-table\"><colgroup><col class=\"roster-col-name\"><col class=\"roster-col-code\"><col class=\"roster-col-title\"><col class=\"roster-col-state\"></colgroup><thead><tr><th>姓名</th><th>账号</th><th>岗位</th><th>状态</th></tr></thead>",
    );
    let mut total = 0usize;
    for (org, people) in groups {
        total += people.len();
        table.push_str(&format!(
            "<tbody data-roster-group><tr class=\"roster-dept\"><th colspan=\"4\">{}<span class=\"roster-count\">{}</span></th></tr>",
            escape_text(&org),
            people.len()
        ));
        for (name, code, title, on) in people {
            let search = escape_text(&format!("{name} {code} {org} {title}"));
            table.push_str(&format!(
                "<tr data-roster-row data-search=\"{search}\"><td>{}</td><td class=\"mono\">{}</td><td>{}</td><td>{}</td></tr>",
                escape_text(&name),
                escape_text(if code.is_empty() { "—" } else { &code }),
                escape_text(&title),
                if on {
                    "<span class=\"roster-on\">在职</span>"
                } else {
                    "<span class=\"roster-off\">不在职</span>"
                }
            ));
        }
        table.push_str("</tbody>");
    }
    table.push_str("</table><p class=\"roster-empty\" id=\"roster-empty\" hidden>花名册里没有匹配此姓名的成员。</p>");
    table.push_str(&format!(
        "<script>(function(){{document.getElementById('roster-total').textContent='{total}';var q=document.getElementById('roster-q');var groups=Array.prototype.slice.call(document.querySelectorAll('[data-roster-group]'));var empty=document.getElementById('roster-empty');if(!q||!groups.length)return;function apply(){{var word=q.value.trim().toLowerCase();var shown=0;groups.forEach(function(group){{var hit=0;Array.prototype.forEach.call(group.querySelectorAll('[data-roster-row]'),function(row){{var match=!word||(row.getAttribute('data-search')||'').toLowerCase().indexOf(word)>=0;row.hidden=!match;if(match){{hit+=1;shown+=1;}}}});group.hidden=hit===0;}});empty.hidden=shown!==0;}}q.addEventListener('input',apply);}})();</script>"
    ));
    let caps = super::shell::caps(&pool, token).await;
    private(Html(super::shell::page_at(
        "/roster",
        "花名册",
        &super::shell::rails(""),
        &[],
        &[],
        &table,
        &caps,
    )))
}

const HELP: &str = "<div class=\"pagehead\"><h1>使用文档</h1></div>\
<section class=\"card\"><h2>日常使用</h2>\
<p>从「开始」选择部门，再从底栏打开要填报或查询的页面。汇报时写明进展和依据；标记阻塞时写清卡在哪、需要谁决定。</p>\
<p>在「进度中心」查看部门进展；点进相应部门核对原始记录。找不到页面时，请向部门负责人确认查看权限。</p></section>\
<section class=\"card\"><h2>部门建页与送审</h2><ol>\
<li>先确认页面的适用部门、岗位与记录内容。</li>\
<li>建立草稿，先用示例数据试填和回读，确认字段、筛选和状态符合需求。</li>\
<li>提交给有权审核的负责人。送审后仍需等页面启用；退回时按审核意见修改再提交。</li></ol></section>\
<section class=\"card\"><h2>AI 接入</h2>\
<p>在「连接 AI」复制指令，然后在 AI 中新开对话，粘贴并发送。将返回的六位连接码填回 OAMS，或打开确认链接。核对应用名称和有效期后，一次确认当前账号的全部可委托权限。</p>\
<p><a href=\"/connect-guide\">查看 AI 接入指南</a> · <a href=\"/apps\">打开连接 AI</a></p>\
<p>授权后回到原对话，让 AI 完成连接；不再使用时，在「我的授权」断开。</p></section>";

pub(super) async fn help(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let Some(token) = super::session::cookie(&headers) else {
        return private(Redirect::to("/login?next=/settings/help"));
    };
    let caps = super::shell::caps(&pool, token).await;
    private(Html(super::shell::page_caps(
        "使用文档",
        &super::shell::rails("/settings/help"),
        &[],
        &[],
        HELP,
        &caps,
    )))
}

const SCOPES: [(&str, &str); 9] = [
    ("entries:read:dept", "读取本部门记录"),
    ("interfaces:draft", "制作页面草稿与送审"),
    ("entries:write", "填报记录"),
    ("interfaces:review", "审核页面"),
    ("work_items:read:dept", "读取本部门工作项"),
    ("reports:submit", "申报进度"),
    ("collab:read", "读取协作消息"),
    ("collab:post", "代为发言"),
    ("queries:execute", "运行页面声明的查询"),
];

/// AI 接入指南：给还没拿到授权的 AI 看，不含组织数据。
pub(super) async fn guide() -> Response {
    let mut text = String::from(
        "# OAMS AI 接入指南\n\nOAMS 是组织应用中台。各部门用页面录入、查询和处理业务记录，也可用工作项汇报进度、在协作室交流。AI 代表当前成员工作，操作范围同时受授权项、成员权限、部门和页面规则限制。\n\n## 可用范围\n\n",
    );
    for (scope, label) in SCOPES {
        text.push_str(&format!("- {scope}：{label}\n"));
    }
    text.push_str(
        "\n## 连接步骤\n\n1. 向同一站点 POST /api/apps/codes 申请连接码，正文为 JSON：{\"name\":\"客户端名称\",\"scopes\":[上面九项],\"purpose\":\"连接 AI\"}。申请本身不授予权限。\n2. 把返回的 code 和 connect_url 交给成员：连接码十分钟内有效，打开确认页点「允许连接」。\n3. 确认后 POST /api/apps/token，正文 {\"code\":\"该连接码\"}，拿到短期票；票的有效期不超过成员授权时限。\n4. 之后所有请求带 Authorization: Bearer <票>。可在 GET /v1/me 核对身份与范围。\n\n## 约束\n\n- 组织管理、成员与权限调整不向 AI 授权。\n- 断开在「连接 AI → 我的授权」；断开后票立即失效。\n- 页面制作只能产出草稿并送审，启用由人决定。\n",
    );
    (
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        text,
    )
        .into_response()
}
