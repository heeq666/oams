"""主记录编辑的纯契约边界。"""
from __future__ import annotations

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "app"))

from oams import api
from oams.descriptor import validate_descriptor
from oams.web import _entry_edit_snapshot, _entry_edit_storage


def _field(key: str, map_to: str) -> dict:
    return {
        "key": key,
        "label": key,
        "type": "text",
        "required": False,
        "map_to": map_to,
        "aggregatable": False,
        "example": "示例",
    }


def test_entry_edit_rejects_status_and_display_only():
    descriptor = {
        "schema_version": "0.2",
        "interface_id": "edit-contract",
        "name": "编辑契约",
        "org_unit_code": "PRODUCTION",
        "position_codes": ["PRODUCTION_LEAD"],
        "capabilities": ["entries:write"],
        "modules": [],
        "fields": [_field("status", "status"), _field("sub", "display_only")],
        "status_map": {"待处理": "planned"},
        "meta": {"visibility": "department", "review": {"status": "draft"}},
        "entry_edit": {"fields": ["status", "sub"]},
    }
    problems = validate_descriptor(descriptor, known_org_unit_codes={"PRODUCTION"},
                                   known_position_codes={"PRODUCTION_LEAD"})
    assert sum("主记录可编辑范围" in problem for problem in problems) == 2


def test_entry_edit_extra_uses_descriptor_key_not_nested_extra():
    fields = [_field("style_code", "style_code"), _field("note", "note")]
    entry = {"style_code": "ignored", "note": "旧备注", "extra": {"style_code": "旧款号"}}
    assert _entry_edit_storage(fields[0]) == "extra"
    assert _entry_edit_storage(fields[1]) == "note"
    assert _entry_edit_snapshot(entry, fields) == {"style_code": "旧款号", "note": "旧备注"}


def test_edit_route_is_ticket_whitelisted():
    assert ("PATCH", "/v1/interfaces/{interface_id}/entries/{entry_id}") in api.APP_ROUTE_WHITELIST
