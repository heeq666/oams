"""子表（sub_list）验收清单。

这组用例只锁产品契约，不替后端决定 HTML 命名：页面测试先读取真实控件名，
再原样提交。规格来自群 #251：fields 2--6、列类型 text/number/money/date/enum，
enum.options 非空，max_rows 1--50（默认 20），columns 2--6 且不超过 fields；
整张子表先验后写入主记录的 extra JSON。

后端提交真实渲染后再执行本文件；当前工作阶段只准备接口，不跑全量。
"""

from __future__ import annotations

import copy
import re

import pytest

from oams import render
from oams.descriptor import validate_descriptor
from test_review_preview import _a_live_page
from test_review_stages import DESIGN_AUTHOR, room

pytestmark = pytest.mark.db


BASE_DESCRIPTOR = {
    "schema_version": "0.2",
    "interface_id": "sub-list-acceptance",
    "name": "子表验收页",
    "org_unit_code": "DESIGN",
    "position_codes": ["DESIGN_LEAD"],
    "capabilities": ["entries:write", "entries:read:dept"],
    "modules": [
        {"key": "main", "type": "progress_row", "params": {"title": "主记录"}},
        {
            "key": "children",
            "type": "sub_list",
            "params": {
                "store_key": "line_items",
                "fields": [
                    {"key": "item", "label": "项目", "type": "text"},
                    {"key": "qty", "label": "数量", "type": "number"},
                    {"key": "price", "label": "金额", "type": "money"},
                    {"key": "date", "label": "日期", "type": "date"},
                    {"key": "state", "label": "状态", "type": "enum", "options": ["待办", "完成"]},
                ],
                "max_rows": 3,
                "columns": 5,
            },
        },
    ],
    "fields": [
        {"key": "title", "label": "标题", "type": "text", "required": True,
         "map_to": "title", "aggregatable": False, "example": "主记录"},
        {"key": "state_word", "label": "状态", "type": "enum", "required": True,
         "map_to": "status", "aggregatable": False, "example": "进行中",
         "options": ["进行中", "已完成"]},
        {"key": "evidence", "label": "凭据", "type": "text", "required": False,
         "map_to": "evidence", "aggregatable": False, "example": "证据"},
        {"key": "line_items", "label": "明细", "type": "text", "required": False,
         "map_to": "display_only", "aggregatable": False, "example": "[]"},
    ],
    "status_map": {"进行中": "in_progress", "已完成": "done"},
    "rules": {"evidence_required": False},
    "meta": {"author_position_code": "DESIGN_LEAD", "version": 1,
             "visibility": "department", "review": {"status": "draft"}},
}


def _descriptor(**sub_params):
    descriptor = copy.deepcopy(BASE_DESCRIPTOR)
    descriptor["modules"][1]["params"].update(sub_params)
    return descriptor


def _problems(descriptor):
    return "\n".join(validate_descriptor(descriptor))


def _form(room, interface_id):
    response = room["client"]().get(f"/interfaces/{interface_id}")
    assert response.status_code == 200, response.text[:600]
    match = re.search(r'<form[^>]+action="/interfaces/' + re.escape(str(interface_id)) + r'"[^>]*>(.*?)</form>',
                      response.text, re.S)
    assert match, response.text[:1200]
    form = match.group(1)
    csrf = re.search(r'name="csrf" value="([^"]+)"', form)
    assert csrf, form[:600]
    names = re.findall(r'\b(?:name|id)="([^"]+)"', form)
    child = {}
    for name in names:
        found = re.fullmatch(r'([^.]+)\.(\d+)\.([^@]+)(?:@\d+)?', name)
        if found:
            child.setdefault(int(found.group(2)), {})[found.group(3)] = name
    return csrf.group(1), names, child, response.text


def _entries(room, interface_id):
    return [dict(row) for row in room["conn"].execute(
        """SELECT entry_id, title, extra FROM oams.interface_entries
           WHERE interface_id = %s AND status_entry = 'active'
           ORDER BY reported_at, entry_id""", (interface_id,)).fetchall()]


def _payload(names, csrf, child, *, bad_qty=None, rows=(0,)):
    data = {name: "" for name in names if name != "csrf"}
    data["csrf"] = csrf
    for key, value in (("title", "采购申请"), ("state_word", "进行中")):
        target = next((name for name in names if name == key or name.startswith(key + "@")), None)
        assert target, (key, names)
        data[target] = value
    for row_index in rows:
        cells = child.get(row_index) or {}
        if not cells and child:
            first = child[min(child)]
            cells = {key: re.sub(r"\.\d+\.", f".{row_index}.", name, count=1)
                     for key, name in first.items()}
        values = {"item": f"纸张{row_index}", "qty": "2", "price": "12.50",
                  "date": "2026-11-21", "state": "待办"}
        if bad_qty is not None:
            values["qty"] = bad_qty
        for field, value in values.items():
            assert field in cells, (field, cells)
            data[cells[field]] = value
    return data


# ---------------------------------------------------------------------------
# Descriptor validation: each locked boundary must refuse with a useful reason.
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("count", [1, 7])
def test_fields_count_is_bounded(count):
    bad = _descriptor(fields=[{"key": f"f{i}", "label": f"列{i}", "type": "text"}
                              for i in range(count)], columns=1 if count == 1 else 5)
    text = _problems(bad)
    if count == 1:
        assert "columns 至少 2" in text or "columns 要写 2 到 6 的整数" in text
    else:
        assert "fields" in text and "2 到 6" in text


@pytest.mark.parametrize("kind", ["text", "number", "money", "date", "enum"])
def test_each_locked_column_type_is_accepted(kind):
    column = {"key": "only", "label": "列", "type": kind}
    if kind == "enum":
        column["options"] = ["甲"]
    good = _descriptor(fields=[column, {"key": "other", "label": "另一列", "type": "text"}], columns=2)
    text = _problems(good)
    assert "子表列 type 只能" not in text


def test_unknown_column_type_is_rejected_by_name():
    bad = _descriptor(fields=[{"key": "x", "label": "列", "type": "url"},
                              {"key": "other", "label": "另一列", "type": "text"}])
    text = _problems(bad)
    assert "type" in text and "text、number、money、date、enum" in text


def test_enum_without_options_is_rejected():
    bad = _descriptor(fields=[{"key": "state", "label": "状态", "type": "enum"},
                              {"key": "other", "label": "另一列", "type": "text"}])
    text = _problems(bad)
    assert "enum" in text and "options" in text


@pytest.mark.parametrize("max_rows", [0, 51])
def test_max_rows_is_bounded(max_rows):
    text = _problems(_descriptor(max_rows=max_rows))
    assert "max_rows" in text and "1 到 50" in text


@pytest.mark.parametrize("columns", [1, 7, 6])
def test_columns_boundary_is_reported_or_accepted(columns):
    fields = list(BASE_DESCRIPTOR["modules"][1]["params"]["fields"])
    if columns == 6:
        fields.append({"key": "extra", "label": "附加", "type": "text"})
    text = _problems(_descriptor(columns=columns, fields=fields))
    if columns == 6:
        assert text == ""
    else:
        assert "columns 要写 2 到 6 的整数" in text


def test_columns_cannot_exceed_fields():
    bad = _descriptor(
        fields=[{"key": "a", "label": "甲", "type": "text"},
                {"key": "b", "label": "乙", "type": "text"}],
        columns=3)
    text = _problems(bad)
    assert "columns" in text and "不能多于 fields" in text


def test_store_key_must_point_to_display_only_field():
    bad = _descriptor(store_key="title")
    text = _problems(bad)
    assert "store_key" in text and "display_only" in text


# ---------------------------------------------------------------------------
# Real page contract: read names from the rendered form and assert atomic write.
# ---------------------------------------------------------------------------


def test_real_page_exposes_sub_list_controls_and_parent_csrf(room):
    interface_id = _a_live_page(room, descriptor=_descriptor())
    room["as_"](DESIGN_AUTHOR)
    csrf, names, child, html = _form(room, interface_id)
    assert csrf
    assert child and child[0], names
    assert "采购申请" not in html
    first_name = next(iter(child[0].values()))
    store_key = first_name.split(".", 1)[0]
    assert store_key


def test_real_page_sub_list_submission_stores_rows_in_extra(room):
    interface_id = _a_live_page(room, descriptor=_descriptor())
    room["as_"](DESIGN_AUTHOR)
    csrf, names, child, _ = _form(room, interface_id)
    data = _payload(names, csrf, child)
    response = room["client"]().post(f"/interfaces/{interface_id}", data=data,
                                      follow_redirects=False)
    assert response.status_code == 303, response.text[:600]
    saved = _entries(room, interface_id)
    assert len(saved) == 1, saved
    assert saved[0]["extra"]["line_items"] == [{
        "item": "纸张0", "qty": "2", "price": "12.50", "date": "2026-11-21", "state": "待办"
    }]


def test_invalid_child_row_refuses_the_whole_submission(room):
    interface_id = _a_live_page(room, descriptor=_descriptor())
    room["as_"](DESIGN_AUTHOR)
    csrf, names, child, _ = _form(room, interface_id)
    data = _payload(names, csrf, child, bad_qty="不是数字")
    before = _entries(room, interface_id)
    response = room["client"]().post(f"/interfaces/{interface_id}", data=data,
                                      follow_redirects=False)
    assert response.status_code == 400, response.text[:600]
    assert "「数量」要写成数字" in response.text
    assert _entries(room, interface_id) == before


def test_missing_required_child_cell_refuses_without_writing(room):
    interface_id = _a_live_page(room, descriptor=_descriptor())
    room["as_"](DESIGN_AUTHOR)
    csrf, names, child, _ = _form(room, interface_id)
    data = _payload(names, csrf, child)
    data[child[0]["item"]] = ""
    before = _entries(room, interface_id)
    response = room["client"]().post(f"/interfaces/{interface_id}", data=data,
                                      follow_redirects=False)
    assert response.status_code == 400, response.text[:600]
    assert "「项目」必填" in response.text
    assert _entries(room, interface_id) == before


def test_empty_child_rows_refuse_without_writing(room):
    interface_id = _a_live_page(room, descriptor=_descriptor())
    room["as_"](DESIGN_AUTHOR)
    csrf, names, child, _ = _form(room, interface_id)
    data = {name: "" for name in names if name != "csrf"}
    data["csrf"] = csrf
    before = _entries(room, interface_id)
    response = room["client"]().post(f"/interfaces/{interface_id}", data=data,
                                      follow_redirects=False)
    assert response.status_code == 400, response.text[:600]
    assert "一格都没填：填一条再提交。" in response.text
    assert child and _entries(room, interface_id) == before


def test_readonly_sub_list_shows_rows_without_input_controls():
    descriptor = _descriptor()
    html = render.render_read_only(
        descriptor, values={"line_items": [{"item": "纸张", "qty": "2", "price": "12.50",
                                            "date": "2026-11-21", "state": "待办"}]})
    assert "纸张" in html
    assert '<section class="wh-m wh-sub-list" data-type="sub_list">' in html
    assert "<input" not in html and "<select" not in html


def test_readonly_empty_sub_list_has_empty_state_without_inputs():
    html = render.render_read_only(_descriptor(), values={"line_items": []})
    assert "还没有明细。" in html
    assert "<input" not in html and "<select" not in html


def test_omitted_columns_accepts_default_and_renders_declared_fields():
    descriptor = _descriptor()
    del descriptor["modules"][1]["params"]["columns"]
    assert _problems(descriptor) == ""
    html = render.render_interface(descriptor)
    table = re.search(r'<table class="wh-table wh-sub-list-table" data-sub-list>(.*?)</table>',
                      html, re.S)
    assert table
    assert len(re.findall(r"<th>", table.group(1))) == len(descriptor["modules"][1]["params"]["fields"])


def test_too_many_child_rows_refuses_without_writing(room):
    interface_id = _a_live_page(room, descriptor=_descriptor(max_rows=1))
    room["as_"](DESIGN_AUTHOR)
    csrf, names, child, _ = _form(room, interface_id)
    before = _entries(room, interface_id)
    # 页面按 max_rows 只渲染一行；额外行用契约控件名提交，不能从不存在的控件读取。
    data = _payload(names, csrf, child)
    row_one = {field: re.sub(r"\.0\.", ".1.", name, count=1)
               for field, name in child[0].items()}
    for field, name in row_one.items():
        data[name] = "项目1" if field == "item" else "1"
    response = room["client"]().post(f"/interfaces/{interface_id}", data=data,
                                      follow_redirects=False)
    assert response.status_code == 400, response.text[:600]
    assert "最多填写 1 行" in response.text
    assert _entries(room, interface_id) == before
