use super::{STATUSES, nonblank, python_whitespace};
use serde_json::{Map, Value, json};
use std::collections::HashSet;

const UNDEFINED: &str = "METRIC_UNDEFINED";

/// 跨部门指标键：`dept.<部门代码>.<指标键>`。本页只引用，值在渲染时从来源页解析。
fn cross_department_key(key: &str) -> bool {
    let mut parts = key.split('.');
    parts.next() == Some("dept")
        && parts.next().is_some_and(|code| !code.trim().is_empty())
        && parts.next().is_some_and(|name| !name.trim().is_empty())
}
const INVALID: &str = "DATA_RULE_VIOLATION";

fn emitted_keys(document: &Map<String, Value>) -> HashSet<&str> {
    let Some(department) = document
        .get("org_unit_code")
        .and_then(Value::as_str)
        .filter(|code| !code.is_empty())
    else {
        return HashSet::new();
    };
    let prefix = format!("dept.{department}.");
    document
        .get("metrics")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|binding| binding["mode"] == "emit")
        .filter_map(|binding| binding.get("metric_key").and_then(Value::as_str))
        .map(|key| key.trim_matches(python_whitespace))
        .filter(|key| key.starts_with(&prefix))
        .collect()
}

pub(super) fn check_modules(document: &Map<String, Value>, problems: &mut Vec<Value>) {
    check_references(
        document.get("modules"),
        "modules",
        &emitted_keys(document),
        problems,
    );
}

fn check_references(
    nodes: Option<&Value>,
    prefix: &str,
    emitted: &HashSet<&str>,
    problems: &mut Vec<Value>,
) {
    let Some(nodes) = nodes.and_then(Value::as_array) else {
        return;
    };
    for (index, node) in nodes.iter().enumerate() {
        let Some(node) = node.as_object() else {
            continue;
        };
        let path = super::module_path(prefix, node, index);
        let parameter = match node.get("type").and_then(Value::as_str) {
            Some("metric_card" | "rank_list") => Some("metric_key"),
            Some("metric_grid") => Some("metric_keys"),
            Some("flow_strip") => Some("metrics"),
            _ => None,
        };
        if let Some(parameter) = parameter
            && let Some(raw) = node
                .get("params")
                .and_then(|params| params.get(parameter))
                .or_else(|| node.get(parameter))
        {
            let values = raw
                .as_array()
                .map_or_else(|| std::slice::from_ref(raw), Vec::as_slice);
            for value in values {
                if !nonblank(value).is_some_and(|key| {
                    let key = key.trim_matches(python_whitespace);
                    emitted.contains(key) || cross_department_key(key)
                }) {
                    problems.push(json!([UNDEFINED, format!("{path}.params.{parameter}")]));
                }
            }
        }
        check_references(
            node.get("children"),
            &format!("{path}.children"),
            emitted,
            problems,
        );
    }
}

pub(super) fn check(
    document: &Map<String, Value>,
    fields: &HashSet<&str>,
    problems: &mut Vec<Value>,
) {
    let Some(raw) = document.get("metrics").filter(|value| !value.is_null()) else {
        return;
    };
    let Some(bindings) = raw.as_array() else {
        problems.push(json!([UNDEFINED, "metrics"]));
        return;
    };
    let department = document
        .get("org_unit_code")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let prefix = format!("dept.{}.", department.trim_matches(python_whitespace));
    let emitted = emitted_keys(document);
    let mut seen = HashSet::new();
    for binding in bindings {
        let Some(binding) = binding.as_object() else {
            problems.push(json!([UNDEFINED, "metrics"]));
            continue;
        };
        let key = binding.get("metric_key");
        if let Some(raw_key) = key.and_then(Value::as_str)
            && !seen.insert(raw_key)
        {
            problems.push(json!([UNDEFINED, format!("metrics[{raw_key}]")]));
        }
        let Some(key) = key
            .and_then(nonblank)
            .map(|key| key.trim_matches(python_whitespace))
        else {
            problems.push(json!([UNDEFINED, "metrics"]));
            continue;
        };
        let mut issue =
            |code, field: &str| problems.push(json!([code, format!("metrics[{key}].{field}")]));
        match binding.get("mode").and_then(Value::as_str) {
            Some("display") => {
                if !emitted.contains(key) && !cross_department_key(key) {
                    issue(UNDEFINED, "metric_key");
                }
                for name in binding
                    .keys()
                    .filter(|name| !matches!(name.as_str(), "metric_key" | "mode"))
                {
                    issue(INVALID, name);
                }
            }
            Some("emit") => {
                if !key.starts_with(&prefix) {
                    issue(INVALID, "metric_key");
                } else if key == prefix {
                    issue(UNDEFINED, "metric_key");
                }
                for name in binding.keys().filter(|name| {
                    !matches!(
                        name.as_str(),
                        "metric_key"
                            | "mode"
                            | "agg"
                            | "from_field"
                            | "where_status"
                            | "label"
                            | "unit"
                    )
                }) {
                    issue(INVALID, name);
                }
                if !matches!(
                    binding.get("agg").and_then(Value::as_str),
                    Some("count" | "sum" | "avg" | "count_distinct")
                ) {
                    issue(UNDEFINED, "agg");
                }
                if !binding
                    .get("from_field")
                    .and_then(nonblank)
                    .is_some_and(|key| fields.contains(key))
                {
                    issue("FIELD_UNMAPPED", "from_field");
                }
                if binding.get("where_status").is_some_and(|status| {
                    !status
                        .as_str()
                        .is_some_and(|status| STATUSES.contains(&status))
                }) {
                    issue(UNDEFINED, "where_status");
                }
                for (name, max) in [("label", 24), ("unit", 8)] {
                    if binding.get(name).is_some_and(|value| {
                        !nonblank(value).is_some_and(|text| {
                            text.trim_matches(python_whitespace).chars().count() <= max
                        })
                    }) {
                        issue(UNDEFINED, name);
                    }
                }
            }
            _ => issue(UNDEFINED, "mode"),
        }
    }
}
