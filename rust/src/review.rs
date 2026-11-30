use serde_json::{Map, Value, json};
use std::collections::HashSet;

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
