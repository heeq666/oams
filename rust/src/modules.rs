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
