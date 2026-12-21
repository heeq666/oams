//! 只读的信息页：花名册、使用文档、AI 接入指南。

use super::pages::{HUMAN_MEMBER, escape_text};
use super::people::{AccountDisplay, account_display, first_initial, status_label, status_rank};
use super::session::{digest, private};
use axum::{
    extract::{Query, State},
    http::{HeaderMap, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};

#[derive(Clone)]
struct RosterOrg {
    id: String,
    code: String,
    name: String,
    icon: String,
    parent: String,
}

#[derive(Clone)]
struct RosterPerson {
    name: String,
    status: String,
    title: String,
    org_id: String,
    account: AccountDisplay,
    initial: String,
    search: String,
}

fn flatten_roster_orgs(orgs: &[RosterOrg]) -> Vec<(usize, usize)> {
    let mut children: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, org) in orgs.iter().enumerate() {
        children.entry(org.parent.clone()).or_default().push(index);
    }
    fn visit(
        orgs: &[RosterOrg],
        children: &HashMap<String, Vec<usize>>,
        index: usize,
        depth: usize,
        out: &mut Vec<(usize, usize)>,
        visited: &mut HashSet<usize>,
    ) {
        if !visited.insert(index) {
            return;
        }
        out.push((index, depth));
        if let Some(kids) = children.get(&orgs[index].id) {
            for kid in kids {
                visit(orgs, children, *kid, depth + 1, out, visited);
            }
        }
    }
    let mut out = Vec::new();
    let mut visited = HashSet::new();
    for (index, org) in orgs.iter().enumerate() {
        if org.parent.is_empty() {
            visit(orgs, &children, index, 0, &mut out, &mut visited);
        }
    }
    for index in 0..orgs.len() {
        if !visited.contains(&index) {
            visit(orgs, &children, index, 0, &mut out, &mut visited);
        }
    }
    out
}

#[derive(Deserialize, Default)]
pub(super) struct RosterView {
    _view: Option<String>,
}

/// 花名册：在册的人按部门卡片分组；只要登录就能看，不另要权限。
/// 默认按部门卡片展示，右上角可切到紧凑简表；搜索、部门、状态筛选写入地址栏。
pub(super) async fn roster(
    State(pool): State<PgPool>,
    Query(_query): Query<RosterView>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = super::session::cookie(&headers) else {
        return private(Redirect::to("/login?next=/roster"));
    };
    let sql = format!(
        "{HUMAN_MEMBER} SELECT COALESCE(jsonb_agg(jsonb_build_array(
            COALESCE(m.username, ''), COALESCE(m.employee_code, ''),
            m.display_name, m.employment_status,
            COALESCE(pa.title, ''), COALESCE(pa.org_id, ''), COALESCE(pa.org_name, ''),
            COALESCE(ext.provider_name, ''), (ext.identity_id IS NOT NULL)
        ) ORDER BY (m.employment_status <> 'active'), m.display_name), '[]')::text
        FROM oams.workforce_members m
        CROSS JOIN member self_member
        LEFT JOIN LATERAL (
            SELECT p.title, o.org_unit_id::text AS org_id, o.name AS org_name
              FROM oams.position_assignments a
              JOIN oams.positions p USING (position_id)
              JOIN oams.org_units o USING (org_unit_id)
             WHERE a.member_id = m.member_id
               AND a.status IN ('active', 'scheduled')
               AND a.starts_at <= now()
               AND (a.ends_at IS NULL OR now() < a.ends_at)
             ORDER BY CASE a.assignment_type WHEN 'primary' THEN 0 WHEN 'concurrent' THEN 1 ELSE 2 END,
                      a.starts_at DESC
             LIMIT 1
        ) pa ON true
        LEFT JOIN LATERAL (
            SELECT i.identity_id::text, COALESCE(ip.name, '') AS provider_name
              FROM oams.member_external_identities i
              LEFT JOIN oams.identity_providers ip ON ip.provider_id::text = i.provider
             WHERE i.member_id = m.member_id AND i.status = 'active'
             ORDER BY i.linked_at DESC
             LIMIT 1
        ) ext ON true
        WHERE EXISTS (SELECT 1 FROM member)"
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
    type Row = (
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        bool,
    );
    let rows: Vec<Row> = serde_json::from_str(&body).unwrap_or_default();
    let org_rows: Vec<(String, String, String, String, String, String)> = sqlx::query_as(
        "SELECT org_unit_id::text, org_code, name, COALESCE(icon_key, 'files'),
                COALESCE(parent_org_unit_id::text, ''), status
           FROM oams.org_units
          ORDER BY (unit_type <> 'company'), org_code, name",
    )
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    let orgs: Vec<RosterOrg> = org_rows
        .into_iter()
        .map(|(id, code, name, icon, parent, _status)| RosterOrg {
            id,
            code,
            name,
            icon,
            parent,
        })
        .collect();
    let flat = flatten_roster_orgs(&orgs);
    let org_ids: HashSet<String> = orgs.iter().map(|org| org.id.clone()).collect();

    let mut total = 0usize;
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut groups: HashMap<String, Vec<RosterPerson>> = HashMap::new();
    let mut unassigned: Vec<RosterPerson> = Vec::new();
    for (username, employee_code, name, status, title, org_id, org_name, provider, bound) in rows {
        total += 1;
        *counts.entry(status.clone()).or_default() += 1;
        let account = account_display(&username, &employee_code, &provider, bound, &status);
        let title = if title.trim().is_empty() {
            "还没分配岗位".to_owned()
        } else {
            title
        };
        let search = escape_text(&format!(
            "{} {} {} {} {}",
            name,
            account.text(),
            org_name,
            status_label(&status),
            title
        ))
        .to_lowercase();
        let filter_org = if !org_id.is_empty() && org_ids.contains(&org_id) {
            let code = orgs
                .iter()
                .find(|org| org.id == org_id)
                .map(|org| org.code.clone())
                .unwrap_or_default();
            if !code.is_empty() {
                groups.entry(code.clone()).or_default().push(RosterPerson {
                    initial: first_initial(&name),
                    name,
                    status,
                    title,
                    org_id: code,
                    account,
                    search,
                });
                continue;
            }
            String::new()
        } else {
            String::new()
        };
        let _ = filter_org;
        unassigned.push(RosterPerson {
            initial: first_initial(&name),
            name,
            status,
            title,
            org_id: String::new(),
            account,
            search,
        });
    }

    let sort_people = |people: &mut Vec<RosterPerson>| {
        people.sort_by(|a, b| {
            (status_rank(&a.status), a.name.as_str())
                .cmp(&(status_rank(&b.status), b.name.as_str()))
        });
    };
    let mut ordered_groups: Vec<(String, String, Option<String>, Vec<RosterPerson>)> = Vec::new();
    for (index, _depth) in &flat {
        let org = &orgs[*index];
        if let Some(mut people) = groups.remove(&org.code) {
            if people.is_empty() {
                continue;
            }
            sort_people(&mut people);
            ordered_groups.push((
                org.code.clone(),
                org.name.clone(),
                Some(org.icon.clone()),
                people,
            ));
        }
    }
    if !unassigned.is_empty() {
        sort_people(&mut unassigned);
        ordered_groups.push((String::new(), "还没归到部门".to_owned(), None, unassigned));
    }

    // 部门下拉按组织树顺序；子部门用缩进标出层级。
    let mut dept_options = String::from("<option value=\"\">部门：全部</option>");
    for (index, depth) in &flat {
        let org = &orgs[*index];
        let prefix = if *depth == 0 {
            String::new()
        } else {
            format!("{}└ ", "　".repeat(depth - 1))
        };
        dept_options.push_str(&format!(
            "<option value=\"{}\">{}{}</option>",
            escape_text(&org.code),
            prefix,
            escape_text(&org.name)
        ));
    }

    let heading = super::shell::back_title("花名册", "/", "返回首页");
    let mut content = format!(
        "<div class=\"pagehead roster-head\"><div>{heading}<p class=\"sub\">按部门查看同事，支持搜索和筛选；仅展示姓名、部门、岗位、账号来源与状态。</p></div>\
         <div class=\"roster-view\" role=\"group\" aria-label=\"花名册显示方式\">\
         <button type=\"button\" class=\"roster-view-btn is-on\" data-roster-view=\"cards\" aria-pressed=\"true\">按部门</button>\
         <button type=\"button\" class=\"roster-view-btn\" data-roster-view=\"list\" aria-pressed=\"false\">简表</button></div></div>\
         <div class=\"roster-app\" id=\"roster-app\" data-roster-view=\"cards\" data-roster-total=\"{total}\">\
         <div class=\"roster-summary\" aria-label=\"成员概览\">\
         <span class=\"roster-sum\">全公司在册 <strong>{total}</strong> 人</span>"
    );
    for key in ["active", "pending", "suspended", "departed"] {
        if let Some(count) = counts.get(key) {
            content.push_str(&format!(
                "<button type=\"button\" class=\"roster-sum-chip is-{key}\" data-roster-status-chip=\"{key}\" aria-pressed=\"false\"><span class=\"status-dot\"></span>{} <strong>{count}</strong></button>",
                status_label(key)
            ));
        }
    }
    content.push_str(&format!(
        "</div>\
         <form class=\"roster-filters\" id=\"roster-filters\" method=\"get\" action=\"/roster\">\
         <input type=\"search\" id=\"roster-q\" name=\"q\" class=\"roster-q\" autocomplete=\"off\" placeholder=\"搜姓名、账号、部门、岗位\" aria-label=\"搜索花名册\">\
         <select id=\"roster-dept\" name=\"dept\" aria-label=\"按部门筛选\">{dept_options}</select>\
         <select id=\"roster-status\" name=\"status\" aria-label=\"按状态筛选\">\
         <option value=\"\">状态：全部</option><option value=\"active\">在职</option><option value=\"pending\">待启用</option><option value=\"suspended\">停用</option><option value=\"departed\">离职</option></select>\
         <button type=\"button\" class=\"ghost roster-clear\" id=\"roster-clear\" hidden>清空筛选</button></form>\
         <p class=\"roster-result\" id=\"roster-shown\" role=\"status\" hidden></p>\
         <div class=\"roster-cards\" data-roster-panel=\"cards\">"
    ));

    let render_person_card = |person: &RosterPerson| -> String {
        let account_html = match &person.account {
            AccountDisplay::Readable(value) => format!(
                "<span class=\"roster-account\">{}</span>",
                escape_text(value)
            ),
            AccountDisplay::External(value) => format!(
                "<span class=\"account-tag roster-account-tag\">{}</span>",
                escape_text(value)
            ),
            AccountDisplay::None => String::new(),
        };
        let title_html = if person.title == "还没分配岗位" {
            "<span class=\"roster-title is-missing\">还没分配岗位</span>".to_owned()
        } else {
            format!(
                "<span class=\"roster-title\">{}</span>",
                escape_text(&person.title)
            )
        };
        format!(
            "<li class=\"roster-person\" data-roster-row data-status=\"{}\" data-org=\"{}\" data-search=\"{}\">\
             <span class=\"avatar roster-avatar\" aria-hidden=\"true\">{}</span>\
             <span class=\"roster-person-main\"><strong class=\"roster-name\">{}</strong>{}<span class=\"roster-meta\">{}</span></span>\
             <span class=\"status-pill is-{}\"><span class=\"status-dot\"></span>{}</span></li>",
            escape_text(&person.status),
            escape_text(&person.org_id),
            person.search,
            escape_text(&person.initial),
            escape_text(&person.name),
            title_html,
            account_html,
            escape_text(&person.status),
            status_label(&person.status)
        )
    };

    let mut simple_rows = String::new();
    for (org_id, org_name, icon, people) in &ordered_groups {
        let icon_html = icon
            .as_deref()
            .map(|key| {
                format!(
                    "<span class=\"org-icon org-icon-sm\" title=\"当前图标：{}\"><svg viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">{}</svg></span>",
                    escape_text(super::admin::icon_label(key)),
                    super::shell::icon_svg(key)
                )
            })
            .unwrap_or_else(|| {
                "<span class=\"org-icon org-icon-sm is-empty\" aria-hidden=\"true\"><svg viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><circle cx=\"12\" cy=\"12\" r=\"9\"/><path d=\"M8 12h8\"/></svg></span>".to_owned()
            });
        content.push_str(&format!(
            "<section class=\"roster-card\" data-roster-group data-org=\"{}\">\
             <header class=\"roster-card-head\">{}<h2>{}</h2><span class=\"roster-card-count\"><span data-group-count>{}</span> 人</span></header>\
             <ul class=\"roster-list\">",
            escape_text(org_id),
            icon_html,
            escape_text(org_name),
            people.len()
        ));
        for person in people {
            content.push_str(&render_person_card(person));
            let simple_account = match &person.account {
                AccountDisplay::Readable(value) => format!(
                    "<span class=\"roster-account\">{}</span>",
                    escape_text(value)
                ),
                AccountDisplay::External(value) => format!(
                    "<span class=\"account-tag roster-account-tag\">{}</span>",
                    escape_text(value)
                ),
                AccountDisplay::None => "<span class=\"roster-missing\">—</span>".to_owned(),
            };
            simple_rows.push_str(&format!(
                "<tr data-roster-row data-status=\"{}\" data-org=\"{}\" data-search=\"{}\">\
                 <td><span class=\"roster-simple-who\"><span class=\"avatar roster-avatar is-small\" aria-hidden=\"true\">{}</span><strong>{}</strong></span></td>\
                 <td>{}</td><td>{}</td><td>{}</td>\
                 <td><span class=\"status-pill is-{}\"><span class=\"status-dot\"></span>{}</span></td></tr>",
                escape_text(&person.status),
                escape_text(&person.org_id),
                person.search,
                escape_text(&person.initial),
                escape_text(&person.name),
                simple_account,
                escape_text(org_name),
                escape_text(&person.title),
                escape_text(&person.status),
                status_label(&person.status)
            ));
        }
        content.push_str("</ul></section>");
    }
    content.push_str(&format!(
        "</div>\
         <div class=\"roster-table-wrap\" data-roster-panel=\"list\" hidden>\
         <table class=\"roster-table roster-simple\"><colgroup><col class=\"roster-simple-col-name\"><col class=\"roster-simple-col-code\"><col class=\"roster-simple-col-dept\"><col class=\"roster-simple-col-title\"><col class=\"roster-simple-col-state\"></colgroup>\
         <thead><tr><th>姓名</th><th>账号</th><th>部门</th><th>岗位</th><th>状态</th></tr></thead><tbody>{simple_rows}</tbody></table></div>\
         <div class=\"roster-empty-state\" id=\"roster-empty\" hidden><strong>没有找到匹配的成员</strong><p>换个关键词，或清空筛选后再看。</p><button type=\"button\" class=\"ghost\" data-roster-clear-all>清空筛选</button></div>\
         </div>"
    ));
    let caps = super::shell::caps(&pool, token).await;
    private(Html(super::shell::page_at(
        "/roster",
        "花名册",
        &super::shell::rails(""),
        &[],
        &[],
        &content,
        &caps,
    )))
}

const HELP_BODY: &str = "<section class=\"card\"><h2>日常使用</h2>\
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
    let heading = super::shell::back_title("使用文档", "/", "返回首页");
    let content = format!("<div class=\"pagehead\"><div>{heading}</div></div>{HELP_BODY}");
    private(Html(super::shell::page_caps(
        "使用文档",
        &super::shell::rails("/settings/help"),
        &[],
        &[],
        &content,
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

/// 从请求头推站点根地址：反代传 X-Forwarded-Proto，否则按 http。
/// 端口会随部署变化，指南里绝不写死。
fn base_url(headers: &HeaderMap) -> String {
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("127.0.0.1");
    let scheme = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map(str::trim)
        .filter(|value| matches!(*value, "http" | "https"))
        .unwrap_or("http");
    format!("{scheme}://{host}")
}

/// AI 接入指南：给还没拿到授权的 AI 看，不含组织数据。
/// 纯文本是给人也能读的版本，`/connect-guide.json` 是给 Agent 直接解析的版本。
pub(super) async fn guide(headers: HeaderMap) -> Response {
    let base = base_url(&headers);
    let version = super::release::VERSION;
    let mut text = format!(
        "# OAMS AI 接入指南（OAMS {version}）\n\n\
站点地址：{base}\n\
> 这个地址是按你打开本指南的请求推出来的。换成别的域名或端口打开，这里就会跟着变；\
客户端配置请以你实际打开指南的地址为准，不要照抄本文里的示例端口。\n\n\
OAMS 是组织应用中台。AI 代表当前成员工作，操作范围同时受授权项、成员权限、部门和页面规则限制。\n\n\
## 硬规矩\n\n\
- 票是成员本人点「允许」才有的，不要向成员要密码，也不要替成员点允许。\n\
- 连接码一次性、十分钟有效，只能换一次票。\n\
- 管理面（建部门、加人、发授权、改工作项、读审计）对票一律 403，请成员自己在工作台操作。\n\n\
## 可用范围\n\n"
    );
    for (scope, label) in SCOPES {
        text.push_str(&format!("- `{scope}`：{label}\n"));
    }
    text.push_str(&format!(
        "\n申请时只报你真正需要的范围。成员可以在确认页少勾，实际拿到的以 `GET {base}/v1/me` 为准。\n\n\
## 连接步骤\n\n\
1. 申请连接码。\n\n\
```bash\n\
curl -sS -X POST {base}/api/apps/codes \\\n\
  -H 'Content-Type: application/json' \\\n\
  -d '{{\"name\":\"你的客户端名称\",\"scopes\":[\"entries:read:dept\"],\"purpose\":\"替成员查看本部门记录\"}}'\n\
```\n\n\
返回里有 `code`（6 位）、`connect_url`、`expires_at`。\n\n\
2. 把 `code` 和 `connect_url` 交给成员：打开确认页核对名称、范围与有效期后点「允许连接」。\
**十分钟从成员点「允许」开始算**，超时要重新申请；实例重启或换端口后旧码一并失效。\n\n\
3. `connect_url` 可能是相对路径（例如 `/connect/621863`）；客户端要自己拼上站点前缀：\
`{base}/connect/621863`。\n\n\
4. 换取短期票。\n\n\
```bash\n\
curl -sS -X POST {base}/api/apps/token \\\n\
  -H 'Content-Type: application/json' \\\n\
  -d '{{\"code\":\"482913\"}}'\n\
```\n\n\
5. 核对身份、范围和到期时间：\n\n\
```bash\n\
curl -sS {base}/v1/me -H 'Authorization: Bearer <票>'\n\
```\n\n\
`/v1/me` 里有 `scopes`（实际生效范围）和 `valid_until`（票的到期时间）。\
换票返回里不一定带到期时间，以 `/v1/me` 为准。\n\n\
## 票存到哪里\n\n\
- 默认 `~/.config/oams/token.json`，文件权限 `600`，内容就是第 4 步返回的字段。\n\
- 用环境变量 `OAMS_TOKEN_FILE` 可以指到别处，`OAMS_BASE_URL` 指向本指南顶部的站点地址。\n\
- **票不要写进聊天、日志、命令行历史或仓库**；它是成员身份的凭据。\n\
- 票到期或成员在「连接 AI → 我的授权」里断开后立即失效，重新走一遍第 1 步。\n\n\
## 最小请求\n\n\
```bash\n\
curl -sS {base}/v1/interfaces \\\n\
  -H 'Authorization: Bearer <票>'\n\
```\n\n\
所有 `/v1/*` 请求都带 `Authorization: Bearer <票>`，不要用 cookie 冒充网页登录（那会 403）。\n\n\
## 建页与删草稿\n\n\
- 建草稿：`POST {base}/v1/interfaces`，需要 `interfaces:draft` 范围，以及成员本人的页面填报读写权限。\n\
- 改版：`POST {base}/v1/interfaces/{{id}}/revisions`，请求体传 `descriptor`（JSON 对象）和可选的 `name`。自动版本号 +1、`based_on` 指向当前在线版本，之后走同一套送审与审核；只能对已启用页面改版。\n\
  返回的 `interface_id` 是**新版本**的 id：接着对它 `submit`、`withdraw` 或 `DELETE`，不要再用原页面 id（原页面已启用，提交会返回 409）。\n\
- 撤回送审：`POST {base}/v1/interfaces/{{id}}/withdraw`，把自己送审中的页面退回草稿，之后可改可删。\n\
- 删草稿或待审核页：`DELETE {base}/v1/interfaces/{{id}}`，只处理自己创建的草稿和待审核页面，同样用 `interfaces:draft`。\n\
- 删除是归档：成功返回 `200`，`status` 为 `archived`，审计仍可查；同一 `slug` 随后可以重新建草稿。待审核页面删除等于「撤回并删除」。\n\
- 别人的页面返回 `403`；页面不存在返回 `404`；已启用、已归档的页面返回 `409`，`error` 里写明当前状态。\n\n\
## 错误码对照\n\n\
| 状态 | 原文要点 | 含义 | 怎么办 |\n\
| --- | --- | --- | --- |\n\
| 404 | 此码不存在 | 码写错、已过期，或服务实例换了 | 重新申请 |\n\
| 409 | 尚无成员授权 | 成员还没点「允许」 | 等成员确认后再换 |\n\
| 409 | 已换取过授权 | 码只能用一次 | 重新申请 |\n\
| 410 | 已过期 | 码过期，或授权后超时 | 重新申请 |\n\
| 401 | 票无效或已失效 | 票过期、应用被停用、成员已断开 | 先问是否被停用，再重新连接 |\n\
| 403 | 授权被撤销或到期 | 范围不在了 | 重新连接并勾选范围 |\n\
| 403 | 这张票没有被允许做这件事 | 打了管理面 | 请成员自己在工作台操作 |\n\
| 404 | 页面不存在 | 编号写错，或页面已不存在 | 核对 `interface_id` |\n\
| 403 | 只能删除自己创建的页面 | 想动别人的页面 | 让对方自己操作 |\n\
| 409 | 只有草稿或待审核的页面可以删除 | 已启用或已归档 | 启用页请提交改版；已归档不用再删 |\n\
| 409 | 只有已启用的页面可以改版 | 拿草稿或待审核页去改版 | 先送审并通过，或直接改当前草稿 |\n\
| 409 | 只有待审核的页面可以撤回 | 页面不在待审核状态 | 刷新后确认当前状态 |\n\
| 409 | 该页面已启用，无须再次提交 | 拿已启用的原页 id 去提交 | 先 `revisions` 改版，再对返回的新版本 id 提交 |\n\n\
## 断开\n\n\
成员在「连接 AI → 我的授权」点断开；断开后票立即失效，正在跑的任务会拿到 401。\
应用侧不要重试或换接口绕过，回到第 1 步请成员重新授权。\n\n\
## 约束\n\n\
- 组织管理、成员与权限调整不向 AI 授权。\n\
- 页面制作只能产出草稿并送审，启用由人决定。\n\
- 回读到的才算数：写操作返回 200 不代表成功，改完再读一次。\n"
    ));
    (
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        text,
    )
        .into_response()
}

/// 机器可读版指南：Agent 不用从散文里抠参数。
pub(super) async fn guide_json(headers: HeaderMap) -> Response {
    let base = base_url(&headers);
    let body = serde_json::json!({
        "product": "OAMS",
        "version": super::release::VERSION,
        "build": super::release::BUILD,
        "base_url": base,
        "base_url_source": "request",
        "token_file": "~/.config/oams/token.json",
        "token_file_mode": "600",
        "token_env": "OAMS_TOKEN_FILE",
        "base_url_env": "OAMS_BASE_URL",
        "auth_header": "Authorization: Bearer <token>",
        "code_ttl_seconds": 600,
        "code_single_use": true,
        "scopes": SCOPES.iter().map(|(key, label)| serde_json::json!({
            "key": key, "label": label
        })).collect::<Vec<_>>(),
        "endpoints": {
            "request_code": {"method": "POST", "path": "/api/apps/codes"},
            "exchange_token": {"method": "POST", "path": "/api/apps/token"},
            "me": {"method": "GET", "path": "/v1/me"},
            "create_interface": {"method": "POST", "path": "/v1/interfaces", "scope": "interfaces:draft"},
            "revise_interface": {
                "method": "POST",
                "path": "/v1/interfaces/{id}/revisions",
                "scope": "interfaces:draft",
                "body": {"descriptor": "JSON", "name": "optional"},
                "rule": "只对已启用页面改版；版本号自动 +1，based_on 指向当前版本，走同一审核；返回新版本 id，后续 submit/withdraw/delete 都用它"
            },
            "withdraw_interface": {
                "method": "POST",
                "path": "/v1/interfaces/{id}/withdraw",
                "scope": "interfaces:draft",
                "rule": "仅作者；待审核退回草稿"
            },
            "delete_interface": {
                "method": "DELETE",
                "path": "/v1/interfaces/{id}",
                "scope": "interfaces:draft",
                "rule": "只删自己创建的草稿或待审核页面；删除是归档，待审核删除等于撤回并删除，审计保留",
                "statuses": {"200": "archived", "403": "不是自己的页面或没有范围", "404": "页面不存在", "409": "不是草稿或待审核，error 里带当前状态"}
            }
        },
        "notes": [
            "connect_url 可能是相对路径，需要拼上 base_url",
            "成员可少勾权限，实际范围以 /v1/me 为准",
            "票的到期时间以 /v1/me 的 valid_until 为准",
            "实例重启或换端口后旧码失效，需重新申请"
        ]
    });
    ([(header::CACHE_CONTROL, "no-store")], axum::Json(body)).into_response()
}
