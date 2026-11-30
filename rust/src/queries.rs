use super::{fields::truthy, is_declaration_key, module_path};
use serde_json::{Map, Value, json};
use std::collections::HashSet;

pub(super) fn check(document: &Map<String, Value>, problems: &mut Vec<Value>) {
    let queries = document.get("queries").and_then(Value::as_object);
    if let Some(queries) = queries {
        let field_keys: HashSet<_> = document
            .get("fields")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|field| field.get("key")?.as_str())
            .filter(|key| !key.is_empty())
            .collect();
        for (key, query) in queries {
            let path = format!("queries[{key}]");
            if !is_declaration_key(key) {
                problems.push(json!(["DATA_RULE_VIOLATION", path]));
            }
            let Some(query) = query.as_object() else {
                problems.push(json!(["DATA_RULE_VIOLATION", path]));
                continue;
            };
            check_definition(query, &path, &field_keys, problems);
        }
    } else if document
        .get("queries")
        .is_some_and(|value| !value.is_null())
    {
        problems.push(json!(["DATA_RULE_VIOLATION", "queries"]));
    }
    if let Some(nodes) = document.get("modules").and_then(Value::as_array) {
        check_references(nodes, "modules", queries, problems);
    }
}

fn check_definition(
    query: &Map<String, Value>,
    path: &str,
    fields: &HashSet<&str>,
    problems: &mut Vec<Value>,
) {
    if query.keys().any(|key| {
        !matches!(
            key.as_str(),
            "fields" | "filter" | "search" | "sort" | "page_size" | "show_mine"
        )
    }) {
        problems.push(json!(["DATA_RULE_VIOLATION", path]));
    }
    for name in ["fields", "filter"] {
        if query.get(name).is_some_and(|value| {
            !value.as_array().is_some_and(|items| {
                items
                    .iter()
                    .all(|item| item.as_str().is_some_and(|key| fields.contains(key)))
            })
        }) {
            problems.push(json!(["FIELD_UNKNOWN", format!("{path}.{name}")]));
        }
    }
    for (name, valid) in [
        (
            "sort",
            query.get("sort").is_none_or(|value| {
                matches!(
                    value.as_str(),
                    Some("reported_at_desc" | "reported_at_asc" | "title_asc")
                )
            }),
        ),
        (
            "page_size",
            query
                .get("page_size")
                .is_none_or(|value| matches!(value.as_u64(), Some(5..=50))),
        ),
        ("search", query.get("search").is_none_or(Value::is_boolean)),
        (
            "show_mine",
            query.get("show_mine").is_none_or(Value::is_boolean),
        ),
    ] {
        if !valid {
            problems.push(json!(["DATA_RULE_VIOLATION", format!("{path}.{name}")]));
        }
    }
}

fn check_references(
    nodes: &[Value],
    prefix: &str,
    queries: Option<&Map<String, Value>>,
    problems: &mut Vec<Value>,
) {
    for (index, node) in nodes.iter().enumerate() {
        let Some(node) = node.as_object() else {
            continue;
        };
        let path = module_path(prefix, node, index);
        if matches!(
            node.get("type").and_then(Value::as_str),
            Some("record_list" | "board")
        ) && let Some(key) = node
            .get("params")
            .and_then(|params| params.get("query_key"))
            && truthy(key)
            && !key
                .as_str()
                .is_some_and(|key| queries.is_some_and(|queries| queries.contains_key(key)))
        {
            problems.push(json!([
                "DATA_RULE_VIOLATION",
                format!("{path}.params.query_key")
            ]));
        }
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            check_references(children, &format!("{path}.children"), queries, problems);
        }
    }
}
