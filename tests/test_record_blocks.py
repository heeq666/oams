"""记录列表 / 记录详情两块的画法（2026-11-19）。

同目录的 `test_record_modules.py` 钉的是数据（web.py 怎么把行算出来、筛选怎么翻），
这一份只钉「画出来对不对」：字段名取部门自己的词、一条没有时说人话、整行的链接带着
当前页码与筛选、详情页只有一个「看」字（没有按钮、没有表单）。

纯函数：给一份 records 数据和一支假 request，渲染层不碰库。
"""
from __future__ import annotations

import sys
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "app"))

from oams.render import render_interface  # noqa: E402


class _Url:
    def __init__(self, path: str, query: str) -> None:
        self.path, self.query = path, query


class _Request:
    """整页请求只需要 url.path 与 url.query —— 渲染层只拿它们拼链接。"""

    def __init__(self, path: str = "/departments/DESIGN/page", query: str = "") -> None:
        self.url = _Url(path, query)


def descriptor(*modules, fields=None):
    return {
        "schema_version": "0.2",
        "interface_id": "8f2c1a52-0000-4000-8000-0000000000c1",
        "name": "设计部样式记录",
        "org_unit_code": "DESIGN",
        "position_codes": ["DESIGN_LEAD"],
        "capabilities": ["entries:write"],
        "metrics": [],
        "status_map": {"待打样": "planned", "打样中": "in_progress",
                       "等面料": "blocked", "已完成": "done"},
        "modules": list(modules or ({"type": "record_list", "key": "list"},)),
        "fields": fields or [
            {"key": "title", "label": "款号", "type": "text", "required": True,
             "map_to": "title", "aggregatable": True, "example": "AW26-001"},
            {"key": "status", "label": "打样状态", "type": "enum", "required": True,
             "map_to": "status", "aggregatable": True, "example": "打样中",
             "options": ["待打样", "打样中", "等面料", "已完成"]},
            {"key": "note", "label": "面料备注", "type": "text", "required": False,
             "map_to": "note", "aggregatable": True, "example": "待补货"},
        ],
        "rules": {"evidence_required": False, "progress_range": [0, 100]},
        "meta": {"author_position_code": "DESIGN_LEAD", "version": 1,
                 "visibility": "department", "review": {"status": "draft"}},
    }


def records(**overrides):
    data = {
        "rows": [
            {"entry_id": "e1", "mine": True, "reported_at": "2026-11-19 09:12",
             "reporter": "张设计",
             "values": {"title": "AW26-001", "status": "打样中", "note": "待补货"}},
            {"entry_id": "e2", "mine": False, "reported_at": "2026-11-18 16:40",
             "reporter": "李设计",
             "values": {"title": "AW26-002", "status": "已完成", "note": ""}},
        ],
        "total": 23, "page": 2, "pages": 3, "page_size": 10,
        "sort": "reported_at_desc", "show_mine": False, "detail": None,
    }
    data.update(overrides)
    return data


def detail(**overrides):
    data = {"entry_id": "e1", "reported_at": "2026-11-19 09:12", "reporter": "张设计",
            "values": {"title": "AW26-001", "status": "打样中", "note": "待补货"}}
    data.update(overrides)
    return data


# --- 列表 -------------------------------------------------------------------

def test_every_record_is_one_line_with_the_department_s_words():
    html = render_interface(descriptor(), records=records(), request=_Request())
    assert "AW26-001" in html and "AW26-002" in html
    assert html.count('class="wh-record-item"') == 2
    # 列名取字段的 label，代码里的 key 一个字都不上屏
    assert "面料备注" in html and ">note<" not in html
    assert "共 23 条" in html
    # 第二行没填面料备注 → 占位「—」不出现，只剩第一行那个词
    assert html.count("面料备注") == 1


def test_the_status_word_gets_the_tone_the_status_map_gives_it():
    html = render_interface(descriptor(), records=records(), request=_Request())
    assert "wh-badge-progress" in html     # 打样中 → in_progress
    assert "wh-badge-done" in html         # 已完成 → done


def test_a_page_with_no_record_says_so_instead_of_drawing_an_empty_table():
    html = render_interface(descriptor(), records=records(rows=[], total=0, pages=1),
                            request=_Request())
    assert "这一页还没有记录。" in html
    assert "wh-record-item" not in html
    assert "<table" not in html


def test_the_empty_line_changes_when_only_my_own_records_are_asked_for():
    html = render_interface(descriptor(), records=records(rows=[], total=0, pages=1,
                                                          show_mine=True),
                            request=_Request())
    assert "这一页还没有我提交的记录。" in html


def test_the_named_fields_decide_the_columns():
    module = {"type": "record_list", "key": "list", "params": {"fields": ["status"]}}
    html = render_interface(descriptor(module), records=records(), request=_Request())
    assert "打样中" in html
    assert "面料备注" not in html          # 没点名的列不画


def test_a_row_opens_the_detail_and_keeps_the_page_and_the_filter():
    html = render_interface(descriptor(), records=records(show_mine=True), request=_Request())
    assert 'href="/departments/DESIGN/page?' in html
    assert "record=e1" in html
    assert "page=2" in html
    assert "show_mine=1" in html


def test_the_toggle_flips_the_mine_filter_and_says_which_way_it_is():
    off = render_interface(descriptor(), records=records(show_mine=False), request=_Request())
    assert 'aria-checked="false"' in off
    assert "show_mine=1" in off

    on = render_interface(descriptor(), records=records(show_mine=True), request=_Request())
    assert 'aria-checked="true"' in on
    toggle = on.split("wh-record-toggle", 1)[1].split("</a>", 1)[0]
    assert "show_mine=1" not in toggle     # 已经只看本人了，再点就是看全部


def test_the_pager_does_not_offer_a_page_that_is_not_there():
    first = render_interface(descriptor(), records=records(page=1, pages=3),
                             request=_Request())
    assert "第 1 / 3 页" in first
    assert "page=0" not in first
    assert "page=2" in first

    last = render_interface(descriptor(), records=records(page=3, pages=3),
                            request=_Request())
    assert "page=4" not in last


def test_a_single_page_draws_no_pager_at_all():
    html = render_interface(descriptor(), records=records(page=1, pages=1), request=_Request())
    assert "wh-record-pager" not in html


def test_preview_has_no_clickable_rows_because_there_is_no_page_request():
    html = render_interface(descriptor(), records=records(), request=None)
    assert "AW26-001" in html            # 行还是画出来，方便作者看列
    assert "record=e1" not in html       # 但没有链接可点
    assert "wh-record-toggle" not in html


# --- 详情 -------------------------------------------------------------------

def test_the_detail_lists_every_field_and_who_reported_it():
    module = {"type": "record_detail", "key": "one"}
    html = render_interface(descriptor(module), records=records(detail=detail()),
                            request=_Request())
    assert "AW26-001" in html
    assert "面料备注" in html and "待补货" in html
    assert "张设计" in html and "2026-11-19 09:12" in html
    assert ">note<" not in html


def test_the_detail_carries_no_action_at_all():
    module = {"type": "record_detail", "key": "one"}
    html = render_interface(descriptor(module), records=records(detail=detail()),
                            request=_Request())
    assert "<button" not in html
    assert "<form" not in html


def test_the_detail_before_a_record_is_chosen_points_at_the_list():
    module = {"type": "record_detail", "key": "one"}
    html = render_interface(descriptor(module), records=records(detail=None),
                            request=_Request())
    assert "从列表点一条记录，它的内容显示在这里。" in html


def test_the_two_blocks_share_one_payload_on_the_same_page():
    modules = ({"type": "record_list", "key": "list"},
               {"type": "record_detail", "key": "one"})
    html = render_interface(descriptor(*modules), records=records(detail=detail()),
                            request=_Request())
    assert "wh-record-item" in html and "wh-record-facts" in html
    assert "AW26-001" in html


def test_both_times_on_one_screen_read_in_shanghai_time():
    """web.py 给的是 UTC datetime；两处都走 display_time，不能一处 +0、一处 +8。"""
    stamp = datetime(2026, 11, 19, 7, 59, tzinfo=timezone.utc)

    def payload_with(value):
        return records(rows=[{"entry_id": "e1", "mine": True, "reported_at": value,
                              "reporter": "张设计",
                              "values": {"title": "AW26-001", "status": "打样中"}}],
                       detail=detail(reported_at=value))

    modules = ({"type": "record_list", "key": "list"},
               {"type": "record_detail", "key": "one"})
    html = render_interface(descriptor(*modules), records=payload_with(stamp),
                            request=_Request())

    assert "11-19 15:59" in html            # 上海
    assert "07:59" not in html              # UTC 不许漏出来
    assert html.count("11-19 15:59") == 2   # 列表一处、详情一处，写法一致
