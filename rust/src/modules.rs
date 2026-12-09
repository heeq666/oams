use super::{fields::truthy, module_path, nonblank};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

const ALLOWED_CONTAINER_KEYS: &str = "key type order children params module_version";
const LEGACY_TYPES: &str = "item_card progress_bar blocked_card decision_card evidence_input owner_block timeline metric_card list_block attachment_block cycle_block";
static REGISTRY: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../module-registry.json"))
        .expect("模块注册表必须是合法 JSON")
});

fn contains(words: &str, word: &str) -> bool {
    words.split_ascii_whitespace().any(|item| item == word)
}

pub(super) fn check_lookup_and_images(
    nodes: Option<&Value>,
    mapped: &HashSet<&str>,
    problems: &mut Vec<Value>,
) {
    check_lookup_nodes(nodes, "modules", mapped, problems);
}

fn check_lookup_nodes(
    nodes: Option<&Value>,
    prefix: &str,
    mapped: &HashSet<&str>,
    problems: &mut Vec<Value>,
) {
    let Some(nodes) = nodes.and_then(Value::as_array) else {
        return;
    };
    for (index, node) in nodes.iter().enumerate() {
        let Some(node) = node.as_object() else {
            continue;
        };
        let path = module_path(prefix, node, index);
        let param = |key| {
            node.get("params")
                .and_then(|params| params.get(key))
                .or_else(|| node.get(key))
        };
        let mut issue = |name| {
            problems.push(json!([
                "DATA_RULE_VIOLATION",
                format!("{path}.params.{name}")
            ]))
        };
        match node.get("type").and_then(Value::as_str) {
            Some("external_lookup") => {
                if !param("source").is_some_and(lookup_identifier) {
                    issue("source");
                }
                if !param("sections")
                    .and_then(Value::as_array)
                    .is_some_and(|items| {
                        let mut seen = HashSet::new();
                        (1..=6).contains(&items.len())
                            && items
                                .iter()
                                .all(|item| lookup_identifier(item) && seen.insert(item.as_str()))
                    })
                {
                    issue("sections");
                }
            }
            Some("lookup_box") => {
                let key = param("key_field").map_or(Some("order_no"), Value::as_str);
                if key
                    .map(|key| key.trim_matches(super::python_whitespace))
                    .is_some_and(|key| !key.is_empty() && !mapped.contains(key))
                {
                    issue("key_field");
                }
            }
            Some("image_block") => {
                if let Some(source) = param("src").and_then(nonblank)
                    && !image_source(source.trim_matches(super::python_whitespace))
                {
                    issue("src");
                }
            }
            _ => {}
        }
        check_lookup_nodes(
            node.get("children"),
            &format!("{path}.children"),
            mapped,
            problems,
        );
    }
}

fn lookup_identifier(value: &Value) -> bool {
    let Some(key) = value.as_str() else {
        return false;
    };
    let mut bytes = key.bytes();
    key.len() <= 48
        && bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn image_source(source: &str) -> bool {
    if source.starts_with('/') {
        return !source.starts_with("//");
    }
    if let Some((scheme, rest)) = source.split_once(':')
        && (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
    {
        return !rest.starts_with("//[") || url::Url::parse(source).is_ok();
    }
    false
}

pub(super) fn check_legacy(
    modules: Option<&Value>,
    fields: &HashSet<&str>,
    problems: &mut Vec<Value>,
) {
    let Some(nodes) = modules
        .and_then(Value::as_array)
        .filter(|nodes| !nodes.is_empty())
    else {
        problems.push(json!(["MODULE_NOT_WHITELISTED", "modules"]));
        return;
    };
    for (index, node) in nodes.iter().enumerate() {
        let Some(node) = node.as_object() else {
            problems.push(json!([
                "MODULE_NOT_WHITELISTED",
                format!("modules[{index}]")
            ]));
            continue;
        };
        let path = module_path("modules", node, index);
        for _ in 0..invalid_items(node.get("source_fields"), |key| fields.contains(key)) {
            problems.push(json!(["FIELD_UNMAPPED", path]));
        }
        let kind = node.get("type").and_then(Value::as_str).unwrap_or_default();
        if kind != "custom" {
            if !contains(LEGACY_TYPES, kind) {
                problems.push(json!(["MODULE_NOT_WHITELISTED", path]));
            }
            continue;
        }
        let Some(custom) = node.get("custom").and_then(Value::as_object) else {
            problems.push(json!(["MODULE_NOT_WHITELISTED", path]));
            continue;
        };
        let custom_path = format!("{path}.custom");
        for key in ["purpose", "composed_of", "display"] {
            if !custom.get(key).is_some_and(truthy) {
                problems.push(json!(["DATA_RULE_VIOLATION", custom_path]));
            }
        }
        if custom.get("declares_logic").and_then(Value::as_bool) != Some(false) {
            problems.push(json!(["DATA_RULE_VIOLATION", custom_path]));
        }
        for _ in 0..invalid_items(custom.get("composed_of"), |key| contains(LEGACY_TYPES, key)) {
            problems.push(json!([
                "MODULE_NOT_WHITELISTED",
                format!("{custom_path}.composed_of")
            ]));
        }
    }
}

fn invalid_items(value: Option<&Value>, valid: impl Fn(&str) -> bool) -> usize {
    match value.filter(|value| truthy(value)) {
        None => 0,
        Some(Value::Array(items)) => items
            .iter()
            .filter(|item| !item.as_str().is_some_and(&valid))
            .count(),
        Some(_) => 1,
    }
}

pub(super) fn check(
    modules: Option<&Value>,
    fields: Option<&Value>,
    field_keys: &HashSet<&str>,
    status_map: Option<&serde_json::Map<String, Value>>,
    problems: &mut Vec<Value>,
) {
    match modules.and_then(Value::as_array) {
        Some(nodes) if !nodes.is_empty() => {
            if check_record_modules(nodes, "modules", field_keys, problems) > 1 {
                problems.push(json!(["DATA_RULE_VIOLATION", "modules"]));
            }
            let field_map = fields
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|field| Some((field.get("key")?.as_str()?, field)))
                .filter(|(key, _)| !key.is_empty())
                .collect();
            check_sub_lists(nodes, "modules", &field_map, problems);
            check_boards(nodes, "modules", &field_map, problems);
            check_notices(nodes, "modules", &field_map, status_map, problems);
            walk(nodes, "modules", 0, problems);
            if nodes
                .iter()
                .filter(|node| node.get("type").is_some_and(|kind| kind == "page_nav"))
                .count()
                > 1
            {
                problems.push(json!(["DATA_RULE_VIOLATION", "modules"]));
            }
            check_declarations(nodes, "modules", &mut HashSet::new(), field_keys, problems);
        }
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
        let Some(spec) = REGISTRY["modules"].get(kind) else {
            problems.push(json!(["MODULE_NOT_WHITELISTED", path]));
            continue;
        };
        let container = spec["layer"] == "container";
        let level = depth + usize::from(container && !matches!(kind, "page_nav" | "tabs"));
        if container && level > 2 {
            problems.push(json!(["LAYOUT_TOO_DEEP", path]));
        }
        if !version_matches(
            node.get("module_version"),
            spec["version"].as_str().unwrap_or_default(),
        ) {
            problems.push(json!(["MODULE_NOT_WHITELISTED", path]));
        }
        let params = node.get("params").filter(|value| !value.is_null());
        if params.is_some_and(|value| !value.is_object()) {
            problems.push(json!(["DATA_RULE_VIOLATION", format!("{path}.params")]));
        }
        if let Some(rules) = spec["params"].as_object() {
            for (name, rule) in rules {
                let nested = params.and_then(|params| params.get(name));
                if nested
                    .or_else(|| node.get(name))
                    .is_some_and(|value| !param_matches(rule, value))
                {
                    let section = if nested.is_some() { ".params" } else { "" };
                    problems.push(json!([
                        "DATA_RULE_VIOLATION",
                        format!("{path}{section}.{name}")
                    ]));
                }
            }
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

fn check_declarations<'a>(
    nodes: &'a [Value],
    prefix: &str,
    seen: &mut HashSet<&'a str>,
    field_keys: &HashSet<&str>,
    problems: &mut Vec<Value>,
) {
    for (index, node) in nodes.iter().enumerate() {
        let Some(node) = node.as_object() else {
            continue;
        };
        let path = module_path(prefix, node, index);
        if !node
            .get("key")
            .and_then(nonblank)
            .is_some_and(|key| seen.insert(key))
        {
            problems.push(json!(["DATA_RULE_VIOLATION", path]));
        }
        let kind = node.get("type").and_then(Value::as_str).unwrap_or_default();
        if let Some(spec) = REGISTRY["modules"].get(kind) {
            let nested = node.get("params").and_then(Value::as_object);
            match kind {
                "page_nav" => check_navigation(node, &path, problems),
                "tabs" => check_tabs(node, &path, prefix == "modules", problems),
                "embed_frame" => check_embed(nested, &path, problems),
                _ => {}
            }
            if kind == "steps"
                && let Some(steps) = nested
                    .and_then(|params| params.get("steps"))
                    .and_then(Value::as_array)
            {
                let steps_path = format!("{path}.params.steps");
                if !(2..=6).contains(&steps.len()) {
                    problems.push(json!(["DATA_RULE_VIOLATION", steps_path]));
                }
                for (index, step) in steps.iter().enumerate() {
                    if step.is_string() && nonblank(step).is_none() {
                        problems.push(json!([
                            "DATA_RULE_VIOLATION",
                            format!("{steps_path}[{index}]")
                        ]));
                    }
                }
            }
            let params = spec["params"].as_object().expect("模块参数必须是对象");
            let params_path = format!("{path}.params");
            for (key, rule) in params {
                if rule["required"] == true
                    && !node.contains_key(key)
                    && !nested.is_some_and(|nested| nested.contains_key(key))
                {
                    problems.push(json!(["DATA_RULE_VIOLATION", params_path]));
                }
            }
            if let Some(nested) = nested {
                for _ in nested.keys().filter(|key| !params.contains_key(*key)) {
                    problems.push(json!(["DATA_RULE_VIOLATION", params_path]));
                }
            }
            let standard_keys = REGISTRY["node_keys"].as_array().expect("模块键必须是列表");
            if spec["layer"] != "container"
                && node.keys().any(|key| {
                    !params.contains_key(key)
                        && !standard_keys.iter().any(|known| known == key.as_str())
                })
            {
                problems.push(json!(["DATA_RULE_VIOLATION", path]));
            }
            if spec["layer"] != "container"
                && let Some(sources) = node.get("source_fields").filter(|value| truthy(value))
            {
                let invalid = match sources.as_array() {
                    Some(sources) => sources
                        .iter()
                        .filter(|source| {
                            !source.as_str().is_some_and(|key| field_keys.contains(key))
                        })
                        .count(),
                    None => 1,
                };
                for _ in 0..invalid {
                    problems.push(json!(["FIELD_UNMAPPED", format!("{path}.source_fields")]));
                }
            }
        }
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            check_declarations(
                children,
                &format!("{path}.children"),
                seen,
                field_keys,
                problems,
            );
        }
    }
}

fn check_navigation(node: &serde_json::Map<String, Value>, path: &str, problems: &mut Vec<Value>) {
    if path.contains(".children") {
        problems.push(json!(["DATA_RULE_VIOLATION", path]));
        return;
    }
    let children: Vec<_> = node
        .get("children")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|child| child.is_object())
        .collect();
    if !(2..=8).contains(&children.len()) {
        problems.push(json!(["DATA_RULE_VIOLATION", path]));
    }
    for (index, child) in children.iter().enumerate() {
        if child["type"] != "card" {
            problems.push(json!([
                "DATA_RULE_VIOLATION",
                format!("{path}.children[{index}]")
            ]));
        }
    }
}

fn check_tabs(
    node: &serde_json::Map<String, Value>,
    path: &str,
    top_level: bool,
    problems: &mut Vec<Value>,
) {
    if !top_level {
        problems.push(json!(["DATA_RULE_VIOLATION", path]));
    }
    let params = node.get("params");
    let labels = params
        .and_then(|value| value.get("labels"))
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let pages = node
        .get("children")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|child| child.is_object())
        .count();
    if labels != pages {
        problems.push(json!(["DATA_RULE_VIOLATION", path]));
        return;
    }
    let Some(keys) = params
        .and_then(|value| value.get("keys"))
        .and_then(Value::as_array)
    else {
        return;
    };
    if keys.len() != labels {
        problems.push(json!(["DATA_RULE_VIOLATION", path]));
        return;
    }
    let mut seen = HashSet::new();
    for (index, key) in keys.iter().enumerate() {
        if !nonblank(key).is_some_and(|key| seen.insert(key.trim_matches(super::python_whitespace)))
        {
            problems.push(json!([
                "DATA_RULE_VIOLATION",
                format!("{path}.params.keys[{index}]")
            ]));
        }
    }
}

fn check_record_modules(
    nodes: &[Value],
    prefix: &str,
    field_keys: &HashSet<&str>,
    problems: &mut Vec<Value>,
) -> usize {
    let mut details = 0;
    for (index, node) in nodes.iter().enumerate() {
        let Some(node) = node.as_object() else {
            continue;
        };
        let kind = node.get("type").and_then(Value::as_str).unwrap_or_default();
        let path = module_path(prefix, node, index);
        if kind == "record_detail" {
            details += 1;
        }
        if matches!(kind, "record_list" | "record_table" | "record_detail") {
            for name in ["fields", "filter"] {
                let Some(value) = node
                    .get("params")
                    .and_then(|params| params.get(name))
                    .filter(|value| !value.is_null())
                else {
                    continue;
                };
                let Some(keys) = value.as_array() else {
                    problems.push(json!([
                        "DATA_RULE_VIOLATION",
                        format!("{path}.params.{name}")
                    ]));
                    continue;
                };
                let mut seen = HashSet::new();
                for (item_index, key) in keys.iter().enumerate() {
                    let code = match nonblank(key) {
                        None => Some("DATA_RULE_VIOLATION"),
                        Some(key) if !field_keys.contains(key) => Some("FIELD_UNKNOWN"),
                        Some(key) if name == "filter" && !seen.insert(key) => {
                            Some("DATA_RULE_VIOLATION")
                        }
                        _ => None,
                    };
                    if let Some(code) = code {
                        problems.push(json!([code, format!("{path}.params.{name}[{item_index}]")]));
                    }
                }
            }
        }
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            details +=
                check_record_modules(children, &format!("{path}.children"), field_keys, problems);
        }
    }
    details
}

fn check_sub_lists(
    nodes: &[Value],
    prefix: &str,
    fields: &HashMap<&str, &Value>,
    problems: &mut Vec<Value>,
) {
    const TYPES: &str = "text number money date enum";
    for (index, node) in nodes.iter().enumerate() {
        let Some(node) = node.as_object() else {
            continue;
        };
        let path = module_path(prefix, node, index);
        if node.get("type").and_then(Value::as_str) == Some("sub_list") {
            let params = node.get("params");
            let store = params
                .and_then(|params| params.get("store_key"))
                .and_then(Value::as_str);
            match store.and_then(|key| fields.get(key)) {
                None => problems.push(json!(["FIELD_UNKNOWN", format!("{path}.params.store_key")])),
                Some(field) if field["map_to"] != "display_only" => problems.push(json!([
                    "DATA_RULE_VIOLATION",
                    format!("{path}.params.store_key")
                ])),
                _ => {}
            }
            let listed = params
                .and_then(|params| params.get("fields"))
                .and_then(Value::as_array);
            if !listed.is_some_and(|items| (2..=6).contains(&items.len())) {
                problems.push(json!([
                    "DATA_RULE_VIOLATION",
                    format!("{path}.params.fields")
                ]));
            } else if let Some(listed) = listed {
                let mut seen = HashSet::new();
                for (column_index, column) in listed.iter().enumerate() {
                    let path = format!("{path}.params.fields[{column_index}]");
                    let Some(column) = column.as_object() else {
                        problems.push(json!(["DATA_RULE_VIOLATION", path]));
                        continue;
                    };
                    let key = column.get("key").and_then(nonblank);
                    if !key.is_some_and(|key| seen.insert(key)) {
                        problems.push(json!(["DATA_RULE_VIOLATION", path]));
                    }
                    if !column.get("label").and_then(nonblank).is_some() {
                        problems.push(json!(["DATA_RULE_VIOLATION", path]));
                    }
                    let kind = column
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if !contains(TYPES, kind)
                        || (kind == "enum"
                            && !column
                                .get("options")
                                .and_then(Value::as_array)
                                .is_some_and(|items| !items.is_empty()))
                    {
                        problems.push(json!(["DATA_RULE_VIOLATION", path]));
                    }
                }
            }
            for (name, min, max) in [("max_rows", 1, 50), ("columns", 2, 6)] {
                if let Some(value) = params.and_then(|params| params.get(name))
                    && (name == "max_rows" || !value.is_null())
                    && !value.as_i64().is_some_and(|value| {
                        let exceeds_fields = name == "columns"
                            && listed.is_some_and(|items| {
                                (2..=6).contains(&items.len()) && value > items.len() as i64
                            });
                        (min..=max).contains(&value) && !exceeds_fields
                    })
                {
                    problems.push(json!([
                        "DATA_RULE_VIOLATION",
                        format!("{path}.params.{name}")
                    ]));
                }
            }
        }
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            check_sub_lists(children, &format!("{path}.children"), fields, problems);
        }
    }
}

fn check_boards(
    nodes: &[Value],
    prefix: &str,
    fields: &HashMap<&str, &Value>,
    problems: &mut Vec<Value>,
) {
    for (index, node) in nodes.iter().enumerate() {
        let Some(node) = node.as_object() else {
            continue;
        };
        let path = module_path(prefix, node, index);
        if node.get("type").and_then(Value::as_str) == Some("board") {
            let params = node.get("params").and_then(Value::as_object);
            let param = |name| {
                params
                    .and_then(|params| params.get(name))
                    .filter(|value| !value.is_null())
            };
            let group_issue = match param("group_by") {
                None => Some("DATA_RULE_VIOLATION"),
                Some(value) if value.is_string() => match nonblank(value) {
                    None => Some("DATA_RULE_VIOLATION"),
                    Some(key) => match fields.get(key) {
                        None => Some("FIELD_UNKNOWN"),
                        Some(field) if field["map_to"] == "status" => None,
                        Some(field)
                            if field["type"] == "enum"
                                && field["options"].as_array().is_some_and(|options| {
                                    options.iter().any(|option| {
                                        !option.is_string() || nonblank(option).is_some()
                                    })
                                }) =>
                        {
                            None
                        }
                        _ => Some("DATA_RULE_VIOLATION"),
                    },
                },
                _ => None, // 参数类型由注册表校验。
            };
            if let Some(code) = group_issue {
                problems.push(json!([code, format!("{path}.params.group_by")]));
            }
            match param("fields") {
                Some(Value::Array(keys)) => {
                    for (index, key) in keys.iter().enumerate() {
                        let code = match nonblank(key) {
                            None => "DATA_RULE_VIOLATION",
                            Some(key) if !fields.contains_key(key) => "FIELD_UNKNOWN",
                            _ => continue,
                        };
                        problems.push(json!([code, format!("{path}.params.fields[{index}]")]));
                    }
                }
                Some(_) => problems.push(json!([
                    "DATA_RULE_VIOLATION",
                    format!("{path}.params.fields")
                ])),
                None => {}
            }
        }
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            check_boards(children, &format!("{path}.children"), fields, problems);
        }
    }
}

fn check_notices(
    nodes: &[Value],
    prefix: &str,
    fields: &HashMap<&str, &Value>,
    status_map: Option<&serde_json::Map<String, Value>>,
    problems: &mut Vec<Value>,
) {
    for (index, node) in nodes.iter().enumerate() {
        let Some(node) = node.as_object() else {
            continue;
        };
        let path = module_path(prefix, node, index);
        if node.get("type").and_then(Value::as_str) == Some("notice_rule") {
            let params = node.get("params").and_then(Value::as_object);
            let param = |key| params.and_then(|params| params.get(key));
            let field = param("field")
                .filter(|value| truthy(value))
                .map(|value| {
                    value.as_str().map_or_else(
                        || value.to_string(),
                        |text| text.trim_matches(super::python_whitespace).to_owned(),
                    )
                })
                .filter(|value| !value.is_empty());
            let age = param("age_hours")
                .and_then(Value::as_u64)
                .is_some_and(|age| age > 0);
            let mut issue =
                |code, suffix: &str| problems.push(json!([code, format!("{path}.params{suffix}")]));
            if field.is_some() == age {
                issue("DATA_RULE_VIOLATION", "");
            } else {
                if let Some(field) = field {
                    match fields.get(field.as_str()) {
                        None => issue("FIELD_UNKNOWN", ".field"),
                        Some(field)
                            if !matches!(
                                field["type"].as_str(),
                                Some("number" | "money" | "date")
                            ) =>
                        {
                            issue("DATA_RULE_VIOLATION", ".field")
                        }
                        _ => {}
                    }
                    if !matches!(
                        param("op")
                            .and_then(Value::as_str)
                            .map(|text| text.trim_matches(super::python_whitespace)),
                        Some("gt" | "lt" | "eq" | "ne")
                    ) {
                        issue("DATA_RULE_VIOLATION", ".op");
                    }
                    if param("value").is_none() {
                        issue("DATA_RULE_VIOLATION", ".value");
                    }
                }
                if param("text")
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.contains("{count}"))
                {
                    issue("DATA_RULE_VIOLATION", ".text");
                }
                if let Some(words) = param("status_in").and_then(Value::as_array) {
                    for (index, word) in words.iter().enumerate() {
                        if !nonblank(word).is_some_and(|word| {
                            super::STATUSES.contains(&word)
                                || status_map.is_some_and(|map| map.contains_key(word))
                        }) {
                            issue("DATA_RULE_VIOLATION", &format!(".status_in[{index}]"));
                        }
                    }
                }
            }
        }
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            check_notices(
                children,
                &format!("{path}.children"),
                fields,
                status_map,
                problems,
            );
        }
    }
}

fn check_embed(
    params: Option<&serde_json::Map<String, Value>>,
    path: &str,
    problems: &mut Vec<Value>,
) {
    let Some(params) = params else { return };
    let trim = |value: &Value| {
        value
            .as_str()
            .map(|text| text.trim_matches(super::python_whitespace).to_owned())
    };
    let mut issue = |name| {
        problems.push(json!([
            "DATA_RULE_VIOLATION",
            format!("{path}.params.{name}")
        ]))
    };
    if let Some(raw) = params.get("url").filter(|value| !value.is_null()) {
        let valid = trim(raw).is_some_and(|text| {
            text.get(..8)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
                && !text
                    .chars()
                    .any(|ch| super::python_whitespace(ch) || ch < '\u{20}' || ch == '\\')
                && url::Url::parse(&text).is_ok_and(|parsed| {
                    parsed.has_host() && parsed.username().is_empty() && parsed.password().is_none()
                })
        });
        if !valid {
            issue("url");
        }
    }
    if params
        .get("title")
        .and_then(Value::as_str)
        .is_some_and(|text| text.chars().count() > 40)
    {
        issue("title");
    }
    if let Some(tint) = params.get("tint").filter(|value| !value.is_null()) {
        let valid = trim(tint).is_some_and(|text| {
            matches!(text.as_str(), "light" | "subtle" | "dark")
                || text.strip_prefix('#').is_some_and(|hex| {
                    hex.len() == 6 && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
        });
        if !valid {
            issue("tint");
        }
    }
}

fn param_matches(rule: &Value, value: &Value) -> bool {
    match rule["type"].as_str() {
        Some("int") => {
            (value.is_i64() || value.is_u64())
                && value.as_f64().is_some_and(|number| {
                    rule["minimum"]
                        .as_f64()
                        .is_none_or(|minimum| number >= minimum)
                        && rule["maximum"]
                            .as_f64()
                            .is_none_or(|maximum| number <= maximum)
                })
        }
        Some("number") => value.is_number(),
        Some("str") => {
            value.is_string()
                && rule["choices"]
                    .as_array()
                    .is_none_or(|choices| choices.is_empty() || choices.contains(value))
        }
        Some("bool") => value.is_boolean(),
        Some("list[str]") => value
            .as_array()
            .is_some_and(|items| items.iter().all(Value::is_string)),
        Some("list[{key,label}]") => value.as_array().is_some_and(|items| {
            items.iter().all(|item| {
                item.get("key").and_then(nonblank).is_some()
                    && item
                        .get("label")
                        .is_none_or(|label| label.is_null() || label.is_string())
            })
        }),
        _ => true,
    }
}

fn version_matches(requirement: Option<&Value>, actual: &str) -> bool {
    let Some(requirement) = requirement.filter(|value| !value.is_null()) else {
        return true;
    };
    fn trim(value: &str) -> &str {
        value.trim_matches(super::python_whitespace)
    }
    let Some(raw) = requirement
        .as_str()
        .map(|value| value.trim_matches(super::python_whitespace))
    else {
        return false;
    };
    if raw.is_empty() {
        return true;
    }
    let (operator, version) = ["^", "~", ">=", "==", "="]
        .iter()
        .find_map(|op| raw.strip_prefix(op).map(|version| (*op, trim(version))))
        .unwrap_or(("", raw));
    let (Some(locked), Some(actual)) = (version_parts(version), version_parts(trim(actual))) else {
        return false;
    };
    let order = actual
        .iter()
        .zip(&locked)
        .map(|(a, b)| a.len().cmp(&b.len()).then_with(|| a.cmp(b)))
        .find(|order| !order.is_eq())
        .unwrap_or(std::cmp::Ordering::Equal);
    match operator {
        "^" => actual[0] == locked[0] && !order.is_lt(),
        "~" => actual[..2] == locked[..2] && !order.is_lt(),
        ">=" => !order.is_lt(),
        "" if !version.contains('.') => actual[0] == locked[0],
        _ => order.is_eq(),
    }
}

fn version_parts(version: &str) -> Option<[String; 3]> {
    let digits = version.strip_prefix(['v', 'V']).unwrap_or(version);
    let mut parts = std::array::from_fn(|_| String::from("0"));
    for (index, part) in digits.split('.').enumerate() {
        if index == parts.len() || part.is_empty() {
            return None;
        }
        let normalized: String = part.chars().map(decimal_digit).collect::<Option<_>>()?;
        let significant = normalized.trim_start_matches('0');
        if !significant.is_empty() {
            parts[index] = significant.to_owned();
        }
    }
    Some(parts)
}

fn decimal_digit(character: char) -> Option<char> {
    // Unicode 16.0 Decimal_Number blocks; each entry starts a run of ten digits.
    const ZEROES: &[u32] = &[
        0x30, 0x660, 0x6f0, 0x7c0, 0x966, 0x9e6, 0xa66, 0xae6, 0xb66, 0xbe6, 0xc66, 0xce6, 0xd66,
        0xde6, 0xe50, 0xed0, 0xf20, 0x1040, 0x1090, 0x17e0, 0x1810, 0x1946, 0x19d0, 0x1a80, 0x1a90,
        0x1b50, 0x1bb0, 0x1c40, 0x1c50, 0xa620, 0xa8d0, 0xa900, 0xa9d0, 0xa9f0, 0xaa50, 0xabf0,
        0xff10, 0x104a0, 0x10d30, 0x10d40, 0x11066, 0x110f0, 0x11136, 0x111d0, 0x112f0, 0x11450,
        0x114d0, 0x11650, 0x116c0, 0x116d0, 0x116da, 0x11730, 0x118e0, 0x11950, 0x11bf0, 0x11c50,
        0x11d50, 0x11da0, 0x11f50, 0x16130, 0x16a60, 0x16ac0, 0x16b50, 0x16d70, 0x1ccf0, 0x1d7ce,
        0x1d7d8, 0x1d7e2, 0x1d7ec, 0x1d7f6, 0x1e140, 0x1e2f0, 0x1e4f0, 0x1e5f1, 0x1e950, 0x1fbf0,
    ];
    let code = u32::from(character);
    let index = ZEROES
        .partition_point(|zero| *zero <= code)
        .checked_sub(1)?;
    let digit = code - ZEROES[index];
    char::from_digit(digit, 10)
}

#[cfg(test)]
mod version_tests {
    use super::version_matches;
    use serde_json::json;

    #[test]
    fn compares_the_registered_version() {
        assert!(version_matches(Some(&json!("^２.٣.0")), "2.10.1"));
        assert!(version_matches(Some(&json!("~2.10")), "2.10.1"));
        assert!(!version_matches(Some(&json!("~2.3")), "2.10.1"));
        assert!(!version_matches(Some(&json!("^2")), "3.0"));
    }
}
