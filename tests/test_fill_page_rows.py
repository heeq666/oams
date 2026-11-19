"""填写页的表格录入块：行号键（`item_name@0`）从页面上真的交得进来。

断层（2026-11-19 测试撞出来）：`render.py` 给表格每一行的控件起名 `key@N`（一行
一条记录），部门工作台的 POST 按行归组、一次能交多条；但填写页 `/interfaces/{id}`
的 POST 只按裸名取值，拿到的是 `item_name@0`，`item_name` 永远找不到 → 400
「物品名称必填」。于是凡是把明细表当录入块的页面，真人从页面永远交不进去——测试
第一轮报「交得进去」是因为他自己按裸名 POST 绕过了表单。

所以这里的用例一律**从页面取键**再原样提交：页面发什么键，就交什么键，不手搓
裸名。判据三条：一行落一条、两行落两条、没有行号的单条页面照旧。
"""

from __future__ import annotations

import re

import pytest

import oams.api
from oams import web  # 必须在 oams.api 之后导入
from test_review_preview import _a_live_page
from test_review_stages import (  # noqa: F401  (fixture 由 pytest 收集)
    DESIGN_AUTHOR,
    room,
)

pytestmark = pytest.mark.db

DESCRIPTOR = {
    "schema_version": "0.2",
    "interface_id": "fill-rows-sample",
    "name": "明细表样张",
    "org_unit_code": "DESIGN",
    "position_codes": ["DESIGN_LEAD"],
    "capabilities": ["entries:write", "entries:read:dept"],
    "modules": [{"key": "detail", "type": "table", "params": {"rows": 2, "columns": [
        {"key": "title", "label": "物品名称"},
        {"key": "state_word", "label": "状态"},
        {"key": "parcel_no", "label": "单号"},
    ]}}],
    "fields": [
        {"key": "title", "label": "物品名称", "type": "text", "required": True,
         "map_to": "title", "aggregatable": True, "example": "A4 纸"},
        {"key": "state_word", "label": "状态", "type": "enum", "required": True,
         "map_to": "status", "aggregatable": True, "example": "待取",
         "options": ["待取", "已取"]},
        {"key": "parcel_no", "label": "单号", "type": "text", "required": False,
         "map_to": "evidence", "aggregatable": True, "example": "SF1234567890"},
    ],
    "status_map": {"待取": "planned", "已取": "done"},
    "rules": {"evidence_required": False},
    "meta": {"author_position_code": "DESIGN_LEAD", "version": 1,
             "visibility": "department", "review": {"status": "draft"}},
}


# 表格之外还有一个「这一页共用」的字段（领用日期）：补位块给它画一个不带行号的
# 输入框。它属于整页，不该自成一条记录。
MIXED = {**DESCRIPTOR, "interface_id": "fill-mixed-sample", "fields": DESCRIPTOR["fields"] + [
    {"key": "taken_on", "label": "领用日期", "type": "date", "required": False,
     "map_to": "display_only", "aggregatable": False, "example": "2026-11-19"},
]}


def _page_names(room, interface_id) -> tuple[str, list[str]]:
    """打开填写页，取它的表单令牌与**页面自己发出的**控件名（按屏幕顺序）。"""

    return _form_on(room, f"/interfaces/{interface_id}", f"/interfaces/{interface_id}")


def _form_on(room, path: str, action: str) -> tuple[str, list[str]]:
    """打开这一屏，取那个 action 的表单令牌与控件名。"""

    page = room["client"]().get(path)
    assert page.status_code == 200, page.text[:400]
    start = page.text.find(f'action="{action}"')
    assert start >= 0, page.text[:600]
    form = page.text[start:page.text.find("</form>", start)]
    token = re.search(r'name="csrf" value="([^"]+)"', form)
    assert token, form[:400]
    return token.group(1), re.findall(r'name="([^"]+)"', form)


def _submit(room, interface_id, token: str, names: list[str], typed: dict[str, str]):
    """照页面发出来的键原样提交：没写的格子交空串（空行不落库）。"""

    data = {"csrf": token}
    for name in names:
        if name != "csrf":
            data[name] = typed.get(name, "")
    return room["client"]().post(f"/interfaces/{interface_id}", data=data,
                                 follow_redirects=False)


def _entries(room, interface_id) -> list[dict]:
    return [dict(row) for row in room["conn"].execute(
        """SELECT title, status, evidence, extra FROM oams.interface_entries
           WHERE interface_id = %s AND status_entry = 'active'
           ORDER BY reported_at, entry_id""", (interface_id,)).fetchall()]


def test_one_row_from_the_page_is_saved_as_one_entry(room):
    """页面上填一行、点提交 → 库里落一条，值对得上（不是靠裸名 POST 绕）。"""

    page = _a_live_page(room, descriptor=DESCRIPTOR)
    room["as_"](DESIGN_AUTHOR)
    token, names = _page_names(room, page)

    # 控件名带行号——这正是以前取不到的原因，先把它钉住。
    assert "title@0" in names and "state_word@0" in names, names
    assert "title@1" in names, names

    sent = _submit(room, page, token, names, {"title@0": "A4 纸", "state_word@0": "待取",
                                              "parcel_no@0": "SF0001"})
    assert sent.status_code == 303, sent.text[:400]

    saved = _entries(room, page)
    assert len(saved) == 1, saved
    assert saved[0]["title"] == "A4 纸"
    assert saved[0]["status"] == "planned"
    assert saved[0]["evidence"] == "SF0001"
    assert (saved[0]["extra"] or {})["state_word"] == "待取"


def test_two_rows_from_the_page_are_saved_as_two_entries(room):
    """两行一起交 → 两条记录，各是各的值；第三行（空行）不落库也不报必填。"""

    page = _a_live_page(room, descriptor=DESCRIPTOR)
    room["as_"](DESIGN_AUTHOR)
    token, names = _page_names(room, page)
    sent = _submit(room, page, token, names, {
        "title@0": "A4 纸", "state_word@0": "待取", "parcel_no@0": "SF0001",
        "title@1": "订书机", "state_word@1": "已取", "parcel_no@1": "SF0002",
    })
    assert sent.status_code == 303, sent.text[:400]

    saved = _entries(room, page)
    assert len(saved) == 2, saved
    # 两条记录在同一秒落下（同一个事务里 now() 相同），先后由 entry_id 决定，
    # 这里比的是「哪一行落成了哪一条」，不是屏幕上的顺序。
    by_title = {row["title"]: row for row in saved}
    assert sorted(by_title) == ["A4 纸", "订书机"]
    assert (by_title["A4 纸"]["status"], by_title["A4 纸"]["evidence"]) == ("planned", "SF0001")
    assert (by_title["订书机"]["status"], by_title["订书机"]["evidence"]) == ("done", "SF0002")


def test_a_page_without_row_numbers_still_saves_one_entry(room):
    """没有带行号的键（单条页面）照旧：交一次落一条，行为没变。"""

    page = _a_live_page(room)  # 样张：progress_row 等录入块，控件名不带行号
    room["as_"](DESIGN_AUTHOR)
    token, names = _page_names(room, page)

    assert "title" in names, names
    assert not [name for name in names if "@" in name], names

    sent = _submit(room, page, token, names, {"title": "AW26-001", "state_word": "进行中",
                                              "evidence": "SY-0001"})
    assert sent.status_code == 303, sent.text[:400]

    saved = _entries(room, page)
    assert len(saved) == 1, saved
    assert saved[0]["title"] == "AW26-001"
    assert saved[0]["status"] == "in_progress"


def test_an_empty_table_is_refused_with_a_plain_sentence(room):
    """一格都没填：不落库，回一句人话（400），别静默成功。"""

    page = _a_live_page(room, descriptor=DESCRIPTOR)
    room["as_"](DESIGN_AUTHOR)
    token, names = _page_names(room, page)
    sent = _submit(room, page, token, names, {})
    assert sent.status_code == 400, sent.text[:400]
    assert "一格都没填" in sent.text
    assert _entries(room, page) == []


def test_the_page_level_field_joins_every_row_instead_of_being_a_record(room):
    """表格外那个共用字段（领用日期）并进这一行，不自成一条。

    现场的模样：表格块画 `title@0`、补位块画裸名 `taken_on`。裸名如果被当成单独的
    一条记录，它就缺表格列（必填）→ 页面报「物品名称」必填，而人明明填好了那一行。
    """

    page = _a_live_page(room, descriptor=MIXED)
    room["as_"](DESIGN_AUTHOR)
    token, names = _page_names(room, page)

    assert "taken_on" in names, names          # 补位块画的是裸名
    assert "title@0" in names, names           # 表格画的是行号名

    sent = _submit(room, page, token, names, {
        "taken_on": "2026-11-19", "title@0": "签字笔", "state_word@0": "待取",
        "parcel_no@0": "SF0001"})
    assert sent.status_code == 303, sent.text[:600]

    saved = _entries(room, page)
    assert len(saved) == 1, saved
    assert saved[0]["title"] == "签字笔"
    assert (saved[0]["extra"] or {})["taken_on"] == "2026-11-19"


def test_a_bad_row_leaves_nothing_behind(room):
    """一行必然报错（状态词没映射）：整次不落库，别出现「页面说没交、库里多一条」。"""

    page = _a_live_page(room, descriptor=DESCRIPTOR)
    room["as_"](DESIGN_AUTHOR)
    token, names = _page_names(room, page)

    sent = _submit(room, page, token, names, {
        "title@0": "签字笔", "state_word@0": "待取", "parcel_no@0": "SF0001",
        "title@1": "订书机", "state_word@1": "没有这个词", "parcel_no@1": "SF0002",
    })
    assert sent.status_code == 400, sent.text[:400]
    assert "未映射" in sent.text
    assert _entries(room, page) == []


def test_the_workbench_also_leaves_nothing_behind_when_a_row_is_bad(room):
    """部门工作台同一条路：一行报错就整次不落库（这条以前也漏过）。"""

    page = _a_live_page(room, descriptor=DESCRIPTOR)
    org = room["conn"].execute(
        "SELECT org_unit_id FROM oams.interfaces WHERE interface_id = %s", (page,)
    ).fetchone()["org_unit_id"]
    room["as_"](DESIGN_AUTHOR)
    path = f"/departments/{org}/{page}"
    token, names = _form_on(room, path, path)

    data = {"csrf": token}
    for name in names:
        if name != "csrf":
            data[name] = ""
    data.update({"title@0": "签字笔", "state_word@0": "待取", "parcel_no@0": "SF0001",
                 "title@1": "订书机", "state_word@1": "没有这个词",
                 "parcel_no@1": "SF0002"})
    sent = room["client"]().post(path, data=data, follow_redirects=False)
    assert sent.status_code == 400, sent.text[:400]
    assert _entries(room, page) == []
