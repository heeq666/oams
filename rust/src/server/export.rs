use super::{
    pages::{GRANT_CONTEXT, HUMAN_MEMBER, canonical_uuid},
    session::{cookie, digest, private},
};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::PgPool;

const PAGE: &str = "
SELECT i.interface_id::text, o.org_code, i.name, i.descriptor::text, m.member_id::text,
       to_char(now() AT TIME ZONE 'Asia/Shanghai', 'YYYYMMDD')
FROM oams.interfaces i JOIN oams.org_units o USING (org_unit_id) CROSS JOIN member m
WHERE o.status='active' AND (CASE WHEN $4 THEN o.org_unit_id::text=lower($2) ELSE o.org_code=$2 END)
  AND i.slug=$3 AND i.status <> 'archived'
  AND EXISTS (SELECT 1 FROM grants WHERE resource='workforce.reports' AND action='read'
              GROUP BY resource HAVING NOT bool_or(effect='deny'))
  AND (EXISTS (SELECT 1 FROM assignments a JOIN oams.positions p USING (position_id)
                JOIN oams.org_units u USING (org_unit_id) WHERE u.unit_type='company')
       OR o.org_unit_id IN (SELECT org_unit_id FROM seats)
       OR EXISTS (SELECT 1 FROM grants WHERE resource='workforce.reports' AND action='read'
                  AND scope_type='org_unit' AND scope_org_unit_id=o.org_unit_id
                  GROUP BY scope_org_unit_id HAVING NOT bool_or(effect='deny'))
       OR (o.unit_type <> 'company' AND NOT EXISTS (SELECT 1 FROM seats)
           AND EXISTS (SELECT 1 FROM grants WHERE resource='workforce.reports' AND action='read'
                       AND scope_type='all' AND effect='allow')))
  AND (EXISTS (SELECT 1 FROM company_admin)
       OR EXISTS (SELECT 1 FROM grants WHERE resource='workforce.interfaces' AND action='review_company'
                  GROUP BY resource HAVING NOT bool_or(effect='deny'))
       OR (o.org_unit_id IN (SELECT org_unit_id FROM department_scope)
           AND EXISTS (SELECT 1 FROM grants WHERE resource='workforce.interfaces' AND action='review'
                       GROUP BY resource HAVING NOT bool_or(effect='deny'))))
ORDER BY (i.status='active') DESC, i.version_no DESC LIMIT 1";

const ENTRIES: &str = "
SELECT jsonb_build_object('entry_id',e.entry_id,'title',e.title,'status',e.status,
 'blocked_reason',e.blocked_reason,'progress_value',e.progress_value,'note',e.note,'evidence',e.evidence,
 'extra',e.extra,'submitted_via',e.submitted_via,
 'reported_at',to_char(e.reported_at AT TIME ZONE 'Asia/Shanghai','YYYY-MM-DD HH24:MI'))::text
FROM oams.interface_entries e JOIN oams.interfaces v USING (interface_id)
JOIN oams.interfaces target ON target.interface_id=$1::text::uuid AND target.org_unit_id=v.org_unit_id AND target.slug=v.slug
WHERE e.status_entry='active' ORDER BY e.reported_at DESC,e.entry_id DESC";

pub(super) async fn download(
    State(pool): State<PgPool>,
    Path((org, slug)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = cookie(&headers) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    match build(&pool, token, org.trim(), &slug).await {
        Ok(Some((filename, csv))) => private((
            [
                (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
                (header::CONTENT_DISPOSITION, attachment_name(&filename)),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
            ],
            csv,
        )),
        Ok(None) => private(StatusCode::FORBIDDEN),
        Err(_) => private(StatusCode::SERVICE_UNAVAILABLE),
    }
}

async fn build(
    pool: &PgPool,
    token: &str,
    org: &str,
    slug: &str,
) -> Result<Option<(String, String)>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    let query = format!("{HUMAN_MEMBER}{GRANT_CONTEXT}{PAGE}");
    type ExportPage = (String, String, String, String, String, String);
    let Some((page, org_code, name, definition, member, date)) =
        sqlx::query_as::<_, ExportPage>(&query)
            .bind(digest(token))
            .bind(org)
            .bind(slug)
            .bind(canonical_uuid(org))
            .fetch_optional(&mut *tx)
            .await?
    else {
        return Ok(None);
    };
    let definition = parse(&definition)?;
    let fields: Vec<_> = definition["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|field| {
            let key = field["key"].as_str().filter(|key| !key.is_empty())?;
            Some((
                key,
                field["label"]
                    .as_str()
                    .filter(|label| !label.is_empty())
                    .unwrap_or(key),
                field["map_to"].as_str().unwrap_or_default(),
            ))
        })
        .collect();
    let guarded = sqlx::query_as::<_, (String, String)>(
        "SELECT field_key, label FROM oams.sensitive_field_registry WHERE requires_explicit_grant",
    )
    .fetch_all(&mut *tx)
    .await?;
    if fields.iter().any(|(key, label, _)| {
        let lower = key.to_lowercase();
        guarded.iter().any(|(guard, name)| {
            lower == *guard
                || lower == *name
                || *label == guard
                || *label == name
                || lower
                    .strip_prefix(guard)
                    .is_some_and(|tail| tail.starts_with('_'))
        })
    }) {
        return Ok(None);
    }
    let columns: Vec<_> = fields
        .iter()
        .map(|(_, label, _)| *label)
        .chain(["上报时间", "填报方式", "记录编号"])
        .collect();
    let mut csv = String::from("\u{feff}");
    csv_line(&mut csv, columns.iter().copied());
    let rows = sqlx::query_scalar::<_, String>(ENTRIES)
        .bind(&page)
        .fetch_all(&mut *tx)
        .await?;
    for row in &rows {
        let entry = parse(row)?;
        let status = fields
            .iter()
            .filter(|(_, _, target)| *target == "status")
            .find_map(|(key, _, _)| {
                entry["extra"][*key]
                    .as_str()
                    .filter(|word| !word.is_empty())
            })
            .unwrap_or_else(|| match entry["status"].as_str().unwrap_or_default() {
                "planned" => "未开始",
                "in_progress" => "进行中",
                "blocked" => "阻塞",
                "done" => "已完成",
                "cancelled" => "已取消",
                other => other,
            });
        let mut line: Vec<_> = fields
            .iter()
            .map(|(key, _, target)| {
                if *target == "status" {
                    return status.to_owned();
                }
                let value = if matches!(
                    *target,
                    "title" | "blocked_reason" | "progress_value" | "note" | "evidence"
                ) {
                    &entry[*target]
                } else {
                    &entry["extra"][*key]
                };
                match value {
                    Value::Null => String::new(),
                    Value::Bool(true) => "是".into(),
                    Value::Bool(false) => "否".into(),
                    Value::String(value) => value.clone(),
                    other => other.to_string(),
                }
            })
            .collect();
        line.push(entry["reported_at"].as_str().unwrap_or_default().to_owned());
        line.push(
            match entry["submitted_via"].as_str().unwrap_or_default() {
                "human" => "人工",
                "agent" => "AI 代笔",
                other => other,
            }
            .to_owned(),
        );
        line.push(entry["entry_id"].as_str().unwrap_or_default().to_owned());
        csv_line(&mut csv, line.iter().map(String::as_str));
    }
    let audit = json!({"page": name, "slug":slug, "org_code":org_code, "rows":rows.len(), "columns":columns});
    sqlx::query("INSERT INTO oams.workforce_audit_events (actor_member_id,event_type,subject_type,subject_id,reason,after_state)
                 VALUES ($1::text::uuid,'interface.entries_exported','interface',$2::text::uuid,$3,$4::text::jsonb)")
        .bind(member).bind(page).bind(format!("导出「{name}」的条目 {} 行", rows.len()))
        .bind(audit.to_string()).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Some((format!("{name}-{date}.csv"), csv)))
}

fn attachment_name(filename: &str) -> String {
    let encoded: String = url::form_urlencoded::byte_serialize(filename.as_bytes()).collect();
    let encoded = encoded.replace('+', "%20").replace('*', "%2A");
    format!("attachment; filename=\"oams-export.csv\"; filename*=UTF-8''{encoded}")
}

fn parse(raw: &str) -> Result<Value, sqlx::Error> {
    serde_json::from_str(raw).map_err(|error| sqlx::Error::Decode(Box::new(error)))
}

fn csv_line<'a>(csv: &mut String, cells: impl IntoIterator<Item = &'a str>) {
    for (index, cell) in cells.into_iter().enumerate() {
        if index != 0 {
            csv.push(',');
        }
        csv.push('"');
        // Spreadsheet programs may interpret a text cell as a formula even when CSV-quoted.
        if cell.starts_with(['\t', '\r', '\n'])
            || cell
                .trim_start()
                .starts_with(['=', '+', '-', '@', '＝', '＋', '－', '＠'])
        {
            csv.push('\'');
        }
        csv.push_str(&cell.replace('"', "\"\""));
        csv.push('"');
    }
    csv.push_str("\r\n");
}

#[cfg(test)]
mod tests {
    use super::{attachment_name, csv_line};

    #[test]
    fn encodes_download_filename_for_the_header() {
        assert_eq!(
            attachment_name("样品 *+.csv"),
            "attachment; filename=\"oams-export.csv\"; filename*=UTF-8''%E6%A0%B7%E5%93%81%20%2A%2B.csv"
        );
    }

    #[test]
    fn quotes_text_and_neutralizes_formula_prefixes() {
        let mut csv = String::new();
        csv_line(
            &mut csv,
            ["正常,内容", "引号\"", " =1+1", "@示例", "\t文本"],
        );
        assert_eq!(
            csv,
            "\"正常,内容\",\"引号\"\"\",\"' =1+1\",\"'@示例\",\"'\t文本\"\r\n"
        );
    }
}
