"""条件提醒（第 29 个模块 `notice_rule`）在真页面上该有的三种样子。

一页的提醒条最容易在屏幕上出三种错，这里一种一条用例：

1. **命中却说错数**：条数跟文案里的数字对不上，或者展开的条目多过 `limit`，
   或者点开第一条不是它写的那一条（点了半天看的是别人的单）。
2. **不命中还留个空壳**：一条都不满足时画一条空提醒、或者留一块占位，人以为「有东西
   没加载出来」。正常状态是整块不画（`.wh-notice-bar` 一个都没有）。
3. **「只看我提交的」时数字还是全量**：提醒条不跟着筛选走，一个人看见「5 条超时」，
   其实自己只压着 1 条——这种数最伤人对页面的信任。

条件用的是**日期字段**（`due` 已过 + 状态仍是「待接单」），也就是「要求完成时间已经过了、
还没人接」：产品允许作者在填写页里填一个过去的日期，所以这条条件人点得出来、不用等时间。
不按 `age_hours` 造，是因为「距上报多少小时」只能靠时间流逝——人从产品入口造不出
一条「上报于 25 小时前」的记录，那就成了 SQL 造态，不能用。

夹具复用 `test_review_stages` 的 `room`：同一笔事务、同一批真实入口（建页 → 提交 →
部门初审通过 → 从填写页自己的表单交单）。数据全在事务里，用例结束回滚，库里不留痕迹。
"""

from __future__ import annotations

import re
from datetime import date, timedelta

import pytest

from test_review_preview import _a_live_page, _fill_entry
from test_review_stages import (  # noqa: F401  (fixture 由 pytest 收集)
    DESIGN_AUTHOR,
    DESIGN_REVIEWER,
    room,
)

pytestmark = pytest.mark.db

#: 提醒条文字里的 `{count}` 由后端填：三个人造 5 条命中、展开只给 2 条。
LIMIT = 2
NOTICE_TEXT = "{count} 张单超时未接"
ITEM = re.compile(r'<a class="wh-notice-item" href="([^"]+)">([^<]*)</a>')
TEXT = re.compile(r'<span class="wh-notice-text">([^<]*)</span>')


def _notice_descriptor() -> dict:
    """一页：条件提醒 + 记录列表 + 记录详情。条件按 `due` 日期已过且仍「待接单」算。"""

    return {
        "schema_version": "0.2",
        "interface_id": "notice-rule-sample",
        "name": "条件提醒样张",
        "org_unit_code": "DESIGN",
        "position_codes": ["DESIGN_LEAD"],
        "capabilities": ["entries:write", "entries:read:dept"],
        "modules": [
            # 一页要有录入块才画填报表单（只有查看块的页面不画）——这张样张靠进度行收单，
            # 日期字段没被它画到，由页尾那段补位字段补成输入框。
            {"key": "entry", "type": "progress_row"},
            {"key": "late", "type": "notice_rule",
             "params": {"field": "due", "op": "lt", "value": 0,
                        "status_in": ["待接单"], "text": NOTICE_TEXT,
                        "tone": "warn", "limit": LIMIT}},
            {"key": "list", "type": "record_list",
             "params": {"fields": ["title", "state_word", "due"], "page_size": 10}},
            {"key": "detail", "type": "record_detail",
             "params": {"fields": ["title", "state_word", "due", "evidence"]}},
        ],
        "fields": [
            {"key": "title", "label": "单号", "type": "text", "required": True,
             "map_to": "title", "aggregatable": True, "example": "BX-001"},
            {"key": "state_word", "label": "状态", "type": "enum", "required": True,
             "map_to": "status", "aggregatable": True, "example": "待接单",
             "options": ["待接单", "已接单"]},
            {"key": "due", "label": "要求完成", "type": "date", "required": False,
             "map_to": "due_at", "aggregatable": False, "example": "2026-01-01"},
            {"key": "evidence", "label": "凭据", "type": "text", "required": False,
             "map_to": "evidence", "aggregatable": True, "example": "BX-2026-001"},
        ],
        "status_map": {"待接单": "planned", "已接单": "in_progress"},
        "rules": {"evidence_required": False},
        "meta": {"author_position_code": "DESIGN_LEAD", "version": 1,
                 "visibility": "department", "review": {"status": "draft"}},
    }


def _open(room, interface_id, **query):
    """按当前身份打开这一页（不跟随跳转）。"""

    return room["client"]().get(f"/interfaces/{interface_id}", params=query,
                                follow_redirects=False)


def _days_from_today(days: int) -> str:
    return (date.today() + timedelta(days=days)).isoformat()


def _fill(room, interface_id, title: str, *, status: str = "待接单",
          due_days: int = -3, evidence: str = "BX-2026-0001"):
    """从填写页自己的表单交一条（日期取今天往前往后算，不写死某一天）。"""

    _fill_entry(room, interface_id, {
        "title": title,
        "state_word": status,
        "due": _days_from_today(due_days),
        "evidence": evidence,
    })


def _notice_of(page: str) -> str | None:
    """提醒条上的那句文案（没有提醒条就 None）。"""

    found = TEXT.search(page)
    return found.group(1) if found else None


def _items_of(page: str) -> list[tuple[str, str]]:
    """展开后的条目：[(整页地址, 单号)]。"""

    return ITEM.findall(page)


@pytest.fixture
def overdue_world(room):
    """5 条命中 + 2 条不命中的单：作者压着 3 条超时未接，负责人压着 2 条。

    不命中的两条是故意留的对照：一条超时但已经接了（`已接单`）、一条还是待接单但
    要求完成时间在将来。它们都在列表里，却不该出现在提醒条上。
    """

    page = _a_live_page(room, descriptor=_notice_descriptor())
    room["as_"](DESIGN_AUTHOR)
    _fill(room, page, "超时-甲", due_days=-3, evidence="BX-甲")
    _fill(room, page, "超时-乙", due_days=-2, evidence="BX-乙")
    _fill(room, page, "超时-丙", due_days=-1, evidence="BX-丙")
    _fill(room, page, "超时但已接", status="已接单", due_days=-4, evidence="BX-已接")
    _fill(room, page, "没到期的", due_days=3, evidence="BX-将来")
    room["as_"](DESIGN_REVIEWER)
    _fill(room, page, "超时-丁", due_days=-2, evidence="BX-丁")
    _fill(room, page, "超时-戊", due_days=-1, evidence="BX-戊")
    return {"page": page}


def test_a_pile_of_overdue_slips_raises_one_notice_that_counts_them(room, overdue_world):
    """命中：条数 = 真命中的条数（5），展开 = min(5, limit=2)，点第一条真是那一条。"""

    page_id = overdue_world["page"]
    room["as_"](DESIGN_AUTHOR)
    page = _open(room, page_id)
    assert page.status_code == 200, page.text[:400]

    body = page.text
    assert 'class="wh-notice-bar' in body, "5 条超时未接，提醒条没出来"
    assert _notice_of(body) == "5 张单超时未接", (
        f"条数不对：文案是 {_notice_of(body)!r}，应是 5 张（3 条自己的 + 2 条负责人的；"
        "超时但已接、以及没到期的那两条不该算）"
    )

    items = _items_of(body)
    assert len(items) == min(5, LIMIT) == 2, f"展开应只给 {LIMIT} 条，实际 {len(items)} 条"

    # 点开第一条：地址带 ?record=，整页打开正是它写的那一条。
    first_href, first_title = items[0]
    assert "record=" in first_href, first_href
    opened = room["client"]().get(first_href, follow_redirects=False)
    assert opened.status_code == 200, opened.text[:400]
    detail = opened.text.split('class="wh-record-detail"', 1)[-1]
    assert first_title in detail, f"点开「{first_title}」却没看到这条的详情"
    assert "BX-" in detail, "详情里没有这条自己的凭据"


def test_no_notice_at_all_when_nothing_matches(room):
    """不命中：整块不画——`.wh-notice-bar` 一个都没有，而列表里确实有单子。"""

    page_id = _a_live_page(room, descriptor=_notice_descriptor())
    room["as_"](DESIGN_AUTHOR)
    _fill(room, page_id, "将来-甲", due_days=5, evidence="BX-将来1")
    _fill(room, page_id, "将来-乙", due_days=9, evidence="BX-将来2")

    page = _open(room, page_id)
    assert page.status_code == 200, page.text[:400]
    body = page.text

    assert "wh-notice-bar" not in body, "一条都不满足，却还画了提醒条（空壳）"
    assert 'data-type="notice_rule"' not in body, "条件不满足时整块不该出现，连外壳都不要"
    # 正向对照：页面不是空的——两张单子在列表里，所以「没提醒」是条件不满足，不是没数据。
    assert body.count('class="wh-record-item"') == 2, "列表里该有这两张单，否则这条对照不成立"


def test_the_notice_counts_only_what_i_reported_when_i_ask(room, overdue_world):
    """只看本人：作者自己 3 条，切到「只看我提交的」数字就是 3，不是全量 5。"""

    page_id = overdue_world["page"]
    room["as_"](DESIGN_AUTHOR)
    mine = _open(room, page_id, show_mine="1")
    assert mine.status_code == 200, mine.text[:400]
    assert _notice_of(mine.text) == "3 张单超时未接", (
        f"只看我提交的时应是作者自己的 3 条，实际 {_notice_of(mine.text)!r}"
    )
    assert len(_items_of(mine.text)) == min(3, LIMIT)

    # 换负责人看：他压着 2 条，同一页、同一个筛选。
    room["as_"](DESIGN_REVIEWER)
    his = _open(room, page_id, show_mine="1")
    assert his.status_code == 200, his.text[:400]
    assert _notice_of(his.text) == "2 张单超时未接", (
        f"负责人自己应是 2 条，实际 {_notice_of(his.text)!r}"
    )
