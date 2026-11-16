"""打开一页就能看出「这页谁能看」：页签上那枚小徽章。

口径（C经理 2026-11-16 定）：页面详情那一屏标出这一页的可见范围——`visibility` 是
`public` 的写「全公司公共模板」，其余写「仅本部门」，两句话不同时出现；这里只显示，
改的地方在「页面设置」，权限判据不复制到模板里。

为什么落在页签上：已启用的页面没有标题行，页签里的名字就是这一页的标题（待审/待提交
的页签上本来就挂着状态徽章，这是同一个位子）。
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

ADMIN = "ADMIN001"
SLUG = "design-sampling"       # 种子里设计部那张已经上线的页
PUBLIC_WORD = "全公司公共模板"
DEPT_WORD = "仅本部门"


@contextlib.contextmanager
def _one_transaction(conn):
    yield conn


@pytest.fixture()
def workbench(seeded_database, monkeypatch):
    """一笔事务里的种子库 + 一个以系统管理员身份看页面的 TestClient。"""
    conn = psycopg.connect(seeded_database.url, row_factory=dict_row)
    monkeypatch.setattr(web, "connection", lambda: _one_transaction(conn))
    monkeypatch.setattr(oams.api, "connection", lambda: _one_transaction(conn))

    page = conn.execute(
        """SELECT i.interface_id, i.org_unit_id, i.visibility
             FROM oams.interfaces i
             JOIN oams.org_units o ON o.org_unit_id = i.org_unit_id
            WHERE o.org_code = 'DESIGN' AND i.slug = %s AND i.status = 'active'
            LIMIT 1""", (SLUG,)).fetchone()
    assert page is not None, "种子里应该有设计部那张已上线的页"

    me = conn.execute("SELECT member_id FROM oams.workforce_members WHERE employee_code = %s",
                      (ADMIN,)).fetchone()["member_id"]
    monkeypatch.setattr(oams.api, "principal_from_request",
                        lambda request: {"member_id": me, "employee_code": ADMIN,
                                         "display_name": ADMIN,
                                         "employment_status": "active"})

    def make_draft():
        """退回待提交：那一屏的标题卡只说「试填不进汇总」，可见范围交给徽章。"""
        conn.execute("UPDATE oams.interfaces SET status = 'pending' WHERE interface_id = %s",
                     (page["interface_id"],))

    def make_public():
        """把它提升成公开——同一件事库里由审核落库，这里直接写行。"""
        conn.execute(
            """UPDATE oams.interfaces
                  SET visibility = 'public', reviewed_by = %s, reviewed_at = now()
                WHERE interface_id = %s""",
            (me, page["interface_id"]))

    def detail():
        client = TestClient(oams.api.app)
        client.cookies.set(settings.web_session_cookie, "workbench-visibility-test")
        return client.get(
            f"/departments/{page['org_unit_id']}/{page['interface_id']}",
            follow_redirects=False)

    try:
        yield {"conn": conn, "detail": detail, "page": page, "make_public": make_public,
               "make_draft": make_draft}
    finally:
        conn.rollback()
        conn.close()


def test_department_page_says_department(workbench):
    response = workbench["detail"]()
    assert response.status_code == 200, response.status_code
    assert DEPT_WORD in response.text
    assert PUBLIC_WORD not in response.text


def test_public_page_says_public(workbench):
    workbench["make_public"]()
    response = workbench["detail"]()
    assert response.status_code == 200, response.status_code
    assert PUBLIC_WORD in response.text
    assert DEPT_WORD not in response.text


def test_badge_labels_the_page_once_not_every_tab(workbench):
    """只在当前这一页标一次：别的页签上不跟着挂可见范围。"""
    response = workbench["detail"]()
    assert response.text.count(f'>{DEPT_WORD}<') == 1


def test_draft_title_card_does_not_repeat_the_audience(workbench):
    """待提交页的标题卡只说「试填不进汇总」：可见范围由徽章说，两句并排是噪音。

    只验标题卡那一段，不搜全页：不进公司汇总的模块本身会渲染「本部门可见，不参与
    公司汇总」（`app/oams/render.py:848`），那是模块级说明，与这句重复无关。全页断言
    会因为它红，红得没有意义。
    """
    workbench["make_draft"]()
    response = workbench["detail"]()
    assert response.status_code == 200, response.status_code
    head = response.text.split('class="row1"', 1)[1].split("</div>", 1)[0]
    assert "试填不进汇总" in head
    assert "本部门可见" not in head
    assert DEPT_WORD in response.text
