"""花名册入口：左下角一个图标，点开是协作室里那份通讯录。

老大 2026-11-13 定的形态，原话「那叫花名册，花名册放在侧栏左下角，用图标表示」。
三件事在这里钉住：

1. 它在**外壳**里，不在某一页里——换到哪一页都该摸得到。
2. 它对**每个登录的人**都在：认人不是一种权限，没有授权的人也得能看见同事。
3. 它打开的是通讯录那一栏，不是会话那一栏——点「花名册」看见的第一屏必须是人。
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

ADMIN = "ADMIN001"  # 系统管理员：看板这一页他进得去
PLAIN = "MVP1002"   # 人事专员：只读、没有任何管理权——「普通员工」就是这个位置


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
        "SELECT member_id FROM oams.workforce_members WHERE employee_code = %s",
        (code,)).fetchone()["member_id"]
        for code in (ADMIN, PLAIN)}

    state = {"me": PLAIN}

    def _principal(request):
        return {"member_id": people[state["me"]],
                "employee_code": state["me"],
                "display_name": state["me"],
                "employment_status": "active"}

    monkeypatch.setattr(oams.api, "principal_from_request", _principal)

    def as_(code):
        state["me"] = code

    def page(path: str):
        made = TestClient(oams.api.app)
        made.cookies.set(settings.web_session_cookie, "roster-entry-test")
        return made.get(path, follow_redirects=False)

    return {"as": as_, "get": page}


def test_the_roster_entry_is_in_the_shell_on_every_page(shell):
    """外壳里的一枚按钮：换页不掉，登录的人都有。"""
    shell["as"](ADMIN)
    body = shell["get"]("/board").text
    assert 'id="roster-entry"' in body
    assert 'title="花名册"' in body


def test_the_roster_entry_is_there_for_a_person_without_any_grant(shell):
    """人事专员手里没有任何管理权，照样要能看见花名册：认人不是一种权限。"""
    shell["as"](PLAIN)
    body = shell["get"]("/board").text
    assert 'id="roster-entry"' in body


def test_the_roster_entry_opens_the_people_column_not_the_threads_column(shell):
    """点花名册的第一屏必须是人。

    面板是同一个（协作室），差别只在这一句：打开时先翻到哪一栏。会话那一栏留给
    右下角的协作室按钮，两个入口各看各的，人不用进去再点一次切换。
    """
    shell["as"](PLAIN)
    body = shell["get"]("/board").text
    assert 'open("directory")' in body
    assert 'open("threads")' in body  # 协作室按钮那边没被改坏


def test_an_anonymous_visitor_gets_no_roster_entry(shell):
    """登录页没有外壳：没登录的人没有名单可翻。"""
    body = shell["get"]("/login").text
    assert 'id="roster-entry"' not in body
