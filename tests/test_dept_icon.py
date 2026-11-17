"""左栏部门图标：系统管理员自己挑，改的是全站导航的视觉。

四件事钉在这里：挑中的键真的落到 `org_units.icon_key` 并顺着 `_shell_rail` 走到左栏；
部门级管理员改不了（`workforce.grants/manage` 管的是自己部门里的人与权，不是全站视觉）；
清单外的名字一律拒、库里一个字都不留；空串等于「不挑了，回到自动认」。

数据自己造、整笔事务结束时回滚，不依赖种子库以外的东西。
"""

from __future__ import annotations

import contextlib
import hashlib
import hmac

import pytest
from starlette.testclient import TestClient

import oams.api
from oams import web
from oams.config import settings

pytestmark = pytest.mark.db

PLATFORM = "ADMIN001"      # 系统管理员：`workforce.grants/manage` 且公司级
DESIGN_LEAD = "DESIGN001"  # 部门管理员：本部门里管人管权，但改不了全站视觉
PURPOSE = "oams:dept-icon:v1"


@contextlib.contextmanager
def _one_transaction(conn):
    yield conn


def _csrf(cookie: str, purpose: str = PURPOSE) -> str:
    """令牌就是拿会话 cookie 按用途签一次，跟 `web._form_token` 同一把钥。"""
    return hmac.new(cookie.encode(), purpose.encode(), hashlib.sha256).hexdigest()


@pytest.fixture()
def room(seeded_database, monkeypatch):
    import psycopg
    from psycopg.rows import dict_row

    conn = psycopg.connect(seeded_database.url, row_factory=dict_row)
    monkeypatch.setattr(web, "connection", lambda: _one_transaction(conn))
    monkeypatch.setattr(oams.api, "connection", lambda: _one_transaction(conn))

    def unit(code):
        row = conn.execute("SELECT org_unit_id FROM oams.org_units WHERE org_code = %s",
                           (code,)).fetchone()
        assert row is not None, f"{code} 不在种子库里"
        return row["org_unit_id"]

    people = {code: conn.execute(
        "SELECT member_id FROM oams.workforce_members WHERE employee_code = %s",
        (code,)).fetchone()["member_id"]
        for code in (PLATFORM, DESIGN_LEAD)}

    # 部门级管理员手里那份 `workforce.grants/manage`：够它进设置页，不够它改全站图标。
    conn.execute(
        """INSERT INTO oams.permission_grants
              (subject_type, member_id, resource, action, scope_type, scope_org_unit_id,
               valid_from, valid_until, reason)
           VALUES ('member', %s, 'workforce.grants', 'manage', 'org_unit', %s,
                   now() - interval '1 day', now() + interval '60 days', 'test fixture')""",
        (people[DESIGN_LEAD], unit("DESIGN")))

    state = {"me": PLATFORM, "cookie": "dept-icon-test"}

    def _principal(request):
        return {"member_id": people[state["me"]],
                "employee_code": state["me"],
                "display_name": state["me"],
                "employment_status": "active"}

    monkeypatch.setattr(oams.api, "principal_from_request", _principal)

    captured: list[dict] = []
    original = web.TEMPLATES.TemplateResponse

    def _capture(request, name, context=None, *args, **kwargs):
        if name == "settings.html":
            captured.append(dict(context or {}))
        return original(request, name, context, *args, **kwargs)

    monkeypatch.setattr(web.TEMPLATES, "TemplateResponse", _capture)

    def client() -> TestClient:
        made = TestClient(oams.api.app)
        made.cookies.set(settings.web_session_cookie, state["cookie"])
        return made

    def as_(code):
        state["me"] = code

    def submit(icon_key, *, org_code="DESIGN", token=None, follow=True):
        return client().post(
            f"/settings/departments/{unit(org_code)}/icon",
            data={"csrftoken": token if token is not None else _csrf(state["cookie"]),
                  "icon_key": icon_key},
            follow_redirects=follow)

    def stored(org_code="DESIGN"):
        return conn.execute("SELECT icon_key FROM oams.org_units WHERE org_code = %s",
                            (org_code,)).fetchone()["icon_key"]

    def audits():
        # 不排序：审计行的 occurred_at 默认 now()，同一事务里是同一个值（事务开始时刻），
        # event_id 又是随机 uuid——按哪个都排不出「谁先谁后」。要证明先挑了再清空，
        # 就看每条自己的 before/after，而不是看它们在结果里的次序。
        return conn.execute(
            """SELECT actor_member_id, reason, before_state, after_state, metadata
                 FROM oams.workforce_audit_events
                WHERE event_type = 'dept.icon.changed'""").fetchall()

    def rail_items(org_code="DESIGN"):
        """左栏怎么收到这颗图标：按人查一遍部门行，再交给 `_shell_rail` 排版。"""
        rows = conn.execute(
            """SELECT org_unit_id, org_code, name, icon_key FROM oams.org_units
                WHERE status = 'active' AND unit_type <> 'company' ORDER BY name""").fetchall()
        items = oams.api._shell_rail("/departments/" + str(unit(org_code)),
                                     {"progress": True}, rows, unit(org_code), {})
        return {item["label"]: item for item in items}, rows

    made = {"conn": conn, "client": client, "as_": as_, "submit": submit, "stored": stored,
            "audits": audits, "rail_items": rail_items, "captured": captured, "unit": unit,
            "people": people}
    try:
        yield made
    finally:
        conn.rollback()
        conn.close()


def test_a_system_admin_picks_an_icon_and_the_rail_carries_it(room):
    """挑中的键落库、走到左栏，并留一条能读懂的审计。"""
    room["as_"](PLATFORM)
    response = room["submit"]("wallet")
    assert response.status_code == 200
    assert response.url.params.get("changed") == "icon"
    assert room["stored"]() == "wallet"

    items, rows = room["rail_items"]()
    assert items["设计部"]["icon_key"] == "wallet"
    assert items["设计部"]["code"] == "DESIGN"

    audit = room["audits"]()
    assert len(audit) == 1
    assert audit[0]["actor_member_id"] == room["people"][PLATFORM]
    assert audit[0]["reason"] == "把「设计部」的图标改成 wallet"
    assert audit[0]["after_state"]["icon_key"] == "wallet"
    assert audit[0]["before_state"]["icon_key"] is None
    assert audit[0]["metadata"]["org_name"] == "设计部"


def test_a_department_admin_may_not_touch_the_site_wide_icon(room):
    """部门级 `workforce.grants/manage` 够进设置页，但不够改全站视觉。"""
    room["as_"](DESIGN_LEAD)
    response = room["submit"]("wallet")
    assert response.status_code == 200
    assert response.url.params.get("error") == "denied"
    assert room["stored"]() is None
    assert room["audits"]() == []


def test_an_unknown_icon_key_is_refused_and_nothing_changes(room):
    room["as_"](PLATFORM)
    response = room["submit"]("not-a-real-lucide-name")
    assert response.status_code == 200
    assert response.url.params.get("error") == "unknown-icon"
    assert room["stored"]() is None
    assert room["audits"]() == []


def test_an_empty_key_clears_it_back_to_the_automatic_one(room):
    """空串 = 不挑了：列回 NULL，左栏拿到 None 交给模板按代码与名字自动认。"""
    room["as_"](PLATFORM)
    room["submit"]("banknote")
    assert room["stored"]() == "banknote"

    response = room["submit"]("")
    assert response.status_code == 200
    assert response.url.params.get("changed") == "icon"
    assert room["stored"]() is None
    items, _rows = room["rail_items"]()
    assert items["设计部"]["icon_key"] is None

    audit = room["audits"]()
    assert {row["reason"] for row in audit} == {
        "把「设计部」的图标改成 banknote",
        "把「设计部」的图标改回自动认",
    }
    # 顺序不靠对比序：清空那条自己写着「从 banknote 改回自动」，前一条写着「从无到 banknote」。
    cleared = [row for row in audit if row["after_state"]["icon_key"] is None]
    assert len(cleared) == 1
    assert cleared[0]["before_state"]["icon_key"] == "banknote"
    picked = [row for row in audit if row["after_state"]["icon_key"] == "banknote"]
    assert len(picked) == 1
    assert picked[0]["before_state"]["icon_key"] is None


def test_a_foreign_form_token_is_refused_before_touching_anything(room):
    """别处的页面替我提交：403，不是「提示一下」——这种提交不是本人发起的。"""
    room["as_"](PLATFORM)
    response = room["submit"]("wallet", token=_csrf("some-other-session"))
    assert response.status_code == 403
    assert room["stored"]() is None
    assert room["audits"]() == []


def test_the_settings_page_hands_the_same_list_and_a_token_to_the_template(room):
    """清单、令牌、能不能挑，全在页面上下文里交给模板，不让模板自己拼一把钥。"""
    room["as_"](PLATFORM)
    page = room["client"]().get("/settings")
    assert page.status_code == 200
    context = room["captured"][-1]
    assert tuple(context["icon_keys"]) == tuple(oams.api.DEPARTMENT_ICON_KEYS)
    assert "wallet" in context["icon_keys"]
    assert context["icon_csrf"] == _csrf("dept-icon-test")
    assert context["can_pick_icon"] is True
    assert {row["org_code"]: row["icon_key"] for row in context["org_units"]}["DESIGN"] is None

    room["as_"](DESIGN_LEAD)
    assert room["client"]().get("/settings").status_code == 200
    assert room["captured"][-1]["can_pick_icon"] is False
