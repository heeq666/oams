use super::{fields::truthy, module_path};
use serde_json::{Value, json};

const CONTAINERS: &str = "columns rows grid card tabs divider spacer page_nav";
const LEAVES: &str = "progress_row table sub_list timeline blocker_list metric_input evidence_gallery image_block metric_card metric_grid flow_strip status_chart rank_list activity_feed record_list board notice_rule record_detail note_block embed_frame steps lookup_box external_lookup";
const ALLOWED_CONTAINER_KEYS: &str = "key type order children params module_version";

fn contains(words: &str, word: &str) -> bool {
    words.split_ascii_whitespace().any(|item| item == word)
}

pub(super) fn check(modules: Option<&Value>, problems: &mut Vec<Value>) {
    match modules.and_then(Value::as_array) {
        Some(nodes) if !nodes.is_empty() => walk(nodes, "modules", 0, problems),
        _ => problems.push(json!(["MODULE_NOT_WHITELISTED", "modules"])),
    }
}

fn walk(nodes: &[Value], prefix: &str, depth: usize, problems: &mut Vec<Value>) {
    for (index, node) in nodes.iter().enumerate() {
        let Some(node) = node.as_object() else {
            problems.push(json!([
                "MODULE_NOT_WHITELISTED",
                format!("{prefix}[{index}]")
            ]));
            continue;
        };
        let path = module_path(prefix, node, index);
        let kind = node.get("type").and_then(Value::as_str).unwrap_or_default();
        let container = contains(CONTAINERS, kind);
        if !container && !contains(LEAVES, kind) {
            problems.push(json!(["MODULE_NOT_WHITELISTED", path]));
            continue;
        }
        let level = depth + usize::from(container && !matches!(kind, "page_nav" | "tabs"));
        if container && level > 2 {
            problems.push(json!(["LAYOUT_TOO_DEEP", path]));
        }
        if !version_matches(node.get("module_version")) {
            problems.push(json!(["MODULE_NOT_WHITELISTED", path]));
        }
        let params = node.get("params").filter(|value| !value.is_null());
        if params.is_some_and(|value| !value.is_object()) {
            problems.push(json!(["DATA_RULE_VIOLATION", format!("{path}.params")]));
        }
        let children = node.get("children").filter(|value| !value.is_null());
        if !container {
            if children.is_some_and(truthy) {
                problems.push(json!(["DATA_RULE_VIOLATION", format!("{path}.children")]));
            }
            continue;
        }
        if node
            .keys()
            .any(|key| !contains(ALLOWED_CONTAINER_KEYS, key))
        {
            problems.push(json!(["DATA_RULE_VIOLATION", path]));
        }
        if node.get("source_fields").is_some_and(truthy) {
            problems.push(json!([
                "DATA_RULE_VIOLATION",
                format!("{path}.source_fields")
            ]));
        }
        if params
            .and_then(Value::as_object)
            .is_some_and(|value| value.contains_key("text"))
        {
            problems.push(json!([
                "DATA_RULE_VIOLATION",
                format!("{path}.params.text")
            ]));
        }
        match children {
            Some(Value::Array(children)) => {
                walk(children, &format!("{path}.children"), level, problems)
            }
            Some(_) => problems.push(json!(["DATA_RULE_VIOLATION", format!("{path}.children")])),
            None => {}
        }
    }
}

// 当前注册模块的实际版本均为 1.0.0，对照程序检查这条约定。
fn version_matches(requirement: Option<&Value>) -> bool {
    let Some(requirement) = requirement.filter(|value| !value.is_null()) else {
        return true;
    };
    let Some(raw) = requirement.as_str().map(str::trim) else {
        return false;
    };
    if raw.is_empty() {
        return true;
    }
    let (operator, version) = ["^", "~", ">=", "==", "="]
        .iter()
        .find_map(|op| raw.strip_prefix(op).map(|version| (*op, version.trim())))
        .unwrap_or(("", raw));
    let digits = version.strip_prefix(['v', 'V']).unwrap_or(version);
    let mut parts = ["0"; 3];
    for (index, part) in digits.split('.').enumerate() {
        if index == parts.len() || part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let part = part.trim_start_matches('0');
        parts[index] = if part.is_empty() { "0" } else { part };
    }
    match operator {
        ">=" if parts[0] == "0" => true,
        "" if !version.contains('.') => parts[0] == "1",
        _ => parts == ["1", "0", "0"],
    }
}
