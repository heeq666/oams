"""Backend release validation for sub-list field-count limits."""

from __future__ import annotations

import copy

import pytest

from oams.descriptor import validate_descriptor


BASE = {
    "schema_version": "0.2",
    "interface_id": "sub-list-fields-bounds",
    "name": "子表列数校验",
    "org_unit_code": "DESIGN",
    "position_codes": ["DESIGN_LEAD"],
    "capabilities": ["entries:write", "entries:read:dept"],
    "modules": [
        {"key": "main", "type": "progress_row", "params": {"title": "主记录"}},
        {"key": "children", "type": "sub_list", "params": {
            "store_key": "line_items",
            "fields": [
                {"key": "item", "label": "项目", "type": "text"},
                {"key": "qty", "label": "数量", "type": "number"},
            ],
        }},
    ],
    "fields": [
        {"key": "title", "label": "标题", "type": "text", "required": True,
         "map_to": "title", "aggregatable": False, "example": "主记录"},
        {"key": "state_word", "label": "状态", "type": "enum", "required": True,
         "map_to": "status", "aggregatable": False, "example": "进行中",
         "options": ["进行中", "已完成"]},
        {"key": "evidence", "label": "凭据", "type": "text", "required": False,
         "map_to": "evidence", "aggregatable": False, "example": "凭据"},
        {"key": "line_items", "label": "明细", "type": "text", "required": False,
         "map_to": "display_only", "aggregatable": False, "example": "[]"},
    ],
    "status_map": {"进行中": "in_progress", "已完成": "done"},
    "rules": {"evidence_required": False},
    "meta": {"author_position_code": "DESIGN_LEAD", "version": 1,
             "visibility": "department", "review": {"status": "draft"}},
}


def _problems(*, count: int, columns: int | None = None) -> list[str]:
    descriptor = copy.deepcopy(BASE)
    params = descriptor["modules"][1]["params"]
    params["fields"] = [
        {"key": f"column_{index}", "label": f"第{index}列", "type": "text"}
        for index in range(count)
    ]
    if columns is not None:
        params["columns"] = columns
    return validate_descriptor(descriptor)


@pytest.mark.parametrize("count", [2, 3, 4, 5, 6])
def test_sub_list_fields_accepts_two_through_six_columns(count):
    assert _problems(count=count) == []


@pytest.mark.parametrize("count", [0, 1, 7])
def test_sub_list_fields_rejects_counts_outside_two_through_six(count):
    problems = _problems(count=count)
    assert any("子表的 fields 要写 2 到 6 列" in problem for problem in problems), problems
    assert not any("columns 不能多于 fields" in problem for problem in problems), problems


@pytest.mark.parametrize("columns", [None, 2])
def test_one_sub_list_field_reports_only_the_fields_error(columns):
    problems = _problems(count=1, columns=columns)
    assert any("子表的 fields 要写 2 到 6 列" in problem for problem in problems), problems
    assert not any("columns" in problem for problem in problems), problems


@pytest.mark.parametrize("count,columns", [(2, 2), (3, 2), (6, 6)])
def test_sub_list_explicit_columns_within_bounds_and_field_count_are_accepted(count, columns):
    assert _problems(count=count, columns=columns) == []


@pytest.mark.parametrize("count,columns", [(2, 3), (3, 4), (6, 7), (2, 1)])
def test_sub_list_explicit_columns_must_be_two_to_six_and_not_exceed_fields(count, columns):
    problems = _problems(count=count, columns=columns)
    assert any("columns" in problem for problem in problems), problems
