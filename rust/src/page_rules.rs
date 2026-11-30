use super::nonblank;
use serde_json::{Map, Value, json};
use std::collections::HashSet;

const CAPABILITIES: &[&str] = &[
    "entries:write",
    "entries:read:dept",
    "entries:read:self",
    "aggregate:read:dept",
    "aggregate:read:company",
    "entries:link:work_item",
    "export:dept",
];
const FORBIDDEN_KEYS: &[&str] = &[
    "script",
    "query",
    "url_fetch",
    "credential",
    "eval",
    "exec",
    "sql",
    "token",
    "secret",
    "webhook",
    "import",
];

pub(super) fn check(document: &Value, object: &Map<String, Value>, problems: &mut Vec<Value>) {
    check_keys(document, "$", problems);
    match object.get("meta").and_then(Value::as_object) {
        None => problems.push(json!(["DATA_RULE_VIOLATION", "meta"])),
        Some(meta)
            if !matches!(
                meta.get("visibility").and_then(Value::as_str),
                Some("department" | "public")
            ) =>
        {
            problems.push(json!(["DATA_RULE_VIOLATION", "meta.visibility"]));
        }
        _ => {}
    }
    let Some(value) = object.get("capabilities").filter(|value| !value.is_null()) else {
        return;
    };
    let Some(items) = value.as_array() else {
        problems.push(json!(["CAPABILITY_ESCALATION", "capabilities"]));
        return;
    };
    let mut seen = HashSet::new();
    for (index, item) in items.iter().enumerate() {
        let Some(name) = nonblank(item) else {
            problems.push(json!([
                "CAPABILITY_ESCALATION",
                format!("capabilities[{index}]")
            ]));
            continue;
        };
        if !CAPABILITIES.contains(&name) {
            problems.push(json!([
                "CAPABILITY_ESCALATION",
                format!("capabilities[{name}]")
            ]));
        } else if !seen.insert(name) {
            problems.push(json!([
                "DATA_RULE_VIOLATION",
                format!("capabilities[{name}]")
            ]));
        }
    }
}

fn check_keys(node: &Value, path: &str, problems: &mut Vec<Value>) {
    match node {
        Value::Object(object) => {
            for (key, value) in object {
                let next = format!("{path}.{key}");
                if FORBIDDEN_KEYS.contains(&key.to_lowercase().as_str()) {
                    problems.push(json!(["DATA_RULE_VIOLATION", next]));
                }
                check_keys(value, &next, problems);
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                check_keys(item, &format!("{path}[{index}]"), problems);
            }
        }
        _ => {}
    }
}
