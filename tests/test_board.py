"""看板：按状态把这一页的记录分列（2026-11-20，注册表第 28 个键）。

三件事各自写成用例：

1. **分列口径**：列＝状态字段的 `status_map` 声明顺序（或选项字段的 `options` 顺序），
   **没有记录的列也要出**——不出空列，读的人会以为那个状态不存在；值不在列里、或没
   填的记录落在尾部「其他 / 未填写」，这两个桶有记录才出。
2. **数据同源**：看板与记录列表用同一处取数（本页生效版、同一条行级策略），不许另
   写一条查询——两处各写一套，同一条记录会在清单里看得到、在看板上消失。
3. **发布期拦错**：`group_by` 写错名字、指向文本字段、选项字段还没写 options，作者
   在页面上只看得到「卡片挤进一列」，所以要在保存时就报出来。
"""

from __future__ import annotations

import json
import types

import pytest

import oams.api  # noqa: F401  (先导 api：web 与 api 互相 import，单独 import web 会成环)
from oams import render, web
from oams.descriptor import validate_descriptor
from oams.modules import MODULE_REGISTRY
from oams.render import has_entry_modules
from test_record_modules import _descriptor, _records
from test_review_preview import _a_live_page, METRIC_DESCRIPTOR
from test_review_stages import DESIGN_AUTHOR, room  # noqa: F401

pytestmark = pytest.mark.db

#: 三列的状态词：待处理 / 进行中 / 已完成（METRIC_DESCRIPTOR 那两列再加一列）。
THREE_STATES = {"待处理": "planned", "进行中": "in_progress", "已完成": "done"}

#: 一个不是状态字段的选项字段：用来验「枚举按 options 顺序分列」。
PRIORITY = {"key": "priority", "label": "优先级", "type": "enum", "map_to": "display_only",
            "aggregatable": False, "example": "高", "options": ["高", "中"]}


def _board(*, group_by: str | None = "state_word", fields: list[str] | None = None) -> dict:
    params: dict = {}
    if group_by is not None:
        params["group_by"] = group_by
    if fields is not None:
        params["fields"] = fields
    return {"key": "board", "type": "board", "params": params}


def _three_states(descriptor: dict, *, extra_fields: list[dict] | None = None) -> dict:
    wanted = json.loads(json.dumps(descriptor))
    wanted["status_map"] = dict(THREE_STATES)
    for field in wanted["fields"]:
        if field.get("map_to") == "status":
            field["options"] = list(THREE_STATES)
    wanted["fields"] = list(wanted["fields"]) + [json.loads(json.dumps(f))
                                                 for f in (extra_fields or [])]
    return wanted


def _live(room, *modules, extra_fields=None):
    """真链路造一版上线页，再把状态词扩成三列（返回页面行）。"""
    descriptor = _three_states(_descriptor(*modules), extra_fields=extra_fields)
    interface_id = _a_live_page(room, descriptor=descriptor)
    page = room["conn"].execute(
        "SELECT * FROM oams.interfaces WHERE interface_id = %s", (interface_id,)).fetchone()
    return interface_id, page["descriptor"], page


def _put(room, interface_id, *, title, word=None, extra=None, seconds_ago=0,
         standard="in_progress", blocked_reason=None):
    """插一条记录：状态词与其它字段都走 extra，和页面提交落下来的形状一致。"""
    payload: dict = dict(extra or {})
    if word is not None:
        payload["state_word"] = word
    return room["conn"].execute(
        """INSERT INTO oams.interface_entries
                 (interface_id, title, status, blocked_reason, extra, reported_by,
                  submitted_via, entry_mode, reported_at)
           VALUES (%s, %s, %s, %s, %s, %s, 'human', 'live',
                   now() - make_interval(secs => %s))
        RETURNING entry_id""",
        (interface_id, title, standard, blocked_reason, json.dumps(payload),
         room["people"][DESIGN_AUTHOR], seconds_ago)).fetchone()["entry_id"]


# --------------------------------------------------------------------------- #
# 注册口径
# --------------------------------------------------------------------------- #


def test_the_board_is_a_display_module_that_reads_records():
    spec = MODULE_REGISTRY["board"]
    assert spec.layer == "display"
    assert spec.aggregatable is None  # 不进公司汇总，也不被只读视角剔除
    descriptor = _descriptor(_board())
    assert has_entry_modules(descriptor) is False  # 它不产生字段值，不进录入块


# --------------------------------------------------------------------------- #
# 发布期：列指错了要在保存时就说
# --------------------------------------------------------------------------- #


def _problems(descriptor: dict) -> list:
    return validate_descriptor(descriptor)


def test_a_board_without_group_by_is_refused():
    problems = _problems(_descriptor(_board(group_by=None)))
    assert any("看板要指定按哪个字段分列" in str(problem) for problem in problems), problems


def test_a_board_grouping_by_a_field_that_does_not_exist_is_refused():
    problems = _problems(_descriptor(_board(group_by="owner")))
    assert any("这一页没有字段 'owner'" in str(problem) for problem in problems), problems


def test_a_board_grouping_by_a_text_field_is_refused():
    problems = _problems(_descriptor(_board(group_by="title")))
    assert any("不是这种字段，写不出列" in str(problem)
               or "不是这种字段" in str(problem) for problem in problems), problems


def test_a_board_grouping_by_an_enum_without_options_is_refused():
    descriptor = _three_states(_descriptor(_board(group_by="priority")),
                               extra_fields=[PRIORITY])
    for field in descriptor["fields"]:
        if field["key"] == "priority":
            field.pop("options", None)
    problems = _problems(descriptor)
    assert any("还没有选项，看板分不出列" in str(problem) for problem in problems), problems


def test_card_fields_naming_a_field_that_does_not_exist_is_refused():
    problems = _problems(_descriptor(_board(fields=["owner"])))
    assert any("这一页没有字段 'owner'" in str(problem) for problem in problems), problems


# --------------------------------------------------------------------------- #
# 分列：声明顺序、空列也出、装不下的落「其他 / 未填写」
# --------------------------------------------------------------------------- #


def test_the_board_splits_records_into_the_declared_columns(room):
    interface_id, descriptor, page = _live(room, _board())
    _put(room, interface_id, title="AW26-001", word="待处理", seconds_ago=300)
    _put(room, interface_id, title="AW26-002", word="待处理", seconds_ago=200)
    _put(room, interface_id, title="AW26-003", word="进行中", seconds_ago=100)

    board = _records(room, page, descriptor)["board"]

    assert [column["key"] for column in board["columns"]] == ["待处理", "进行中", "已完成"]
    assert [column["count"] for column in board["columns"]] == [2, 1, 0]
    # 卡片按上报时间倒序：新的在前。
    assert [card["title"] for card in board["columns"][0]["cards"]] == ["AW26-002", "AW26-001"]
    # 没有记录的列也要在，卡片是空的。
    assert board["columns"][2]["cards"] == []


def test_a_record_whose_word_is_not_declared_falls_into_other(room):
    interface_id, descriptor, page = _live(room, _board())
    _put(room, interface_id, title="AW26-001", word="待处理")
    _put(room, interface_id, title="AW26-900", word="没人定义的状态")

    board = _records(room, page, descriptor)["board"]

    keys = [column["key"] for column in board["columns"]]
    assert keys == ["待处理", "进行中", "已完成", "其他"]
    assert board["columns"][-1]["count"] == 1
    assert [card["title"] for card in board["columns"][-1]["cards"]] == ["AW26-900"]


def test_a_record_without_a_word_but_with_a_known_state_still_lands_in_its_column(room):
    """没留部门词、但标准态能反查：落进对应那一列，与列表上念出来的状态一致。"""
    interface_id, descriptor, page = _live(room, _board())
    _put(room, interface_id, title="AW26-001", word="待处理")
    _put(room, interface_id, title="AW26-002", word="")  # 标准态 in_progress

    board = _records(room, page, descriptor)["board"]

    assert [column["key"] for column in board["columns"]] == ["待处理", "进行中", "已完成"]
    assert board["columns"][1]["count"] == 1
    assert [card["title"] for card in board["columns"][1]["cards"]] == ["AW26-002"]


def test_a_record_whose_standard_state_is_not_mapped_falls_into_other(room):
    interface_id, descriptor, page = _live(room, _board())
    _put(room, interface_id, title="AW26-001", word="", standard="blocked",
         blocked_reason="缺件")

    board = _records(room, page, descriptor)["board"]

    assert board["columns"][-1]["key"] == "其他"
    assert board["columns"][-1]["count"] == 1


def test_an_enum_field_groups_by_its_options(room):
    interface_id, descriptor, page = _live(room, _board(group_by="priority"),
                                          extra_fields=[PRIORITY])
    _put(room, interface_id, title="AW26-001", word="待处理", extra={"priority": "高"})
    _put(room, interface_id, title="AW26-002", word="待处理", extra={"priority": "中"})
    _put(room, interface_id, title="AW26-003", word="待处理", extra={"priority": "低"})

    board = _records(room, page, descriptor)["board"]

    assert [column["key"] for column in board["columns"]] == ["高", "中", "其他"]
    assert [column["count"] for column in board["columns"]] == [1, 1, 1]


def test_a_record_without_the_field_falls_into_blank(room):
    interface_id, descriptor, page = _live(room, _board(group_by="priority"),
                                          extra_fields=[PRIORITY])
    _put(room, interface_id, title="AW26-001", word="待处理")

    board = _records(room, page, descriptor)["board"]

    assert [column["key"] for column in board["columns"]] == ["高", "中", "未填写"]
    assert board["columns"][-1]["count"] == 1


def test_a_page_without_records_does_not_invent_the_other_buckets(room):
    _interface_id, descriptor, page = _live(room, _board())

    board = _records(room, page, descriptor)["board"]

    assert [column["key"] for column in board["columns"]] == ["待处理", "进行中", "已完成"]
    assert all(column["count"] == 0 for column in board["columns"])


# --------------------------------------------------------------------------- #
# 数据同源：与记录列表同一批记录、同一处取数
# --------------------------------------------------------------------------- #


def test_the_board_and_the_list_read_the_same_records(room):
    interface_id, descriptor, page = _live(
        room, _board(), {"key": "list", "type": "record_list", "params": {}})
    _put(room, interface_id, title="AW26-001", word="待处理")
    _put(room, interface_id, title="AW26-002", word="进行中")

    records = _records(room, page, descriptor)

    listed = {row["values"]["title"] for row in records["rows"]}
    on_board = {card["title"] for column in records["board"]["columns"]
                for card in column["cards"]}
    assert listed == on_board == {"AW26-001", "AW26-002"}


def test_the_board_stops_at_the_limit_and_says_so(room, monkeypatch):
    monkeypatch.setattr(web, "BOARD_LIMIT", 2)
    interface_id, descriptor, page = _live(room, _board())
    for index in range(3):
        _put(room, interface_id, title=f"AW26-00{index}", word="待处理", seconds_ago=index * 10)

    board = _records(room, page, descriptor)["board"]

    assert board["shown"] == 2
    assert board["truncated"] is True
    assert board["limit"] == 2
    assert sum(column["count"] for column in board["columns"]) == 2


def test_card_values_are_the_display_text_of_the_named_fields(room):
    money = {"key": "amount", "label": "金额", "type": "money", "map_to": "display_only",
             "aggregatable": False, "example": "1200.00", "params": {"currency": "CNY"}}
    interface_id, descriptor, page = _live(room, _board(fields=["amount"]),
                                          extra_fields=[money])
    _put(room, interface_id, title="AW26-001", word="待处理", extra={"amount": "1200.5"})

    board = _records(room, page, descriptor)["board"]

    card = board["columns"][0]["cards"][0]
    assert card["values"] == {"amount": "¥1,200.50"}
    # 卡片上要显示的字段顺序与中文标签跟着数据给，模板拿不到字段表。
    assert board["fields"] == [{"key": "amount", "label": "金额"}]
    # 上报时间已经排成北京时间的样子，模板不必再排一次。
    assert len(card["reported_at"]) > 0 and "UTC" not in card["reported_at"]


# --------------------------------------------------------------------------- #
# 渲染助手：卡片点开详情的那条地址
# --------------------------------------------------------------------------- #


def _board_state(records: dict, *, path: str = "/departments/design/abc") -> dict | None:
    """造一个渲染状态：`board_state()` 只看 records 与 request.url，不查库。"""
    request = types.SimpleNamespace(url=types.SimpleNamespace(path=path, query=""),
                                    query_params={})
    state = render._RenderState(
        descriptor={}, values={}, aggregates={}, mode="readonly",
        fields_by_key={}, key_by_standard={}, status_words=(), seen_fields={},
        records=records, request=request)
    render._STATE.set(state)
    try:
        return render.board_state()
    finally:
        render._STATE.set(None)


def test_board_state_gives_every_card_its_own_detail_link():
    records = {"board": {"columns": [
        {"key": "待处理", "label": "待处理", "count": 1, "cards": [
            {"entry_id": "11111111-1111-1111-1111-111111111111",
             "title": "AW26-001", "reported_at": "11-20 10:00", "values": {}}]}],
        "fields": [], "shown": 1, "limit": 200, "truncated": False}}

    board = _board_state(records)

    href = board["columns"][0]["cards"][0]["href"]
    assert href.startswith("/departments/design/abc?record=11111111-1111-1111-1111-111111111111")


def test_a_page_without_a_board_has_no_board_state():
    render._STATE.set(render._RenderState(
        descriptor={}, values={}, aggregates={}, mode="readonly",
        fields_by_key={}, key_by_standard={}, status_words=(), seen_fields={},
        records={"rows": [], "total": 0}))
    try:
        assert render.board_state() is None
    finally:
        render._STATE.set(None)
