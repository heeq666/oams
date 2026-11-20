"""The settings screen prints machine keys out loud unless someone translates them.

Two vocabularies need it: audit event types (`interface.approved`) and
permission grants (`workforce.reports.submit`). The rule these tests protect is
that a *known* key turns into a short sentence and an *unknown* one turns into a
neutral sentence -- never into a machine key printed on the page (the audit list
is read by people), and never into a guess at what it might have been.

There is a third gate here: every `audit(...)` call in `app/oams/` must pass an
`event_type` that has a Chinese label. Otherwise a new event shows up on the
audit page as `interface.entries_exported`, which is exactly what happened on
the demo site on 2026-11-20.
"""

import ast
import pathlib

from oams import admin_labels

PROJECT_ROOT = pathlib.Path(__file__).resolve().parents[1]
APP_DIR = PROJECT_ROOT / "app" / "oams"


def test_known_events_read_as_actions():
    assert admin_labels.describe_event("interface.approved") == "通过了页面版本"
    assert admin_labels.describe_event("interface.rejected") == "退回了页面版本"
    assert admin_labels.describe_event("org_unit.created") == "新建了部门"
    # 读人事敏感字段明文也要有中文说法，否则审计页上就是一行机器键
    assert admin_labels.describe_event("sensitive_field.read") == "查看了人事敏感字段"


def test_an_unknown_event_reads_as_a_neutral_sentence():
    """不认识的事件不印代码符号，也不猜是什么：一句「做了一次操作」就够了。"""
    assert admin_labels.describe_event("interface.teleported") == "完成了一次操作"
    assert admin_labels.describe_event("") == "—"
    assert admin_labels.describe_event(None) == "—"


def test_the_two_events_from_the_repair_page_read_in_chinese():
    """2026-11-20 演示站 IT 报修页的最近动态直接印了这两个键。"""
    assert admin_labels.describe_event("interface.entries_exported") == "导出了页面条目"
    assert admin_labels.describe_event("interface.access_changed") == "调整了页面权限"


def _event_literals(source: str, *, name: str = "<snippet>") -> list[tuple[str, str, int]]:
    """扫 `audit(...)` / `_audit(...)` 的 event_type 字面量：(key, 文件, 行号)。

    位置上的第 3 个参数就是 event_type（`audit(conn, actor, event_type, ...)`）；
    也认关键字 `event_type=`。动态传进来的（变量、拼接）不归这条闸门管——它只
    负责「写死了一个键，就必须有中文说法」。
    """
    tree = ast.parse(source)
    found: list[tuple[str, str, int]] = []
    for node in ast.walk(tree):
        if not isinstance(node, ast.Call):
            continue
        func = getattr(node.func, "attr", None) or getattr(node.func, "id", None)
        if func not in {"audit", "_audit"}:
            continue
        argument = node.args[2] if len(node.args) >= 3 else None
        for keyword in node.keywords:
            if keyword.arg == "event_type":
                argument = keyword.value
        for key in _string_values(argument):
            found.append((key, name, node.lineno))
    return found


def _string_values(node: ast.AST | None) -> list[str]:
    if isinstance(node, ast.Constant) and isinstance(node.value, str):
        return [node.value]
    if isinstance(node, ast.IfExp):
        return _string_values(node.body) + _string_values(node.orelse)
    return []


def test_the_scan_finds_a_key_nobody_labeled():
    """正向对照：没有这一条，下面的全绿可能只是扫描器自己坏了。"""
    snippet = 'api.audit(conn, who, "interface.teleported", "interface", pid, "理由")\n'
    assert [key for key, *_ in _event_literals(snippet)] == ["interface.teleported"]
    assert "interface.teleported" not in admin_labels.EVENT_LABELS


def test_the_scan_leaves_dynamic_event_types_alone():
    snippet = 'api.audit(conn, who, event, "interface", pid, reason)\n'
    assert _event_literals(snippet) == []


def test_every_audit_event_type_has_a_chinese_label():
    literals: list[tuple[str, str, int]] = []
    for path in sorted(APP_DIR.rglob("*.py")):
        literals += _event_literals(path.read_text(encoding="utf-8"),
                                    name=str(path.relative_to(PROJECT_ROOT)))

    assert literals, "一个审计事件字面量都没扫到：扫描器或目录变了，先修扫描"
    missing = [(key, where, line) for key, where, line in literals
               if key not in admin_labels.EVENT_LABELS]
    assert not missing, "这些审计事件没有中文说法（审计页会印出代码符号）：" + "; ".join(
        f"{key} @ {where}:{line}" for key, where, line in missing)


def test_capability_reads_as_noun_verb():
    assert admin_labels.describe_capability("workforce.reports", "submit") == "汇报·提交"
    assert admin_labels.describe_capability("workforce.interfaces", "review") == "页面·审核"


def test_capability_falls_back_one_half_at_a_time():
    # unknown resource: both halves are printed, so the reader can see why
    assert admin_labels.describe_capability("payroll.runs", "read") == "payroll.runs.read"
    # known resource, unknown action: the noun still helps
    assert admin_labels.describe_capability("workforce.reports", "export") == "汇报·export"


def test_capability_summary_counts_the_rest():
    grants = [
        {"resource": "workforce.reports", "action": "read"},
        {"resource": "workforce.reports", "action": "submit"},
        {"resource": "workforce.work_items", "action": "manage"},
        {"resource": "workforce.interfaces", "action": "review"},
        {"resource": "workforce.audit", "action": "read"},
    ]
    text = admin_labels.summarize_capabilities(grants)
    assert text.startswith("汇报·查看 · 汇报·提交 · 工作项·管理"), text
    assert text.endswith("（另有 2 项）"), text


def test_capability_summary_drops_duplicate_wording():
    grants = [
        {"resource": "workforce.reports", "action": "read"},
        {"resource": "workforce.reports", "action": "read"},
    ]
    assert admin_labels.summarize_capabilities(grants) == "汇报·查看"


def test_position_without_grants_says_so():
    assert admin_labels.summarize_capabilities([]) == "没有额外权限"
