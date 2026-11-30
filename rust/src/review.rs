use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::collections::HashSet;

#[derive(Default)]
pub struct ChangeSummary {
    high: usize,
    medium: usize,
    low: usize,
}

impl ChangeSummary {
    pub fn total(&self) -> usize {
        self.high + self.medium + self.low
    }

    pub fn headline(&self) -> String {
        if self.high != 0 {
            format!("{} 处会改变公司数字的含义，需要逐条看", self.high)
        } else if self.medium != 0 {
            format!("{} 处一般变化，没有改变口径", self.medium)
        } else if self.low != 0 {
            format!("{} 处提示级变化（叫法、顺序之类）", self.low)
        } else {
            "这一版与在线版本没有差异".into()
        }
    }
}

fn text(value: &Value) -> String {
    match value {
        Value::Null => "(无)".into(),
        Value::Bool(true) => "是".into(),
        Value::Bool(false) => "否".into(),
        Value::String(s) if s.trim_matches(super::python_whitespace).is_empty() => "(无)".into(),
        Value::String(s) => s.trim_matches(super::python_whitespace).into(),
        Value::Array(items) if items.is_empty() => "(无)".into(),
        Value::Array(items) => items.iter().map(text).collect::<Vec<_>>().join("、"),
        Value::Object(items) => items
            .iter()
            .map(|(key, value)| format!("{key}={}", text(value)))
            .collect::<Vec<_>>()
            .join("、"),
        Value::Number(n) => n.to_string(),
    }
}

fn index<'a>(items: &'a Value, key: &str) -> BTreeMap<String, &'a Value> {
    let mut out = BTreeMap::new();
    for (i, item) in items
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter(|(_, item)| item.is_object())
    {
        let id = item.get(key).and_then(super::nonblank).map_or_else(
            || format!("#{i}"),
            |key| key.trim_matches(super::python_whitespace).to_owned(),
        );
        out.entry(id).or_insert(item);
    }
    out
}

fn index_modules<'a>(items: &'a Value, prefix: &str, out: &mut BTreeMap<String, &'a Value>) {
    for (i, item) in items
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter(|(_, item)| item.is_object())
    {
        let path = format!("{prefix}[{i}]");
        let key = item.get("key").and_then(super::nonblank).map_or_else(
            || path.clone(),
            |key| key.trim_matches(super::python_whitespace).to_owned(),
        );
        out.insert(key, item);
        index_modules(&item["children"], &format!("{path}.children"), out);
    }
}

fn words(items: &Value) -> HashSet<&str> {
    items
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

fn status_words(page: &Value) -> HashSet<&str> {
    page["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|field| field["map_to"] == "status")
        .flat_map(|field| words(&field["options"]))
        .collect()
}

fn visibility(page: &Value) -> &Value {
    page["meta"]
        .get("visibility")
        .filter(|value| !value.is_null())
        .unwrap_or(&page["visibility"])
}

pub fn summarize_revision(old: &Value, new: &Value) -> ChangeSummary {
    let mut summary = ChangeSummary::default();
    if !old.is_object() || !new.is_object() {
        return summary;
    }
    let changed = |before: &Value, after: &Value| text(before) != text(after);
    summary.low += ["name", "schema_version"]
        .iter()
        .filter(|key| changed(&old[**key], &new[**key]))
        .count();
    summary.high += usize::from(changed(&old["org_unit_code"], &new["org_unit_code"]));
    summary.medium += usize::from(changed(&old["position_codes"], &new["position_codes"]));
    if changed(visibility(old), visibility(new)) {
        if visibility(new)
            .as_str()
            .is_some_and(|value| value.trim_matches(super::python_whitespace) == "public")
        {
            summary.high += 1;
        } else {
            summary.medium += 1;
        }
    }

    let before = index(&old["fields"], "key");
    let after = index(&new["fields"], "key");
    summary.high += before
        .keys()
        .filter(|key| !after.contains_key(*key))
        .count();
    for (key, field) in after {
        let Some(prior) = before.get(&key) else {
            summary.low += 1;
            continue;
        };
        summary.high += ["map_to", "type"]
            .iter()
            .filter(|key| changed(&prior[**key], &field[**key]))
            .count();
        summary.low += usize::from(changed(&prior["label"], &field["label"]));
        let aggregated =
            |field: &Value| field.get("aggregatable").is_none_or(super::fields::truthy);
        match (aggregated(prior), aggregated(field)) {
            (true, false) => summary.high += 1,
            (false, true) => summary.medium += 1,
            _ => {}
        }
    }

    let empty = Map::new();
    let before = old["status_map"].as_object().unwrap_or(&empty);
    let after = new["status_map"].as_object().unwrap_or(&empty);
    let (old_options, new_options) = (status_words(old), status_words(new));
    summary.low += new_options
        .difference(&old_options)
        .filter(|word| !before.contains_key(**word))
        .count();
    summary.high += old_options
        .difference(&new_options)
        .filter(|word| after.contains_key(**word))
        .count();
    summary.low += after
        .keys()
        .filter(|key| !before.contains_key(*key))
        .count();
    summary.high += before
        .iter()
        .filter(|(key, value)| after.get(*key).is_none_or(|next| changed(value, next)))
        .count();

    let before = index(&old["metrics"], "metric_key");
    let after = index(&new["metrics"], "metric_key");
    summary.high += before
        .keys()
        .filter(|key| !after.contains_key(*key))
        .count();
    for (key, metric) in after {
        match before.get(&key) {
            None => summary.medium += 1,
            Some(prior)
                if ["mode", "agg", "from_field", "where_status"]
                    .iter()
                    .any(|key| changed(&prior[*key], &metric[*key])) =>
            {
                summary.high += 1
            }
            _ => {}
        }
    }
    let (before, after) = (words(&old["capabilities"]), words(&new["capabilities"]));
    summary.high += after.difference(&before).count();
    summary.low += before.difference(&after).count();

    let (mut before, mut after) = (BTreeMap::new(), BTreeMap::new());
    index_modules(&old["modules"], "modules", &mut before);
    index_modules(&new["modules"], "modules", &mut after);
    summary.medium += before
        .keys()
        .filter(|key| !after.contains_key(*key))
        .count();
    for (key, module) in after {
        let Some(prior) = before.get(&key) else {
            summary.medium += 1;
            continue;
        };
        summary.high += usize::from(changed(&prior["type"], &module["type"]));
        summary.medium += ["source_fields", "params"]
            .iter()
            .filter(|key| changed(&prior[**key], &module[**key]))
            .count();
        summary.low += usize::from(changed(&prior["order"], &module["order"]));
    }
    summary
}

pub(super) fn check_recorded_approval(
    descriptor: &Map<String, Value>,
    employees: Option<&HashSet<&str>>,
    problems: &mut Vec<Value>,
) {
    let meta = descriptor.get("meta").and_then(Value::as_object);
    let review = meta
        .and_then(|meta| meta.get("review"))
        .and_then(Value::as_object);
    let field = |name| review.and_then(|review| review.get(name));
    let approved = field("status").and_then(Value::as_str) == Some("approved");
    let has_signer = field("reviewed_by").is_some_and(super::fields::truthy);
    let has_date = field("reviewed_at").is_some_and(super::fields::truthy);
    let stranger = field("reviewed_by")
        .and_then(Value::as_str)
        .is_some_and(|signer| {
            !signer.is_empty() && employees.is_some_and(|employees| !employees.contains(signer))
        });
    if approved && has_signer && has_date && !stranger {
        return;
    }
    let public = meta
        .and_then(|meta| meta.get("visibility"))
        .and_then(Value::as_str)
        == Some("public");
    let missing = usize::from(!approved) + usize::from(!has_signer) + usize::from(!has_date);
    for _ in 0..(usize::from(public) * missing + usize::from(stranger)) {
        problems.push(json!(["DATA_RULE_VIOLATION", "meta.review"]));
    }
    if descriptor
        .get("capabilities")
        .and_then(Value::as_array)
        .is_some_and(|items| items.iter().any(|item| item == "aggregate:read:company"))
    {
        problems.push(json!([
            "CAPABILITY_ESCALATION",
            "capabilities[aggregate:read:company]"
        ]));
    }
}

/// 判定部门初审通过后是否仍须公司终审。跨部门引用由调用方根据数据库判定。
pub fn needs_company_review(descriptor: &Value, cross_department: bool) -> bool {
    if !descriptor.is_object() {
        return false;
    }
    let visibility = descriptor
        .get("meta")
        .and_then(|meta| meta.get("visibility"))
        .filter(|value| !value.is_null())
        .or_else(|| descriptor.get("visibility"));
    cross_department
        || visibility.and_then(Value::as_str) == Some("public")
        || descriptor
            .get("capabilities")
            .and_then(Value::as_array)
            .is_some_and(|items| items.iter().any(|item| item == "aggregate:read:company"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn escalates_public_company_aggregate_and_cross_department_pages() {
        for descriptor in [
            json!({"meta": {"visibility": "public"}}),
            json!({"meta": {"visibility": null}, "visibility": "public"}),
            json!({"capabilities": ["aggregate:read:company"]}),
        ] {
            assert!(needs_company_review(&descriptor, false));
        }
        assert!(needs_company_review(&json!({}), true));
    }

    #[test]
    fn preserves_meta_precedence_and_department_scope() {
        assert!(!needs_company_review(
            &json!({"meta": {"visibility": "department"}, "visibility": "public"}),
            false,
        ));
        assert!(!needs_company_review(
            &json!({"capabilities": "aggregate:read:company"}),
            false,
        ));
        assert!(!needs_company_review(&Value::Null, true));
    }
}
