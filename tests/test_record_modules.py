"""记录列表与详情：数据从本页的 active 版来，分页与筛选在服务端算好。

模板归界面，这份文件只钉数据层——一页记录最容易出三种错，三种都写成用例：

1. **拿错版本**：草稿版页面上列表读出生效版的内容，或者读到别的部门那一页；
   数据源只认「这一页的 active 版」。
2. **算错页**：总数、页数、越界页码、排序、只看本人，任何一处差一位，用户翻到
   第 2 页就看见重复或空白。
3. **链接丢筛选**：点一行看详情、翻下一页时把「排序 / 只看本人 / 当前页」丢掉，
   人一看详情就跳回第一页——三条 helper 的地址必须带着当前那一套。
"""

from __future__ import annotations

import json
import types

import pytest

import oams.api  # noqa: F401  (先导 api：web 与 api 互相 import，单独 import web 会成环)
from oams import render, web
from oams.descriptor import validate_descriptor
from test_review_preview import METRIC_DESCRIPTOR, _a_live_page
from test_review_stages import DESIGN_AUTHOR, DESIGN_REVIEWER, room  # noqa: F401

pytestmark = pytest.mark.db

LIST = {"key": "list", "type": "record_list", "params": {"fields": [], "page_size": 5}}
DETAIL = {"key": "detail", "type": "record_detail", "params": {"fields": []}}


def _descriptor(*modules, fields=None) -> dict:
    """一张带记录模块的 deskriptor：字段沿用预览那份样张（标题/状态/完成数/凭据）。"""
    wanted = json.loads(json.dumps(METRIC_DESCRIPTOR))
    wanted["modules"] = list(modules) or [LIST]
    if fields is not None:
        wanted["fields"] = fields
    return wanted


def _live(room, *modules, fields=None):
    """真链路造一版上线页，返回 (interface_id, 描述符, 页行)。"""
    descriptor = _descriptor(*modules, fields=fields)
    interface_id = _a_live_page(room, descriptor=descriptor)
    row = room["conn"].execute(
        "SELECT * FROM oams.interfaces WHERE interface_id = %s", (interface_id,)).fetchone()
    return interface_id, row["descriptor"], row


def _request(**query) -> types.SimpleNamespace:
    return types.SimpleNamespace(query_params={key: str(value) for key, value in query.items()})


def _entry(room, interface_id, *, title, who=DESIGN_AUTHOR, word="进行中",
           evidence=None, entry_mode="live", seconds_ago=0):
    """往这一版上直接插一条记录：接口里那条「填一行」的入口要渲染页面，
    而记录模块的模板还在界面那边，所以这里只造数据、不经过渲染。"""
    member_id = room["people"][who]
    row = room["conn"].execute(
        """INSERT INTO oams.interface_entries
                 (interface_id, title, status, extra, evidence, reported_by,
                  submitted_via, entry_mode, reported_at)
           VALUES (%s, %s, 'in_progress', %s, %s, %s, 'human', %s,
                   now() - make_interval(secs => %s))
        RETURNING entry_id""",
        (interface_id, title,
         json.dumps({"state_word": word} if word else {}),
         evidence, member_id, entry_mode, seconds_ago)).fetchone()
    return row["entry_id"]


def _records(room, page_row, descriptor, *, member_id=None, **query):
    return web._records_context(
        room["conn"], request=_request(**query), page=page_row, descriptor=descriptor,
        member_id=member_id or room["people"][DESIGN_AUTHOR])


# --------------------------------------------------------------------------- #
# 数据从哪来：这一页的 active 版
# --------------------------------------------------------------------------- #


def test_the_list_reads_this_pages_live_version(room):
    interface_id, descriptor, page_row = _live(room)
    # 同一笔事务里 now() 是事务开始时间，两条会撞成同一个上报时刻——时间差自己给，
    # 否则「谁在前」由随机 uuid 决定，用例时绿时红。
    _entry(room, interface_id, title="AW26-001", seconds_ago=120)
    _entry(room, interface_id, title="AW26-002")

    records = _records(room, page_row, descriptor)

    assert records["total"] == 2
    assert [row["values"]["title"] for row in records["rows"]] == ["AW26-002", "AW26-001"]


def test_another_pages_entries_never_show_up(room):
    mine, descriptor, page_row = _live(room)
    other, _, _ = _live(room)
    _entry(room, mine, title="我这一页")
    _entry(room, other, title="别人那一页")

    records = _records(room, page_row, descriptor)

    assert records["total"] == 1
    assert [row["values"]["title"] for row in records["rows"]] == ["我这一页"]


def test_a_draft_page_lists_what_the_live_version_holds(room):
    """草稿版页面上看到的是公司现在看的那一版：正在改的草稿没有记录可列。"""
    interface_id, descriptor, page_row = _live(room)
    _entry(room, interface_id, title="上线时记的一条")

    drafted = dict(page_row)
    drafted["status"] = "pending"

    records = _records(room, drafted, descriptor)

    assert records["total"] == 1
    assert records["rows"][0]["values"]["title"] == "上线时记的一条"


def test_a_draft_that_was_never_published_has_no_records(room):
    """草稿还没上线过（没有 active 版）时没有记录可列：返回 None，不抛异常。

    模板那一侧要画「这页还没有上线版本」，那是界面的活；这里钉住不炸。
    """
    made = room["create"](room["design"], descriptor=_descriptor(LIST),
                          name="还没上线", slug="never-live")
    drafted = room["conn"].execute(
        "SELECT * FROM oams.interfaces WHERE interface_id = %s", (made,)).fetchone()

    assert drafted["status"] != "active"
    assert _records(room, drafted, drafted["descriptor"]) is None


def test_a_page_without_record_modules_gets_no_records(room):
    descriptor = _descriptor(LIST)
    descriptor["modules"] = [{"key": "note", "type": "note_block",
                              "params": {"text": "只有一句说明"}}]
    interface_id = _a_live_page(room, descriptor=descriptor)
    row = room["conn"].execute(
        "SELECT * FROM oams.interfaces WHERE interface_id = %s", (interface_id,)).fetchone()

    assert _records(room, row, row["descriptor"]) is None


# --------------------------------------------------------------------------- #
# 一行的形状
# --------------------------------------------------------------------------- #


def test_a_row_carries_its_own_fields_as_strings(room):
    interface_id, descriptor, page_row = _live(room)
    _entry(room, interface_id, title="AW26-001", word="进行中")

    row = _records(room, page_row, descriptor)["rows"][0]

    assert row["values"]["title"] == "AW26-001"
    assert row["values"]["state_word"] == "进行中"
    # 没填的字段给空串，不给 None：模板直接印，不用处处判空。
    assert row["values"]["evidence"] == ""
    assert all(isinstance(value, str) for value in row["values"].values())
    assert row["mine"] is True
    assert row["reporter"] == room["conn"].execute(
        "SELECT display_name FROM oams.workforce_members WHERE employee_code = %s",
        (DESIGN_AUTHOR,)).fetchone()["display_name"]


def test_someone_elses_entry_is_not_mine(room):
    interface_id, descriptor, page_row = _live(room)
    _entry(room, interface_id, title="别人记的", who=DESIGN_REVIEWER)

    records = _records(room, page_row, descriptor)

    assert records["rows"][0]["mine"] is False


def test_declared_query_overrides_record_list_defaults(room):
    query = {"fields": ["title"], "filter": [], "search": True,
             "sort": "title_asc", "page_size": 20, "show_mine": False}
    module = {"key": "list", "type": "record_list", "params": {"fields": [],
              "page_size": 5, "query_key": "all_titles"}}
    descriptor = _descriptor(module)
    descriptor = _descriptor(module)
    descriptor["queries"] = {"all_titles": query}
    interface_id = _a_live_page(room, descriptor=descriptor)
    page_row = room["conn"].execute(
        "SELECT * FROM oams.interfaces WHERE interface_id = %s", (interface_id,)).fetchone()
    for title in ("Z-last", "A-first", "M-middle"):
        _entry(room, interface_id, title=title)
    records = _records(room, page_row, descriptor)
    assert records["page_size"] == 20
    assert list(records["rows"][0]["values"]) == ["title"]
    assert [row["values"]["title"] for row in records["rows"]] == ["A-first", "M-middle", "Z-last"]


def test_selected_fields_and_their_labels_come_back_in_order(room):
    """选了两列就只给这两列，顺序照写的来；列头标签跟着走，模板不自己猜。"""
    interface_id, descriptor, page_row = _live(
        room, {"key": "list", "type": "record_list",
               "params": {"fields": ["state_word", "title"]}})
    _entry(room, interface_id, title="AW26-001")

    records = _records(room, page_row, descriptor)

    assert list(records["rows"][0]["values"]) == ["state_word", "title"]
    assert [column["label"] for column in records["columns"]] == ["状态", "款号"]


# --------------------------------------------------------------------------- #
# 分页与排序
# --------------------------------------------------------------------------- #


def test_paging_walks_the_records_without_repeating_one(room):
    interface_id, descriptor, page_row = _live(room)
    for index in range(6):
        _entry(room, interface_id, title=f"AW26-00{index}", seconds_ago=index * 60)

    first = _records(room, page_row, descriptor)
    second = _records(room, page_row, descriptor, page=2)

    assert (first["total"], first["pages"], first["page"], first["page_size"]) == (6, 2, 1, 5)
    assert [row["values"]["title"] for row in first["rows"]] == [
        "AW26-000", "AW26-001", "AW26-002", "AW26-003", "AW26-004"]
    assert second["page"] == 2
    assert [row["values"]["title"] for row in second["rows"]] == ["AW26-005"]


def test_a_page_number_past_the_end_lands_on_the_last_page(room):
    interface_id, descriptor, page_row = _live(room)
    for index in range(6):
        _entry(room, interface_id, title=f"AW26-00{index}", seconds_ago=index * 60)

    records = _records(room, page_row, descriptor, page=99)

    assert records["page"] == 2
    assert len(records["rows"]) == 1


def test_sorting_by_title_puts_them_in_the_order_the_reader_asked_for(room):
    interface_id, descriptor, page_row = _live(room)
    for title in ("BW26-002", "AW26-009", "CW26-001"):
        _entry(room, interface_id, title=title)

    newest = _records(room, page_row, descriptor)
    by_title = _records(room, page_row, descriptor, sort="title_asc")
    oldest = _records(room, page_row, descriptor, sort="reported_at_asc")

    assert [row["values"]["title"] for row in by_title["rows"]] == [
        "AW26-009", "BW26-002", "CW26-001"]
    assert oldest["sort"] == "reported_at_asc"
    assert [row["values"]["title"] for row in oldest["rows"]] == [
        row["values"]["title"] for row in reversed(newest["rows"])]


def test_an_unknown_sort_falls_back_to_the_default_instead_of_failing(room):
    interface_id, descriptor, page_row = _live(room)
    _entry(room, interface_id, title="AW26-001")

    assert _records(room, page_row, descriptor, sort="whatever")["sort"] == "reported_at_desc"


TITLE_SORTED = {"key": "list", "type": "record_list",
                "params": {"fields": [], "page_size": 5, "sort": "title_asc"}}


def test_a_declared_sort_decides_the_first_screen(room):
    """作者写了 sort: title_asc，首屏就得按标题——它曾经是个只写在纸上的参数。

    作者写这个参数的意思就是「这一页默认按标题编」，可归属代码只读网址：他写与不写
    页面长得一模一样，也不报错，等到有人问「为什么不是按标题」才发现。
    """

    interface_id, descriptor, page_row = _live(room, TITLE_SORTED)
    for title in ("BW26-002", "AW26-009", "CW26-001"):
        _entry(room, interface_id, title=title)

    records = _records(room, page_row, descriptor)

    assert records["sort"] == "title_asc"
    # 模板画「当前按什么排」要这个键，否则它不知道省掉 sort 参数等于按标题。
    assert records["sort_default"] == "title_asc"
    assert [row["values"]["title"] for row in records["rows"]] == [
        "AW26-009", "BW26-002", "CW26-001"]


def test_the_url_overrides_the_declared_sort(room):
    """声明只决定「网址没说时」，人点了别的排序，网址说了算。"""

    interface_id, descriptor, page_row = _live(room, TITLE_SORTED)
    _entry(room, interface_id, title="BW26-002")
    _entry(room, interface_id, title="AW26-009", seconds_ago=60)
    _entry(room, interface_id, title="CW26-001", seconds_ago=120)

    chosen = _records(room, page_row, descriptor, sort="reported_at_desc")

    assert chosen["sort"] == "reported_at_desc"
    assert chosen["sort_default"] == "title_asc"
    assert [row["values"]["title"] for row in chosen["rows"]] == [
        "BW26-002", "AW26-009", "CW26-001"]


def test_a_sort_name_no_list_can_do_is_refused_when_the_page_is_saved():
    """写错名字不给静默回落：保存那一刻就说清楚能写哪几个。"""

    descriptor = _descriptor({"key": "list", "type": "record_list",
                              "params": {"fields": [], "sort": "by_newest"}})

    problems = _problems(descriptor)

    assert any("sort" in text and "by_newest" in text and "title_asc" in text
               for text in problems), problems


def test_by_default_the_list_shows_everyone(room):
    interface_id, descriptor, page_row = _live(room)
    _entry(room, interface_id, title="我的")
    _entry(room, interface_id, title="同事的", who=DESIGN_REVIEWER)

    records = _records(room, page_row, descriptor)

    assert records["show_mine"] is False
    assert records["total"] == 2


def test_show_mine_keeps_only_my_own_and_narrows_the_total(room):
    interface_id, descriptor, page_row = _live(room)
    _entry(room, interface_id, title="我的")
    _entry(room, interface_id, title="同事的", who=DESIGN_REVIEWER)

    records = _records(room, page_row, descriptor, show_mine=1)

    assert records["show_mine"] is True
    assert records["total"] == 1
    assert [row["values"]["title"] for row in records["rows"]] == ["我的"]


def test_a_declared_default_narrows_the_first_screen(room):
    """作者在模块参数里写了「这页只看我提交的」，首屏就该只出本人。

    网址不带 show_mine 时读模块参数；参数要是死的，作者写的默认口径就没人生效。
    """
    interface_id, descriptor, page_row = _live(
        room, {"key": "list", "type": "record_list",
               "params": {"fields": [], "page_size": 5, "show_mine": True}})
    _entry(room, interface_id, title="我的")
    _entry(room, interface_id, title="同事的", who=DESIGN_REVIEWER)

    records = _records(room, page_row, descriptor)

    assert records["show_mine"] is True
    assert records["show_mine_default"] is True
    assert records["total"] == 1
    assert [row["values"]["title"] for row in records["rows"]] == ["我的"]


def test_the_url_beats_the_declared_default_both_ways(room):
    """开关要能来回切：网址写 0 就回到全部，写 1 再收回本人。"""
    interface_id, descriptor, page_row = _live(
        room, {"key": "list", "type": "record_list",
               "params": {"fields": [], "page_size": 5, "show_mine": True}})
    _entry(room, interface_id, title="我的")
    _entry(room, interface_id, title="同事的", who=DESIGN_REVIEWER)

    everyone = _records(room, page_row, descriptor, show_mine=0)
    again = _records(room, page_row, descriptor, show_mine=1)

    assert everyone["show_mine"] is False
    assert everyone["total"] == 2
    assert again["show_mine"] is True
    assert again["total"] == 1


# --------------------------------------------------------------------------- #
# 点一行看详情
# --------------------------------------------------------------------------- #


def test_a_record_id_opens_that_one_row(room):
    interface_id, descriptor, page_row = _live(room, LIST, DETAIL)
    wanted = _entry(room, interface_id, title="AW26-001", evidence="SY-2410")
    _entry(room, interface_id, title="AW26-002")

    records = _records(room, page_row, descriptor, record=wanted)

    assert records["detail"]["entry_id"] == str(wanted)
    assert records["detail"]["values"]["title"] == "AW26-001"
    assert records["detail"]["values"]["evidence"] == "SY-2410"


def test_a_record_id_that_is_not_this_pages_leaves_the_detail_empty(room):
    interface_id, descriptor, page_row = _live(room, LIST, DETAIL)
    other, _, _ = _live(room)
    stranger = _entry(room, other, title="别人那一页的记录")

    records = _records(room, page_row, descriptor, record=stranger)

    assert records["detail"] is None


def test_nonsense_in_the_record_parameter_does_not_break_the_page(room):
    interface_id, descriptor, page_row = _live(room, LIST, DETAIL)
    _entry(room, interface_id, title="AW26-001")

    records = _records(room, page_row, descriptor, record="not-a-uuid")

    assert records["detail"] is None
    assert records["total"] == 1


def test_without_a_record_detail_module_no_detail_is_looked_up(room):
    interface_id, descriptor, page_row = _live(room, LIST)
    wanted = _entry(room, interface_id, title="AW26-001")

    assert _records(room, page_row, descriptor, record=wanted)["detail"] is None


# --------------------------------------------------------------------------- #
# 三条链接 helper：点详情、翻页时把当前的筛选带上
# --------------------------------------------------------------------------- #


def _with_state(records: dict | None, path: str = "/departments/design/abc"):
    state = render._RenderState(
        descriptor={}, values={}, aggregates={}, mode="readonly",
        fields_by_key={}, key_by_standard={}, status_words=(), seen_fields={},
        records=records,
        request=types.SimpleNamespace(url=types.SimpleNamespace(path=path)))
    return render._STATE.set(state)


def test_detail_and_paging_links_keep_the_filters_a_reader_chose():
    records = {"page": 2, "sort": "title_asc", "show_mine": True}
    token = _with_state(records)
    try:
        assert render.record_href("abc") == (
            "/departments/design/abc?sort=title_asc&show_mine=1&page=2&record=abc")
        assert render.records_page_href(3) == (
            "/departments/design/abc?sort=title_asc&show_mine=1&page=3")
        # 回到第 1 页要把 page 去掉，不然地址写着第 1 页、看着像第 2 页。
        assert render.records_page_href(1) == (
            "/departments/design/abc?sort=title_asc&show_mine=1")
    finally:
        render._STATE.reset(token)


def test_on_the_first_page_with_default_filters_the_link_is_the_bare_page():
    token = _with_state({"page": 1, "sort": "reported_at_desc", "show_mine": False})
    try:
        assert render.records_page_href(1) == "/departments/design/abc"
        assert render.record_href("abc") == "/departments/design/abc?record=abc"
    finally:
        render._STATE.reset(token)


def test_links_leave_out_the_sort_the_page_declares_anyway():
    """页面本来就按标题排时，地址里不必再写一遍 sort；切到别的排序才要显式写。"""

    token = _with_state({"page": 1, "sort": "title_asc", "sort_default": "title_asc",
                         "show_mine": False})
    try:
        assert render.records_page_href(2) == "/departments/design/abc?page=2"
        assert render.record_href("abc") == "/departments/design/abc?record=abc"
    finally:
        render._STATE.reset(token)

    token = _with_state({"page": 1, "sort": "reported_at_desc",
                         "sort_default": "title_asc", "show_mine": False})
    try:
        assert render.records_page_href(2) == (
            "/departments/design/abc?sort=reported_at_desc&page=2")
        assert render.record_href("abc") == (
            "/departments/design/abc?sort=reported_at_desc&record=abc")
    finally:
        render._STATE.reset(token)


def test_the_switch_link_flips_the_declared_default_too():
    """默认只看本人的页面上，「看全部」这条链接必须明写 0——省掉参数就回到本人。"""
    token = _with_state({"page": 1, "sort": "reported_at_desc",
                         "show_mine": True, "show_mine_default": True})
    try:
        assert render.records_mine_href() == "/departments/design/abc?show_mine=0"
    finally:
        render._STATE.reset(token)

    # 反过来切回「只看我提交的」时，参数省掉就是默认口径，地址不必多写一个 1。
    token = _with_state({"page": 1, "sort": "reported_at_desc",
                         "show_mine": False, "show_mine_default": True})
    try:
        assert render.records_mine_href() == "/departments/design/abc"
    finally:
        render._STATE.reset(token)


def test_without_a_records_context_the_links_are_empty_not_broken():
    """预览与只读视角没有整页请求：模板拿到空串，画成纯文字即可。"""
    token = _with_state(None)
    try:
        assert render.page_records() is None
        assert render.record_href("abc") == ""
        assert render.records_page_href(2) == ""
    finally:
        render._STATE.reset(token)
    assert render.page_records() is None


def test_the_three_helpers_arrive_as_jinja_globals():
    """模板上下文只许五个键（契约 §6），所以这几条必须走 globals。"""
    for name in ("page_records", "record_href", "records_page_href", "display_time"):
        assert name in render._ENV.globals, name


# --------------------------------------------------------------------------- #
# 描述符这一侧：写错字段 key、写两条详情
# --------------------------------------------------------------------------- #


def _problems(descriptor: dict) -> list[str]:
    return validate_descriptor(descriptor)


def test_a_field_key_this_page_does_not_have_is_refused():
    descriptor = _descriptor({"key": "list", "type": "record_list",
                              "params": {"fields": ["nope"]}})
    problems = _problems(descriptor)
    assert any("FIELD_UNKNOWN" in text and "nope" in text for text in problems), problems


def test_fields_must_be_a_list_of_keys():
    descriptor = _descriptor({"key": "list", "type": "record_list",
                              "params": {"fields": "title"}})
    problems = _problems(descriptor)
    assert any("DATA_RULE_VIOLATION" in text and "fields" in text for text in problems), problems


def test_a_page_can_carry_only_one_record_detail():
    descriptor = _descriptor(LIST, DETAIL, DETAIL)
    problems = _problems(descriptor)
    assert any("记录详情" in text for text in problems), problems


def test_a_valid_pair_of_record_modules_passes():
    assert _problems(_descriptor(LIST, DETAIL)) == []
