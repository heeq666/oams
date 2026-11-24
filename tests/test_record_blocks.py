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


def test_an_empty_page_says_it_has_no_records_yet():
    """一条记录都没有的页：一句人话，不摆空表格、也不给按钮。"""
    module = {"type": "record_detail", "key": "one"}
    html = render_interface(descriptor(module),
                            records=records(rows=[], total=0, detail=None),
                            request=_Request())
    assert "这一页还没有记录。" in html
    assert "从列表点一条记录" not in html
    assert "wh-empty-text" in html
    assert "<button" not in html and "<form" not in html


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


# --- 筛选条与行上动作（2026-11-20） -----------------------------------------

def _filter_bar_records(**overrides):
    data = records(
        q="AW26",
        filter_fields=[{
            "key": "status", "label": "打样状态", "value": "打样中",
            "options": [{"value": "待打样", "label": "待打样", "selected": False},
                        {"value": "打样中", "label": "打样中", "selected": True}],
        }],
        action_csrf="tok-123", action_base="/departments/DESIGN/page",
    )
    data.update(overrides)
    return data


def _bar_module(**params):
    return {"type": "record_list", "key": "list", "params": params}


def test_the_filter_bar_is_one_get_form_that_comes_back_to_this_page():
    module = _bar_module(search=True, filter=["status"])
    html = render_interface(descriptor(module), records=_filter_bar_records(),
                            request=_Request("/departments/DESIGN/page", "tab=list"))
    assert 'class="wh-record-toolbar"' in html
    assert 'method="get"' in html
    # 表单回本页；这一块不在 tabs 里，所以地址上没有 ?tab= —— tab 跟着走那半段
    # 由 tabs 容器给路径，后端有用例钉着。
    assert 'action="/departments/DESIGN/page"' in html
    # 下拉用整页口径的 f_<字段>，搜索框用 q；当前值回填，不让人重新选一遍
    assert 'name="f_status"' in html
    assert '<option value="打样中" selected>' in html
    assert 'name="q"' in html and 'value="AW26"' in html
    # 开关与排序随表单一起走，搜一下不会把它们冲掉
    assert 'name="show_mine" value="0"' in html
    assert 'name="sort" value="reported_at_desc"' in html
    assert ">筛选<" in html
    assert 'formmethod="get"' in html
    assert 'formaction="/departments/DESIGN/page"' in html


def test_a_page_that_did_not_ask_for_search_draws_no_search_box():
    html = render_interface(descriptor(_bar_module(filter=["status"])),
                            records=_filter_bar_records(),
                            request=_Request("/departments/DESIGN/page", "tab=list"))
    assert 'name="f_status"' in html
    assert 'name="q"' not in html


def test_a_row_action_is_a_form_outside_the_row_link():
    rows = [{"entry_id": "e1", "mine": True, "reported_at": "2026-11-19 09:12",
             "reporter": "张设计",
             "values": {"title": "AW26-001", "status": "打样中", "note": ""},
             "actions": [{"key": "close", "label": "结案"}]}]
    module = _bar_module(action=True)
    html = render_interface(descriptor(module),
                            records=_filter_bar_records(rows=rows, total=1, pages=1),
                            request=_Request("/departments/DESIGN/page", "tab=list"))
    # 整行是链接；表单不能塞在链接里（点按钮会先跳走），只能并排放在行尾
    row_link = html.split('class="wh-record-row"', 1)[1].split("</a>", 1)[0]
    assert "<form" not in row_link
    assert 'class="wh-record-acts"' in html
    assert 'name="action" value="close"' in html
    assert 'name="csrf" value="tok-123"' in html
    assert ">结案<" in html
    assert "next=%2Fdepartments%2FDESIGN%2Fpage%3Ftab%3Dlist" in html


def test_no_token_means_no_action_buttons_rather_than_a_dead_button():
    rows = [{"entry_id": "e1", "mine": True, "reported_at": "2026-11-19 09:12",
             "reporter": "张设计",
             "values": {"title": "AW26-001", "status": "打样中", "note": ""},
             "actions": [{"key": "close", "label": "结案"}]}]
    data = _filter_bar_records(rows=rows, total=1, pages=1)
    del data["action_csrf"]
    html = render_interface(descriptor(_bar_module(action=True)), records=data,
                            request=_Request("/departments/DESIGN/page", "tab=list"))
    assert "结案" not in html
    assert "wh-record-acts" not in html
