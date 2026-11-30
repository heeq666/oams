use super::nonblank;
use serde_json::{Map, Value, json};
use std::collections::HashSet;

const LEGACY_FIELDS: &str = "work_item_id title org_unit_id position_id status blocked_reason needs_decision progress_value note evidence";
const CURRENT_FIELDS: &str = "style_code skc_code color sku_code wave category brand designer style_position supplier_code material_code order_no count quantity amount percent ratio duration metric_value planned_at due_at completed_at reported_at status_since status sample_status approval_status title note evidence evidence_url image_url file work_item_id parent_ref blocked_reason needs_decision progress_value";
const FIELD_TYPES: &str = "text number percent date enum link file member multi_enum money bool email phone auto_no relation";

pub(super) fn declared_keys(document: &Map<String, Value>) -> HashSet<&str> {
    document
        .get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|field| field.get("key")?.as_str())
        .filter(|key| !key.is_empty())
        .collect()
}

fn in_vocab(key: &str, legacy: bool, allow_legacy_fields: bool) -> bool {
    (!legacy
        && CURRENT_FIELDS
            .split_ascii_whitespace()
            .any(|known| known == key))
        || ((legacy || allow_legacy_fields)
            && LEGACY_FIELDS
                .split_ascii_whitespace()
                .any(|known| known == key))
}

pub(super) fn mapped_keys(
    document: &Map<String, Value>,
    legacy: bool,
    allow_legacy_fields: bool,
) -> HashSet<&str> {
    document
        .get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|field| {
            field
                .get("key")
                .and_then(Value::as_str)
                .is_some_and(|key| !key.is_empty())
        })
        .filter_map(|field| field.get("map_to")?.as_str())
        .filter(|key| {
            !matches!(*key, "sample_status" | "approval_status")
                && in_vocab(key, legacy, allow_legacy_fields)
        })
        .collect()
}

pub(super) fn check_aggregate(mapped: &HashSet<&str>, problems: &mut Vec<Value>) {
    for required in ["title", "status", "evidence"] {
        if !mapped.contains(required) {
            problems.push(json!(["FIELD_UNMAPPED", "aggregate"]));
        }
    }
}

pub(super) fn check(
    document: &Map<String, Value>,
    known_page_slugs: Option<&HashSet<&str>>,
    allow_legacy_fields: bool,
    problems: &mut Vec<Value>,
) {
    let Some(fields) = document
        .get("fields")
        .and_then(Value::as_array)
        .filter(|list| !list.is_empty())
    else {
        problems.push(json!(["FIELD_UNMAPPED", "fields"]));
        return;
    };
    let legacy = document.get("schema_version").and_then(Value::as_str) == Some("0.1");
    let mut seen = HashSet::new();
    for (index, field) in fields.iter().enumerate() {
        let Some(field) = field.as_object() else {
            problems.push(json!(["FIELD_UNMAPPED", format!("fields[{index}]")]));
            continue;
        };
        let Some(key) = field
            .get("key")
            .and_then(Value::as_str)
            .filter(|key| !key.is_empty())
        else {
            problems.push(json!(["FIELD_UNMAPPED", format!("fields[{index}]")]));
            continue;
        };
        let path = format!("fields[{key}]");
        let mut issue = |code| problems.push(json!([code, path]));
        if !seen.insert(key) {
            issue("FIELD_UNMAPPED");
        }
        match field.get("map_to").and_then(Value::as_str) {
            Some("display_only") => {
                if field.get("aggregatable").and_then(Value::as_bool) != Some(false) {
                    issue("DATA_RULE_VIOLATION");
                }
            }
            Some("sample_status" | "approval_status") => issue("DATA_RULE_VIOLATION"),
            Some(target) if in_vocab(target, legacy, allow_legacy_fields) => {}
            _ => issue("FIELD_UNMAPPED"),
        }
        match field.get("type").and_then(Value::as_str) {
            Some(kind)
                if FIELD_TYPES
                    .split_ascii_whitespace()
                    .any(|word| word == kind) =>
            {
                for _ in 0..type_issues(kind, field, known_page_slugs) {
                    issue("DATA_RULE_VIOLATION");
                }
            }
            _ => issue("DATA_RULE_VIOLATION"),
        }
        if !field.get("label").is_some_and(truthy) {
            issue("DATA_RULE_VIOLATION");
        }
        if !field.contains_key("aggregatable") {
            issue("DATA_RULE_VIOLATION");
        }
        if !field.get("example").is_some_and(truthy) {
            issue("DATA_RULE_VIOLATION");
        }
    }
}

pub(super) fn check_entry_edit(document: &Map<String, Value>, problems: &mut Vec<Value>) {
    let Some(edit) = document.get("entry_edit").filter(|value| !value.is_null()) else {
        return;
    };
    let Some(edit) = edit.as_object() else {
        problems.push(json!(["DATA_RULE_VIOLATION", "entry_edit"]));
        return;
    };
    if edit.keys().any(|key| key != "fields") {
        problems.push(json!(["DATA_RULE_VIOLATION", "entry_edit"]));
    }
    let Some(listed) = edit
        .get("fields")
        .and_then(Value::as_array)
        .filter(|list| !list.is_empty())
    else {
        problems.push(json!(["DATA_RULE_VIOLATION", "entry_edit.fields"]));
        return;
    };
    let fields: std::collections::HashMap<_, _> = document
        .get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|field| Some((field.get("key")?.as_str()?, field)))
        .collect();
    let mut seen = HashSet::new();
    for (index, key) in listed.iter().enumerate() {
        let path = format!("entry_edit.fields[{index}]");
        let Some(key) = nonblank(key).filter(|key| seen.insert(*key)) else {
            problems.push(json!(["DATA_RULE_VIOLATION", path]));
            continue;
        };
        let Some(field) = fields.get(key) else {
            problems.push(json!(["FIELD_UNKNOWN", path]));
            continue;
        };
        if !field
            .get("map_to")
            .and_then(Value::as_str)
            .is_some_and(|target| {
                target != "status"
                    && CURRENT_FIELDS
                        .split_ascii_whitespace()
                        .any(|word| word == target)
            })
        {
            problems.push(json!(["DATA_RULE_VIOLATION", path]));
        }
    }
}

pub(crate) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64() != Some(0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

fn type_issues(
    kind: &str,
    field: &Map<String, Value>,
    known_page_slugs: Option<&HashSet<&str>>,
) -> usize {
    let params = field.get("params").and_then(Value::as_object);
    let param = |name| params.and_then(|params| params.get(name));
    match kind {
        "enum" | "multi_enum" => {
            let Some(options) = field
                .get("options")
                .and_then(Value::as_array)
                .filter(|options| !options.is_empty())
            else {
                return 1;
            };
            let mut seen = HashSet::new();
            options
                .iter()
                .map(|option| {
                    let Some(option) = nonblank(option) else {
                        return 1;
                    };
                    usize::from(kind == "multi_enum" && option.contains([',', '，']))
                        + usize::from(!seen.insert(option))
                })
                .sum()
        }
        "money" => usize::from(param("currency").is_some_and(|value| {
            !matches!(
                value.as_str(),
                Some("CNY" | "USD" | "EUR" | "JPY" | "HKD" | "GBP")
            )
        })),
        "auto_no" => {
            usize::from(
                !param("prefix")
                    .and_then(nonblank)
                    .is_some_and(|prefix| prefix.chars().count() <= 20),
            ) + usize::from(
                param("seq_width").is_some_and(|value| !matches!(value.as_u64(), Some(1..=10))),
            )
        }
        "relation" => usize::from(
            !param("target")
                .and_then(nonblank)
                .is_some_and(|target| known_page_slugs.is_none_or(|slugs| slugs.contains(target))),
        ),
        _ => 0,
    }
}
