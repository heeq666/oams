"""「AI 替人报进度」端到端：建应用 → 取码 → 勾范围换票 → AI 报进度 → 看板出现「AI 代笔」。

这条线老大最在意，必须一口气钉住：票是真的人点出来的、报进去的那一行真记成
agent、看板上真能分辨出是 AI 代笔。缺 `reports:submit` 的票要在门口被挡下。
"""

from __future__ import annotations

import io
import json
import re
import urllib.error
import urllib.request
from pathlib import Path

import pytest
from starlette.testclient import TestClient

import oams.api
from oams import web
from oams.security import issue_session

pytestmark = pytest.mark.db

REPORT_SCOPES = ["work_items:read:dept", "reports:submit"]


@pytest.fixture()
def room(seeded_database, monkeypatch):
    """种子库上一笔可回滚事务，TestClient 走真路由；live 工具的 HTTP 也落回这同一个 TestClient。"""

    import contextlib

    import psycopg
    from psycopg.rows import dict_row

    conn = psycopg.connect(seeded_database.url, row_factory=dict_row)
    conn.execute("SAVEPOINT e2e_agent_report")

    @contextlib.contextmanager
    def _tx():
        yield conn

    monkeypatch.setattr(oams.api, "connection", lambda: _tx())
    monkeypatch.setattr(web, "connection", lambda: _tx())
    # issue_session / principal_for_token 直接用 security 模块自己的 connection 引用，
    # 不 patch 就会另开连接看不到同一事务里的会话与数据。
    import oams.security as oams_security

    monkeypatch.setattr(oams_security, "connection", lambda: _tx())

    client = TestClient(oams.api.app)
    state = {
        "db": seeded_database,
        "conn": conn,
        "client": client,
        "hr_org": str(seeded_database.org_unit_id("HR")),
        "hr_member": seeded_database.member_id("MVP1001"),
    }
    try:
        yield state
    finally:
        conn.execute("ROLLBACK TO SAVEPOINT e2e_agent_report")
        conn.close()


def _as(client: TestClient, member_id) -> None:
    token, _ = issue_session(str(member_id))
    client.cookies.set("oams_session", token)


def _clear_auth(client: TestClient) -> None:
    client.cookies.clear()


def _csrf(html: str) -> str:
    match = re.search(r'name="csrf" value="([^"]+)"', html)
    assert match, "连接页没有表单令牌"
    return match.group(1)


def _issue_code(client: TestClient, scopes: list[str], name: str) -> dict:
    res = client.post("/api/apps/codes", json={"name": name, "scopes": scopes})
    assert res.status_code == 201, res.text
    return res.json()


def _exchange(client: TestClient, code: str) -> dict:
    res = client.post("/api/apps/token", json={"code": code})
    assert res.status_code == 200, res.text
    return res.json()


def _hr_item(conn) -> str:
    row = conn.execute(
        """SELECT w.work_item_id
             FROM oams.work_items w
             JOIN oams.org_units o ON o.org_unit_id = w.org_unit_id
            WHERE w.title = 'MVP演示：招聘进度汇报'
              AND o.org_code = 'HR'
              AND w.status = 'in_progress'"""
    ).fetchone()
    assert row, "种子库里没有 HR 部门进行中的「MVP演示：招聘进度汇报」"
    return str(row["work_item_id"])


def _open_urlopener(client: TestClient):
    """让 live MCP 工具的 urllib 调用落回 TestClient（同一笔事务、真路由）。"""

    class _Resp:
        def __init__(self, response):
            self._response = response
            self._body = response.content

        def read(self):
            return self._body

        def __enter__(self):
            return self

        def __exit__(self, exc_type, exc, tb):
            return False

    def open(request, timeout=20):
        method = request.get_method()
        url = request.full_url
        path = url.split("://", 1)[-1]
        path = "/" + path.split("/", 1)[1] if "/" in path else "/"
        headers = {k: v for k, v in request.header_items()}
        data = request.data
        kwargs = {"headers": headers}
        if data is not None:
            kwargs["content"] = data
        response = client.request(method, path, **kwargs)
        if response.status_code >= 400:
            raise urllib.error.HTTPError(
                url, response.status_code, response.reason_phrase,
                response.headers, io.BytesIO(response.content),
            )
        return _Resp(response)

    return type("Opener", (), {"open": staticmethod(open)})()


def _submit_via_mcp(room, token: str, work_item_id: str, progress: int,
                    *, monkeypatch, tmp_path: Path):
    client = room["client"]
    tmp_path.mkdir(parents=True, exist_ok=True)
    ticket_file = tmp_path / "token.json"
    ticket_file.write_text(json.dumps({"token": token}), encoding="utf-8")
    monkeypatch.setenv("OAMS_BASE_URL", "http://testserver")
    monkeypatch.setenv("OAMS_TOKEN_FILE", str(ticket_file))
    monkeypatch.setattr("oams.mcp.live.urllib.request.urlopen", _open_urlopener(client).open)

    from oams.mcp.live import build_live_registry

    registry = build_live_registry()
    spec = registry.get("oams_submit_progress")
    assert spec is not None, "build_live_registry() 里没有 oams_submit_progress"
    return spec.handler(None, {
        "work_item_id": work_item_id,
        "progress_value": progress,
        "note": "AI 代笔端到端验收",
        "evidence": "端到端用例：凭票代填并回读",
    })


def test_agent_report_full_chain_shows_on_board(room, monkeypatch, tmp_path):
    """建应用→取码→勾范围换票→AI 报进度→看板出现「AI 代笔」与百分比；缺 reports:submit 的票 403。"""

    client = room["client"]
    conn = room["conn"]
    hr_member = room["hr_member"]
    hr_org = room["hr_org"]
    work_item_id = _hr_item(conn)

    # 1. 建应用、取码
    issued = _issue_code(client, REPORT_SCOPES, "E2E 代笔应用")

    # 2. 人登录连接页取 csrf，勾两个范围点允许
    _as(client, hr_member)
    page = client.get(f"/connect/{issued['code']}")
    assert page.status_code == 200, page.text
    approve = client.post(
        f"/connect/{issued['code']}",
        data={"csrf": _csrf(page.text), "scope": REPORT_SCOPES, "days": "7"},
        follow_redirects=False,
    )
    assert approve.status_code in (302, 303), approve.text

    # 3. 换票
    _clear_auth(client)
    ticket = _exchange(client, issued["code"])
    token = ticket["token"]

    # 4. 走 build_live_registry() 的 oams_submit_progress 真填报
    result = _submit_via_mcp(room, token, work_item_id, 42,
                             monkeypatch=monkeypatch, tmp_path=tmp_path)
    body = result.to_dict()
    assert result.ok, json.dumps(body, ensure_ascii=False)
    assert body.get("verified") is True, body
    assert body.get("submitted_via") == "agent", body

    report_id = body["report_id"]
    row = conn.execute(
        "SELECT submitted_via, progress_value FROM oams.work_item_reports WHERE report_id = %s",
        (report_id,),
    ).fetchone()
    assert row is not None, "进展没有真的写进库"
    assert row["submitted_via"] == "agent", row
    assert row["progress_value"] == 42, row

    # 5. 看板出现「AI 代笔」与那个百分比
    _as(client, hr_member)
    board = client.get(f"/board?org={hr_org}")
    assert board.status_code == 200, board.text
    assert "AI 代笔" in board.text, "看板上应出现 AI 代笔标识"
    assert "42%" in board.text or "进度 42%" in board.text, "看板上应出现该条进度百分比"

    # 5b. 没带 reports:submit 的票 403
    read_only = _issue_code(client, ["work_items:read:dept"], "E2E 只读应用")
    _as(client, hr_member)
    ro_page = client.get(f"/connect/{read_only['code']}")
    assert ro_page.status_code == 200, ro_page.text
    ro_approve = client.post(
        f"/connect/{read_only['code']}",
        data={"csrf": _csrf(ro_page.text), "scope": ["work_items:read:dept"], "days": "7"},
        follow_redirects=False,
    )
    assert ro_approve.status_code in (302, 303), ro_approve.text
    _clear_auth(client)
    ro_token = _exchange(client, read_only["code"])["token"]

    ro_result = _submit_via_mcp(room, ro_token, work_item_id, 55,
                                monkeypatch=monkeypatch, tmp_path=tmp_path / "ro")
    ro_body = ro_result.to_dict()
    assert ro_result.ok is False, json.dumps(ro_body, ensure_ascii=False)
    # 站点拒绝无 reports:submit 的票，HTTP 403 由 live 层转成 LIVE_API_ERROR
    assert ro_body.get("status") == 403, ro_body
