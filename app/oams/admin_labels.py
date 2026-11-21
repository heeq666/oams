"""Human wording for the two vocabularies the settings screen has to show.

The audit table and the permission table are both stored as machine keys --
`interface.approved`, `workforce.reports.submit`. Printing those keys to a
manager is a small insult; printing a wrong translation is a bigger one. So a
known key gets a short sentence, and an unknown one gets a neutral sentence
("完成了一次操作") rather than being guessed at or printed raw: the audit list is
read by people, and a machine key on it is a leak of our internal names.

Every new audit event must be given a label here. `tests/test_admin_labels.py`
scans the `event_type` literals of every `audit(...)` call under `app/oams/` and
goes red when one of them has no label, so a forgotten event shows up in CI
instead of on the demo site.
"""

# Event type -> what happened, phrased so it can follow a person's name.
# 2026-11-20：演示库与开发库并集共 32 种事件，全部配齐（负责人定稿的措辞照抄）。
EVENT_LABELS = {
    # 页面与版本
    "interface.created": "新建了页面版本",
    "interface.review_requested": "提交了页面送审",
    "interface.review_withdrawn": "撤回了送审",
    "interface.review_stage_passed": "通过了本级页面审核",
    "interface.approved": "通过了页面版本",
    "interface.rejected": "退回了页面版本",
    "interface.copied": "复制了页面",
    "interface.access_changed": "调整了页面权限",
    "interface.entries_exported": "导出了页面条目",
    # 页面条目
    "interface_entry.created": "填写了页面条目",
    "interface_entry.file_attached": "贴了凭证文件",
    "interface_entry.image_added": "传了一张图片",
    "interface_entry.retracted": "撤回了条目",
    "interface_entry.transitioned": "改了条目状态",
    "interface_entry.edited": "修改了页面条目",
    "interface_entry.linked": "挂了条目关联",
    "interface_entry.unlinked": "解除了条目关联",
    # 应用与接入
    "app.authorization.approved": "批准了应用接入",
    "app.authorization.revoked": "撤销了应用接入",
    "app.status.enabled": "启用了应用",
    "app.status.disabled": "停用了应用",
    "system.bootstrapped": "初始化了系统",
    # 组织、成员与权限
    "org_unit.created": "新建了部门",
    "dept.icon.changed": "换了部门图标",
    "position.created": "新建了岗位",
    "position_config.created": "新建了岗位配置",
    "position_config.approved": "批准了岗位配置",
    "member.created": "新建了成员",
    "member.role_changed": "调整了岗位",
    "member.status_changed": "改了成员状态",
    "assignment.created": "安排了任职",
    "assignment.ended": "结束了任职",
    "grant.created": "授予了权限",
    "grant.revoked": "收回了权限",
    # 工作项与汇报
    "work_item.created": "新建了工作项",
    "work_item.updated": "更新了工作项",
    "work_item_report.created": "提交了工作项汇报",
    "work_item_report.retracted": "撤回了工作项汇报",
    "report.submitted": "提交了汇报",
    # 活动会期
    "activity.start": "开始了活动",
    "activity.end": "结束了活动",
    "activity.resume": "恢复了活动",
    "activity.switch_item": "切到了下一项",
    "activity.item_delete": "删除了活动事项",
    # 登录与敏感字段
    "session.issued": "签发了登录令牌",
    "session.revoked": "吊销了登录令牌",
    "sensitive_field.read": "查看了人事敏感字段",
}

# resource -> the noun a manager would use.
CAPABILITY_NOUNS = {
    "workforce.org_units": "部门",
    "workforce.positions": "岗位",
    "workforce.members": "成员",
    "workforce.assignments": "任职",
    "workforce.grants": "权限",
    "workforce.work_items": "工作项",
    "workforce.reports": "汇报",
    "workforce.interfaces": "页面",
    "workforce.audit": "审计",
}

# action -> the verb. `read` is "查看" and not "读", because the sentence is
# about a person's reach, not a database operation.
CAPABILITY_VERBS = {
    "read": "查看",
    "manage": "管理",
    "submit": "提交",
    "review": "审核",
    "review_company": "公司终审",
    "issue": "签发",
}


UNKNOWN_EVENT_TEXT = "完成了一次操作"


def describe_event(event_type: str) -> str:
    """What happened, in a few words.

    未知的 event_type 不再原样吐回去：审计页是给人看的地方，印出
    `interface.entries_exported` 这种代码符号等于把内部名字漏给读者，也读不懂。
    宁可说一句中性的实话（「完成了一次操作」）——「界面不印代码符号」优先于
    「不猜」。真要知道是哪个操作，去库里看 event_type。

    所以新增事件必须在这里配一句中文：`tests/test_admin_labels.py` 会扫
    `app/oams/` 里每个 `audit(...)` 的 event_type 字面量，漏配就红。
    """
    if not event_type:
        return "—"
    return EVENT_LABELS.get(event_type, UNKNOWN_EVENT_TEXT)


def describe_capability(resource: str, action: str) -> str:
    """One capability, e.g. `workforce.reports.submit` -> `汇报·提交`."""
    noun = CAPABILITY_NOUNS.get(resource)
    verb = CAPABILITY_VERBS.get(action)
    if noun and verb:
        return f"{noun}·{verb}"
    if noun:
        return f"{noun}·{action}"
    return f"{resource}.{action}"


def summarize_capabilities(grants, limit: int = 3) -> str:
    """The first few capabilities, then a count of the rest.

    One position holding eighteen grants should read as reach, not as a wall of
    text: the screen shows the first few and says how many more there are.
    """
    labels = []
    for grant in grants:
        label = describe_capability(grant["resource"], grant["action"])
        if label not in labels:
            labels.append(label)
    if not labels:
        return "没有额外权限"
    shown = labels[:limit]
    rest = len(labels) - len(shown)
    text = " · ".join(shown)
    return f"{text}（另有 {rest} 项）" if rest > 0 else text
