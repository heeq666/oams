"""记录列表的搜索、筛选与行上动作：字段只认声明过的，地址只回本站。

三件事最容易出错，每件都写成用例：

1. **白名单**：筛选用 `?f_<字段 key>=<值>`，字段名来自地址，所以只有这一页声明过、
   且模块 `filter` 里点名的字段才能进 SQL（列名写死、字段 key 走参数）。写错一个
   在保存时就报错，地址里塞别的当没写。
2. **只搜标题**：`?q=` 只对标题做 ILIKE，不碰说明或备注——人找的是「哪一条」。
3. **动作回原地**：行上按钮跳到 transition 时带着 `?next=`，成功失败都回原来那一屏
   （子页、页码、搜索词都在）；但 `next` 是请求给的，只收本站 `/departments/`。
"""

from __future__ import annotations

import json
import re
import types
import urllib.parse

import pytest

import oams.api  # noqa: F401  (先导 api：web 与 api 互相 import，单独 import web 会成环)
from oams import render, web
from oams.config import settings
from oams.descriptor import entry_actions, validate_descriptor
from test_entry_actions import _ACTION_TOKEN
from test_record_modules import _descriptor, _entry, _live, _records
from test_review_preview import _a_live_page, _seed_entry
from test_review_stages import DESIGN_AUTHOR, room  # noqa: F401

pytestmark = pytest.mark.db

#: 能筛「状态」、能搜标题的一页：恰好是负责人定的那三个参数。
FILTERED = {"key": "list", "type": "record_list",
            "params": {"fields": [], "page_size": 5,
                       "filter": ["state_word"], "search": True}}

ACTIONS = [
    {"key": "approve", "label": "通过", "from": ["进行中"], "to": "已完成"},
    {"key": "reject", "label": "驳回", "from": ["进行中"], "to": "被驳回", "note": True},
]


def _actions_descriptor() -> dict:
    # 一页「有动作、但自己没有记录清单」：外壳那块记录区还在，动作按钮也在那儿。
    wanted = _descriptor({"key": "fill", "type": "progress_row"})
    wanted["status_map"]["被驳回"] = "blocked"
    wanted["fields"][1]["options"] = ["进行中", "已完成", "被驳回"]
    wanted["actions"] = json.loads(json.dumps(ACTIONS))
    return wanted


def _with_state(records: dict, *, path: str = "/departments/design/abc",
                query: str = "", tab: str | None = None):
    """造一个渲染状态：链接 helper 只看 records 与 request.url，不查库。"""
    url = types.SimpleNamespace(path=path, query=query)
    request = types.SimpleNamespace(
        url=url, query_params=({"tab": tab} if tab else {}))
    state = render._RenderState(
        descriptor={}, values={}, aggregates={}, mode="readonly",
        fields_by_key={}, key_by_standard={}, status_words=(), seen_fields={},
        records=records, request=request)
    return render._STATE.set(state)


# --------------------------------------------------------------------------- #
# 筛选：值从库里来，字段名从声明来
# --------------------------------------------------------------------------- #


def test_the_filter_bar_offers_the_values_that_are_actually_there(room):
    interface_id, descriptor, page_row = _live(room, FILTERED)
    _entry(room, interface_id, title="AW26-001", word="进行中")
    _entry(room, interface_id, title="AW26-002", word="已完成")

    records = _records(room, page_row, descriptor)

    assert [field["key"] for field in records["filter_fields"]] == ["state_word"]
    field = records["filter_fields"][0]
    assert field["label"] == "状态"
    # 库里出现过的两个值，都列出来；没有选中任何一个时 selected 全是假。
    assert {option["value"] for option in field["options"]} == {"进行中", "已完成"}
    assert not any(option["selected"] for option in field["options"])
    assert field["value"] == ""


def test_filtering_narrows_the_rows_and_the_count(room):
    interface_id, descriptor, page_row = _live(room, FILTERED)
    _entry(room, interface_id, title="AW26-001", word="进行中")
    _entry(room, interface_id, title="AW26-002", word="已完成")

    records = _records(room, page_row, descriptor, **{"f_state_word": "进行中"})

    assert records["total"] == 1
    assert [row["values"]["title"] for row in records["rows"]] == ["AW26-001"]
    # 当前值回给模板（下拉要停在那一档），选项里那一档打上 selected。
    assert records["filters"] == {"state_word": "进行中"}
    field = records["filter_fields"][0]
    assert field["value"] == "进行中"
    assert [option["selected"] for option in field["options"]
            if option["value"] == "进行中"] == [True]


def test_a_filter_on_a_field_the_page_never_declared_is_ignored(room):
    """地址里的字段名是用户能改的：没声明过的当没写，不进 SQL、也不报错。"""
    interface_id, descriptor, page_row = _live(room, FILTERED)
    _entry(room, interface_id, title="AW26-001", word="进行中")
    _entry(room, interface_id, title="AW26-002", word="已完成")

    records = _records(room, page_row, descriptor, **{"f_owner": "张三"})

    assert records["total"] == 2
    assert records["filters"] == {}


def test_a_filter_naming_a_field_that_does_not_exist_is_refused_when_the_page_is_saved(room):
    """写错字段名在保存时就报：否则筛选条上那一栏永远是空的、也不报错。"""
    # 拷一份：_descriptor 只把 modules 原样挂上，改它会连累后面所有用例。
    descriptor = _descriptor(json.loads(json.dumps(FILTERED)))
    descriptor["modules"][0]["params"]["filter"] = ["owner"]

    problems = [str(problem) for problem in validate_descriptor(descriptor)]

    assert any("owner" in problem and "params.filter" in problem for problem in problems), problems


# --------------------------------------------------------------------------- #
# 搜索：只搜标题
# --------------------------------------------------------------------------- #


def test_the_search_box_only_looks_at_titles(room):
    interface_id, descriptor, page_row = _live(room, FILTERED)
    _entry(room, interface_id, title="AW26-001 采购", word="进行中")
    _entry(room, interface_id, title="AW26-002 报销", word="进行中")

    picked = _records(room, page_row, descriptor, q="AW26-001")

    assert picked["total"] == 1
    assert picked["q"] == "AW26-001"
    assert picked["rows"][0]["values"]["title"] == "AW26-001 采购"


def test_a_search_term_in_a_note_is_not_matched(room):
    interface_id, descriptor, page_row = _live(room, FILTERED)
    _seed_entry(room, interface_id,
                {"title": "AW26-001", "state_word": "进行中", "done_count": "1",
                 "evidence": "OA-2026-1112-07", "note_text": "加急件"})

    records = _records(room, page_row, descriptor, q="加急件")

    assert records["total"] == 0


def test_a_page_that_did_not_ask_for_search_ignores_the_term(room):
    plain = {"key": "list", "type": "record_list",
             "params": {"fields": [], "page_size": 5}}
    interface_id, descriptor, page_row = _live(room, plain)
    _entry(room, interface_id, title="AW26-001", word="进行中")

    records = _records(room, page_row, descriptor, q="AW26-001")

    assert records["total"] == 1
    assert records["q"] == ""


def test_the_wildcard_characters_in_a_search_term_are_characters(room):
    """搜「1%」不该变成「1 开头的都算」：LIKE 的通配符在搜索词里是普通字符。"""
    interface_id, descriptor, page_row = _live(room, FILTERED)
    _entry(room, interface_id, title="折扣 100% 已批", word="进行中")
    _entry(room, interface_id, title="AW26-001", word="进行中")

    assert _records(room, page_row, descriptor, q="1%")["total"] == 0
    # 下划线同理：它是「任意一个字符」，不转义的话 AW26_001 会搜到 AW26-001。
    assert _records(room, page_row, descriptor, q="AW26_001")["total"] == 0
    # 正常搜索照旧命中，别为了转义把搜索弄坏。
    assert _records(room, page_row, descriptor, q="折扣")["total"] == 1


# --------------------------------------------------------------------------- #
# 行上动作：只列这条记录现在真能做的
# --------------------------------------------------------------------------- #


def test_rows_offer_only_the_actions_this_record_can_take(room):
    descriptor = _actions_descriptor()
    descriptor["modules"] = [{**FILTERED, "params": {**FILTERED["params"], "action": True}}]
    interface_id = _a_live_page(room, descriptor=descriptor)
    page_row = room["conn"].execute(
        "SELECT * FROM oams.interfaces WHERE interface_id = %s", (interface_id,)).fetchone()
    descriptor["modules"][0]["params"]["action"] = True
    _entry(room, interface_id, title="还在进行中", word="进行中")
    _entry(room, interface_id, title="已经完成", word="已完成")

    records = _records(room, page_row, descriptor,
                       member_id=room["people"][DESIGN_AUTHOR])
    by_title = {row["values"]["title"]: row for row in records["rows"]}

    assert [action["key"] for action in by_title["还在进行中"]["actions"]] == ["approve", "reject"]
    assert by_title["已经完成"]["actions"] == []


def test_actions_stay_off_until_the_page_asks_for_them(room):
    interface_id, descriptor, page_row = _live(room, FILTERED)
    _entry(room, interface_id, title="还在进行中", word="进行中")

    records = _records(room, page_row, descriptor)

    assert records["rows"][0]["actions"] == []


# --------------------------------------------------------------------------- #
# 两条新 helper 与 ?next= 的安全边界
# --------------------------------------------------------------------------- #


def test_the_search_form_posts_back_to_this_page_and_keeps_the_tab():
    token = _with_state({"page": 2}, tab="fill")
    try:
        assert render.records_form_action() == "/departments/design/abc?tab=fill"
    finally:
        render._STATE.reset(token)
    token = _with_state({"page": 1})
    try:
        assert render.records_form_action() == "/departments/design/abc"
    finally:
        render._STATE.reset(token)


def test_the_action_link_carries_the_whole_current_address():
    records = {"page": 2, "q": "AW26", "filters": {"state_word": "进行中"},
               "action_base": "/departments/design/abc"}
    token = _with_state(records, query="tab=list&page=2&f_state_word=%E8%BF%9B")
    try:
        href = render.record_action_href("11111111-1111-1111-1111-111111111111")
    finally:
        render._STATE.reset(token)
    parts = urllib.parse.urlsplit(href)
    assert parts.path == "/departments/design/abc/entries/11111111-1111-1111-1111-111111111111/transition"
    assert urllib.parse.parse_qs(parts.query)["next"] == ["/departments/design/abc?tab=list&page=2&f_state_word=%E8%BF%9B"]


def test_paging_and_detail_links_keep_the_search_term_and_the_filters():
    token = _with_state({"page": 1, "q": "AW26", "filters": {"state_word": "进行中"}})
    try:
        assert render.records_page_href(2) == (
            "/departments/design/abc?q=AW26&f_state_word=%E8%BF%9B%E8%A1%8C%E4%B8%AD&page=2")
        assert render.record_href("abc") == (
            "/departments/design/abc?q=AW26&f_state_word=%E8%BF%9B%E8%A1%8C%E4%B8%AD&record=abc")
    finally:
        render._STATE.reset(token)


def _press(room, interface_id, entry_id, *, action, note="", next_url=None):
    token = _ACTION_TOKEN.search(
        room["client"]().get(f"/departments/{room['design']}/{interface_id}").text)
    assert token, "页面上没有动作表单"
    url = f"/departments/{room['design']}/{interface_id}/entries/{entry_id}/transition"
    if next_url is not None:
        url += "?" + urllib.parse.urlencode({"next": next_url})
    return room["client"]().post(
        url, data={"csrf": token.group(1), "action": action, "note": note},
        follow_redirects=False)


def _a_record(room):
    descriptor = _actions_descriptor()
    interface_id = _a_live_page(room, descriptor=descriptor)
    _seed_entry(room, interface_id, {"title": "王小明 事假", "state_word": "进行中",
                                     "done_count": "1", "evidence": "OA-2026-1112-07"})
    entry = room["conn"].execute(
        """SELECT entry_id FROM oams.interface_entries
            WHERE interface_id = %s ORDER BY reported_at DESC LIMIT 1""",
        (interface_id,)).fetchone()
    return interface_id, entry["entry_id"]


def test_after_acting_the_person_lands_back_on_the_page_they_left(room):
    interface_id, entry_id = _a_record(room)
    here = f"/departments/{room['design']}/{interface_id}?tab=list&page=2"

    pressed = _press(room, interface_id, entry_id, action="approve", next_url=here)

    assert pressed.status_code == 303
    location = urllib.parse.urlsplit(pressed.headers["location"])
    assert location.path == f"/departments/{room['design']}/{interface_id}"
    query = urllib.parse.parse_qs(location.query)
    assert query["tab"] == ["list"] and query["page"] == ["2"]
    assert query["saved"] == ["transitioned"]


def test_a_refused_action_also_lands_back_where_the_person_stood(room):
    interface_id, entry_id = _a_record(room)
    here = f"/departments/{room['design']}/{interface_id}?tab=list&page=2"

    # 这条记录现在是「进行中」，驳回要填理由：留空就被拒——人还在原来那一屏看原因。
    pressed = _press(room, interface_id, entry_id, action="reject", note="", next_url=here)

    assert pressed.status_code == 303
    query = urllib.parse.parse_qs(urllib.parse.urlsplit(pressed.headers["location"]).query)
    assert query["tab"] == ["list"] and query["page"] == ["2"]
    assert query["error"]


@pytest.mark.parametrize("outside", [
    "https://example.invalid/phish",
    "//example.invalid/phish",
    "/board?next=/departments/design/x",
])
def test_a_next_that_leads_away_from_the_departments_pages_is_ignored(room, outside):
    interface_id, entry_id = _a_record(room)

    pressed = _press(room, interface_id, entry_id, action="approve", next_url=outside)

    assert pressed.status_code == 303
    location = pressed.headers["location"]
    assert location.startswith(f"/departments/{room['design']}/{interface_id}?")
    assert "saved=transitioned" in location


def test_the_rows_carry_a_token_the_transition_route_accepts(room):
    """记录数据里的令牌必须是 transition 认的那一张：绑错用途字符串就点不动。"""
    descriptor = _actions_descriptor()
    descriptor["modules"] = [json.loads(json.dumps({**FILTERED, "params": {
        **FILTERED["params"], "action": True}}))]
    interface_id = _a_live_page(room, descriptor=descriptor)
    page_row = room["conn"].execute(
        "SELECT * FROM oams.interfaces WHERE interface_id = %s", (interface_id,)).fetchone()
    entry_id = _entry(room, interface_id, title="等批的", word="进行中")

    client = room["client"]()
    url = f"/departments/{room['design']}/{interface_id}"
    session = client.cookies[settings.web_session_cookie]
    request = types.SimpleNamespace(query_params={},
                                    cookies={settings.web_session_cookie: session})
    records = web._records_context(
        room["conn"], request=request, page=page_row, descriptor=descriptor,
        member_id=room["people"][DESIGN_AUTHOR])
    token = records["action_csrf"]
    assert token

    # 真按一次：对得上才会 303 到「已改」。
    pressed = client.post(f"{url}/entries/{entry_id}/transition",
                          data={"csrf": token, "action": "approve", "note": ""},
                          follow_redirects=False)
    assert pressed.status_code == 303, pressed.text
    assert "saved=transitioned" in pressed.headers["location"]

    # 换一张别的用途的令牌（同一会话签出来的）必须被拒：绑错用途就等于没绑。
    wrong = web._form_token(request, web.ENTRY_FILE_PURPOSE)
    refused = client.post(f"{url}/entries/{entry_id}/transition",
                          data={"csrf": wrong, "action": "approve", "note": ""},
                          follow_redirects=False)
    assert refused.status_code in (400, 403), refused.text


def test_the_shell_and_the_record_list_agree_on_which_actions_apply(room):
    """同一条记录，外壳的按钮和清单里的按钮必须是同一套：

    - 记录里留着部门自己的状态词（`处理中`）、标准态是 `in_progress`；
    - 页面的动作声明写的是部门词（`from: 处理中`）。
    外壳若去反查标准态的显示名（`进行中`），这一条就一个按钮都不给——同一张单在
    两处显示不同按钮，用户会以为「系统说不让点」。
    """
    descriptor = _descriptor({"key": "fill", "type": "progress_row"})
    descriptor = json.loads(json.dumps(descriptor))
    descriptor["status_map"].update({"处理中": "in_progress", "已完成": "done"})
    descriptor["actions"] = [{"key": "accept", "label": "接单", "from": ["处理中"], "to": "已完成"}]
    interface_id = _a_live_page(room, descriptor=descriptor)
    entry_id = _entry(room, interface_id, title="等接的单", word="处理中")

    html = room["client"]().get(
        f"/departments/{room['design']}/{interface_id}").text
    shell_keys = re.findall(r'name="action" value="([a-z_]+)"', html)

    entry = room["conn"].execute(
        "SELECT * FROM oams.interface_entries WHERE entry_id = %s", (entry_id,)).fetchone()
    module_keys = [action["key"] for action in
                   web._row_actions(descriptor, entry, entry_actions(descriptor))]

    assert module_keys == ["accept"]
    assert shell_keys == module_keys


# --------------------------------------------------------------------------- #
# 外壳那一块记录区：这一页自己画了清单就不重复
# --------------------------------------------------------------------------- #


def _seeded_actions_page(room, modules: list[dict]):
    descriptor = _actions_descriptor()
    descriptor["modules"] = json.loads(json.dumps(modules))
    interface_id = _a_live_page(room, descriptor=descriptor)
    _seed_entry(room, interface_id, {"title": "王小明 事假", "state_word": "进行中",
                                     "done_count": "1", "evidence": "OA-2026-1112-07"})
    return interface_id


def test_a_page_with_its_own_record_list_does_not_also_get_the_shell_list(room):
    """同一屏两套动作按钮，人不知道点哪一套：有清单就不画外壳那块记录区。"""
    interface_id = _seeded_actions_page(room, [FILTERED])

    html = room["client"]().get(f"/departments/{room['design']}/{interface_id}").text

    assert "处理这条" not in html


def test_a_page_with_only_a_record_detail_keeps_the_shell_list(room):
    """详情块单独一页时，外壳那份记录区不能收：那是用户挑一条看详情的唯一入口。"""
    interface_id = _seeded_actions_page(
        room, [{"key": "detail", "type": "record_detail", "params": {}}])

    html = room["client"]().get(f"/departments/{room['design']}/{interface_id}").text

    assert "最近汇报记录" in html


def test_a_page_without_a_record_list_keeps_the_shell_list_and_comes_back_here(room):
    interface_id = _seeded_actions_page(room, [{"key": "fill", "type": "progress_row"}])
    here = f"/departments/{room['design']}/{interface_id}?page=3"

    html = room["client"]().get(here).text

    assert "处理这条" in html
    # 外壳那套按钮也带 next=：做完回原地，别只给记录模块做。
    assert "transition?next=" in html
    assert urllib.parse.quote(here, safe="") in html
