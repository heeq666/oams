"""花名册：左下角一个图标，进去是全公司在册的人。

老大 2026-11-13 定的两件事，原话是「那叫花名册，花名册放在侧栏左下角，用图标表示」，
接着又纠了一次方向：「不对啊 花名册是花名册啊协作室是协作室啊」——所以：

1. 花名册是**自己的一页**（`/roster`），不是协作室里的那一栏。左下角那枚图标是
   链接，点一下换页；右下角那个气泡还是聊天，两个入口各管各的。
2. 认人不是一种权限：登录就能看，不看 `workforce.members:read`。这条要钉死，
   不然哪天有人把它「顺手收窄」，新来的人就又找不到谁是谁了。
"""

from __future__ import annotations

import contextlib

import psycopg
import pytest
from psycopg.rows import dict_row
from starlette.testclient import TestClient

import oams.api
from oams import web
from oams.config import settings

pytestmark = pytest.mark.db

ADMIN = "ADMIN001"   # 系统管理员：坐在公司本级
PLAIN = "MVP1002"    # 人事专员：只读、没有任何管理权——「普通员工」就是这个位置
OTHER = "MVP2001"    # 业务负责人：跟人事专员不是一个部门


@contextlib.contextmanager
def _one_transaction(conn):
    yield conn


@pytest.fixture()
def shell(seeded_database, monkeypatch):
    """一笔事务里的种子库 + 一个能按身份切人的 TestClient。"""
    conn = psycopg.connect(seeded_database.url, row_factory=dict_row)
    monkeypatch.setattr(web, "connection", lambda: _one_transaction(conn))
    monkeypatch.setattr(oams.api, "connection", lambda: _one_transaction(conn))

    people = {code: conn.execute(
        "SELECT member_id, display_name FROM oams.workforce_members WHERE employee_code = %s",
        (code,)).fetchone() for code in (ADMIN, PLAIN, OTHER)}

    state = {"me": PLAIN}

    def _principal(request):
        if state["me"] is None:
            return None
        return {"member_id": people[state["me"]]["member_id"],
                "employee_code": state["me"],
                "display_name": state["me"],
                "employment_status": "active"}

    monkeypatch.setattr(oams.api, "principal_from_request", _principal)

    def as_(code):
        state["me"] = code

    def out():
        """撤掉登录：外壳之外的那条路，页面上什么都没有。"""
        state["me"] = None

    def page(path: str):
        made = TestClient(oams.api.app)
        made.cookies.set(settings.web_session_cookie, "roster-entry-test")
        return made.get(path, follow_redirects=False)

    return {"as": as_, "out": out, "get": page,
            "names": {code: row["display_name"] for code, row in people.items()}}


def test_the_shell_links_to_the_roster_page_for_every_signed_in_person(shell):
    """外壳里那一枚是**链接**，不是打开面板的按钮：花名册是另一个地方。"""
    shell["as"](ADMIN)
    body = shell["get"]("/board").text
    assert 'id="roster-entry"' in body
    assert 'href="/roster"' in body
    assert 'title="花名册"' in body


def test_a_person_without_any_grant_still_sees_the_entry(shell):
    """人事专员手里没有任何管理权，照样要能看见花名册：认人不是一种权限。"""
    shell["as"](PLAIN)
    body = shell["get"]("/board").text
    assert 'href="/roster"' in body


def test_the_roster_lists_people_outside_my_own_department(shell):
    """花名册给的是「这公司里有谁」，不是「我部门有谁」——别的人必须也在。"""
    shell["as"](PLAIN)
    body = shell["get"]("/roster").text
    assert shell["names"][OTHER] in body
    assert shell["names"][ADMIN] in body
    assert shell["names"][PLAIN] in body  # 名单里有自己：这是花名册，不是通讯录


def test_the_roster_groups_people_by_department(shell):
    """按部门分：找人的时候先想的是「哪个部的」。"""
    shell["as"](PLAIN)
    body = shell["get"]("/roster").text
    assert "roster-group" in body
    assert "data-roster-group" in body


def _roster_part(html: str) -> str:
    """只要花名册那一段：外壳里还有导航和协作室的脚本，不属于这一页的话。"""
    marker = "<h1>花名册</h1>"
    assert marker in html
    return html.split(marker, 1)[1].split("</main>", 1)[0]


def test_the_roster_carries_no_contact_details(shell):
    """姓名、工号、部门、岗位、在职状态——组织架构上本来就挂着的这些，别的都不进这一页。"""
    shell["as"](PLAIN)
    part = _roster_part(shell["get"]("/roster").text)
    for word in ("手机", "邮箱", "身份证", "薪资", "工资"):
        assert word not in part


def test_the_roster_is_a_page_not_a_chat_panel(shell):
    """它自己是完整的一页：有页面标题，不靠协作室那套面板代码。"""
    shell["as"](PLAIN)
    body = shell["get"]("/roster").text
    assert "<h1>花名册</h1>" in body
    assert "collab-panel" not in _roster_part(body)


def test_an_anonymous_visitor_is_sent_to_the_login_page(shell):
    """没登录的人没有名单可翻，但要知道自己是被送去登录，不是找不到页。"""
    shell["out"]()
    body = shell["get"]("/roster")
    assert body.status_code == 302
    assert body.headers["location"].startswith("/login")
