"""条件提醒（`notice_rule`，2026-11-21，注册表第 29 个键）。

三件事各写成用例：

1. **算得对**：按字段比（数字 / 金额 / 日期）或按小时算（上报多久没动），可再限定
   某几个状态词；条数、文字里的 `{count}`、名单前几条都要对得上。
2. **与列表同源**：取数走 `record_list` 那一处（同一个当前子页、同一套行级策略、
   同一个「只看本人」）——两处各查一次就会出现「提示说有 3 条、点进去只看到 1 条」。
3. **发布期拦错**：两个算法都没写 / 都写了、字段写错名字或类型不对、文字里没有
   `{count}`、状态词不存在——这些在页面上都不报错（只是永远 0 条或不出现），
   所以必须在保存时就说。
"""

from __future__ import annotations

import json
import types

import pytest

import oams.api  # noqa: F401  (先导 api：web 与 api 互相 import，单独 import web 会成环)
from oams import render, web
from oams.descriptor import validate_descriptor
from oams.modules import MODULE_REGISTRY
from oams.render import has_entry_modules, render_preview
from test_record_modules import _descriptor, _records
from test_review_preview import _a_live_page
from test_review_stages import DESIGN_AUTHOR, DESIGN_REVIEWER, room  # noqa: F401

pytestmark = pytest.mark.db

#: 报修那一套词：待接单 / 处理中 / 已完成。
WAITING = {"待接单": "planned", "处理中": "in_progress", "已完成": "done"}

LIST = {"key": "list", "type": "record_list", "params": {"fields": [], "page_size": 20}}
LIST_MINE = {"key": "list", "type": "record_list", "params": {"fields": [], "show_mine": True}}

AMOUNT = {"key": "amount", "label": "金额", "type": "money", "map_to": "display_only",
          "aggregatable": False, "example": "1200.50"}
LEFT = {"key": "left_days", "label": "剩余天数", "type": "number", "map_to": "display_only",
        "aggregatable": False, "example": "3"}
DUE = {"key": "due_day", "label": "应办日", "type": "date", "map_to": "planned_at",
       "aggregatable": False, "example": "2026-11-01"}


def _notice(*, field=None, age_hours=None, op=None, value=None, status_in=None,
            text="{count} 张单超过 24 小时没接", tone=None, limit=None, key="notice") -> dict:
    params: dict = {"text": text}
    if field is not None:
        params["field"] = field
    if age_hours is not None:
        params["age_hours"] = age_hours
    if op is not None:
        params["op"] = op
    if value is not None:
        params["value"] = value
    if status_in is not None:
        params["status_in"] = status_in
    if tone is not None:
        params["tone"] = tone
    if limit is not None:
        params["limit"] = limit
    return {"key": key, "type": "notice_rule", "params": params}


def _with_waiting(*modules, extra_fields=None) -> dict:
    wanted = _descriptor(*modules, fields=extra_fields and None)
    wanted["status_map"] = dict(WAITING)
    for field in wanted["fields"]:
        if field.get("map_to") == "status":
            field["options"] = list(WAITING)
    if extra_fields:
        wanted["fields"] = list(wanted["fields"]) + [json.loads(json.dumps(f))
                                                     for f in extra_fields]
    return wanted


def _live(room, *modules, extra_fields=None):
    descriptor = _with_waiting(*modules, extra_fields=extra_fields)
    interface_id = _a_live_page(room, descriptor=descriptor)
    row = room["conn"].execute(
        "SELECT * FROM oams.interfaces WHERE interface_id = %s", (interface_id,)).fetchone()
    return interface_id, row["descriptor"], row


def _put(room, interface_id, *, title, word="待接单", standard="planned", extra=None,
         seconds_ago=0, who=DESIGN_AUTHOR):
    payload = dict(extra or {})
    if word is not None:
        payload["state_word"] = word
    return room["conn"].execute(
        """INSERT INTO oams.interface_entries
                 (interface_id, title, status, extra, reported_by, submitted_via,
                  entry_mode, reported_at)
           VALUES (%s, %s, %s, %s, %s, 'human', 'live',
                   now() - make_interval(secs => %s))
        RETURNING entry_id""",
        (interface_id, title, standard, json.dumps(payload),
         room["people"][who], seconds_ago)).fetchone()["entry_id"]


def _problems(descriptor: dict) -> list:
    return validate_descriptor(descriptor)


# --------------------------------------------------------------------------- #
# 注册口径
# --------------------------------------------------------------------------- #


def test_the_notice_is_a_display_module_that_reads_records():
    spec = MODULE_REGISTRY["notice_rule"]
    assert spec.layer == "display"
    assert spec.aggregatable is None  # 不进公司汇总，也不被只读视角剔除
    assert has_entry_modules(_descriptor(_notice(age_hours=24))) is False


# --------------------------------------------------------------------------- #
# 发布期：这些错在页面上都不报错，只能保存时拦
# --------------------------------------------------------------------------- #


def test_a_notice_without_any_rule_is_refused():
    problems = _problems(_descriptor(_notice()))
    assert any("条件提醒要指定怎么算" in str(problem) for problem in problems), problems


def test_a_notice_with_both_rules_is_refused():
    problems = _problems(_descriptor(_notice(field="done_count", age_hours=24,
                                             op="gt", value=0)))
    assert any("只能选一种算法" in str(problem) for problem in problems), problems


def test_a_notice_on_a_field_that_does_not_exist_is_refused():
    problems = _problems(_descriptor(_notice(field="owner", op="gt", value=0)))
    assert any("这一页没有字段 'owner'" in str(problem) for problem in problems), problems


def test_a_notice_on_a_text_field_is_refused():
    problems = _problems(_descriptor(_notice(field="title", op="gt", value=0)))
    assert any("只按数字、金额或日期字段算" in str(problem) for problem in problems), problems


def test_a_notice_on_a_field_without_op_or_value_is_refused():
    problems = _problems(_descriptor(_notice(field="done_count")))
    text = " ".join(str(problem) for problem in problems)
    assert "用 field 时要写 op" in text, problems
    assert "用 field 时要写 value" in text, problems


def test_a_notice_text_without_count_is_refused():
    problems = _problems(_descriptor(_notice(age_hours=24, text="有几张单该处理了")))
    assert any("要用 {count} 写条数" in str(problem) for problem in problems), problems


def test_unknown_tone_is_refused_by_the_declaration():
    problems = _problems(_descriptor(_notice(age_hours=24, tone="danger")))
    assert any("只能写" in str(problem) and "warn" in str(problem) for problem in problems), problems


def test_a_negative_age_is_refused_by_the_declaration():
    problems = _problems(_descriptor(_notice(age_hours=-3)))
    assert any("至少 0" in str(problem) for problem in problems), problems


def test_a_status_word_that_this_page_does_not_declare_is_refused():
    problems = _problems(_descriptor(_notice(age_hours=24, status_in=["没人用的词"])))
    assert any("不是这一页的状态词" in str(problem) for problem in problems), problems


def test_a_limit_over_the_declared_maximum_is_refused():
    problems = _problems(_descriptor(_notice(age_hours=24, limit=11)))
    assert any("最多 10" in str(problem) for problem in problems), problems


# --------------------------------------------------------------------------- #
# 算得对：按小时、按字段、状态词、条数与名单
# --------------------------------------------------------------------------- #


def test_three_records_over_24_hours_are_counted_and_listed(room):
    interface_id, descriptor, page = _live(room, LIST, _notice(age_hours=24))
    _put(room, interface_id, title="签字笔没到", seconds_ago=30 * 3600)
    _put(room, interface_id, title="打印机卡纸", seconds_ago=26 * 3600)
    _put(room, interface_id, title="刚报的", seconds_ago=1 * 3600)

    notices = _records(room, page, descriptor)["notices"]

    assert len(notices) == 1
    assert notices[0]["count"] == 2
    assert notices[0]["text"] == "2 张单超过 24 小时没接"
    assert [item["title"] for item in notices[0]["items"]] == ["打印机卡纸", "签字笔没到"]


def test_the_notice_lists_at_most_limit_titles_but_counts_them_all(room):
    interface_id, descriptor, page = _live(room, LIST, _notice(age_hours=24, limit=2))
    for index in range(3):
        _put(room, interface_id, title=f"超时单 {index}", seconds_ago=30 * 3600)

    notice = _records(room, page, descriptor)["notices"][0]

    assert notice["count"] == 3
    assert len(notice["items"]) == 2


def test_a_zero_match_returns_no_notice_at_all(room):
    interface_id, descriptor, page = _live(room, LIST, _notice(age_hours=24))
    _put(room, interface_id, title="刚报的", seconds_ago=60)

    assert _records(room, page, descriptor)["notices"] == []


def test_status_in_narrows_the_count_and_clearing_a_ticket_lowers_it(room):
    """接掉一条（待接单 → 处理中）后条数从 3 变 2——验收里点名的那一步。"""
    interface_id, descriptor, page = _live(
        room, LIST, _notice(age_hours=24, status_in=["待接单"]))
    ids = [_put(room, interface_id, title=f"待接单 {index}", seconds_ago=30 * 3600)
           for index in range(3)]
    _put(room, interface_id, title="已经在处理", word="处理中", standard="in_progress",
         seconds_ago=30 * 3600)

    assert _records(room, page, descriptor)["notices"][0]["count"] == 3

    room["conn"].execute(
        """UPDATE oams.interface_entries
              SET status = 'in_progress',
                  extra = jsonb_set(extra, '{state_word}', '"处理中"')
            WHERE entry_id = %s""", (ids[0],))

    notice = _records(room, page, descriptor)["notices"][0]
    assert notice["count"] == 2
    assert "2 张单超过 24 小时没接" == notice["text"]


def test_a_number_field_is_compared_with_op_and_value(room):
    interface_id, descriptor, page = _live(
        room, LIST, _notice(field="left_days", op="lt", value=50), extra_fields=[LEFT])
    _put(room, interface_id, title="差得多", extra={"left_days": "10"})
    _put(room, interface_id, title="差不多", extra={"left_days": "80"})

    notice = _records(room, page, descriptor)["notices"][0]

    assert notice["count"] == 1
    assert [item["title"] for item in notice["items"]] == ["差得多"]


def test_a_money_field_is_compared_as_a_number(room):
    interface_id, descriptor, page = _live(
        room, LIST, _notice(field="amount", op="gt", value=1000), extra_fields=[AMOUNT])
    _put(room, interface_id, title="贵的一笔", extra={"amount": "1200.50"})
    _put(room, interface_id, title="便宜的一笔", extra={"amount": "80"})

    notice = _records(room, page, descriptor)["notices"][0]

    assert notice["count"] == 1
    assert [item["title"] for item in notice["items"]] == ["贵的一笔"]


def test_a_date_field_is_compared_in_days_from_today(room):
    """日期字段的 `value` 是天数：`lt 0` 就是「应办日已经过了」。"""
    interface_id, descriptor, page = _live(
        room, LIST, _notice(field="due_day", op="lt", value=0), extra_fields=[DUE])
    _put(room, interface_id, title="上个月就该办", extra={"due_day": "2026-01-10"})
    _put(room, interface_id, title="下个月才办", extra={"due_day": "2099-01-10"})

    notice = _records(room, page, descriptor)["notices"][0]

    assert notice["count"] == 1
    assert [item["title"] for item in notice["items"]] == ["上个月就该办"]


def test_a_missing_value_does_not_count_as_matching(room):
    """空日期、空数字不是「满足条件」：否则点开是三条什么都没填的单子。"""
    interface_id, descriptor, page = _live(
        room, LIST, _notice(field="due_day", op="lt", value=0), extra_fields=[DUE])
    _put(room, interface_id, title="没填应办日")

    assert _records(room, page, descriptor)["notices"] == []


def test_the_notice_uses_the_same_only_mine_scope_as_the_list(room):
    interface_id, descriptor, page = _live(room, LIST_MINE, _notice(age_hours=24))
    _put(room, interface_id, title="我报的", seconds_ago=30 * 3600)
    _put(room, interface_id, title="别人报的", seconds_ago=30 * 3600, who=DESIGN_REVIEWER)

    records = _records(room, page, descriptor)

    assert records["show_mine"] is True
    assert records["total"] == 1
    assert records["notices"][0]["count"] == 1
    assert [item["title"] for item in records["notices"][0]["items"]] == ["我报的"]


def test_the_notice_and_the_list_agree_on_the_same_records(room):
    """同源：同一视图下提醒的条数与列表总数对得上（这是用户唯一能核对的两处数）。"""
    interface_id, descriptor, page = _live(room, LIST, _notice(age_hours=24))
    for index in range(3):
        _put(room, interface_id, title=f"超时 {index}", seconds_ago=30 * 3600)

    records = _records(room, page, descriptor)

    assert records["total"] == records["notices"][0]["count"] == 3


# --------------------------------------------------------------------------- #
# 渲染：名单带地址；没有记录数据时画形状，条数为 0 时整块不画
# --------------------------------------------------------------------------- #


def _notice_state(records: dict | None, *, descriptor: dict | None = None,
                  module: dict | None = None, path: str = "/departments/design/abc",
                  query: str = "tab=list") -> dict | None:
    request = types.SimpleNamespace(
        url=types.SimpleNamespace(path=path, query=query),
        query_params={key: value for key, value in
                      (pair.split("=", 1) for pair in query.split("&") if "=" in pair)})
    fields = {field["key"]: field for field in (descriptor or {}).get("fields", [])}
    state = render._RenderState(
        descriptor=descriptor or {}, values={}, aggregates={}, mode="readonly",
        fields_by_key=fields, key_by_standard={}, status_words=(), seen_fields={},
        records=records, request=request)
    render._STATE.set(state)
    try:
        return render.notice_state(module)
    finally:
        render._STATE.set(None)


def test_notice_state_turns_entry_ids_into_whole_page_links():
    records = {"notices": [{"key": "notice", "count": 1, "text": "1 张单超过 24 小时没接",
                            "items": [{"title": "签字笔没到", "entry_id": "abc"}]}]}

    notice = _notice_state(records)

    assert notice["items"][0]["href"] == "/departments/design/abc?tab=list&record=abc"


def test_a_notice_without_records_data_still_shows_its_shape_in_preview():
    """预览/编辑视角没有记录数据：画出块与文字，条数写「若干」——作者看得见它在哪。"""
    descriptor = _with_waiting(_notice(age_hours=24))

    html = render_preview(descriptor)

    assert 'data-type="notice_rule"' in html
    assert "若干 张单超过 24 小时没接" in html


def test_a_zero_count_page_draws_no_notice_block(room):
    interface_id, descriptor, page = _live(room, LIST, _notice(age_hours=24))
    request = types.SimpleNamespace(query_params={}, url=types.SimpleNamespace(
        path="/departments/design/abc", query=""))

    records = _records(room, page, descriptor)

    assert records["notices"] == []
    html = render.render_interface(descriptor, records=records, request=request)
    assert 'data-type="notice_rule"' not in html
