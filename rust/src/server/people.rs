//! 人员目录与权限界面的共用口径：账号怎样展示、状态怎样排序、权限项怎样翻成中文。
//!
//! 花名册、成员与权限、成员弹窗里的权限摘要和授权表单共用这里，避免三个页面各说各话。

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum AccountDisplay {
    /// `admin` 这类能直接读出来的账号。
    Readable(String),
    /// 外部账号中心绑定的成员，按状态显示「账号中心 · 已绑定 / 待激活」。
    External(String),
    /// 没有可用账号，不把内部编号或 UUID 摆到界面上。
    None,
}

impl AccountDisplay {
    pub(super) fn text(&self) -> &str {
        match self {
            Self::Readable(value) | Self::External(value) => value,
            Self::None => "",
        }
    }
}

pub(super) fn status_label(status: &str) -> &'static str {
    match status {
        "active" => "在职",
        "pending" => "待启用",
        "suspended" => "停用",
        "departed" => "离职",
        _ => "不在职",
    }
}

pub(super) fn status_rank(status: &str) -> u8 {
    match status {
        "active" => 0,
        "pending" => 1,
        "suspended" => 2,
        "departed" => 3,
        _ => 4,
    }
}

pub(super) fn first_initial(display_name: &str) -> String {
    display_name
        .chars()
        .find(|ch| !ch.is_whitespace())
        .map(|ch| ch.to_uppercase().collect())
        .unwrap_or_else(|| "?".to_owned())
}

/// 判断账号是不是内部占位编号：完整 UUID、去掉连字符的 32 位十六进制，
/// 或目录同步 pick_username 生成的 `u-<16/32 位十六进制>`。
pub(super) fn is_opaque_account(value: &str) -> bool {
    let value = value.trim();
    if value.is_empty() {
        return false;
    }
    let compact: String = value.chars().filter(|ch| *ch != '-').collect();
    if compact.len() == 32
        && compact.chars().all(|ch| ch.is_ascii_hexdigit())
        && (value.len() == 32
            || (value.len() == 36
                && value.chars().enumerate().all(|(index, ch)| {
                    if matches!(index, 8 | 13 | 18 | 23) {
                        ch == '-'
                    } else {
                        ch.is_ascii_hexdigit()
                    }
                })))
    {
        return true;
    }
    if let Some(hex) = value.strip_prefix("u-") {
        return matches!(hex.len(), 16 | 32) && hex.chars().all(|ch| ch.is_ascii_hexdigit());
    }
    false
}

pub(super) fn readable_account(username: &str, employee_code: &str) -> Option<String> {
    for candidate in [username.trim(), employee_code.trim()] {
        if !candidate.is_empty() && !is_opaque_account(candidate) {
            return Some(candidate.to_owned());
        }
    }
    None
}

/// 外部身份统一叫得出名字；NICEBAD 的身份提供商叫「NICEBAD 账号中心」，
/// 花名册里仍按产品口径显示「账号中心」。其他提供商保留原名字，不冒充账号中心。
pub(super) fn external_account_label(provider_name: &str, employment_status: &str) -> String {
    let provider = provider_name.trim();
    let name = if provider.contains("账号中心") {
        "账号中心".to_owned()
    } else if provider.is_empty() {
        "外部账号".to_owned()
    } else {
        provider.to_owned()
    };
    let suffix = if employment_status == "pending" {
        "待激活"
    } else {
        "已绑定"
    };
    format!("{name} · {suffix}")
}

pub(super) fn account_display(
    username: &str,
    employee_code: &str,
    provider_name: &str,
    has_external_identity: bool,
    employment_status: &str,
) -> AccountDisplay {
    if let Some(readable) = readable_account(username, employee_code) {
        return AccountDisplay::Readable(readable);
    }
    if has_external_identity {
        return AccountDisplay::External(external_account_label(provider_name, employment_status));
    }
    AccountDisplay::None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PermissionSpec {
    pub(super) id: &'static str,
    pub(super) label: &'static str,
    pub(super) detail: &'static str,
    pub(super) resource: &'static str,
    pub(super) action: &'static str,
}

/// 管理员在页面上能勾的权限项，按中文能力命名；底层仍是现有的 resource/action。
pub(super) const PERMISSION_ITEMS: &[PermissionSpec] = &[
    PermissionSpec {
        id: "members.read",
        label: "查看成员与权限",
        detail: "查看成员目录、部门、岗位和权限概况",
        resource: "workforce.members",
        action: "read",
    },
    PermissionSpec {
        id: "members.manage",
        label: "管理成员与邀请",
        detail: "新建成员、改状态、设置密码、签发应急令牌和管理邀请",
        resource: "workforce.members",
        action: "manage",
    },
    PermissionSpec {
        id: "org.manage",
        label: "管理组织架构",
        detail: "新建部门和调整部门图标等设置",
        resource: "workforce.org_units",
        action: "manage",
    },
    PermissionSpec {
        id: "positions.manage",
        label: "管理岗位",
        detail: "新建和调整部门岗位",
        resource: "workforce.positions",
        action: "manage",
    },
    PermissionSpec {
        id: "assignments.manage",
        label: "安排与结束任职",
        detail: "为成员安排或结束部门任职",
        resource: "workforce.assignments",
        action: "manage",
    },
    PermissionSpec {
        id: "grants.manage",
        label: "授予与收回权限",
        detail: "为成员添加或收回直接授权",
        resource: "workforce.grants",
        action: "manage",
    },
    PermissionSpec {
        id: "work_items.manage",
        label: "管理工作项",
        detail: "新建、修改和关闭工作项",
        resource: "workforce.work_items",
        action: "manage",
    },
    PermissionSpec {
        id: "work_items.read",
        label: "查看工作项",
        detail: "查看工作项和部门进展",
        resource: "workforce.work_items",
        action: "read",
    },
    PermissionSpec {
        id: "reports.read",
        label: "查看部门进度",
        detail: "查看部门进度汇报",
        resource: "workforce.reports",
        action: "read",
    },
    PermissionSpec {
        id: "reports.submit",
        label: "填报部门进度",
        detail: "提交部门进度和阻塞说明",
        resource: "workforce.reports",
        action: "submit",
    },
    PermissionSpec {
        id: "interfaces.read",
        label: "查看页面目录",
        detail: "查看可访问的页面目录",
        resource: "workforce.interfaces",
        action: "read",
    },
    PermissionSpec {
        id: "interfaces.review",
        label: "审核部门页面",
        detail: "审核部门页面草稿、变更与上线",
        resource: "workforce.interfaces",
        action: "review",
    },
    PermissionSpec {
        id: "interfaces.review_company",
        label: "审核全公司页面",
        detail: "审核公司范围的页面",
        resource: "workforce.interfaces",
        action: "review_company",
    },
    PermissionSpec {
        id: "grants.read",
        label: "查看授权记录",
        detail: "查看授权清单与来源",
        resource: "workforce.grants",
        action: "read",
    },
    PermissionSpec {
        id: "positions.read",
        label: "查看岗位",
        detail: "查看部门和岗位设置",
        resource: "workforce.positions",
        action: "read",
    },
    PermissionSpec {
        id: "assignments.read",
        label: "查看任职",
        detail: "查看成员的岗位与部门任职",
        resource: "workforce.assignments",
        action: "read",
    },
    PermissionSpec {
        id: "audit.read",
        label: "查看审计记录",
        detail: "查看最近的组织、权限与成员操作记录",
        resource: "workforce.audit",
        action: "read",
    },
    PermissionSpec {
        id: "identity.manage",
        label: "管理登录与身份",
        detail: "配置登录方式、身份提供商和组织同步",
        resource: "workforce.identity",
        action: "manage",
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PresetSpec {
    pub(super) id: &'static str,
    pub(super) label: &'static str,
    pub(super) detail: &'static str,
    pub(super) items: &'static [&'static str],
}

pub(super) const PRESETS: &[PresetSpec] = &[
    PresetSpec {
        id: "admin",
        label: "管理员",
        detail: "全公司管理：成员、组织、岗位、权限、页面审核、进度与审计",
        items: &[
            "members.manage",
            "org.manage",
            "positions.manage",
            "assignments.manage",
            "grants.manage",
            "work_items.manage",
            "work_items.read",
            "reports.read",
            "reports.submit",
            "interfaces.read",
            "interfaces.review",
            "interfaces.review_company",
            "audit.read",
            "identity.manage",
        ],
    },
    PresetSpec {
        id: "department_head",
        label: "部门负责人",
        detail: "管理成员与岗位任职、工作项、进度和部门页面审核",
        items: &[
            "members.read",
            "members.manage",
            "positions.read",
            "positions.manage",
            "assignments.read",
            "assignments.manage",
            "work_items.read",
            "work_items.manage",
            "reports.read",
            "reports.submit",
            "interfaces.read",
            "interfaces.review",
            "audit.read",
        ],
    },
    PresetSpec {
        id: "readonly",
        label: "只读查看",
        detail: "只能查看成员、岗位、进度、页面目录、授权记录与审计",
        items: &[
            "members.read",
            "positions.read",
            "assignments.read",
            "work_items.read",
            "reports.read",
            "interfaces.read",
            "grants.read",
            "audit.read",
        ],
    },
];

pub(super) fn permission_item(id: &str) -> Option<&'static PermissionSpec> {
    PERMISSION_ITEMS.iter().find(|item| item.id == id)
}

pub(super) fn permission_label(resource: &str, action: &str) -> String {
    PERMISSION_ITEMS
        .iter()
        .find(|item| item.resource == resource && item.action == action)
        .map(|item| item.label.to_owned())
        .unwrap_or_else(|| format!("{resource}/{action}"))
}

pub(super) fn scope_label(
    scope_type: &str,
    scope_org_name: Option<&str>,
    eff_scope_type: &str,
) -> String {
    match scope_type {
        "all" => "全公司".to_owned(),
        "org_unit" => scope_org_name
            .filter(|name| !name.trim().is_empty())
            .map(|name| format!("部门 · {name}"))
            .unwrap_or_else(|| "指定部门".to_owned()),
        "self_position" => "仅本岗位".to_owned(),
        "selected_positions" => "指定岗位".to_owned(),
        "company_aggregate" => "公司汇总".to_owned(),
        _ if !eff_scope_type.is_empty() => eff_scope_type.to_owned(),
        _ => scope_type.to_owned(),
    }
}

/// 一个成员实际生效的授权（供成员列表摘要和成员弹窗里的权限明细共用）。
#[derive(Clone, Debug)]
pub(super) struct EffectiveGrant {
    pub(super) grant_id: String,
    pub(super) subject_type: String,
    pub(super) position_title: String,
    pub(super) resource: String,
    pub(super) action: String,
    pub(super) effect: String,
    pub(super) scope_type: String,
    pub(super) scope_name: String,
    pub(super) reason: String,
    pub(super) valid_until: Option<String>,
}

impl EffectiveGrant {
    pub(super) fn source_label(&self) -> String {
        if self.subject_type == "position" && !self.position_title.trim().is_empty() {
            format!("来自岗位 {}", self.position_title)
        } else {
            "直接授予".to_owned()
        }
    }

    pub(super) fn permission_label(&self) -> String {
        permission_label(&self.resource, &self.action)
    }

    pub(super) fn scope_label(&self) -> String {
        scope_label(&self.scope_type, Some(&self.scope_name), "")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PermissionSummary {
    pub(super) key: &'static str,
    pub(super) label: String,
    pub(super) detail: String,
}

/// 成员列表「权限」列的一眼摘要。优先真实生效的授权；没有授权再看部门默认规则。
pub(super) fn permission_summary(
    employment_status: &str,
    grants: &[EffectiveGrant],
    default_read_enabled: bool,
) -> PermissionSummary {
    let allowed: Vec<&EffectiveGrant> = grants
        .iter()
        .filter(|grant| grant.effect == "allow")
        .collect();
    let has_deny = grants.iter().any(|grant| grant.effect == "deny");
    if employment_status != "active" {
        let label = match employment_status {
            "pending" => "未启用",
            "suspended" => "已停用",
            "departed" => "已离职",
            _ => "未启用",
        };
        return PermissionSummary {
            key: "none",
            label: label.to_owned(),
            detail: "当前状态不生效，恢复在职后重新计算。".to_owned(),
        };
    }
    let admin_grant = allowed.iter().find(|grant| {
        grant.resource == "workforce.grants"
            && grant.action == "manage"
            && grant.scope_type == "all"
    });
    if let Some(grant) = admin_grant
        && !has_deny
    {
        return PermissionSummary {
            key: "admin",
            label: "管理员".to_owned(),
            detail: format!("全公司 · {}", grant.source_label()),
        };
    }
    let custom: Vec<&&EffectiveGrant> = allowed
        .iter()
        .filter(|grant| {
            !(grant.resource == "workforce.grants"
                && grant.action == "manage"
                && grant.scope_type == "all")
        })
        .collect();
    if !custom.is_empty() {
        let mut seen = std::collections::BTreeSet::new();
        for grant in &custom {
            seen.insert((grant.resource.as_str(), grant.action.as_str()));
        }
        return PermissionSummary {
            key: "custom",
            label: format!("自定义 {} 项", seen.len()),
            detail: format!("共 {} 条生效授权，可在成员弹窗里查看明细。", custom.len()),
        };
    }
    if default_read_enabled {
        return PermissionSummary {
            key: "default",
            label: "部门只读（默认）".to_owned(),
            detail: "本部门及下级部门已上线页面只读，由页面设置统一规则决定，不是逐人授权。"
                .to_owned(),
        };
    }
    PermissionSummary {
        key: "none",
        label: "未授权".to_owned(),
        detail: "部门默认规则未开启，也没有直接或岗位授权。".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_accounts_are_hidden_but_readable_names_are_kept() {
        assert!(is_opaque_account("b027ccc3-2a08-4e8d-9b45-2f7a5c1e7a11"));
        assert!(is_opaque_account("u-0123456789abcdef"));
        assert!(!is_opaque_account("admin"));
        assert!(!is_opaque_account("u-short"));
        assert_eq!(
            account_display("admin", "", "NICEBAD 账号中心", true, "active"),
            AccountDisplay::Readable("admin".to_owned())
        );
        let hidden = account_display(
            "b027ccc3-2a08-4e8d-9b45-2f7a5c1e7a11",
            "",
            "NICEBAD 账号中心",
            true,
            "pending",
        );
        assert_eq!(
            hidden,
            AccountDisplay::External("账号中心 · 待激活".to_owned())
        );
        let bound = account_display("u-0123456789abcdef", "", "NICEBAD 账号中心", true, "active");
        assert_eq!(bound.text(), "账号中心 · 已绑定");
        let other = account_display("u-0123456789abcdef", "", "企业单点登录", true, "active");
        assert_eq!(other.text(), "企业单点登录 · 已绑定");
        assert_eq!(
            account_display("", "", "", false, "active"),
            AccountDisplay::None
        );
    }

    #[test]
    fn initial_handles_chinese_and_latin_names() {
        assert_eq!(first_initial("汪怡婷"), "汪");
        assert_eq!(first_initial(" admin"), "A");
        assert_eq!(first_initial(""), "?");
    }

    #[test]
    fn permission_catalog_maps_to_existing_grants() {
        let admin = PRESETS.iter().find(|preset| preset.id == "admin").unwrap();
        assert!(admin.items.contains(&"grants.manage"));
        assert!(admin.items.contains(&"members.manage"));
        for id in admin
            .items
            .iter()
            .chain(PRESETS[1].items)
            .chain(PRESETS[2].items)
        {
            assert!(permission_item(id).is_some(), "未知权限项 {id}");
        }
        assert_eq!(
            permission_label("workforce.members", "manage"),
            "管理成员与邀请"
        );
        assert_eq!(
            permission_label("workforce.unknown", "x"),
            "workforce.unknown/x"
        );
        assert!(PERMISSION_ITEMS.iter().all(|item| !item.label.is_empty()));
    }

    fn grant(
        resource: &str,
        action: &str,
        scope_type: &str,
        subject: &str,
        pos: &str,
    ) -> EffectiveGrant {
        EffectiveGrant {
            grant_id: "g".to_owned(),
            subject_type: subject.to_owned(),
            position_title: pos.to_owned(),
            resource: resource.to_owned(),
            action: action.to_owned(),
            effect: "allow".to_owned(),
            scope_type: scope_type.to_owned(),
            scope_name: String::new(),
            reason: String::new(),
            valid_until: None,
        }
    }

    #[test]
    fn summary_distinguishes_admin_custom_default_and_inactive() {
        let admin_grants = vec![grant(
            "workforce.grants",
            "manage",
            "all",
            "position",
            "System Administrator",
        )];
        let summary = permission_summary("active", &admin_grants, true);
        assert_eq!(summary.key, "admin");
        assert_eq!(summary.label, "管理员");
        assert!(summary.detail.contains("System Administrator"));

        let custom = vec![grant("workforce.members", "manage", "all", "member", "")];
        let summary = permission_summary("active", &custom, true);
        assert_eq!(summary.key, "custom");
        assert_eq!(summary.label, "自定义 1 项");
        assert_eq!(summary.detail, "共 1 条生效授权，可在成员弹窗里查看明细。");
        assert!(!summary.detail.contains("抽屉"));

        let summary = permission_summary("active", &[], true);
        assert_eq!(summary.key, "default");
        assert_eq!(summary.label, "部门只读（默认）");

        let summary = permission_summary("active", &[], false);
        assert_eq!(summary.key, "none");
        assert_eq!(summary.label, "未授权");

        let summary = permission_summary("pending", &custom, true);
        assert_eq!(summary.key, "none");
        assert_eq!(summary.label, "未启用");
    }

    #[test]
    fn status_order_is_active_then_pending_then_inactive() {
        assert!(status_rank("active") < status_rank("pending"));
        assert!(status_rank("pending") < status_rank("suspended"));
        assert!(status_rank("suspended") < status_rank("departed"));
        assert_eq!(status_label("pending"), "待启用");
    }
}
