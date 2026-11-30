"""Validate a department interface descriptor against the OAMS constraint layer.

This is the gate that keeps an AI-authored interface honest: a descriptor is data,
never code. Anything that tries to smuggle in logic, queries or credentials is
rejected here, before it can reach the renderer or the company aggregate.

Schema history:
  * v0.1 -- the original contract. Modules were an open list of 11 legacy types
    (item_card, progress_bar, ...) plus a "custom" escape hatch. Frozen: documents
    declaring schema_version "0.1" keep exactly the messages they always had, so
    the acceptance suite from the first release still passes unchanged.
  * v0.2 -- modules come from MODULE_REGISTRY (contract §1), containers may nest
    two levels, modules carry a version lock, the interface declares capabilities
    (default-deny) and metrics, and map_to is limited to the frozen standard field
    vocabulary of §5. Every problem is prefixed with a reject code, e.g.
    "[LAYOUT_TOO_DEEP] modules[root].children[grid]: ..." (contract §3).

Why the split matters: the codes are what tools and humans filter on -- "what kind
of thing was refused" -- while the path tells you where. A validator that reports
only the first problem makes a generated descriptor a guessing game, so this one
always collects everything it can.
"""
from __future__ import annotations

import re
from collections.abc import Collection
from typing import Any
from urllib.parse import urlsplit

from oams.metrics import (
    DEPARTMENT_METRIC_PREFIX,
    METRIC_CATALOG,
    validate_metric_binding,
)
from oams.modules import (
    CONTAINER_DEPTH_LIMIT,
    MODULE_NODE_KEYS,
    MODULE_REGISTRY,
    STANDARD_FIELD_VOCAB,
    get_module,
    module_depth,
    module_params,
    validate_module_tree,
    written_param_names,
)

SCHEMA_VERSIONS = ("0.1", "0.2")
CURRENT_SCHEMA_VERSION = "0.2"
LEGACY_SCHEMA_VERSION = "0.1"

#: Legacy field vocabulary: what a v0.1 descriptor may map to. Kept verbatim so
#: first-release documents keep validating; v0.2 uses STANDARD_FIELD_VOCAB (§5).
STANDARD_FIELDS = (
    "work_item_id", "title", "org_unit_id", "position_id", "status",
    "blocked_reason", "needs_decision", "progress_value", "note", "evidence",
)

STANDARD_STATUSES = ("planned", "in_progress", "blocked", "done")

#: Legacy module types. Void in v0.2 (see MODULE_REGISTRY); retained only so a
#: v0.1 document still validates with the message it always produced.
DEFAULT_MODULE_TYPES = (
    "item_card", "progress_bar", "blocked_card", "decision_card", "evidence_input",
    "owner_block", "timeline", "metric_card", "list_block", "attachment_block",
    "cycle_block",
)

FIELD_TYPES = ("text", "number", "percent", "date", "enum", "link", "file",
               "member", "multi_enum", "money", "bool", "email", "phone",
               "auto_no", "relation")

#: 金额字段的币种一律三位大写代码；没写就是 CNY。符号只在展示时用。
MONEY_CURRENCIES = ("CNY", "USD", "EUR", "JPY", "HKD", "GBP")
DISPLAY_ONLY = "display_only"

# Keys that would turn a descriptor into executable behaviour. Their presence
# anywhere in the document is a hard rejection, not a warning.
FORBIDDEN_KEYS = ("script", "query", "url_fetch", "credential", "eval", "exec",
                  "sql", "token", "secret", "webhook", "import")

VISIBILITIES = ("department", "public")

#: The frozen capability set (contract §4). An interface may only ask for these.
CAPABILITIES: tuple[str, ...] = (
    "entries:write",
    "entries:read:dept",
    "entries:read:self",
    "aggregate:read:dept",
    "aggregate:read:company",
    "entries:link:work_item",
    "export:dept",
)

#: Capabilities that need a recorded second-level approval (concept §4.5).
REVIEWED_CAPABILITIES: tuple[str, ...] = ("aggregate:read:company",)

#: Capabilities that are in the frozen set but have no implementation yet.
#:
#: Empty since `export:dept` was built (2026-11-16, `/departments/{org}/pages/{slug}/export`):
#: the last frozen-but-unbuilt capability is now real, so nothing is refused for being
#: declared and unimplemented.  The tuple stays -- and stays checked -- because the
#: vocabulary is frozen and the *next* capability that gets frozen before it is built
#: belongs here, rejected at validation time with `CAPABILITY_NOT_IMPLEMENTED` instead of
#: being silently accepted (a page telling a department head "you may export" while
#: nothing can do it is worse than saying no).
#:
#: They stay in `CAPABILITIES` (the freeze is what tells a third-party AI what the
#: vocabulary is).  When one of them is built for real, delete it from this tuple in the
#: same change that ships the implementation.  `tests/test_descriptor_v02.py` pins the
#: invariant that this stays a subset of `CAPABILITIES`, so removing it from the
#: vocabulary cannot silently orphan it.
UNIMPLEMENTED_CAPABILITIES: tuple[str, ...] = ()

#: 一页最多声明几条「记录上的动作」。
#:
#: 动作是部门自己的话（「通过」「驳回」），不是系统状态名：`from` / `to` 都必须是
#: `status_map` 里已经出现过的词，所以校验器不需要另一套词汇表，也不用猜部门
#: 说的「已批」到底对应哪个标准态。
ENTRY_ACTION_LIMIT = 8

#: Reject-reason codes (contract §3 / concept §4.4). Every v0.2 problem message
#: starts with one of them, in brackets, before the path.
REJECT_CODES: tuple[str, ...] = (
    "FIELD_UNMAPPED",
    "STATUS_UNMAPPED",
    "METRIC_UNDEFINED",
    "CAPABILITY_ESCALATION",
    "CAPABILITY_NOT_IMPLEMENTED",
    "MODULE_NOT_WHITELISTED",
    "LAYOUT_TOO_DEEP",
    "DATA_RULE_VIOLATION",
    "ACTION_UNKNOWN_STATE",
    "ACTION_DUPLICATE_KEY",
    "ACTION_TOO_MANY",
    "OPERATION_INVALID_SHAPE",
    "OPERATION_DUPLICATE_KEY",
    "OPERATION_TOO_MANY",
)

#: Top-level keys that only a v0.2 descriptor may carry.
V02_ONLY_TOP_LEVEL_KEYS = ("capabilities", "metrics", "entry_edit", "queries", "operations")
QUERY_SORTS = ("reported_at_desc", "reported_at_asc", "title_asc")
OPERATION_LIMIT = 8
OPERATION_TYPES = frozenset({"create_work_item"})
OPERATION_INPUT_TYPES = frozenset({"title", "position_id", "kind"})
ENTRY_EDIT_FIELDS = frozenset({"title", "blocked_reason", "needs_decision",
                               "progress_value", "note", "evidence", "extra"})

#: Module keys that only a v0.2 descriptor may carry.
V02_ONLY_MODULE_KEYS = ("children", "module_version")

#: Required top-level keys, unchanged between versions.
REQUIRED_TOP_LEVEL_KEYS = (
    "interface_id", "name", "org_unit_code", "position_codes",
    "modules", "fields", "status_map", "rules", "meta",
)

#: Display modules that read a metric through a declared param.
#: 可以引两类：目录里的 platform 指标（将来平台回来还能用），或**本页自己 emit 的指标**
#: （`dept.<本单位CODE>.` 前缀 + 在本页 metrics[] 以 mode=emit 声明）。别部门的、凭空编的、
#: 引了但本页没 emit 的一律拒（契约 §2）。
DISPLAY_METRIC_PARAMS: dict[str, tuple[str, ...]] = {
    "metric_card": ("metric_key",),
    "rank_list": ("metric_key",),
    "metric_grid": ("metric_keys",),
    "flow_strip": ("metrics",),
}


class DescriptorError(Exception):
    """Raised with every reason the descriptor was rejected, never just the first."""


class _Problems(list):
    """Collects problems, formatting each with the code prefix when required."""

    def __init__(self, coded: bool) -> None:
        super().__init__()
        self.coded = coded

    def add(self, code: str, path: str, message: str) -> None:
        if self.coded:
            self.append(f"[{code}] {path}: {message}")
        else:
            self.append(f"{path}: {message}")


def _walk(node: Any, path: str, hits: list[tuple[str, str]]) -> None:
    """Collect (path, key) for every forbidden key, so the caller can decide how
    to format it: v0.1 keeps the bare wording it always had, v0.2 goes through
    _Problems.add and therefore carries its reject code (contract §3)."""
    if isinstance(node, dict):
        for key, value in node.items():
            if isinstance(key, str) and key.lower() in FORBIDDEN_KEYS:
                hits.append((f"{path}.{key}", key))
            _walk(value, f"{path}.{key}", hits)
    elif isinstance(node, list):
        for index, value in enumerate(node):
            _walk(value, f"{path}[{index}]", hits)


def _iter_modules(modules: Any, path: str = "modules"):
    """Yield (node, path) for every module in the tree, depth first."""
    if not isinstance(modules, list):
        return
    for index, node in enumerate(modules):
        if not isinstance(node, dict):
            continue
        key = node.get("key")
        label = key if isinstance(key, str) and key else f"#{index}"
        node_path = f"{path}[{label}]"
        yield node, node_path
        yield from _iter_modules(node.get("children"), f"{node_path}.children")


def _module_params(module: dict) -> dict:
    params = module.get("params")
    return params if isinstance(params, dict) else {}


# --------------------------------------------------------------------------- #
# Field vocabulary
# --------------------------------------------------------------------------- #


def _standard_vocab(version: str, strict_v02: bool) -> tuple[str, ...]:
    """The field vocabulary a document of `version` may map to."""
    if version == LEGACY_SCHEMA_VERSION:
        return STANDARD_FIELDS
    if strict_v02:
        return STANDARD_FIELD_VOCAB
    # Migration window: a v0.2 document may still carry v0.1 mappings while it is
    # being moved over, but everything else is judged by the new rules.
    return tuple(dict.fromkeys(STANDARD_FIELD_VOCAB + STANDARD_FIELDS))


# --------------------------------------------------------------------------- #
# Section checks
# --------------------------------------------------------------------------- #


def _check_schema_version(problems: _Problems, version: Any) -> str:
    if version not in SCHEMA_VERSIONS:
        problems.add("DATA_RULE_VIOLATION", "schema_version",
                     f"unsupported {version!r}, expected one of {SCHEMA_VERSIONS}")
        return CURRENT_SCHEMA_VERSION if version is None else str(version)
    return version


def _check_required_keys(problems: _Problems, descriptor: dict) -> None:
    for key in REQUIRED_TOP_LEVEL_KEYS:
        if key not in descriptor:
            problems.add("DATA_RULE_VIOLATION", key, "required top-level key is missing")


def _check_department(problems: _Problems, descriptor: dict,
                      known_org_unit_codes: set[str] | None,
                      known_position_codes: set[str] | None) -> None:
    if known_org_unit_codes is not None:
        code = descriptor.get("org_unit_code")
        if code is not None and code not in known_org_unit_codes:
            problems.add("DATA_RULE_VIOLATION", "org_unit_code", f"unknown department {code!r}")
    positions = descriptor.get("position_codes") or []
    if not isinstance(positions, list) or not positions:
        problems.add("DATA_RULE_VIOLATION", "position_codes", "must list at least one position")
    elif known_position_codes is not None:
        for position in positions:
            if position not in known_position_codes:
                problems.add("DATA_RULE_VIOLATION", "position_codes", f"unknown position {position!r}")


#: Standard fields the product data centre derives itself (contract §5, group D).
#: They stay in STANDARD_FIELD_VOCAB -- they are legitimate canonical names that the
#: platform writes -- but a department descriptor must never map one of its own
#: fields onto them: the style-level sample/approval status is derived from the
#: colour-level development records, so a department typing it by hand would fork
#: the truth. Vocabulary membership and map_to permission are two different things.
PLATFORM_DERIVED_FIELDS: tuple[str, ...] = ("sample_status", "approval_status")


def _check_field_type(problems: _Problems, key: str, field: dict,
                      known_page_slugs: Collection[str] | None = None) -> None:
    """某一类字段自己的附加规则（发布期就拦住，别让提交期才发现）。

    `multi_enum` 的值是逗号分隔的选项串，所以选项里本身不能再有逗号——否则存下去
    就拆不回来了；重名同理，选了同一个词两次分不清。`money` 的币种只收三位大写
    代码（展示时按它配符号），写错就是页面上一串看不懂的字母。
    """
    where = f"fields[{key}]"
    kind = field.get("type")
    if kind in ("enum", "multi_enum"):
        options = field.get("options")
        if not isinstance(options, list) or not options:
            problems.add("DATA_RULE_VIOLATION", where,
                         f"{kind} 必须给 options：要有可选项")
            return
        seen: list[str] = []
        for option in options:
            if not isinstance(option, str) or not option.strip():
                problems.add("DATA_RULE_VIOLATION", where,
                             f"{kind} 的每个选项都要是非空字符串")
                continue
            if kind == "multi_enum" and ("," in option or "，" in option):
                problems.add("DATA_RULE_VIOLATION", where,
                             f"多选选项「{option}」里不能有逗号：值用逗号分隔，"
                             "选项里再有逗号就拆不回来了")
            if option in seen:
                problems.add("DATA_RULE_VIOLATION", where,
                             f"{kind} 选项「{option}」重复了：同一个词不能既当一次")
            seen.append(option)
    elif kind == "money":
        params = field.get("params") or {}
        currency = params.get("currency", "CNY") if isinstance(params, dict) else "CNY"
        if not isinstance(currency, str) or currency not in MONEY_CURRENCIES:
            problems.add("DATA_RULE_VIOLATION", where,
                         f"币种要写三位大写代码（{'、'.join(MONEY_CURRENCIES)}），"
                         f"现在是 {currency!r}")
    elif kind == "auto_no":
        params = field.get("params") if isinstance(field.get("params"), dict) else {}
        prefix = params.get("prefix")
        if not isinstance(prefix, str) or not prefix.strip():
            problems.add("DATA_RULE_VIOLATION", where,
                         "auto_no 必须给 params.prefix：编号总得有个前缀，例如 IT-")
        elif len(prefix) > 20:
            problems.add("DATA_RULE_VIOLATION", where,
                         "前缀最长 20 个字符：再长就不是编号，是一句话了")
        width = params.get("seq_width", 4)
        if isinstance(width, bool) or not isinstance(width, int) or not 1 <= width <= 10:
            problems.add("DATA_RULE_VIOLATION", where,
                         f"params.seq_width 要写 1 到 10 的整数（默认 4），现在是 {width!r}")
    elif kind == "relation":
        params = field.get("params") if isinstance(field.get("params"), dict) else {}
        target = params.get("target")
        if not isinstance(target, str) or not target.strip():
            problems.add("DATA_RULE_VIOLATION", where,
                         "relation 必须给 params.target：关联到本部门哪一个页面（写它的 slug）")
        elif known_page_slugs is not None and target not in known_page_slugs:
            problems.add("DATA_RULE_VIOLATION", where,
                         f"「{target}」在本部门没有上线的页面：relation 只能指向本部门"
                         "已经上线的页面，否则下拉永远是空的")


def _check_fields(problems: _Problems, descriptor: dict, version: str,
                  strict_v02: bool,
                  known_page_slugs: Collection[str] | None = None,
                  ) -> tuple[list[dict], set[str], dict[str, dict], set[str]]:
    """Fields must map somewhere real, and display-only fields cannot aggregate."""
    vocab = _standard_vocab(version, strict_v02)
    fields = descriptor.get("fields")
    if not isinstance(fields, list) or not fields:
        problems.add("FIELD_UNMAPPED", "fields", "must contain at least one field")
        fields = []

    field_keys: set[str] = set()
    by_key: dict[str, dict] = {}
    mapped_fields: set[str] = set()
    for index, field in enumerate(fields):
        if not isinstance(field, dict):
            problems.add("FIELD_UNMAPPED", f"fields[{index}]", "must be an object")
            continue
        key = field.get("key")
        if not key:
            problems.add("FIELD_UNMAPPED", f"fields[{index}]", "key is required")
            continue
        if key in field_keys:
            problems.add("FIELD_UNMAPPED", f"fields[{key}]", "duplicate key")
        field_keys.add(key)
        by_key[key] = field
        map_to = field.get("map_to")
        if map_to is None:
            problems.add("FIELD_UNMAPPED", f"fields[{key}]", "map_to is required")
        elif map_to == DISPLAY_ONLY:
            if field.get("aggregatable") is not False:
                problems.add("DATA_RULE_VIOLATION", f"fields[{key}]",
                             "map_to=display_only requires aggregatable=false")
        elif map_to in PLATFORM_DERIVED_FIELDS:
            # In-vocabulary but never map-able, in every schema version: the
            # platform derives this value from the colour-level records.
            problems.add(
                "DATA_RULE_VIOLATION", f"fields[{key}]",
                f"map_to {map_to!r} 是平台派生口径：款级打样与审批状态由商品数据中心"
                "颜色级记录派生，部门不得填报；请改用 'status' 或 'display_only'",
            )
        elif map_to in vocab:
            mapped_fields.add(map_to)
        else:
            problems.add("FIELD_UNMAPPED", f"fields[{key}]",
                         f"map_to {map_to!r} is not a standard field or {DISPLAY_ONLY}")
        if field.get("type") not in FIELD_TYPES:
            problems.add("DATA_RULE_VIOLATION", f"fields[{key}]",
                         f"type {field.get('type')!r} is not one of {FIELD_TYPES}")
        else:
            _check_field_type(problems, key, field, known_page_slugs)
        if not field.get("label"):
            problems.add("DATA_RULE_VIOLATION", f"fields[{key}]", "label is required")
        if "aggregatable" not in field:
            problems.add("DATA_RULE_VIOLATION", f"fields[{key}]", "aggregatable is required")
        if not field.get("example"):
            problems.add("DATA_RULE_VIOLATION", f"fields[{key}]", "example is required")
    return fields, field_keys, by_key, mapped_fields


def _check_status_map(problems: _Problems, descriptor: dict) -> None:
    status_map = descriptor.get("status_map")
    if not isinstance(status_map, dict) or not status_map:
        problems.add("STATUS_UNMAPPED", "status_map", "must map at least one department status word")
        return
    for word, target in status_map.items():
        if target not in STANDARD_STATUSES:
            problems.add("STATUS_UNMAPPED", f"status_map[{word}]",
                         f"{target!r} is not one of {STANDARD_STATUSES}")


def _check_operations(problems: _Problems, descriptor: dict) -> None:
    raw = descriptor.get("operations")
    if raw is None:
        return
    if not isinstance(raw, list):
        problems.add("OPERATION_INVALID_SHAPE", "operations", "must be a list")
        return
    if len(raw) > OPERATION_LIMIT:
        problems.add("OPERATION_TOO_MANY", "operations", f"at most {OPERATION_LIMIT} operations")
    seen = set()
    for index, operation in enumerate(raw):
        path = f"operations[{index}]"
        if not isinstance(operation, dict):
            problems.add("OPERATION_INVALID_SHAPE", path, "must be an object")
            continue
        unknown = sorted(set(operation) - {"key", "label", "title", "type"})
        if unknown:
            problems.add("OPERATION_INVALID_SHAPE", path, f"unsupported properties: {unknown}")
        key = operation.get("key")
        if not isinstance(key, str) or not re.fullmatch(r"[a-z][a-z0-9_-]{0,63}", key):
            problems.add("OPERATION_INVALID_SHAPE", f"{path}.key", "must be a lowercase identifier")
        elif key in seen:
            problems.add("OPERATION_DUPLICATE_KEY", f"{path}.key", f"{key!r} is declared twice")
        else:
            seen.add(key)
        for name in ("label", "title"):
            if not isinstance(operation.get(name), str) or not operation[name].strip():
                problems.add("OPERATION_INVALID_SHAPE", f"{path}.{name}", "must be a non-empty string")
        operation_type = operation.get("type")
        if not isinstance(operation_type, str) or operation_type not in OPERATION_TYPES:
            problems.add("OPERATION_INVALID_SHAPE", f"{path}.type", "must be a registered operation type")
        elif key != operation_type:
            problems.add("OPERATION_INVALID_SHAPE", f"{path}.key",
                         "key must match the registered operation type")
        if "inputs" in operation:
            problems.add("OPERATION_INVALID_SHAPE", f"{path}.inputs",
                         "inputs are fixed by the registered operation type")


def declared_operations(descriptor: dict[str, Any] | None) -> list[dict[str, Any]]:
    raw = descriptor.get("operations") if isinstance(descriptor, dict) else None
    if not isinstance(raw, list):
        return []
    return [item for item in raw if isinstance(item, dict)
            and isinstance(item.get("type"), str) and item["type"] in OPERATION_TYPES]


def _check_entry_edit(problems: _Problems, descriptor: dict, fields: list[dict]) -> None:
    raw = descriptor.get("entry_edit")
    if raw is None:
        return
    if not isinstance(raw, dict):
        problems.add("DATA_RULE_VIOLATION", "entry_edit", "entry_edit 要写成对象")
        return
    unknown = sorted(set(raw) - {"fields"})
    if unknown:
        problems.add("DATA_RULE_VIOLATION", "entry_edit",
                     f"entry_edit 只能声明 fields，不能写 {unknown}")
    listed = raw.get("fields")
    if not isinstance(listed, list) or not listed:
        problems.add("DATA_RULE_VIOLATION", "entry_edit.fields",
                     "可编辑字段要写成非空字段 key 列表")
        return
    by_key = {field.get("key"): field for field in fields if isinstance(field, dict)}
    seen = set()
    for index, key in enumerate(listed):
        path = f"entry_edit.fields[{index}]"
        if not isinstance(key, str) or not key.strip():
            problems.add("DATA_RULE_VIOLATION", path, "每项都要是字段 key")
            continue
        if key in seen:
            problems.add("DATA_RULE_VIOLATION", path, f"字段 {key!r} 重复声明")
            continue
        seen.add(key)
        field = by_key.get(key)
        if field is None:
            problems.add("FIELD_UNKNOWN", path, f"这一页没有字段 {key!r}")
        elif (field.get("map_to") in {"status", DISPLAY_ONLY}
              or (field.get("map_to") not in STANDARD_FIELD_VOCAB
                  and field.get("map_to") not in (ENTRY_EDIT_FIELDS - {"extra"}))):
            problems.add("DATA_RULE_VIOLATION", path,
                         f"字段「{field.get('label') or key}」不在主记录可编辑范围内")


def _check_actions(problems: _Problems, descriptor: dict) -> None:
    """Declared per-record actions (通过 / 驳回), in the department's own words.

    Optional. A page without it behaves exactly as before, which is why this is a
    new key rather than a reinterpretation of `status_map`.

    Every `from` / `to` must already be a word in `status_map`: the action speaks
    the department's language, and the department's words are the ones it maps.
    That also means no second vocabulary can drift away from the first.
    """
    actions = descriptor.get("actions")
    if actions is None:
        return
    if not isinstance(actions, list):
        problems.add("DATA_RULE_VIOLATION", "actions", "must be a list")
        return
    if len(actions) > ENTRY_ACTION_LIMIT:
        problems.add("ACTION_TOO_MANY", "actions",
                     f"at most {ENTRY_ACTION_LIMIT} actions, got {len(actions)}")
    status_map = descriptor.get("status_map")
    words = set(status_map) if isinstance(status_map, dict) else set()
    seen: set[str] = set()
    for index, action in enumerate(actions):
        path = f"actions[{index}]"
        if not isinstance(action, dict):
            problems.add("DATA_RULE_VIOLATION", path, "must be an object")
            continue
        key = action.get("key")
        if not isinstance(key, str) or not key.strip():
            problems.add("DATA_RULE_VIOLATION", f"{path}.key", "must be a non-empty string")
        elif key in seen:
            problems.add("ACTION_DUPLICATE_KEY", f"{path}.key", f"{key!r} is declared twice")
        else:
            seen.add(key)
        label = action.get("label")
        if not isinstance(label, str) or not label.strip():
            problems.add("DATA_RULE_VIOLATION", f"{path}.label",
                         "must be a non-empty string (the button's words)")
        source = action.get("from")
        if (not isinstance(source, list) or not source
                or any(not isinstance(w, str) for w in source)):
            problems.add("ACTION_UNKNOWN_STATE", f"{path}.from",
                         "must be a non-empty list of the department's status words")
        else:
            unknown = [w for w in source if w not in words]
            if unknown:
                problems.add("ACTION_UNKNOWN_STATE", f"{path}.from",
                             f"{unknown!r} not in status_map ({sorted(words)!r})")
        target = action.get("to")
        if not isinstance(target, str) or not target:
            problems.add("ACTION_UNKNOWN_STATE", f"{path}.to", "must be a status word")
        elif target not in words:
            problems.add("ACTION_UNKNOWN_STATE", f"{path}.to",
                         f"{target!r} not in status_map ({sorted(words)!r})")
        elif isinstance(source, list) and target in source:
            problems.add("ACTION_UNKNOWN_STATE", f"{path}.to",
                         f"{target!r} is also in `from`: an action must move the record")
        if "note" in action and not isinstance(action["note"], bool):
            problems.add("DATA_RULE_VIOLATION", f"{path}.note", "must be true or false")


def entry_actions(descriptor: dict[str, Any] | None) -> list[dict[str, Any]]:
    """The actions a page offers, normalized; unreadable ones are skipped.

    Validation rejects malformed actions, so this only has to be defensive about
    documents that were stored before the rules existed.
    """
    if not isinstance(descriptor, dict):
        return []
    raw = descriptor.get("actions")
    if not isinstance(raw, list):
        return []
    return [dict(action) for action in raw
            if isinstance(action, dict) and action.get("key") and action.get("from")
            and isinstance(action.get("from"), list)]


def action_for(descriptor: dict[str, Any] | None, key: str) -> dict[str, Any] | None:
    for action in entry_actions(descriptor):
        if action.get("key") == key:
            return action
    return None


def action_applies(action: dict[str, Any], word: str) -> bool:
    """Does this action start from the record's current word?"""
    return word in (action.get("from") or [])


def action_target_status(descriptor: dict[str, Any], action: dict[str, Any]) -> str | None:
    """The standard status the action lands on, through the page's own status_map."""
    status_map = descriptor.get("status_map") if isinstance(descriptor, dict) else None
    if not isinstance(status_map, dict):
        return None
    target = action.get("to")
    return status_map.get(target) if isinstance(target, str) else None


def _check_modules_legacy(problems: _Problems, modules: list, fields: list[dict],
                          field_keys: set[str], mapped_fields: set[str],
                          produced: set[str]) -> None:
    """v0.1 module rules: legacy types, constrained custom modules, field refs."""
    for index, module in enumerate(modules):
        if not isinstance(module, dict):
            problems.add("MODULE_NOT_WHITELISTED", f"modules[{index}]", "must be an object")
            continue
        key = module.get("key") or f"#{index}"
        mtype = module.get("type")

        for source in module.get("source_fields", []) or []:
            if source not in field_keys:
                problems.add("FIELD_UNMAPPED", f"modules[{key}]",
                             f"source_fields references unknown field {source!r}")
            else:
                field = next((f for f in fields if isinstance(f, dict) and f.get("key") == source), None)
                if field and field.get("map_to") in STANDARD_FIELDS:
                    produced.add(field["map_to"])

        if mtype == "custom":
            custom = module.get("custom")
            if not isinstance(custom, dict):
                problems.add("MODULE_NOT_WHITELISTED", f"modules[{key}]",
                             "type=custom requires a custom declaration")
                continue
            for required in ("purpose", "composed_of", "display"):
                if not custom.get(required):
                    problems.add("DATA_RULE_VIOLATION", f"modules[{key}].custom",
                                 f"{required} is required")
            if custom.get("declares_logic") is not False:
                problems.add("DATA_RULE_VIOLATION", f"modules[{key}].custom",
                             "declares_logic must be false")
            for part in custom.get("composed_of", []) or []:
                if part not in DEFAULT_MODULE_TYPES:
                    problems.add("MODULE_NOT_WHITELISTED", f"modules[{key}].custom.composed_of",
                                 f"{part!r} is not a default module")
        elif mtype not in DEFAULT_MODULE_TYPES:
            problems.add("MODULE_NOT_WHITELISTED", f"modules[{key}]",
                         f"type {mtype!r} must be custom or one of {DEFAULT_MODULE_TYPES}")


def _org_unit_code(descriptor: dict) -> str:
    """本单位 CODE；没写或不合法时给空串（呼叫方自己决定怎么报）。"""
    code = descriptor.get("org_unit_code")
    return code.strip() if isinstance(code, str) and code.strip() else ""


def emitted_metric_keys(descriptor: dict) -> set[str]:
    """本页 `metrics[]` 里以 mode=emit 声明、且落在本单位命名空间的键。

    只认**本页自己声明**的键：展示一个别部门 emit 的指标等于跨部门读数，那是
    汇总能力该管的事，不是这个显示参数该管的事（契约 §2）。
    """
    org_unit_code = descriptor.get("org_unit_code")
    if not isinstance(org_unit_code, str) or not org_unit_code:
        return set()
    prefix = f"{DEPARTMENT_METRIC_PREFIX}.{org_unit_code}."
    raw = descriptor.get("metrics")
    if not isinstance(raw, list):
        return set()
    keys: set[str] = set()
    for binding in raw:
        if not isinstance(binding, dict) or binding.get("mode") != "emit":
            continue
        key = binding.get("metric_key")
        if isinstance(key, str) and key.strip().startswith(prefix):
            keys.add(key.strip())
    return keys


#: 页内导航的项数区间：一项没有意义，九项以上 30 高的行会把那条栏撑出屏幕。
PAGE_NAV_MIN_ITEMS = 2
PAGE_NAV_MAX_ITEMS = 8


def _check_page_nav(problems: _Problems, modules: Any) -> None:
    """页内导航（`page_nav`）的形态：整页一条、放在最外层、每项是一张带标题的卡片。

    导航项和内容都由作者给——框架不去猜「哪些段落该进导航」，所以这里只查形态：
    嵌进卡片里会让那条栏画在卡片内部；项数太少它没有存在的意义；项数太多会把栏
    撑出屏幕。卡片标题是必填参数，名字不会空。
    """
    if not isinstance(modules, list):
        return
    tops = [m for m in modules if isinstance(m, dict) and m.get("type") == "page_nav"]
    if len(tops) > 1:
        problems.add("DATA_RULE_VIOLATION", "modules",
                     f"一个页面只能有一条页内导航，现在有 {len(tops)} 条")
    for node, path in _iter_modules(modules):
        if node.get("type") != "page_nav":
            continue
        if ".children" in path:
            problems.add("DATA_RULE_VIOLATION", path,
                         "页内导航只能放在页面最外层，不能嵌在别的模块里")
            continue
        kids = node.get("children")
        kids = [kid for kid in kids if isinstance(kid, dict)] if isinstance(kids, list) else []
        if not PAGE_NAV_MIN_ITEMS <= len(kids) <= PAGE_NAV_MAX_ITEMS:
            problems.add("DATA_RULE_VIOLATION", path,
                         f"页内导航要有 {PAGE_NAV_MIN_ITEMS}–{PAGE_NAV_MAX_ITEMS} 项，"
                         f"现在 {len(kids)} 项")
        for index, kid in enumerate(kids):
            if kid.get("type") != "card":
                problems.add("DATA_RULE_VIOLATION", f"{path}.children[{index}]",
                             "页内导航的每一项必须是一张卡片（card）：卡片标题就是导航项的名字")


def _check_tabs(problems: _Problems, modules: Any) -> None:
    """标签页的 `keys`：要么不写（地址里就是序号 1、2…），要么与标签一一对应、不重名。

    `keys` 只用来记「现在在哪一页」（`?tab=`），写错不会报错——页面只会切回第 1
    页，人以为按钮坏了。所以数量对不上、重名、空串都在这里当场说清是哪个标签。
    """
    # `tabs` 是页面级的壳：只能放在最外层。嵌在 columns / card 里时，地址的
    # `?tab=` 只认顶层那一个（visible_modules），而「外壳按当前子页算表单」也只
    # 认顶层那棵子树——一嵌就会切了页、表单却不跟着变。
    top_level = {id(node) for node in (modules or []) if isinstance(node, dict)}
    for node, path in _iter_modules(modules):
        if node.get("type") != "tabs":
            continue
        if id(node) not in top_level:
            problems.add("DATA_RULE_VIOLATION", path,
                         f"{path} 里的 tabs 只能放在页面最外层：地址里的 ?tab= 与"
                         "「按当前子页算表单」都只认顶层那一个，套在容器里切页会对不上")
        params = _module_params(node)
        labels = params.get("labels")
        label_count = len(labels) if isinstance(labels, list) else 0
        page_count = len([kid for kid in node.get("children") or [] if isinstance(kid, dict)])
        if label_count != page_count:
            problems.add("DATA_RULE_VIOLATION", path,
                         f"{path} 的 labels 要与子页一一对应：写了 {label_count} 个标签，"
                         f"却挂了 {page_count} 个子页——多出来的标签点进去是空的")
            continue
        if "keys" not in params:
            continue
        given = params.get("keys")
        if not isinstance(given, list):
            continue  # 类型本身由参数校验负责
        if len(given) != label_count:
            problems.add("DATA_RULE_VIOLATION", path,
                         f"{path} 的 keys 要与 labels 一一对应：labels 有 {label_count} 个，"
                         f"keys 给了 {len(given)} 个")
            continue
        seen: set[str] = set()
        for index, item in enumerate(given):
            key = item.strip() if isinstance(item, str) else ""
            if not key:
                problems.add("DATA_RULE_VIOLATION", f"{path}.params.keys[{index}]",
                             "keys 里每一项都要是非空字符串（只用来记地址，例如 list、fill）")
                continue
            if key in seen:
                problems.add("DATA_RULE_VIOLATION", f"{path}.params.keys[{index}]",
                             f"keys 里 {key!r} 重名了：地址里的 tab 就是 key，重名分不清是哪一页")
            seen.add(key)


def _check_record_filter(problems: _Problems, wanted: Any, field_keys: set[str],
                         path: str) -> None:
    """筛选条能用的字段必须是这一页声明过的：写错一个就是一条永远空着的下拉框。"""
    if wanted is None:
        return
    if not isinstance(wanted, list):
        problems.add("DATA_RULE_VIOLATION", f"{path}.params.filter",
                     "filter 要写成字段 key 的列表，例如 [\"status\"]；空列表＝不显示筛选条")
        return
    seen: set[str] = set()
    for index, key in enumerate(wanted):
        if not isinstance(key, str) or not key.strip():
            problems.add("DATA_RULE_VIOLATION", f"{path}.params.filter[{index}]",
                         "filter 里每一项都要是这一页的字段 key")
        elif key not in field_keys:
            problems.add("FIELD_UNKNOWN", f"{path}.params.filter[{index}]",
                         f"这一页没有字段 {key!r}，筛选条上这一栏会永远是空的")
        elif key in seen:
            problems.add("DATA_RULE_VIOLATION", f"{path}.params.filter[{index}]",
                         f"字段 {key!r} 在 filter 里写了两次")
        else:
            seen.add(key)


SUB_LIST_TYPES = ("text", "number", "money", "date", "enum")


def _check_sub_lists(problems: _Problems, modules: Any, fields: list[dict]) -> None:
    """Validate sub-list declarations without making them part of rollups."""
    if not isinstance(modules, list):
        return
    by_key = {field.get("key"): field for field in fields
              if isinstance(field, dict) and field.get("key")}
    for node, path in _iter_modules(modules):
        if node.get("type") != "sub_list":
            continue
        params = _module_params(node)
        store_key = params.get("store_key")
        store = by_key.get(store_key) if isinstance(store_key, str) else None
        if store is None:
            problems.add("FIELD_UNKNOWN", f"{path}.params.store_key",
                         f"子表要存进本页的 display_only 字段，找不到 {store_key!r}")
        elif store.get("map_to") != DISPLAY_ONLY:
            problems.add("DATA_RULE_VIOLATION", f"{path}.params.store_key",
                         f"子表只能存进 display_only 字段：「{store.get('label') or store_key}」不是这种字段")
        listed = params.get("fields")
        fields_valid = isinstance(listed, list) and 2 <= len(listed) <= 6
        if not fields_valid:
            problems.add("DATA_RULE_VIOLATION", f"{path}.params.fields",
                         "子表的 fields 要写 2 到 6 列 {key,label,type}")
        else:
            seen: set[str] = set()
            for index, column in enumerate(listed):
                where = f"{path}.params.fields[{index}]"
                if not isinstance(column, dict):
                    problems.add("DATA_RULE_VIOLATION", where, "子表每列都要写 key、label、type")
                    continue
                key, kind = column.get("key"), column.get("type")
                if not isinstance(key, str) or not key.strip() or key in seen:
                    problems.add("DATA_RULE_VIOLATION", where, "子表列 key 必须非空且不能重复")
                else:
                    seen.add(key)
                if not isinstance(column.get("label"), str) or not column.get("label").strip():
                    problems.add("DATA_RULE_VIOLATION", where, "子表列 label 必须是非空文字")
                if kind not in SUB_LIST_TYPES:
                    problems.add("DATA_RULE_VIOLATION", where,
                                 "子表列 type 只能是 text、number、money、date、enum")
                if kind == "enum" and (not isinstance(column.get("options"), list)
                                         or not column.get("options")):
                    problems.add("DATA_RULE_VIOLATION", where, "enum 列必须给非空 options")
        max_rows = params.get("max_rows", 20)
        if isinstance(max_rows, bool) or not isinstance(max_rows, int) or not 1 <= max_rows <= 50:
            problems.add("DATA_RULE_VIOLATION", f"{path}.params.max_rows", "子表 max_rows 要写 1 到 50 的整数")
        columns = params.get("columns")
        if "columns" in params and columns is not None:
            if isinstance(columns, bool) or not isinstance(columns, int) or not 2 <= columns <= 6:
                problems.add("DATA_RULE_VIOLATION", f"{path}.params.columns", "子表 columns 要写 2 到 6 的整数")
            elif fields_valid and columns > len(listed):
                problems.add("DATA_RULE_VIOLATION", f"{path}.params.columns",
                             "子表 columns 不能多于 fields 列数")


def _check_record_modules(problems: _Problems, modules: Any, field_keys: set[str]) -> None:
    """只读列表与详情的形态：字段名得是这一页真的有的，详情整页最多一条。

    字段列表写错（`owner` 而不是 `assignee`）在页面上表现为「这一列永远是空的」，
    不会报错，所以在这里拦：作者写的时候就得知道他抄的 key 不存在。空列表是合法的
    ——不写就按这一页的字段顺序全列出来。
    """
    if not isinstance(modules, list):
        return
    details = 0
    for node, path in _iter_modules(modules):
        kind = node.get("type")
        if kind not in ("record_list", "record_detail"):
            continue
        if kind == "record_detail":
            details += 1
        params = node.get("params") or {}
        _check_record_filter(problems, params.get("filter"), field_keys, path)
        listed = params.get("fields")
        if listed is None:
            continue
        if not isinstance(listed, list):
            problems.add("DATA_RULE_VIOLATION", f"{path}.params.fields",
                         "fields 要写成字段 key 的列表，例如 [\"title\", \"status\"]")
            continue
        for index, key in enumerate(listed):
            if not isinstance(key, str) or not key.strip():
                problems.add("DATA_RULE_VIOLATION", f"{path}.params.fields[{index}]",
                             "fields 里每一项都要是这一页的字段 key")
            elif key not in field_keys:
                problems.add("FIELD_UNKNOWN", f"{path}.params.fields[{index}]",
                             f"这一页没有字段 {key!r}，写错的话那一列会永远是空的")
    if details > 1:
        problems.add("DATA_RULE_VIOLATION", "modules",
                     f"一个页面只能有一条记录详情，现在有 {details} 条")


#: 步骤条：2–6 步（少于两步不成流程，多于六步一条横条读不完）。
STEPS_MIN, STEPS_MAX = 2, 6


def _check_steps(problems: _Problems, modules: Any) -> None:
    """步骤条（`steps`）的形态：2–6 步，一步一个名字。

    这个区间不是审美偏好：少于两步不成流程，多于六步一条横条在窄屏折行后很难对上
    号。写错了在页面上只表现为一条怪条子（少一步、或多一截），所以在这里说清是
    `params.steps` 的第几项。`current` 的类型由参数声明负责（`int`，中文报错）。
    """
    if not isinstance(modules, list):
        return
    for node, path in _iter_modules(modules):
        if node.get("type") != "steps":
            continue
        listed = _module_params(node).get("steps")
        if not isinstance(listed, list):
            continue  # 必填与类型由参数声明校验负责，这里不重复报
        if not STEPS_MIN <= len(listed) <= STEPS_MAX:
            problems.add("DATA_RULE_VIOLATION", f"{path}.params.steps",
                         f"步骤条要有 {STEPS_MIN}–{STEPS_MAX} 步，现在写了 {len(listed)} 步")
        for index, item in enumerate(listed):
            if isinstance(item, str) and not item.strip():
                problems.add("DATA_RULE_VIOLATION", f"{path}.params.steps[{index}]",
                             "每一步都要有个名字：空的那一步在页面上只剩一个圆点")


#: 嵌入系统：标题最多 40 字（页头一行，再长就挤掉「单独打开」）。
EMBED_TITLE_MAX = 40
#: 嵌入页可声明的那几档底色（顶栏与内容区同一个色）：白 / 浅灰 / 深色；
#: 三档关键字之外只收 `#rrggbb`（要写进 CSS，`rgb()`/`var()`/三位/八位一概不收）。
EMBED_TINTS = ("light", "subtle", "dark")
_TINT_HEX = re.compile(r"^#[0-9A-Fa-f]{6}$")


def _embed_tint_problem(raw: Any) -> str:
    """tint 写法的中文原因；空串表示能收（与 render.tint_color 同一份判据）。"""
    if isinstance(raw, str):
        text = raw.strip()
        if text in EMBED_TINTS:
            return ""
        if _TINT_HEX.match(text):
            return ""
    shown = raw if isinstance(raw, str) else repr(raw)
    return (f"嵌入系统的底色只能写 light（白）、subtle（浅灰）、dark（深色），"
            f"或一个 # 加六位十六进制色值（如 #1f2933）；现在写的是 {shown}")
#: 嵌入系统：iframe 最小高度。写得更小在渲染期夹到这一档（见 `render.embed_state`）。
EMBED_MIN_HEIGHT = 320


def _embed_address_problem(raw: Any) -> str:
    """嵌入地址只收 https 完整网址；返回中文原因，空串表示可以嵌。

    规则只有一份（`render.embed_address_problem`）：发布期与渲染期必须同一个判据，
    否则「存得进去、画不出来」或者反过来。这里懒导入，避免 contract 校验层在 import
    期就把整个渲染器（Jinja 环境）拖起来。
    """
    from oams.render import embed_address_problem
    return embed_address_problem(raw)


def _check_embeds(problems: _Problems, modules: Any) -> None:
    """嵌入系统（`embed_frame`）的写法：https 地址、标题不长。

    地址随页面走审核，这里不查「这个站能不能嵌」——老大定的是不做域名白名单：
    谁审这页谁看得到地址，改地址就是新版本、要重审。只把「根本不是网页地址」的
    写法拦在发布期，别让作者把一片空白提交上去。
    """
    if not isinstance(modules, list):
        return
    for node, path in _iter_modules(modules):
        if node.get("type") != "embed_frame":
            continue
        params = _module_params(node)
        raw_url = params.get("url")
        if raw_url is not None:
            reason = _embed_address_problem(raw_url)
            if reason:
                problems.add("DATA_RULE_VIOLATION", f"{path}.params.url", reason)
        title = params.get("title")
        if isinstance(title, str) and len(title) > EMBED_TITLE_MAX:
            problems.add("DATA_RULE_VIOLATION", f"{path}.params.title",
                         f"嵌入系统的标题最多 {EMBED_TITLE_MAX} 字，现在写了 {len(title)} 字")
        tint = params.get("tint")
        if tint is not None and not _embed_tint_problem(tint) == "":
            problems.add("DATA_RULE_VIOLATION", f"{path}.params.tint",
                         _embed_tint_problem(tint))


def _check_board(problems: _Problems, modules: Any, fields: list[dict]) -> None:
    """看板（`board`）的写法：分列的那个字段得是状态或选项字段，卡片字段得真有。

    `group_by` 写错在页面上不报错——只是所有卡片挤进「其他」或者一列都不出，
    作者看不出自己抄错了 key。所以这里按「这一页的字段表」逐条拦：没写的、写错
    名字的、指向文本字段的、选项字段还没写 options 的，各给一句能照着改的话。
    """
    if not isinstance(modules, list):
        return
    by_key = {field["key"]: field for field in fields
              if isinstance(field, dict) and field.get("key")}
    for node, path in _iter_modules(modules):
        if node.get("type") != "board":
            continue
        params = _module_params(node)
        listed = params.get("fields")
        group = params.get("group_by")
        if group is None or (isinstance(group, str) and not group.strip()):
            problems.add("DATA_RULE_VIOLATION", f"{path}.params.group_by",
                         "看板要指定按哪个字段分列")
        elif isinstance(group, str) and group not in by_key:
            problems.add("FIELD_UNKNOWN", f"{path}.params.group_by",
                         f"这一页没有字段 {group!r}，写错的话所有卡片会挤进一列")
        elif isinstance(group, str):
            field = by_key[group]
            if str(field.get("map_to") or "") != "status" and field.get("type") != "enum":
                problems.add("DATA_RULE_VIOLATION", f"{path}.params.group_by",
                             f"看板要按状态或选项字段分列：「{field.get('label') or group}」"
                             "不是这种字段，写它分不出列")
            elif (str(field.get("map_to") or "") != "status"
                  and not [option for option in (field.get("options") or [])
                           if str(option).strip()]):
                problems.add("DATA_RULE_VIOLATION", f"{path}.params.group_by",
                             f"「{field.get('label') or group}」还没有选项，看板分不出列")
        if listed is None:
            continue
        if not isinstance(listed, list):
            problems.add("DATA_RULE_VIOLATION", f"{path}.params.fields",
                         "fields 要写成字段 key 的列表，例如 [\"title\", \"priority\"]")
            continue
        for index, key in enumerate(listed):
            if not isinstance(key, str) or not key.strip():
                problems.add("DATA_RULE_VIOLATION", f"{path}.params.fields[{index}]",
                             "fields 里每一项都要是这一页的字段 key")
            elif key not in by_key:
                problems.add("FIELD_UNKNOWN", f"{path}.params.fields[{index}]",
                             f"这一页没有字段 {key!r}，写错的话卡片上那一行永远不会出现")


NOTICE_FIELD_TYPES: tuple[str, ...] = ("number", "money", "date")
NOTICE_OPS: tuple[str, ...] = ("gt", "lt", "eq", "ne")
NOTICE_TONES: tuple[str, ...] = ("warn", "info")


def _check_notices(problems: _Problems, modules: Any, fields: list[dict],
                   status_words: set[str] | None = None) -> None:
    """条件提醒（`notice_rule`）的写法：按什么算、跟谁比、文字里有没有 `{count}`。

    这些错在页面上都不报错：`field` 写错名字就永远只有 0 条（整块不出现，作者以为
    「条件没满足」）、`op` 写错就按默认方向算、文字少写 `{count}` 就永远只印一句话
    看不出几条。所以全部拦在发布期，每条都给一句能照着改的话。
    """
    if not isinstance(modules, list):
        return
    by_key = {field["key"]: field for field in fields
              if isinstance(field, dict) and field.get("key")}
    for node, path in _iter_modules(modules):
        if node.get("type") != "notice_rule":
            continue
        params = _module_params(node)
        field_key = str(params.get("field") or "").strip()
        raw_age = params.get("age_hours")
        age_hours = raw_age if isinstance(raw_age, int) and not isinstance(raw_age, bool) else 0
        if field_key and age_hours > 0:
            problems.add("DATA_RULE_VIOLATION", f"{path}.params",
                         "条件提醒只能选一种算法：按字段算（field）或按小时算（age_hours），"
                         "别两个都写——写两个时我会按小时算，作者会以为按字段算")
            continue
        if not field_key and age_hours <= 0:
            problems.add("DATA_RULE_VIOLATION", f"{path}.params",
                         "条件提醒要指定怎么算：写 field（按某个字段比）或 age_hours"
                         "（距上报超过多少小时）")
            continue
        if field_key:
            field = by_key.get(field_key)
            label = (field or {}).get("label") or field_key
            if field is None:
                problems.add("FIELD_UNKNOWN", f"{path}.params.field",
                             f"这一页没有字段 {field_key!r}，写错的话提醒永远是 0 条、"
                             f"不会出现")
            elif str(field.get("type") or "") not in NOTICE_FIELD_TYPES:
                problems.add("DATA_RULE_VIOLATION", f"{path}.params.field",
                             f"条件提醒只按数字、金额或日期字段算：「{label}」不是这几种，"
                             f"比不出大小")
            op = str(params.get("op") or "").strip()
            if op not in NOTICE_OPS:
                problems.add("DATA_RULE_VIOLATION", f"{path}.params.op",
                             "用 field 时要写 op：gt（大于）、lt（小于）、eq（等于）、"
                             "ne（不等于）")
            if "value" not in params:
                problems.add("DATA_RULE_VIOLATION", f"{path}.params.value",
                             f"用 field 时要写 value：跟哪个数比，例如 value: 0")
        text = params.get("text")
        if isinstance(text, str) and "{count}" not in text:
            problems.add("DATA_RULE_VIOLATION", f"{path}.params.text",
                         "条件提醒的文字里要用 {count} 写条数，例如"
                         "「{count} 张单超过 24 小时没接」；少写它，读的人看不出有几条")
        listed = params.get("status_in")
        if isinstance(listed, list) and status_words:
            for index, word in enumerate(listed):
                if not isinstance(word, str) or not word.strip():
                    problems.add("DATA_RULE_VIOLATION", f"{path}.params.status_in[{index}]",
                                 "status_in 里每一项都要写一个状态词")
                elif word not in status_words:
                    problems.add("DATA_RULE_VIOLATION", f"{path}.params.status_in[{index}]",
                                 f"「{word}」不是这一页的状态词（能写的是 "
                                 f"{sorted(status_words)}）")


def _check_modules_v02(problems: _Problems, modules: Any, fields: list[dict],
                       field_keys: set[str], mapped_fields: set[str],
                       produced: set[str], strict_v02: bool,
                       org_unit_code: str = "", emitted: set[str] | None = None,
                       status_words: set[str] | None = None,
                       queries: dict[str, Any] | None = None) -> None:
    """v0.2 module rules: registry whitelist, nesting, params, field consumption."""
    # Structural gate first (types, versions, container iron law, depth).
    for message in validate_module_tree(modules):
        problems.append(message)
    _check_page_nav(problems, modules)
    _check_tabs(problems, modules)
    _check_record_modules(problems, modules, field_keys)
    _check_query_references(problems, modules, queries or {})
    _check_steps(problems, modules)
    _check_embeds(problems, modules)
    _check_board(problems, modules, fields)
    _check_notices(problems, modules, fields, status_words)
    _check_sub_lists(problems, modules, fields)

    if not isinstance(modules, list):
        return

    seen_keys: dict[str, str] = {}
    for module, path in _iter_modules(modules):
        key = module.get("key")
        mtype = module.get("type")
        if not isinstance(key, str) or not key.strip():
            problems.add("DATA_RULE_VIOLATION", path, "key is required")
        else:
            if key in seen_keys:
                problems.add("DATA_RULE_VIOLATION", path,
                             f"duplicate module key {key!r}, already used at {seen_keys[key]}")
            seen_keys[key] = path

        spec = get_module(mtype)
        if spec is None:
            # validate_module_tree already reported the whitelist failure; a node
            # we cannot identify carries no further rules worth guessing at.
            continue

        nested = _module_params(module)
        params = module_params(module)
        written = written_param_names(module)
        for name, declaration in spec.params.items():
            if isinstance(declaration, dict) and declaration.get("required") and name not in written:
                problems.add("DATA_RULE_VIOLATION", f"{path}.params",
                             f"{spec.name}的 {name} 是必填的，你没写")
        for name in nested:
            if name not in spec.params:
                problems.add("DATA_RULE_VIOLATION", f"{path}.params",
                             f"{spec.name}没有名为 {name!r} 的参数"
                             f"（能写的是 {sorted(spec.params)}）")
        # A declaration is a promise: a value outside it must be refused. Flat keys
        # are a legal way to write a declared param (`rows: 3` beside params.columns)
        # and are validated exactly like the nested shape -- silently ignoring a key
        # is what made an author believe `rows: 3` had taken effect.
        #
        # Containers are excluded on purpose, not by oversight: validate_module_tree
        # (called above, in this same pass) already refuses any container key outside
        # CONTAINER_ALLOWED_KEYS -- key/type/order/children/params/module_version --
        # and that set is *stricter* than MODULE_NODE_KEYS: a container may not carry
        # source_fields or aggregatable at all. Re-checking containers here would
        # report every bad key twice and would loosen the stricter rule to this one.
        # tests/test_descriptor_v02.py locks both halves of that sentence.
        if spec.layer != "container":
            unknown = sorted(set(module) - MODULE_NODE_KEYS - set(spec.params))
            if unknown:
                problems.add("DATA_RULE_VIOLATION", path,
                             f"unknown key(s) {unknown} on module {spec.key!r}; a module node "
                             f"carries {sorted(MODULE_NODE_KEYS)} plus its declared params "
                             f"{sorted(spec.params)}")
        # Param shapes are checked by validate_module_tree (called above), so this
        # pass never reports them twice; here we only say which params are missing
        # or not declared at all.

        # A display module may show a platform metric **or one this page emits itself**
        # (contract §2). Cross-department keys are not a display concern: they are
        # refused here on purpose rather than opened up as "any key that exists".
        own_prefix = f"{DEPARTMENT_METRIC_PREFIX}.{org_unit_code}." if org_unit_code else ""
        own_keys = emitted or set()
        for param_name in DISPLAY_METRIC_PARAMS.get(spec.key, ()):
            if param_name not in written:
                continue
            raw = params.get(param_name)
            refs = raw if isinstance(raw, list) else [raw]
            for ref in refs:
                if not isinstance(ref, str) or not ref.strip():
                    problems.add("METRIC_UNDEFINED", f"{path}.params.{param_name}",
                                 "must reference a metric key (platform, or one this page emits)")
                    continue
                key = ref.strip()
                metric = METRIC_CATALOG.get(key)
                if metric is not None and metric.origin == "platform":
                    continue  # 平台指标（目录眼下为空，规则留给将来）
                if key in own_keys:
                    continue  # 本页自己 emit、本页自己展示
                if key.startswith(f"{DEPARTMENT_METRIC_PREFIX}.") and own_prefix \
                        and not key.startswith(own_prefix):
                    problems.add("METRIC_UNDEFINED", f"{path}.params.{param_name}",
                                 f"{key!r} 属于别的部门的指标命名空间；一页只能展示本部门"
                                 f"（{own_prefix}）自己 emit 的指标")
                elif own_prefix and key.startswith(own_prefix):
                    problems.add("METRIC_UNDEFINED", f"{path}.params.{param_name}",
                                 f"本页把 {key!r} 当展示指标用，但它没有在 metrics[] 里以 "
                                 f"mode=emit 声明（自产才能自用）")
                else:
                    problems.add("METRIC_UNDEFINED", f"{path}.params.{param_name}",
                                 f"{key!r} 既不是目录里的平台指标，也不是本页 emit 的指标"
                                 f"（后者须以 {own_prefix or 'dept.<CODE>.'} 开头并在本页声明）")

        # 查件框按一个标准字段查本页条目：那个字段必须真的被这一页的某个字段映射到，
        # 否则输入框问的是一个这页根本不记录的字段——查不到不是「本页没有这个单号」，
        # 是配置错了。只查映射关系，不查数据（渲染器那侧也不许查库）。
        if spec.key == "external_lookup":
            source = params.get("source")
            sections = params.get("sections")
            def valid_key(value):
                return isinstance(value, str) and re.fullmatch(r"[a-z][a-z0-9_]{0,47}", value)
            if not valid_key(source):
                problems.add("DATA_RULE_VIOLATION", f"{path}.params.source", "填写已登记的数据源名称")
            if (not isinstance(sections, list) or not 1 <= len(sections) <= 6
                    or not all(valid_key(key) for key in sections) or len(set(sections)) != len(sections)):
                problems.add("DATA_RULE_VIOLATION", f"{path}.params.sections", "填写 1 至 6 个不同的分区名称")

        if spec.key == "lookup_box":
            raw_key_field = params.get("key_field")
            named = raw_key_field.strip() if isinstance(raw_key_field, str) else ""
            if named and named not in mapped_fields:
                problems.add("DATA_RULE_VIOLATION", f"{path}.params.key_field",
                             f"key_field {named!r} 没有任何字段映射到它；查件框只能查这一页"
                             f"记下来的标准字段（本页已映射：{sorted(mapped_fields)}）")

        # 图片块（image_block）：地址认 http/https 外链，也认本站取图口 `/images/<id>`
        # （与 `/files/<id>` 同一道门，打开时再判一次「你能不能读这一页」）。别的一律
        # 不收：`javascript:` / `data:` 在渲染时也会被丢掉（render.image_src 兜一层），
        # 但作者不该靠兜底才知道自己写错了；`//host/path` 看着像本站其实是别人的域名，
        # 同样不收。条目数据里的地址（image_url 字段）校验不到，那一层的兜底在渲染器里。
        if spec.key == "image_block":
            raw_src = params.get("src")
            named = raw_src.strip() if isinstance(raw_src, str) else ""
            if named:
                scheme = urlsplit(named).scheme.lower()
                same_site = not scheme and named.startswith("/") and not named.startswith("//")
                if scheme not in ("http", "https") and not same_site:
                    problems.add("DATA_RULE_VIOLATION", f"{path}.params.src",
                                 "图片地址只能用 http/https 外链或本站的 /images/<id>；这里写的是 "
                                 f"{named[:40]!r}，留空并改用本页映射到 image_url 的字段也行")

        # source_fields must name fields this interface declares. A container
        # carrying source_fields was already refused by the structural gate; do not
        # repeat it.
        #
        # Deliberately *not* enforced: that each source field's map_to appears in
        # spec.consumes. consumes names the rendering slots a module offers ("a row
        # shows a title, a status, a progress value"), while map_to names what the
        # department's column *is* in company terms. A department's 款号 column is
        # its row title (map_to=style_code), and its 完成度 column is the row's
        # progress (map_to=percent); refusing those would reject the reference
        # plugin in examples/production-dept.yaml. The aggregate check below is the
        # one that actually guards summary correctness.
        sources = [] if spec.layer == "container" else (module.get("source_fields") or [])
        if not isinstance(sources, list):
            problems.add("FIELD_UNMAPPED", f"{path}.source_fields", "must be a list of field keys")
            sources = []
        for source in sources:
            if source not in field_keys:
                problems.add("FIELD_UNMAPPED", f"{path}.source_fields",
                             f"references unknown field {source!r}")
                continue
            field = fields_by_key(fields, source)
            map_to = field.get("map_to") if field else None
            if map_to in STANDARD_FIELD_VOCAB:
                produced.add(map_to)


def fields_by_key(fields: list[dict], key: str) -> dict | None:
    for field in fields:
        if isinstance(field, dict) and field.get("key") == key:
            return field
    return None


def _check_query_references(problems: _Problems, modules: Any,
                           queries: dict[str, Any]) -> None:
    for module, path in _iter_modules(modules):
        if module.get("type") not in {"record_list", "board"}:
            continue
        params = _module_params(module)
        key = params.get("query_key")
        if key and key not in queries:
            problems.add("DATA_RULE_VIOLATION", f"{path}.params.query_key",
                         f"references unknown query {key!r}")


def _check_queries(problems: _Problems, descriptor: dict, field_keys: set[str]) -> None:
    queries = descriptor.get("queries")
    if queries is None:
        return
    if not isinstance(queries, dict):
        problems.add("DATA_RULE_VIOLATION", "queries", "queries must be an object keyed by query name")
        return
    for key, query in queries.items():
        path = f"queries[{key}]"
        if not isinstance(key, str) or not re.fullmatch(r"[a-z][a-z0-9_-]{0,63}", key):
            problems.add("DATA_RULE_VIOLATION", path, "query key must be a lowercase identifier")
        if not isinstance(query, dict):
            problems.add("DATA_RULE_VIOLATION", path, "query definition must be an object")
            continue
        unknown = set(query) - {"fields", "filter", "search", "sort", "page_size", "show_mine"}
        if unknown:
            problems.add("DATA_RULE_VIOLATION", path, f"unsupported query properties: {sorted(unknown)}")
        fields = query.get("fields", [])
        if not isinstance(fields, list) or any(not isinstance(item, str) or item not in field_keys for item in fields):
            problems.add("FIELD_UNKNOWN", f"{path}.fields", "fields must list declared field keys")
        filters = query.get("filter", [])
        if not isinstance(filters, list) or any(not isinstance(item, str) or item not in field_keys for item in filters):
            problems.add("FIELD_UNKNOWN", f"{path}.filter", "filter must list declared field keys")
        sort = query.get("sort", "reported_at_desc")
        if sort not in QUERY_SORTS:
            problems.add("DATA_RULE_VIOLATION", f"{path}.sort", f"sort must be one of {QUERY_SORTS}")
        size = query.get("page_size", 10)
        if isinstance(size, bool) or not isinstance(size, int) or not 5 <= size <= 50:
            problems.add("DATA_RULE_VIOLATION", f"{path}.page_size", "page_size must be an integer from 5 to 50")
        for flag in ("search", "show_mine"):
            if flag in query and not isinstance(query[flag], bool):
                problems.add("DATA_RULE_VIOLATION", f"{path}.{flag}", f"{flag} must be boolean")


def _check_v01_only_legacy(problems: _Problems, descriptor: dict, version: str) -> None:
    """v0.1 documents must not use schema 0.2 features (contract §3)."""
    if version != LEGACY_SCHEMA_VERSION:
        return
    for key in V02_ONLY_TOP_LEVEL_KEYS:
        if key in descriptor:
            problems.add("DATA_RULE_VIOLATION", key,
                         f"is a schema 0.2 feature; set schema_version={CURRENT_SCHEMA_VERSION!r} "
                         f"or remove it")
    for _module, path in _iter_modules(descriptor.get("modules")):
        for key in V02_ONLY_MODULE_KEYS:
            if key in _module:
                problems.add("DATA_RULE_VIOLATION", f"{path}.{key}",
                             "is a schema 0.2 feature; set schema_version="
                             f"{CURRENT_SCHEMA_VERSION!r} or remove it")


def _check_capabilities(problems: _Problems, descriptor: dict, version: str) -> set[str]:
    raw = descriptor.get("capabilities")
    if raw is None:
        return set()
    if not isinstance(raw, list):
        problems.add("CAPABILITY_ESCALATION", "capabilities", "must be a list of capability strings")
        return set()
    declared: set[str] = set()
    for index, capability in enumerate(raw):
        if not isinstance(capability, str) or not capability.strip():
            problems.add("CAPABILITY_ESCALATION", f"capabilities[{index}]",
                         "must be a capability string")
            continue
        if capability not in CAPABILITIES:
            problems.add("CAPABILITY_ESCALATION", f"capabilities[{capability}]",
                         f"is not a declared capability; the frozen set is {list(CAPABILITIES)}")
            continue
        if capability in UNIMPLEMENTED_CAPABILITIES:
            problems.add("CAPABILITY_NOT_IMPLEMENTED", f"capabilities[{capability}]",
                         "is in the frozen vocabulary but has no implementation in v1; "
                         f"unimplemented: {list(UNIMPLEMENTED_CAPABILITIES)}")
            continue
        if capability in declared:
            problems.add("DATA_RULE_VIOLATION", f"capabilities[{capability}]",
                         "is declared twice")
        declared.add(capability)

    # aggregate:read:company reads every department's data, so it needs a
    # recorded second-level approval (concept §4.5).  Whether that approval is
    # already on the document is a *process* question, not a shape question --
    # see `recorded_approval_gaps`.  Here we only make sure the declaration is
    # legal; an unreviewed draft has to be allowed to say what it is asking for,
    # or nobody could ever submit the page this approval is about.
    return declared


def _check_metrics(problems: _Problems, descriptor: dict, version: str,
                   fields_map: dict[str, dict]) -> None:
    raw = descriptor.get("metrics")
    if raw is None:
        return
    if not isinstance(raw, list):
        problems.add("METRIC_UNDEFINED", "metrics", "must be a list of metric bindings")
        return
    org_unit_code = _org_unit_code(descriptor)
    own_metrics = emitted_metric_keys(descriptor)
    seen: set[str] = set()
    for index, binding in enumerate(raw):
        if isinstance(binding, dict):
            metric_key = binding.get("metric_key")
            if isinstance(metric_key, str) and metric_key in seen:
                problems.add("METRIC_UNDEFINED", f"metrics[{metric_key}]",
                             "duplicate metric binding")
            if isinstance(metric_key, str):
                seen.add(metric_key)
        problems.extend(validate_metric_binding(binding, org_unit_code, fields_map,
                                               own_metrics))


def _check_visibility(problems: _Problems, descriptor: dict) -> None:
    meta = descriptor.get("meta")
    if not isinstance(meta, dict):
        problems.add("DATA_RULE_VIOLATION", "meta", "required")
        return
    visibility = meta.get("visibility")
    if visibility not in VISIBILITIES:
        problems.add("DATA_RULE_VIOLATION", "meta.visibility", f"must be one of {VISIBILITIES}")


# --------------------------------------------------------------------------- #
# Recorded approval: who signs, and where that signature lives
# --------------------------------------------------------------------------- #

#: The three fields a recorded approval needs to say anything at all. A status
#: without a person is a rumour, and a person without a time cannot be audited.
APPROVAL_FIELDS: tuple[str, ...] = ("status", "reviewed_by", "reviewed_at")


def _approval_gaps(descriptor: Any,
                   known_employee_codes: Collection[str] | None = None) -> list[tuple[str, str, str]]:
    """What a descriptor still lacks when it claims something only a sign-off allows.

    Returned as (code, path, message) so `validate_descriptor` can print them
    with the same coding rules as every other problem, and so a caller that only
    wants the list can print them itself.

    Two claims need a signature (concept §4.5, contract §4): going `public`, and
    asking for `aggregate:read:company`. Everywhere else a department decides
    alone and no signature is owed. This is a *gate*, not a shape check: a page
    waiting for review is supposed to be missing exactly this, which is why
    `validate_descriptor` only looks at it when the caller says so.

    `known_employee_codes` answers the question a document cannot answer about
    itself: is the person named in `reviewed_by` someone who actually works
    here? A signature is a fact about the organisation, not a string the author
    picks, so a hand-written "approved by 王二" must be refused exactly where a
    hand-written "approved" already was. Pass ``None`` when there is no database
    to ask (the offline CLI): the shape is still checked, and the caller says so
    instead of pretending the name was verified.
    """
    if not isinstance(descriptor, dict):
        return []
    meta = descriptor.get("meta") if isinstance(descriptor.get("meta"), dict) else {}
    review = meta.get("review") if isinstance(meta.get("review"), dict) else {}
    complete = all(review.get(field) for field in APPROVAL_FIELDS) and review.get("status") == "approved"
    # A name is not a signer. Whoever is named has to be an active member of this
    # company; without that, "reviewed_by: 王二" is just another sentence the
    # author typed about themselves, which is the whole hole this closes.
    stranger = _stranger_signature(review, known_employee_codes)
    if complete and stranger is None:
        return []
    gaps: list[tuple[str, str, str]] = []
    if meta.get("visibility") == "public":
        # `status` is the one field where any non-empty value is not enough: a
        # page that says "draft" says so on purpose, and counting that as filled
        # in is how a rejected page would read as approved.
        if review.get("status") != "approved":
            gaps.append(("DATA_RULE_VIOLATION", "meta.review",
                         "public templates require status=approved"))
        for field in ("reviewed_by", "reviewed_at"):
            if not review.get(field):
                gaps.append(("DATA_RULE_VIOLATION", "meta.review",
                             f"public templates require {field}"))
    if stranger is not None:
        gaps.append(("DATA_RULE_VIOLATION", "meta.review",
                     "recorded approval must name an active member: "
                     f"reviewed_by {stranger!r} is not an employee code in this company"))
    declared = descriptor.get("capabilities")
    if isinstance(declared, (list, tuple)):
        for capability in sorted({str(item) for item in declared} & set(REVIEWED_CAPABILITIES)):
            gaps.append(("CAPABILITY_ESCALATION", f"capabilities[{capability}]",
                         "needs a recorded second-level approval: meta.review must carry "
                         "status=approved, reviewed_by and reviewed_at"))
    return gaps


def _stranger_signature(review: dict, known_employee_codes: Collection[str] | None) -> str | None:
    """The `reviewed_by` value, when it names nobody who works here.

    ``None`` means "not a stranger", and also "cannot tell": with no employee
    list there is nothing to compare against, and inventing a verdict is worse
    than reporting the limit at the door.
    """
    if known_employee_codes is None:
        return None
    signer = review.get("reviewed_by")
    if not isinstance(signer, str) or not signer:
        return None
    return None if signer in known_employee_codes else signer


def recorded_approval_gaps(descriptor: dict[str, Any], *,
                           known_employee_codes: Collection[str] | None = None) -> list[str]:
    """The approval a descriptor claims but has not got, printed for a person.

    Empty list means every claim on this document is backed by a recorded
    signature. Callers that refuse to publish a file without one (`/setup`,
    `oams plugin`) print this; authoring and submitting do not ask, because
    the signature is produced by the review that follows.

    One rule, two doors: the same function runs behind the online gates (which
    pass `known_employee_codes` and therefore also refuse a name that is not an
    active member) and behind the offline `oams plugin check` (which passes
    ``None`` and prints that the name could not be verified here). Splitting it
    into a "strict" copy would let the two drift, and the drift would be silent.
    """
    coded = not isinstance(descriptor, dict) or descriptor.get("schema_version") != LEGACY_SCHEMA_VERSION
    return [f"[{code}] {path}: {message}" if coded else f"{path}: {message}"
            for code, path, message in _approval_gaps(descriptor, known_employee_codes)]


def _check_aggregate(problems: _Problems, mapped_fields: set[str], produced: set[str]) -> None:
    """The interface must be able to produce every field the company aggregate needs.

    title/status/evidence are the minimum a manager needs to read a line;
    department, position, time and reporter come from the session and the item.
    """
    for required in ("title", "status", "evidence"):
        if required not in mapped_fields and required not in produced:
            problems.add("FIELD_UNMAPPED", "aggregate",
                         f"no field maps to {required!r}, so this interface cannot be summarised")


# --------------------------------------------------------------------------- #
# Entry points
# --------------------------------------------------------------------------- #


def validate_descriptor(descriptor: dict[str, Any],
                        known_org_unit_codes: set[str] | None = None,
                        known_position_codes: set[str] | None = None,
                        *,
                        strict_v02: bool = True,
                        require_recorded_approval: bool = False,
                        known_employee_codes: Collection[str] | None = None,
                        known_page_slugs: Collection[str] | None = None) -> list[str]:
    """Return a list of problems. Empty list means the descriptor may be rendered.

    `strict_v02` (default on) makes a v0.2 document use only the v0.2 module
    registry and the §5 field vocabulary. Turning it off opens the migration
    window: v0.1 field mappings are tolerated in a v0.2 document. Everything else
    -- capabilities, metrics, nesting, the forbidden-key scan -- always applies.

    `require_recorded_approval` is off by default and off is the honest default:
    a page being written or waiting for review is *supposed* to be missing the
    signature that this flag demands. Only the paths that publish a file without
    a review turn it on (`/setup/interfaces`, `oams plugin`); the page that
    does get reviewed is signed by the approval itself, not by its author.

    `known_page_slugs` is the slug list of the pages this department has live.
    A `relation` field must point at one of them; callers without a database pass
    ``None`` and say in their report that the target went unverified.

    `known_employee_codes` is the employee-code list of the company's active
    members. A path that has a database must pass it: a signature only counts
    when the person named works here, and "approved by 王二" typed into JSON has
    to fail where "approved" already failed. Offline callers pass ``None`` and
    say in their report that the name went unverified.
    """
    if not isinstance(descriptor, dict):
        return ["descriptor must be a JSON object"]

    version = descriptor.get("schema_version")
    # 带不带错误码只看文档版本（契约 §3：v0.2 每条问题消息前缀必须带码），
    # 与迁移开关 strict_v02 无关——那个开关只管字段词表。
    coded = version != LEGACY_SCHEMA_VERSION
    problems = _Problems(coded)

    version = _check_schema_version(problems, version)
    _check_required_keys(problems, descriptor)
    _check_department(problems, descriptor, known_org_unit_codes, known_position_codes)

    fields, field_keys, by_key, mapped_fields = _check_fields(
        problems, descriptor, version, strict_v02, known_page_slugs
    )

    _check_status_map(problems, descriptor)
    _check_actions(problems, descriptor)
    _check_operations(problems, descriptor)
    _check_entry_edit(problems, descriptor, fields)

    _check_v01_only_legacy(problems, descriptor, version)

    modules = descriptor.get("modules")
    produced: set[str] = set()
    if version == LEGACY_SCHEMA_VERSION:
        # v0.1 keeps its original wording; only the qualified types it always had.
        if not isinstance(modules, list) or not modules:
            problems.add("MODULE_NOT_WHITELISTED", "modules", "must contain at least one module")
            modules = []
        _check_modules_legacy(problems, modules, fields, field_keys, mapped_fields, produced)
    else:
        # v0.2 lets the structural gate speak for itself (empty / non-list trees).
        _check_queries(problems, descriptor, field_keys)
        _check_modules_v02(problems, modules, fields, field_keys, mapped_fields,
                           produced, strict_v02, _org_unit_code(descriptor),
                           emitted_metric_keys(descriptor),
                           status_words=(set((descriptor.get("status_map") or {}).keys())
                                         | set(STANDARD_STATUSES)),
                           queries=(descriptor.get("queries") if isinstance(descriptor.get("queries"), dict) else {}))

    # No executable or credential material anywhere in the document.
    # _walk 收集 (path, key)，由这里决定文案：v0.1 保持原裸格式，v0.2 走
    # _Problems.add 带上 reject code（契约 §3）。
    logic_hits: list[tuple[str, str]] = []
    _walk(descriptor, "$", logic_hits)
    for hit_path, _hit_key in logic_hits:
        message = "forbidden key (descriptors must not carry logic or credentials)"
        if version == LEGACY_SCHEMA_VERSION:
            problems.append(f"{hit_path}: {message}")
        else:
            problems.add("DATA_RULE_VIOLATION", hit_path, message)

    _check_visibility(problems, descriptor)
    _check_capabilities(problems, descriptor, version)
    if require_recorded_approval:
        # Only the callers that publish without a review ask for this. Note the
        # order: everything above is about the document's shape; this last block
        # is about the process it has been through.
        for code, path, message in _approval_gaps(descriptor, known_employee_codes):
            problems.add(code, path, message)
    _check_metrics(problems, descriptor, version, by_key)
    _check_aggregate(problems, mapped_fields, produced)

    return list(problems)


def assert_descriptor(descriptor: dict[str, Any], **known: Any) -> None:
    problems = validate_descriptor(descriptor, **known)
    if problems:
        raise DescriptorError("; ".join(problems))


def layout_depth(descriptor: dict) -> int:
    """Convenience: the nesting depth of a descriptor's module tree."""
    return module_depth(descriptor.get("modules") or [])


__all__ = [
    "APPROVAL_FIELDS",
    "CAPABILITIES", "CONTAINER_DEPTH_LIMIT", "CURRENT_SCHEMA_VERSION",
    "DEFAULT_MODULE_TYPES", "DISPLAY_METRIC_PARAMS", "DISPLAY_ONLY",
    "DescriptorError", "FIELD_TYPES", "FORBIDDEN_KEYS", "LEGACY_SCHEMA_VERSION",
    "MONEY_CURRENCIES", "MODULE_REGISTRY", "PLATFORM_DERIVED_FIELDS", "REJECT_CODES",
    "REQUIRED_TOP_LEVEL_KEYS",
    "REVIEWED_CAPABILITIES", "SCHEMA_VERSIONS", "STANDARD_FIELDS",
    "STANDARD_FIELD_VOCAB", "STANDARD_STATUSES", "UNIMPLEMENTED_CAPABILITIES",
    "V02_ONLY_MODULE_KEYS",
    "V02_ONLY_TOP_LEVEL_KEYS", "VISIBILITIES", "assert_descriptor",
    "layout_depth", "recorded_approval_gaps", "validate_descriptor",
]
