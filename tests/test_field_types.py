"""第一批字段类型：成员、多选、金额、开关、邮箱、电话（2026-11-20）。

老大要的是「字段类型、模块、组件」成体系地装满，不是照着现有页面补。这一批六种
类型都落在 `extra`（JSONB）里，值一律字符串，不动表结构；三种时机各管一段：

* 发布期（`descriptor.py`）：这类字段能不能这么声明——多选有没有选项、选项里别
  带逗号（值用逗号分隔，选项里再有逗号就拆不回来）、币种是不是三位大写代码；
* 提交期（`web.py`）：交上来的值对不对——成员在不在在岗名单里、多选每一项在不
  在选项里、金额能不能解析、邮箱电话像不像；
* 展示期（`render.py`）：只读时按人话念——金额带符号、开关是／否、多选成标签、
  成员是名字而不是一串 UUID。

每种类型三条（录入能交 / 错值被拒带中文原因 / 只读展示形态），另有一条走真入口
的页面提交，证明成员下拉选出来的人真的落进了库里。
"""

from __future__ import annotations

import json
import re
import uuid

import pytest

import oams.api  # noqa: F401  (先导 api：web 与 api 互相 import，单独 import web 会成环)
from oams import web
from oams import render
from oams.descriptor import validate_descriptor
from oams.web import _read_one_record
from test_record_modules import _request
from test_review_preview import METRIC_DESCRIPTOR, _a_live_page, _fill_entry
from test_review_stages import DESIGN_AUTHOR, DESIGN_REVIEWER, room  # noqa: F401

MEMBER_ID = "6f6b6b3c-1c1e-4e3e-9a4d-1b2c3d4e5f60"

FIELDS = [
    {"key": "pick", "label": "负责人", "type": "member", "map_to": "display_only",
     "aggregatable": False, "example": MEMBER_ID},
    {"key": "tags", "label": "分类", "type": "multi_enum", "map_to": "display_only",
     "aggregatable": False, "example": "红,蓝", "options": ["红", "蓝", "绿"]},
    {"key": "amount", "label": "金额", "type": "money", "map_to": "display_only",
     "aggregatable": False, "example": "1200.00", "params": {"currency": "CNY"}},
    {"key": "flag", "label": "是否加急", "type": "bool", "map_to": "display_only",
     "aggregatable": False, "example": "true"},
    {"key": "mail", "label": "邮箱", "type": "email", "map_to": "display_only",
     "aggregatable": False, "example": "name@example.com"},
    {"key": "phone_no", "label": "电话", "type": "phone", "map_to": "display_only",
     "aggregatable": False, "example": "021-1234"},
]

GOOD = {
    "pick": MEMBER_ID,
    "tags": "红,蓝",
    "amount": "1200.5",
    "flag": "true",
    "mail": "name@example.com",
    "phone_no": "021-1234",
}


def _descriptor(modules=None, fields=None) -> dict:
    wanted = json.loads(json.dumps(METRIC_DESCRIPTOR))
    wanted["fields"] = list(wanted["fields"]) + [dict(field) for field in (fields or FIELDS)]
    wanted["modules"] = list(modules or [{"key": "item", "type": "progress_row"}])
    return wanted


# --- 发布期 -----------------------------------------------------------------

def test_the_first_batch_of_types_is_accepted():
    problems = validate_descriptor(_descriptor())
    assert not problems, problems


def test_a_multiple_choice_without_options_is_refused():
    fields = [dict(FIELDS[1])]
    fields[0].pop("options")
    problems = validate_descriptor(_descriptor(fields=fields))
    assert any("multi_enum 必须给 options" in str(problem) for problem in problems), problems


def test_a_multiple_choice_option_with_a_comma_is_refused():
    fields = [dict(FIELDS[1], options=["红,橙", "蓝"])]
    problems = validate_descriptor(_descriptor(fields=fields))
    assert any("不能有逗号" in str(problem) for problem in problems), problems


def test_a_money_currency_must_be_a_three_letter_code():
    fields = [dict(FIELDS[2], params={"currency": "rmb"})]
    problems = validate_descriptor(_descriptor(fields=fields))
    assert any("三位大写代码" in str(problem) for problem in problems), problems


# --- 提交期 -----------------------------------------------------------------

def test_each_type_lands_in_the_department_columns():
    standard, extra, problem = _read_one_record(FIELDS, {}, {key: [value] for key, value in GOOD.items()})
    assert problem is None
    assert standard == {}
    assert extra == GOOD


def test_a_ticked_switch_is_yes_and_an_unticked_one_is_no():
    # 开关未勾选时浏览器一个键都不发，渲染层先摆一个隐藏的 false：
    # 整组里出现过 true 才是「是」，于是「改回否」也存得下去。
    _, extra, problem = _read_one_record(FIELDS, {}, {"flag": ["false", "true"]})
    assert problem is None and extra["flag"] == "true"

    _, extra, problem = _read_one_record(FIELDS[3:4], {}, {"flag": ["false"]})
    assert problem is None and extra["flag"] == "false"


@pytest.mark.parametrize("key, value, expected", [
    ("pick", "not-a-uuid", "要选一位在岗成员"),
    ("tags", "红,紫", "里有不在选项里的值：紫"),
    ("amount", "-5", "要写成金额"),
    ("amount", "1.234", "最多两位小数"),
    ("amount", "一千二", "要写成金额"),
    ("flag", "yes", "只能填是或否"),
    ("mail", "nope@", "要写成邮箱地址"),
    ("phone_no", "abc", "要写成电话号码"),
])
def test_a_bad_value_is_refused_with_a_chinese_sentence(key, value, expected):
    standard, extra, problem = _read_one_record(FIELDS, {}, {key: [value]})
    assert problem is not None and expected in problem, problem
    assert standard == {} and extra == {}


# --- 展示期 -----------------------------------------------------------------

def _choices() -> dict:
    return {"pick": [{"value": MEMBER_ID, "label": "张三（E001）"}]}


def test_the_widgets_are_the_ones_each_type_promises():
    rendered = render.render_interface(_descriptor(), values={}, include_unbound=True,
                                      choices=_choices())
    # 成员：下拉，选项是名字 + 编号，值仍是 member_id。
    assert re.search(r'<select[^>]+name="pick"', rendered), rendered
    assert "张三（E001）" in rendered and f'value="{MEMBER_ID}"' in rendered
    # 多选：一组复选框，每个选项一个。
    assert re.search(r'<input type="checkbox" name="tags" value="红"', rendered), rendered
    assert re.search(r'<input type="checkbox" name="tags" value="绿"', rendered), rendered
    # 金额：数字框，最多两位、不能为负。
    assert re.search(r'type="number"[^>]*name="amount"|name="amount"[^>]*step="0\.01"', rendered), rendered
    # 开关：隐藏的 false + 一个 true 的勾选框。
    assert re.search(r'type="hidden" name="flag" value="false"', rendered), rendered
    assert re.search(r'type="checkbox" name="flag" value="true"', rendered), rendered
    # 邮箱与电话各用自己的键盘与校验习惯。
    assert re.search(r'type="email"[^>]*name="mail"|name="mail"[^>]*type="email"', rendered), rendered
    assert re.search(r'type="tel"[^>]*name="phone_no"|name="phone_no"[^>]*type="tel"', rendered), rendered


def test_the_read_only_view_renders_each_type_the_way_people_read():
    # 只读视角只补**有值**的字段（空值不占位），所以给一份填好的值再看它怎么念。
    rendered = render._render(_descriptor(), GOOD, {}, mode="readonly",
                              include_unbound=True, choices=_choices())

    assert "¥1,200.50" in rendered                     # 金额：符号 + 千分位 + 两位
    assert re.search(r"是否加急</dt>\s*<dd>是<", rendered), rendered
    assert '<span class="wh-tag">红</span>' in rendered  # 多选：标签，不是一串逗号
    assert '<span class="wh-tag">蓝</span>' in rendered
    assert "张三（E001）" in rendered                   # 成员：名字，不是 UUID
    assert MEMBER_ID not in rendered
    assert "name@example.com" in rendered and "021-1234" in rendered


def test_a_member_nobody_recognises_shows_a_dash_not_an_id():
    rendered = render._render(_descriptor(), {"pick": "e5b0f0d2-" + "0" * 27}, {},
                              mode="readonly", include_unbound=True, choices=_choices())
    assert "e5b0f0d2" not in rendered


# --- 真入口：成员下拉选出来的人真的落进库里 ---------------------------------

@pytest.mark.db
def test_a_person_can_pick_someone_from_the_roster_and_it_lands_in_the_entry(room):
    descriptor = _descriptor()
    page_id = _a_live_page(room, descriptor=descriptor)
    member_id = room["people"][DESIGN_AUTHOR]
    _fill_entry(room, page_id, {"title": "AW26-001", "pick": member_id})

    row = room["conn"].execute(
        """SELECT extra FROM oams.interface_entries
            WHERE interface_id = %s ORDER BY reported_at DESC, entry_id DESC LIMIT 1""",
        (page_id,)).fetchone()
    assert row is not None and row["extra"]["pick"] == str(member_id)


@pytest.mark.db
def test_someone_who_is_not_on_the_roster_is_refused_at_submit_time(room):
    conn = room["conn"]
    _, _, problem = _read_one_record(FIELDS[:1], {}, {"pick": [str(uuid.uuid4())]}, conn=conn)
    assert problem is not None and "要选一位在岗成员" in problem


# --- 只读展示：清单与详情念人话，不念机器值 --------------------------------

def _record_modules() -> list[dict]:
    return [
        {"key": "list", "type": "record_list", "params": {"fields": [], "page_size": 10}},
        {"key": "detail", "type": "record_detail", "params": {"fields": []}},
    ]


def _page_row(room, interface_id):
    return room["conn"].execute(
        "SELECT interface_id, org_unit_id, slug, status, descriptor FROM oams.interfaces"
        " WHERE interface_id = %s", (interface_id,)).fetchone()


def _seed_row(room, interface_id, **extra):
    """直接插一条记录：这一页只为验「清单念什么」，不经过填写表单。"""
    room["conn"].execute(
        """INSERT INTO oams.interface_entries
                 (interface_id, title, status, extra, reported_by, submitted_via,
                  entry_mode, reported_at)
           VALUES (%s, %s, 'in_progress', %s, %s, 'human', 'live', now())""",
        (interface_id, extra.pop("title", "三楼换一台打印机"),
         json.dumps(extra), room["people"][DESIGN_AUTHOR]))


def _records_with(room, **query):
    interface_id = _a_live_page(room, descriptor=_descriptor(modules=_record_modules()))
    page_row = _page_row(room, interface_id)
    return interface_id, web._records_context(
        room["conn"], request=_request(**query), page=page_row,
        descriptor=page_row["descriptor"], member_id=room["people"][DESIGN_AUTHOR])


def test_the_list_reads_a_member_as_a_name_and_never_as_a_uuid(room):
    interface_id = _a_live_page(room, descriptor=_descriptor(modules=_record_modules()))
    page_row = _page_row(room, interface_id)
    woman = room["people"][DESIGN_REVIEWER]
    name = room["conn"].execute(
        "SELECT display_name FROM oams.workforce_members WHERE member_id = %s",
        (woman,)).fetchone()["display_name"]
    _seed_row(room, interface_id, pick=str(woman), amount="1200.5", flag="true",
              tags="红,蓝", title="三楼换一台打印机")
    records = web._records_context(
        room["conn"], request=_request(), page=page_row,
        descriptor=page_row["descriptor"], member_id=room["people"][DESIGN_AUTHOR])
    shown = records["rows"][0]["values"]
    assert shown["pick"] == name
    assert str(woman) not in json.dumps(shown, ensure_ascii=False), "UUID 不许上屏"
    assert shown["amount"] == "¥1,200.50"
    assert shown["flag"] == "是"
    assert shown["tags"] == "红、蓝"


def test_a_member_who_left_the_roster_shows_a_dash_not_a_uuid(room):
    interface_id = _a_live_page(room, descriptor=_descriptor(modules=_record_modules()))
    page_row = _page_row(room, interface_id)
    ghost = str(uuid.uuid4())
    _seed_row(room, interface_id, pick=ghost)
    records = web._records_context(
        room["conn"], request=_request(), page=page_row,
        descriptor=page_row["descriptor"], member_id=room["people"][DESIGN_AUTHOR])
    shown = records["rows"][0]["values"]
    assert shown["pick"] == "—"
    assert ghost not in json.dumps(shown, ensure_ascii=False)


def test_the_detail_reads_money_and_switches_the_same_way_as_the_list(room):
    interface_id = _a_live_page(room, descriptor=_descriptor(modules=_record_modules()))
    page_row = _page_row(room, interface_id)
    _seed_row(room, interface_id, amount="1200.5", flag="false", tags="绿")
    records = web._records_context(
        room["conn"], request=_request(record=str(_seeded_entry_id(room, interface_id))),
        page=page_row, descriptor=page_row["descriptor"],
        member_id=room["people"][DESIGN_AUTHOR])
    detail = records["detail"]["values"]
    assert detail["amount"] == "¥1,200.50"
    assert detail["flag"] == "否"
    assert detail["tags"] == "绿"
    assert detail["amount"] == records["rows"][0]["values"]["amount"]


def _seeded_entry_id(room, interface_id) -> uuid.UUID:
    return room["conn"].execute(
        "SELECT entry_id FROM oams.interface_entries WHERE interface_id = %s"
        " ORDER BY reported_at DESC, entry_id DESC LIMIT 1", (interface_id,)).fetchone()["entry_id"]
