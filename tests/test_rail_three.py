"""底栏那排三级页：一个二级项底下有几个三级页，就列几个。

要紧的是**权限同源**：底栏列的必须与部门那一屏自己列的是同一批、同一顺序。两处各写
一份判据，迟早会出现「部门页上有、底栏没有」（点进去才发现少一页）或者反过来
（底栏给了链接，点开说没权限）——那正是底栏最容易骗人的地方。所以这里比的是同一个
函数的结果，不是另编一份期望名单。

这一版只有部门这一支：其余二级项（设置、页面管理、汇报汇总…）一个都不出。
"""

from __future__ import annotations

import re

import pytest

import oams.api  # noqa: F401 - 先把 api 立起来：它反过来 import web，先立 web 会成环
from oams import activity, web

from test_review_stages import (  # noqa: F401 - `room` is the fixture
    DESIGN_AUTHOR,
    DESIGN_REVIEWER,
    HR_AUTHOR,
    PLATFORM,
    _approve,
    room,
)

pytestmark = pytest.mark.db

ACTIVITY = "活动"


def _without_activity(items: list[dict]) -> list[dict]:
    """底栏末项「活动」不是部门页面那一批，比页面顺序时先摘掉它。"""
    return [item for item in items if item["label"] != ACTIVITY]


# 底栏那排出项的标记：`base.html` 里 `#statusbar-tabs` 内的 `.statusbar-tab`。
_TABS = re.compile(r'<div class="statusbar-tabs" id="statusbar-tabs"[^>]*>(?P<body>.*?)</div>',
                  re.S)
_TAB = re.compile(r'<a class="statusbar-tab(?P<on> on)?" href="(?P<href>[^"]+)"[^>]*>'
                  r'<span class="label">(?P<label>[^<]*)</span>')


def _principal(room, code) -> dict:
    """和中间件塞进 `request.state.member` 的同一形状（只取判据要用的键）。"""
    return {"member_id": room["people"][code],
            "employee_code": code,
            "display_name": code,
            "employment_status": "active"}


def _rail3(room, path, code=DESIGN_REVIEWER) -> list[dict]:
    return web.rail_three(room["conn"], _principal(room, code), path)


def _slug(room, interface_id) -> str:
    return room["conn"].execute(
        "SELECT slug FROM oams.interfaces WHERE interface_id = %s",
        (interface_id,)).fetchone()["slug"]


def _live_page(room, org, *, name):
    """造一张上线页（部门初审真过一票），返回 interface_id。"""
    interface_id = room["create"](org, name=name)
    room["submit"](org, interface_id)
    room["as_"](DESIGN_REVIEWER)
    pushed = _approve(room, interface_id, note="部门初审过")
    assert pushed.status_code == 303, pushed.text
    assert room["conn"].execute(
        "SELECT status FROM oams.interfaces WHERE interface_id = %s",
        (interface_id,)).fetchone()["status"] == "active"
    room["as_"](DESIGN_AUTHOR)
    return interface_id


def test_the_departments_pages_become_the_third_level_in_the_same_order(room):
    """与部门那一屏同一批、同一顺序——不是「差不多」。"""
    travel = room["create"](room["design"], name="差旅报销", slug="rail3-travel")
    room["create"](room["design"], name="办公采购", slug="rail3-buy")

    items = _rail3(room, f"/departments/{room['design']}/{travel}")
    listed = web._department_pages(room["conn"], room["design"])
    pages = _without_activity(items)
    assert [item["label"] for item in pages] == [row["name"] for row in listed]
    assert [item["href"] for item in pages] == [f"/pages/DESIGN/{row['slug']}"
                                                for row in listed]
    assert {"差旅报销", "办公采购"} <= {item["label"] for item in pages}


def test_only_the_page_being_read_is_marked(room):
    travel = room["create"](room["design"], name="差旅报销", slug="rail3-travel-on")
    room["create"](room["design"], name="办公采购", slug="rail3-buy-on")

    items = _rail3(room, f"/departments/{room['design']}/{travel}")
    assert [item["label"] for item in items if item["on"]] == ["差旅报销"]


def test_the_department_screen_lists_them_but_marks_none(room):
    """停在部门那一屏本身：还没进哪一页，一条都不加亮。"""
    room["create"](room["design"], name="差旅报销", slug="rail3-dept-screen")
    items = _rail3(room, f"/departments/{room['design']}")
    assert items
    assert not any(item["on"] for item in items)


def test_the_stable_page_address_marks_the_page_it_opens(room):
    """`/pages/<代码>/<slug>` 是那页不变的地址，落在它上面也要认出是自己。"""
    room["create"](room["design"], name="差旅报销", slug="rail3-stable")
    items = _rail3(room, "/pages/DESIGN/rail3-stable")
    assert [item["label"] for item in items if item["on"]] == ["差旅报销"]
    assert len([item for item in items if item["on"]]) == 1


def test_an_unknown_department_address_shows_nothing(room):
    """地址解不出部门就空着：宁可不给，也不给一条点开被拒的链接。"""
    assert _rail3(room, "/departments/not-a-uuid") == []
    assert _rail3(room, "/departments/00000000-0000-0000-0000-000000000000") == []


@pytest.mark.parametrize("path", ["/", "/progress", "/settings", "/settings/apps",
                                  "/reviews", "/reviews/settings", "/board", "/interfaces",
                                  "/interfaces/board", "/departments"])
def test_other_screens_have_no_third_level(room, path):
    """其余二级项这一版一个都不出，底栏就不出项。"""
    assert _rail3(room, path) == []


def test_another_departments_pages_never_show_up_in_this_one(room):
    room["create"](room["hr"], name="人事的页面", slug="rail3-hr-page")
    items = _rail3(room, f"/departments/{room['design']}")
    assert all("rail3-hr-page" not in item["href"] for item in items)

    # 人事的人停到设计部的地址上：他不在这个部门，也没有页面开给他 → 空。
    assert _rail3(room, f"/departments/{room['design']}", code=HR_AUTHOR) == []


def test_a_page_shared_with_a_department_is_the_only_one_listed_there(room):
    """部门外的人只看得到开给他的那几页，别的页在底栏里也不许冒出来。"""
    shared = _live_page(room, room["design"], name="被共享的一页")
    _live_page(room, room["design"], name="没共享的一页")
    room["conn"].execute(
        """INSERT INTO oams.interface_access
                 (owner_org_unit_id, slug, org_unit_id, can_read, granted_by)
           VALUES (%s, %s, %s, true, %s)""",
        (room["design"], _slug(room, shared), room["hr"], room["people"][PLATFORM]))

    items = _without_activity(_rail3(room, f"/departments/{room['design']}", code=HR_AUTHOR))
    assert [item["href"] for item in items] == [f"/pages/DESIGN/{_slug(room, shared)}"]
    assert items[0]["label"] == "被共享的一页"


def test_the_bottom_bar_on_the_page_itself_carries_them(room):
    """整页实测：中间件塞进 `request.state.rail3` 的，底栏真画出来了。"""
    travel = room["create"](room["design"], name="差旅报销", slug="rail3-render-travel")
    room["create"](room["design"], name="办公采购", slug="rail3-render-buy")
    room["as_"](DESIGN_REVIEWER)
    expected = web.rail_three(room["conn"], _principal(room, DESIGN_REVIEWER),
                             f"/departments/{room['design']}/{travel}")

    body = room["client"]().get(f"/departments/{room['design']}/{travel}").text
    found = _TABS.search(body)
    assert found is not None, "底栏没有 #statusbar-tabs，三级列表没有出口"
    tabs = [(m.group("href"), m.group("label"), bool(m.group("on")))
            for m in _TAB.finditer(found.group("body"))]
    assert tabs == [(item["href"], item["label"], item["on"]) for item in expected]
    assert ("/pages/DESIGN/rail3-render-travel", "差旅报销", True) in tabs


# --------------------------------------------------------------------------- #
# 末项「活动」：本部门有活动、或本人能在这里建活动时才出
# --------------------------------------------------------------------------- #


def _meeting(room, *, title="26C 秋选品会", org=None):
    """在设计部开一场会：由系统管理员建（公司本级管全部部门），建的人自动是主持人。"""
    return activity.create_activity(
        room["conn"], actor_id=room["people"][PLATFORM],
        org_unit_id=org or room["design"], title=title)


def test_an_existing_meeting_rides_along_after_the_department_pages(room):
    """部门页面之后跟一项「活动」，地址带上部门代码——不是一个没有范围的入口。"""
    _meeting(room)
    items = _rail3(room, f"/departments/{room['design']}")
    assert items[-1] == {"label": ACTIVITY, "href": "/activities?org=DESIGN", "on": False}
    assert sum(1 for item in items if item["label"] == ACTIVITY) == 1


def test_the_entry_is_there_for_whoever_may_start_one(room):
    """本部门还没有活动，但本人能建：入口照样出（否则他连开第一场的门都没有）。"""
    assert activity.list_activities(room["conn"], room["people"][PLATFORM],
                                    room["design"]) == []
    items = _rail3(room, f"/departments/{room['design']}", code=PLATFORM)
    assert items[-1] == {"label": ACTIVITY, "href": "/activities?org=DESIGN", "on": False}


def test_no_meeting_and_no_right_to_start_one_means_no_entry(room):
    """既没有活动、也建不了：这一项不出，别留一个点进去空空的链接。"""
    items = _rail3(room, f"/departments/{room['design']}", code=HR_AUTHOR)
    assert items == []


def test_the_activity_screens_carry_the_entry_and_it_is_marked(room):
    """/activities 这一支自己就是三级页：底栏只有它，且是当前项。"""
    made = _meeting(room)
    for path in ("/activities", f"/activities/{made['activity_id']}",
                 f"/activities/{made['activity_id']}/host"):
        assert _rail3(room, path) == [{"label": ACTIVITY, "href": "/activities", "on": True}]
