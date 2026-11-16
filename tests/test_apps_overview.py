"""已连接应用总览与停用（2026-11-16 负责人派）。

管理员要能回答四个问题：公司里连了哪些 AI、各自连着几个还在用的人、最近一次换票
是什么时候、要不要停。这一组用例钉住四件事，每件都走真路由与真库：

1. 公司级管理员看得到全部应用，含人数、最近使用与建应用的人；按最近使用倒序；
2. 部门级管理员 403——`workforce.grants/manage` 有了不等于能管全公司的接入方名单；
3. 停用之后**原来那张票当场 401**，而且不是只靠「吊销会话」：直接签一张同 provider
   的新会话也进不来，判据在 `principal_for_token` 认应用状态那一步；
4. 停用要写审计、理由必填；启用之后应用能重新取码、重新换票。

数据都造在文件自己的一次性库里（跑完 DROP），不写共享库 55433。
"""

from __future__ import annotations

import json
import re
import sys
import urllib.error
import urllib.parse
import urllib.request
from http.cookiejar import CookieJar
from pathlib import Path

import psycopg
import pytest
from psycopg.rows import dict_row

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "app"))

import conftest as suite  # noqa: E402  pytest 会把 tests/ 放进 sys.path

pytestmark = pytest.mark.db

SCOPES = ["entries:read:dept"]

WORLD_SQL = """
INSERT INTO oams.org_units (org_code, name, unit_type)
VALUES ('GA', '行政部', 'department');

INSERT INTO oams.positions (position_code, title, org_unit_id)
SELECT 'GA_LEAD', '行政负责人', org_unit_id FROM oams.org_units WHERE org_code = 'GA';

INSERT INTO oams.workforce_members (employee_code, display_name, employment_status)
VALUES ('GA001', '行政负责人甲', 'active'),
       ('GA002', '行政专员乙', 'active');

INSERT INTO oams.position_assignments
       (member_id, position_id, assignment_type, status, starts_at, reason, approved_at, approved_by)
SELECT m.member_id, p.position_id, 'primary', 'active', now() - interval '400 days',
       '测试用：初始主岗', now(), m.member_id
  FROM oams.workforce_members m, oams.positions p
 WHERE m.employee_code = 'GA001' AND p.position_code = 'GA_LEAD';

-- 部门级 manage：他管得了自己部门的人与权，但管不到全公司的接入方名单。
INSERT INTO oams.permission_grants
       (subject_type, position_id, resource, action, scope_type, scope_org_unit_id, effect,
        valid_from, valid_until, reason)
SELECT 'position', p.position_id, 'workforce.grants', 'manage', 'org_unit', p.org_unit_id,
       'allow', now() - interval '1 day', now() + interval '30 days', '测试用：部门级管理员'
  FROM oams.positions p WHERE p.position_code = 'GA_LEAD';
"""


@pytest.fixture(scope="module")
def world(db_ready):
    name, url = suite._create_database(db_ready)
    try:
        suite._cli(["db", "init"], url)
        suite._cli(
            ["bootstrap-admin", "--name", "管理员", "--employee-code", "ADMIN001",
             "--org-code", "COMPANY", "--org-name", "公司"],
            url,
        )
        with psycopg.connect(url, autocommit=True) as conn:
            conn.execute(WORLD_SQL)
        with psycopg.connect(url, row_factory=dict_row, autocommit=True) as conn:
            made = {
                "url": url,
                "member": {row["employee_code"]: str(row["member_id"]) for row in conn.execute(
                    "SELECT employee_code, member_id FROM oams.workforce_members")},
            }
        with suite.serve(url) as base:
            made["base"] = base
            yield made
    finally:
        suite._drop_database(db_ready, name)


# ---------------------------------------------------------------------------
# 帮手：JSON 客户端、人（cookie、不跟重定向）、建应用
# ---------------------------------------------------------------------------


def _decode(raw: bytes):
    text = raw.decode("utf-8")
    try:
        return json.loads(text)
    except ValueError:
        return text


def _request(method: str, base: str, path: str, payload: dict | None = None,
             token: str | None = None, cookies: CookieJar | None = None):
    data = json.dumps(payload).encode() if payload is not None else None
    request = urllib.request.Request(base + path, data=data, method=method)
    if data is not None:
        request.add_header("Content-Type", "application/json")
    if token:
        request.add_header("Authorization", "Bearer " + token)
    if cookies is not None and len(cookies):
        request.add_header("Cookie", "; ".join(f"{c.name}={c.value}" for c in cookies))
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(request, timeout=20) as response:
            return response.status, _decode(response.read())
    except urllib.error.HTTPError as error:
        return error.code, _decode(error.read())


def _get(base: str, path: str, token: str | None = None, cookies: CookieJar | None = None):
    return _request("GET", base, path, token=token, cookies=cookies)


def _post(base: str, path: str, payload: dict | None = None, token: str | None = None):
    return _request("POST", base, path, payload=payload, token=token)


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):  # 302/303 要能被断言
        return None


class Human:
    """人那一半：带 cookie、不跟重定向的极简浏览器。"""

    def __init__(self, base: str):
        self.base = base
        self.jar = CookieJar()
        self.opener = urllib.request.build_opener(
            urllib.request.ProxyHandler({}), _NoRedirect,
            urllib.request.HTTPCookieProcessor(self.jar),
        )

    def get(self, path: str) -> tuple[int, str]:
        request = urllib.request.Request(self.base + path)
        try:
            with self.opener.open(request, timeout=20) as response:
                return response.status, response.read().decode()
        except urllib.error.HTTPError as error:
            return error.code, error.read().decode()

    def post(self, path: str, form: dict) -> int:
        payload = urllib.parse.urlencode(form, doseq=True).encode()
        request = urllib.request.Request(self.base + path, data=payload, method="POST")
        request.add_header("Content-Type", "application/x-www-form-urlencoded")
        try:
            with self.opener.open(request, timeout=20) as response:
                return response.status
        except urllib.error.HTTPError as error:
            return error.code


def _ticket(world, employee_code: str) -> str:
    """/v1/* 认 Bearer：给某个成员签一张会话，当管理员的票用。"""

    from oams.security import issue_session

    token, _ = issue_session(world["member"][employee_code], reason="测试用：管理面票")
    return token


def _signed_in_as(world, employee_code: str) -> Human:
    """以某个成员的身份真登录一次，拿到浏览器会话。"""

    from oams.security import issue_session

    human = Human(world["base"])
    token, _ = issue_session(world["member"][employee_code])
    status = human.post("/login", {"token": token})
    assert status in (200, 302, 303), status
    return human


def _new_app(world, name: str, approvers: list[str]) -> dict:
    """真走一遍：应用取码 → 每个人打开那一屏点允许 → 应用把码换成票。"""

    app = {"name": name, "tokens": [], "authorization_ids": []}
    for employee_code in approvers:
        status, code_body = _post(world["base"], "/api/apps/codes",
                                  {"name": name, "scopes": SCOPES})
        assert status == 201, code_body
        app["app_id"] = code_body["app_id"]
        human = _signed_in_as(world, employee_code)
        status, html = human.get(f"/connect/{code_body['code']}")
        assert status == 200, status
        match = re.search(r'name="csrf" value="([^"]+)"', html)
        assert match, "允许那一屏没有表单令牌"
        assert human.post(f"/connect/{code_body['code']}",
                          {"csrf": match.group(1), "scope": SCOPES, "days": "7"}) in (302, 303)
        status, ticket = _post(world["base"], "/api/apps/token", {"code": code_body["code"]})
        assert status == 200, ticket
        app["tokens"].append(ticket["token"])
        app["authorization_ids"].append(ticket["authorization_id"])
    if "app_id" not in app:  # 一个都还没批准过：取一次码就够建出应用行
        status, code_body = _post(world["base"], "/api/apps/codes",
                                  {"name": name, "scopes": SCOPES})
        assert status == 201, code_body
        app["app_id"] = code_body["app_id"]
    return app


def _set_status(world, app_id: str, status: str, reason: str, token: str | None = None):
    return _request("POST", world["base"], f"/v1/apps/{app_id}/status",
                    payload={"status": status, "reason": reason},
                    token=token or _ticket(world, "ADMIN001"))


def _set_status_without_reason(world, app_id: str):
    return _request("POST", world["base"], f"/v1/apps/{app_id}/status",
                    payload={"status": "disabled"}, token=_ticket(world, "ADMIN001"))


def _rows(world, sql: str, args=()):
    with psycopg.connect(world["url"], row_factory=dict_row, autocommit=True) as conn:
        return conn.execute(sql, args).fetchall()


def _app_row(world, app_id: str) -> dict:
    rows = _rows(world, "SELECT * FROM oams.connected_apps WHERE app_id = %s", (app_id,))
    assert len(rows) == 1
    return rows[0]


# ---------------------------------------------------------------------------
# ① 管理员看全公司
# ---------------------------------------------------------------------------


def test_a_company_admin_sees_every_app_with_live_member_counts(world):
    used = _new_app(world, "请假审批助手-" + uuid_tail(), ["ADMIN001", "GA001"])
    idle = _new_app(world, "协作台助手-" + uuid_tail(), [])

    status, body = _get(world["base"], "/v1/apps", token=_ticket(world, "ADMIN001"))
    assert status == 200, body
    assert body["total"] == len(body["apps"])
    # 合计不是「列表长度」的另一种写法：它得是库里这张表的总数。
    assert body["total"] == _rows(world, "SELECT count(*) AS n FROM oams.connected_apps")[0]["n"]

    by_name = {row["name"]: row for row in body["apps"]}
    mine = by_name[used["name"]]
    assert mine["app_id"] == used["app_id"]
    assert mine["status"] == "active"
    assert mine["authorized_members"] == 2
    assert mine["last_token_issued_at"] is not None
    assert mine["owner_name"] == "管理员"
    assert mine["created_at"] is not None

    other = by_name[idle["name"]]
    assert other["authorized_members"] == 0
    assert other["last_token_issued_at"] is None
    assert other["owner_name"] is None

    # 最近用过的那一行排在从没用过的前面。
    order = [row["name"] for row in body["apps"]]
    assert order.index(used["name"]) < order.index(idle["name"])


def uuid_tail() -> str:
    import uuid

    return uuid.uuid4().hex[:6]


# ---------------------------------------------------------------------------
# ② 部门级管理员管不到全公司的名单
# ---------------------------------------------------------------------------


def test_a_department_manager_is_refused_and_an_anonymous_caller_too(world):
    target = _new_app(world, "演示助手-" + uuid_tail(), [])

    anonymous_status, _ = _get(world["base"], "/v1/apps")
    assert anonymous_status == 401

    department = _ticket(world, "GA001")
    status, body = _get(world["base"], "/v1/apps", token=department)
    assert status == 403, body
    assert "公司级管理员" in body["detail"]

    status, body = _set_status(world, target["app_id"], "disabled", "部门级想停别人", department)
    assert status == 403, body
    assert _app_row(world, target["app_id"])["status"] == "active"


# ---------------------------------------------------------------------------
# ③ 停用：手里那张票当场作废，且不是只靠吊销会话
# ---------------------------------------------------------------------------


def test_disabling_an_app_kills_a_ticket_already_in_hand(world):
    app = _new_app(world, "审批助手-" + uuid_tail(), ["GA001"])
    token = app["tokens"][0]
    status, body = _get(world["base"], "/v1/me", token=token)
    assert status == 200, body

    status, body = _set_status(world, app["app_id"], "disabled", "接入方要下线一阵子")
    assert status == 200, body
    assert body["status"] == "disabled"
    assert body["previous_status"] == "active"
    assert body["changed"] is True
    assert body["sessions_revoked"] >= 1

    status, body = _get(world["base"], "/v1/me", token=token)
    assert status == 401, body

    # 换一条路证明判据不只在「吊销会话」：绕开停用时的吊销，直接签一张同 provider
    # 的票——`principal_for_token` 认应用状态，它同样进不来。
    from oams.security import issue_session

    fresh, _ = issue_session(world["member"]["GA001"],
                             provider=f"connected-app:{app['app_id']}")
    status, body = _get(world["base"], "/v1/me", token=fresh)
    assert status == 401, body

    assert _app_row(world, app["app_id"])["status"] == "disabled"


# ---------------------------------------------------------------------------
# ④ 理由必填、未知应用 404
# ---------------------------------------------------------------------------


def test_disabling_requires_a_reason(world):
    app = _new_app(world, "免登录助手-" + uuid_tail(), [])

    status, body = _set_status(world, app["app_id"], "disabled", "   ")
    assert status == 422, body
    assert "理由" in body["detail"]

    code, body = _set_status_without_reason(world, app["app_id"])
    assert code == 422, body

    assert _app_row(world, app["app_id"])["status"] == "active"

    missing = "00000000-0000-0000-0000-000000000000"
    status, body = _set_status(world, missing, "disabled", "地址写错了")
    assert status == 404, body


# ---------------------------------------------------------------------------
# ⑤ 停用要留审计
# ---------------------------------------------------------------------------


def test_a_status_change_leaves_an_audit_event_with_the_reason(world):
    app = _new_app(world, "审计用助手-" + uuid_tail(), [])
    reason = "权限范围过大，先停一下"
    status, body = _set_status(world, app["app_id"], "disabled", reason)
    assert status == 200, body

    rows = _rows(
        world,
        """SELECT event_type, actor_member_id, reason, after_state, metadata
             FROM oams.workforce_audit_events
            WHERE subject_type = 'connected_app' AND subject_id = %s
            ORDER BY occurred_at""",
        (app["app_id"],))
    assert len(rows) == 1, rows
    event = rows[0]
    assert event["event_type"] == "app.status.disabled"
    assert str(event["actor_member_id"]) == world["member"]["ADMIN001"]
    assert app["name"] in event["reason"] and reason in event["reason"]
    assert event["after_state"]["status"] == "disabled"
    assert event["metadata"]["app_id"] == app["app_id"]


# ---------------------------------------------------------------------------
# ⑥ 停用可逆：启用之后能重新取码、重新换票
# ---------------------------------------------------------------------------


def test_reenabling_brings_the_app_back(world):
    app = _new_app(world, "可恢复助手-" + uuid_tail(), [])
    status, _ = _set_status(world, app["app_id"], "disabled", "先停一下")
    assert status == 200

    status, body = _post(world["base"], "/api/apps/codes",
                         {"name": app["name"], "scopes": SCOPES})
    assert status == 409, body  # 停用期间取不到新码

    status, body = _set_status(world, app["app_id"], "active", "排查完了，恢复")
    assert status == 200, body
    assert body["status"] == "active" and body["changed"] is True
    assert _app_row(world, app["app_id"])["status"] == "active"

    status, code_body = _post(world["base"], "/api/apps/codes",
                              {"name": app["name"], "scopes": SCOPES})
    assert status == 201, code_body
    human = _signed_in_as(world, "GA002")
    status, html = human.get(f"/connect/{code_body['code']}")
    assert status == 200, status
    match = re.search(r'name="csrf" value="([^"]+)"', html)
    assert match
    assert human.post(f"/connect/{code_body['code']}",
                      {"csrf": match.group(1), "scope": SCOPES, "days": "7"}) in (302, 303)
    status, ticket = _post(world["base"], "/api/apps/token", {"code": code_body["code"]})
    assert status == 200, ticket
    status, body = _get(world["base"], "/v1/me", token=ticket["token"])
    assert status == 200, body
