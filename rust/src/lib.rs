use serde_json::{Map, Value, json};
use std::collections::HashSet;

mod fields;
mod metrics;
mod modules;
mod page_rules;
mod queries;
pub mod review;

const VERSIONS: [&str; 2] = ["0.1", "0.2"];
const REQUIRED_KEYS: [&str; 8] = [
    "interface_id",
    "name",
    "org_unit_code",
    "modules",
    "fields",
    "status_map",
    "rules",
    "meta",
];
const STATUSES: [&str; 4] = ["planned", "in_progress", "blocked", "done"];
const ACTION_LIMIT: usize = 8;
const OPERATION_LIMIT: usize = 8;
const OPERATION_TYPE: &str = "create_work_item";
const CURRENT_ONLY_KEYS: [&str; 5] = [
    "capabilities",
    "metrics",
    "entry_edit",
    "queries",
    "operations",
];

/// 检查文档结构、状态映射和记录流转声明，供迁移对照使用。
pub fn check_structure(document: &Value) -> Vec<Value> {
    check_structure_with_context(document, ValidationContext::default())
}

/// `None` 表示不核对该清单；空集合表示该清单没有任何有效项目。
#[derive(Default)]
pub struct ValidationContext<'a> {
    pub departments: Option<&'a HashSet<&'a str>>,
    pub positions: Option<&'a HashSet<&'a str>>,
    pub pages: Option<&'a HashSet<&'a str>>,
    pub allow_legacy_fields: bool,
    pub require_recorded_approval: bool,
    pub employees: Option<&'a HashSet<&'a str>>,
}

pub fn check_structure_with_context(
    document: &Value,
    context: ValidationContext<'_>,
) -> Vec<Value> {
    let Some(object) = document.as_object() else {
        return vec![json!("NOT_OBJECT")];
    };

    let mut problems = Vec::new();
    if !object
        .get("schema_version")
        .and_then(Value::as_str)
        .is_some_and(|version| VERSIONS.contains(&version))
    {
        problems.push(json!(["DATA_RULE_VIOLATION", "schema_version"]));
    }
    for key in REQUIRED_KEYS {
        if !object.contains_key(key) {
            problems.push(json!(["DATA_RULE_VIOLATION", key]));
        }
    }
    if let Some(known) = context.departments
        && let Some(code) = object.get("org_unit_code").filter(|code| !code.is_null())
        && !code.as_str().is_some_and(|code| known.contains(code))
    {
        problems.push(json!(["DATA_RULE_VIOLATION", "org_unit_code"]));
    }
    // position_codes 是页面的适用岗位说明，不参与权限判断。空数组或整个键省略都表示
    // 「这个部门里没有专门岗位」，页面照建；这样没有岗位的部门不会卡在建页这一步。
    // 公司级岗位（挂在公司根节点下的岗位）同样可以写进来，校验时和部门岗位一视同仁。
    if let Some(positions) = object.get("position_codes").and_then(Value::as_array)
        && let Some(known) = context.positions
    {
        for position in positions {
            if !position.as_str().is_some_and(|code| known.contains(code)) {
                problems.push(json!(["DATA_RULE_VIOLATION", "position_codes"]));
            }
        }
    }
    fields::check(
        object,
        context.pages,
        context.allow_legacy_fields,
        &mut problems,
    );

    let status_map = object.get("status_map").and_then(Value::as_object);
    match status_map {
        Some(status_map) if !status_map.is_empty() => {
            for (word, target) in status_map {
                if !target
                    .as_str()
                    .is_some_and(|status| STATUSES.contains(&status))
                {
                    problems.push(json!(["STATUS_UNMAPPED", format!("status_map[{word}]")]));
                }
            }
        }
        _ => problems.push(json!(["STATUS_UNMAPPED", "status_map"])),
    }
    check_actions(object.get("actions"), status_map, &mut problems);
    check_operations(object.get("operations"), &mut problems);
    fields::check_entry_edit(object, &mut problems);
    let field_keys = fields::declared_keys(object);
    let legacy = object.get("schema_version").and_then(Value::as_str) == Some("0.1");
    let mapped = fields::mapped_keys(object, legacy, context.allow_legacy_fields);
    if legacy {
        for key in CURRENT_ONLY_KEYS {
            if object.contains_key(key) {
                problems.push(json!(["DATA_RULE_VIOLATION", key]));
            }
        }
        check_legacy_modules(object.get("modules"), "modules", &mut problems);
        modules::check_legacy(object.get("modules"), &field_keys, &mut problems);
    } else {
        queries::check(object, &field_keys, &mut problems);
        metrics::check_modules(object, &mut problems);
        modules::check_lookup_and_images(object.get("modules"), &mapped, &mut problems);
        modules::check(
            object.get("modules"),
            object.get("fields"),
            &field_keys,
            status_map,
            &mut problems,
        );
    }
    page_rules::check(document, object, &mut problems);
    if context.require_recorded_approval {
        review::check_recorded_approval(object, context.employees, &mut problems);
    }
    metrics::check(object, &field_keys, &mut problems);
    fields::check_aggregate(&mapped, &mut problems);
    problems
}

pub(crate) fn module_path(prefix: &str, node: &Map<String, Value>, index: usize) -> String {
    match node
        .get("key")
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty())
    {
        Some(key) => format!("{prefix}[{key}]"),
        None => format!("{prefix}[#{index}]"),
    }
}

fn check_legacy_modules(modules: Option<&Value>, prefix: &str, problems: &mut Vec<Value>) {
    let Some(nodes) = modules.and_then(Value::as_array) else {
        return;
    };
    for (index, node) in nodes.iter().enumerate() {
        let Some(node) = node.as_object() else {
            continue;
        };
        let path = module_path(prefix, node, index);
        for key in ["children", "module_version"] {
            if node.contains_key(key) {
                problems.push(json!(["DATA_RULE_VIOLATION", format!("{path}.{key}")]));
            }
        }
        check_legacy_modules(node.get("children"), &format!("{path}.children"), problems);
    }
}

fn check_operations(operations: Option<&Value>, problems: &mut Vec<Value>) {
    let Some(operations) = operations.filter(|value| !value.is_null()) else {
        return;
    };
    let Some(operations) = operations.as_array() else {
        problems.push(json!(["OPERATION_INVALID_SHAPE", "operations"]));
        return;
    };
    if operations.len() > OPERATION_LIMIT {
        problems.push(json!(["OPERATION_TOO_MANY", "operations"]));
    }
    let mut seen = HashSet::new();
    for (index, operation) in operations.iter().enumerate() {
        let mut issue = |code: &str, field: &str| {
            problems.push(json!([code, format!("operations[{index}]{field}")]));
        };
        let invalid = "OPERATION_INVALID_SHAPE";
        let Some(operation) = operation.as_object() else {
            issue(invalid, "");
            continue;
        };
        if operation
            .keys()
            .any(|key| !matches!(key.as_str(), "key" | "label" | "title" | "type"))
        {
            issue(invalid, "");
        }
        let key = operation.get("key").and_then(Value::as_str);
        match key.filter(|key| is_declaration_key(key)) {
            None => issue(invalid, ".key"),
            Some(key) if !seen.insert(key) => issue("OPERATION_DUPLICATE_KEY", ".key"),
            Some(_) => {}
        }
        for field in ["label", "title"] {
            if operation.get(field).and_then(nonblank).is_none() {
                issue(invalid, if field == "label" { ".label" } else { ".title" });
            }
        }
        if operation.get("type").and_then(Value::as_str) != Some(OPERATION_TYPE) {
            issue(invalid, ".type");
        } else if key != Some(OPERATION_TYPE) {
            issue(invalid, ".key");
        }
        if operation.contains_key("inputs") {
            issue(invalid, ".inputs");
        }
    }
}

fn is_declaration_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    key.len() <= 64
        && bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        && bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
}

fn check_actions(
    actions: Option<&Value>,
    status_map: Option<&Map<String, Value>>,
    problems: &mut Vec<Value>,
) {
    let Some(actions) = actions.filter(|value| !value.is_null()) else {
        return;
    };
    let Some(actions) = actions.as_array() else {
        problems.push(json!(["DATA_RULE_VIOLATION", "actions"]));
        return;
    };
    if actions.len() > ACTION_LIMIT {
        problems.push(json!(["ACTION_TOO_MANY", "actions"]));
    }
    let known_word = |word: &str| status_map.is_some_and(|map| map.contains_key(word));
    let mut seen = HashSet::new();
    for (index, action) in actions.iter().enumerate() {
        let mut issue = |code: &str, field: &str| {
            problems.push(json!([code, format!("actions[{index}]{field}")]));
        };
        let Some(action) = action.as_object() else {
            issue("DATA_RULE_VIOLATION", "");
            continue;
        };
        match action.get("key").and_then(nonblank) {
            None => issue("DATA_RULE_VIOLATION", ".key"),
            Some(key) if !seen.insert(key) => issue("ACTION_DUPLICATE_KEY", ".key"),
            Some(_) => {}
        }
        if action.get("label").and_then(nonblank).is_none() {
            issue("DATA_RULE_VIOLATION", ".label");
        }
        let source = action.get("from").and_then(Value::as_array);
        if !source.is_some_and(|words| {
            !words.is_empty()
                && words
                    .iter()
                    .all(|word| word.as_str().is_some_and(known_word))
        }) {
            issue("ACTION_UNKNOWN_STATE", ".from");
        }
        if !action
            .get("to")
            .and_then(Value::as_str)
            .is_some_and(|target| {
                !target.is_empty()
                    && known_word(target)
                    && !source
                        .is_some_and(|words| words.iter().any(|word| word.as_str() == Some(target)))
            })
        {
            issue("ACTION_UNKNOWN_STATE", ".to");
        }
        if action.get("note").is_some_and(|value| !value.is_boolean()) {
            issue("DATA_RULE_VIOLATION", ".note");
        }
    }
}

fn nonblank(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|text| !text.trim_matches(python_whitespace).is_empty())
}

fn python_whitespace(ch: char) -> bool {
    // Python 的 str.strip() 也把 U+001C–001F 算作空白。
    ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch)
}

#[cfg(test)]
mod tests {
    use super::{ValidationContext, check_structure_with_context, json};

    #[test]
    fn position_codes_can_be_omitted_when_department_has_no_positions() {
        let document = json!({
            "schema_version": "0.2",
            "interface_id": "no-positions",
            "name": "没有岗位的部门页面",
            "org_unit_code": "IT",
            "modules": [],
            "fields": [],
            "status_map": {"完成": "done"},
            "rules": {},
            "meta": {"visibility": "department"}
        });
        let problems = check_structure_with_context(&document, ValidationContext::default());
        assert!(
            !problems
                .iter()
                .any(|problem| problem == &json!(["DATA_RULE_VIOLATION", "position_codes"])),
            "省略 position_codes 不应再被拦下：{problems:?}"
        );
    }

    #[test]
    fn unknown_position_code_is_still_reported() {
        let document = json!({
            "schema_version": "0.2",
            "interface_id": "bad-position",
            "name": "岗位写错的页面",
            "org_unit_code": "IT",
            "position_codes": ["NO_SUCH_POSITION"],
            "modules": [],
            "fields": [],
            "status_map": {"完成": "done"},
            "rules": {},
            "meta": {"visibility": "department"}
        });
        let known = std::collections::HashSet::from(["IT_LEAD"]);
        let problems = check_structure_with_context(
            &document,
            ValidationContext {
                positions: Some(&known),
                ..ValidationContext::default()
            },
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem == &json!(["DATA_RULE_VIOLATION", "position_codes"]))
        );
    }
}
