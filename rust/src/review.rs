use serde_json::Value;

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
