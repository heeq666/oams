"""三个走 HTTP 的 MCP 工具，以及它们背后那两个接口。

工具本身不连数据库：它带着应用票调 `/v1`，跟外部 AI 自己用 curl 是同一套规矩。
所以这里也起一个真站点、拿一张真票，不 mock——mock 掉的那一层正是要验的。

三条边界最要紧：
- 没票、没配地址、票过期，都要说人话，**不许静默退回沙盒**；
- 坏描述符要指出是哪一条、在哪个位置、怎么改，而不是一个 traceback；
- 送审成不成看回读到的 status，`POST` 返回 200 不算。
"""

from __future__ import annotations

import base64
import json
import sys
import urllib.error
import urllib.request
import uuid
from datetime import datetime, timedelta, timezone
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "app"))

import conftest as suite  # noqa: E402  pytest 会把 tests/ 放进 sys.path
import test_connected_apps as edges  # noqa: E402  同一套真客户端与建票流程

pytestmark = pytest.mark.db

REPO = Path(__file__).resolve().parents[1]
GA_DESCRIPTOR = json.loads(
    (REPO / "data" / "neutral-demo-ga-parcel-lookup.json").read_text(encoding="utf-8")
)


# ---------------------------------------------------------------------------
# 一个自己的世界：库、公司管理员、GA 部，外加一个「部门里但不是作者」的人
# ---------------------------------------------------------------------------


@pytest.fixture(scope="module")
def world(db_ready):
    import psycopg

    name, url = suite._create_database(db_ready)
    try:
        suite._cli(["db", "init"], url)
        suite._cli(
            ["bootstrap-admin", "--name", "管理员", "--employee-code", "ADMIN001",
             "--org-code", "COMPANY", "--org-name", "公司"],
            url,
        )
        with psycopg.connect(url, autocommit=True) as conn:
            conn.execute(
                """INSERT INTO oams.org_units (org_code, name, unit_type, parent_org_unit_id)
                   SELECT 'GA', '行政部', 'department', org_unit_id
                     FROM oams.org_units WHERE org_code = 'COMPANY'"""
            )
            conn.execute(
                """INSERT INTO oams.positions (position_code, title, org_unit_id)
                   SELECT 'GA_LEAD', '行政负责人', org_unit_id
                     FROM oams.org_units WHERE org_code = 'GA'"""
            )
            admin_id = conn.execute(
                "SELECT member_id FROM oams.workforce_members WHERE employee_code = 'ADMIN001'"
            ).fetchone()[0]
        colleague = _sql(
            url,
            """WITH baru AS (
                   INSERT INTO oams.workforce_members (employee_code, display_name, employment_status)
                   VALUES ('GA001', '行政同事', 'active')
                   RETURNING member_id)
               INSERT INTO oams.position_assignments
                      (member_id, position_id, assignment_type, status, starts_at, reason)
               SELECT baru.member_id, p.position_id, 'primary', 'active', now() - interval '1 day',
                      '用例：给 GA 部挂一个不是作者的人'
                 FROM baru, oams.positions p WHERE p.position_code = 'GA_LEAD'
               RETURNING member_id""",
        )
        colleague_id = str(colleague[0]["member_id"])
        _sql(
            url,
            """INSERT INTO oams.permission_grants
                   (subject_type, member_id, resource, action, scope_type, valid_until, reason,
                    approved_by, approved_at)
               SELECT 'member', %s, 'workforce.reports', wanted.action, 'all',
                      now() + interval '30 days', '用例：填报的读写，不给公司级范围',
                      %s, now()
                 FROM (VALUES ('read'), ('submit')) AS wanted(action)""",
            (colleague_id, colleague_id),
        )
        with suite.serve(url) as base:
            yield {"url": url, "base": base, "admin_member_id": str(admin_id),
                   "colleague_member_id": colleague_id}
    finally:
        suite._drop_database(db_ready, name)


def _sql(url: str, sql: str, args=()):
    """直接改这个世界里的行（例如把页推到 active），走自己的连接。"""

    import psycopg
    from psycopg.rows import dict_row

    with psycopg.connect(url, row_factory=dict_row) as conn:
        cursor = conn.execute(sql, args)
        rows = cursor.fetchall() if cursor.description is not None else []
        conn.commit()
    return rows


def _get_json(base: str, path: str, token: str) -> tuple[int, object]:
    request = urllib.request.Request(base + path, headers={"Authorization": "Bearer " + token})
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(request, timeout=20) as response:
            return response.status, edges._decode(response.read())
    except urllib.error.HTTPError as error:
        return error.code, edges._decode(error.read())


def _session_token(member_id: str) -> str:
    """给某个人签一张普通会话票（不是应用票）：验「谁在送」时用它最直接。"""

    from oams.security import issue_session

    token, _ = issue_session(member_id)
    return token


def _app_ticket(world, scopes: list[str] | None = None) -> dict:
    scopes = scopes or ["interfaces:draft"]
    code = edges._issue_code(world, scopes, name="用例应用")
    assert edges._allow(world, code["code"], scopes) in (302, 303)
    status, ticket = edges._exchange(world, code["code"])
    assert status == 200, ticket
    ticket.setdefault("app_id", code["app_id"])
    ticket.setdefault("scopes", scopes)
    return ticket


def _submit(world, page: dict, token: str) -> tuple[int, object]:
    return edges._post_json(world["base"], f"/v1/interfaces/{page['interface_id']}/submit",
                            None, token=token)


def _status_of(world, interface_id: str) -> str:
    rows = _sql(world["url"], "SELECT status FROM oams.interfaces WHERE interface_id = %s",
                (interface_id,))
    return rows[0]["status"]


def _audit_rows(world, interface_id: str) -> list[dict]:
    return _sql(
        world["url"],
        """SELECT event_type, reason, metadata FROM oams.workforce_audit_events
            WHERE subject_id = %s ORDER BY occurred_at""",
        (interface_id,),
    )


# ---------------------------------------------------------------------------
# ① 送审：草稿 -> pending，拒绝的话每句都得是人话
# ---------------------------------------------------------------------------


def test_submitting_a_draft_puts_it_in_the_department_queue(world):
    ticket = _app_ticket(world, ["interfaces:draft"])
    page = edges._create_page(world, "mcp-submit-" + uuid.uuid4().hex[:6])

    status, body = _submit(world, page, ticket["token"])
    assert status == 200, body
    assert body["status"] == "pending"
    assert body["review_stage"] == "department"
    assert _status_of(world, page["interface_id"]) == "pending"

    rows = [row for row in _audit_rows(world, page["interface_id"])
            if row["event_type"] == "interface.review_requested"]
    assert rows, "送审没有留下审计"
    assert "提交了页面送审" in rows[-1]["reason"]
    assert (rows[-1]["metadata"] or {}).get("app_id") == ticket["app_id"]


def test_resubmitting_a_pending_page_is_a_409_that_says_why(world):
    ticket = _app_ticket(world, ["interfaces:draft"])
    page = edges._create_page(world, "mcp-twice-" + uuid.uuid4().hex[:6])
    assert _submit(world, page, ticket["token"])[0] == 200

    status, body = _submit(world, page, ticket["token"])
    assert status == 409, body
    assert "已提交" in body["error"] and "等待审核" in body["error"]
    assert _status_of(world, page["interface_id"]) == "pending", "被拒的那次不许改状态"


def test_an_active_page_cannot_be_sent_again(world):
    ticket = _app_ticket(world, ["interfaces:draft"])
    page = edges._create_page(world, "mcp-active-" + uuid.uuid4().hex[:6])
    # 直接改库到 active：这条验的是送审的拒绝，不是审核流程本身
    _sql(world["url"], "UPDATE oams.interfaces SET status = 'active' WHERE interface_id = %s",
         (page["interface_id"],))

    status, body = _submit(world, page, ticket["token"])
    assert status == 409, body
    assert "已启用" in body["error"]
    assert _status_of(world, page["interface_id"]) == "active"


def test_a_colleague_in_the_same_department_cannot_submit_your_page(world):
    page = edges._create_page(world, "mcp-author-" + uuid.uuid4().hex[:6])

    colleague = _session_token(world["colleague_member_id"])
    status, body = _submit(world, page, colleague)
    assert status == 403, body
    assert "非本人创建" in (body.get("detail") or body.get("error") or ""), body
    assert _status_of(world, page["interface_id"]) == "draft", "别人的手不许把页推上去"

    # 作者自己送得成——不然那不是「限制替别人」，是「谁都送不了」
    author = _session_token(world["admin_member_id"])
    status, body = _submit(world, page, author)
    assert status == 200, body
    assert _status_of(world, page["interface_id"]) == "pending"


# ---------------------------------------------------------------------------
# ② /v1/me：这个人能给哪些部门建页（岗位码也只能从这里拿）
# ---------------------------------------------------------------------------


def test_a_company_admin_can_build_in_every_department(world):
    token = _session_token(world["admin_member_id"])
    status, body = _get_json(world["base"], "/v1/me", token)
    assert status == 200, body
    assert body["writable_all"] is True
    codes = [unit["org_code"] for unit in body["writable_org_units"]]
    assert "GA" in codes and "COMPANY" in codes, codes
    ga = next(unit for unit in body["writable_org_units"] if unit["org_code"] == "GA")
    assert [position["position_code"] for position in ga["positions"]] == ["GA_LEAD"]
    assert "公司级" in body["writable_note"]


def test_a_department_member_only_gets_their_own_department(world):
    token = _session_token(world["colleague_member_id"])
    status, body = _get_json(world["base"], "/v1/me", token)
    assert status == 200, body
    assert body["writable_all"] is False
    assert [unit["org_code"] for unit in body["writable_org_units"]] == ["GA"]
    assert "仅可在以下部门建页" in body["writable_note"] and "GA" in body["writable_note"]


# ---------------------------------------------------------------------------
# ③ 三个工具：没票不降级、坏描述符说人话、送审后回读
# ---------------------------------------------------------------------------


def _tool_client(world, monkeypatch, token_file: Path) -> None:
    """把工具指到这个站点与这张票文件上。"""

    monkeypatch.setenv("OAMS_BASE_URL", world["base"])
    monkeypatch.setenv("OAMS_TOKEN_FILE", str(token_file))


def _write_token(path: Path, token: str, days: int = 1) -> Path:
    expires = datetime.now(timezone.utc) + timedelta(days=days)
    path.write_text(json.dumps({"token": token, "expires_at": expires.isoformat()}))
    return path


def _call(name: str, arguments: dict | None = None):
    from oams.mcp.live import build_live_registry

    return build_live_registry().call(name, arguments or {})


def test_the_tools_say_where_to_get_a_ticket_instead_of_falling_back(world, monkeypatch, tmp_path):
    _tool_client(world, monkeypatch, tmp_path / "no-such-token.json")
    result = _call("oams_departments")
    assert result.ok is False
    assert result.error_code == "LIVE_CONFIG_ERROR"
    message = result.payload["message"]
    assert "还没拿到票" in message
    assert "skills/oams-connect" in message, "要告诉人去哪拿票"

    monkeypatch.delenv("OAMS_BASE_URL", raising=False)
    result = _call("oams_departments")
    assert result.ok is False and result.error_code == "LIVE_CONFIG_ERROR"
    assert "OAMS_BASE_URL" in result.payload["message"]


def test_an_expired_ticket_says_so_and_does_not_pretend(world, monkeypatch, tmp_path):
    token = _session_token(world["admin_member_id"])
    path = _write_token(tmp_path / "expired.json", token, days=-1)
    _tool_client(world, monkeypatch, path)
    result = _call("oams_departments")
    assert result.ok is False and result.error_code == "LIVE_CONFIG_ERROR"
    assert "到期" in result.payload["message"]


def test_check_descriptor_explains_three_kinds_of_mistakes_in_chinese(world, monkeypatch, tmp_path):
    path = _write_token(tmp_path / "token.json", _session_token(world["admin_member_id"]))
    _tool_client(world, monkeypatch, path)

    unknown_codes = dict(GA_DESCRIPTOR, org_unit_code="NOPE", position_codes=["NOPE_LEAD"])
    result = _call("oams_check_descriptor", {"descriptor": unknown_codes})
    assert result.ok is False and result.error_code == "DESCRIPTOR_INVALID"
    problems = "\n".join(result.payload["problems"])
    assert "不在你可建的部门里" in problems, problems
    assert "不在这个部门里" in problems, problems

    bad_module = json.loads(json.dumps(GA_DESCRIPTOR))
    bad_module["modules"] = [dict(bad_module["modules"][0], type="flying_carousel")]
    result = _call("oams_check_descriptor", {"descriptor": bad_module})
    assert result.ok is False
    assert "不在白名单里" in "\n".join(result.payload["problems"])

    no_map_to = json.loads(json.dumps(GA_DESCRIPTOR))
    no_map_to["fields"][0].pop("map_to", None)
    result = _call("oams_check_descriptor", {"descriptor": no_map_to})
    assert result.ok is False
    assert "缺 map_to" in "\n".join(result.payload["problems"])


def test_submit_page_builds_a_draft_and_reads_the_status_back(world, monkeypatch, tmp_path):
    token = _session_token(world["admin_member_id"])
    _tool_client(world, monkeypatch, _write_token(tmp_path / "token.json", token))
    slug = "mcp-tool-" + uuid.uuid4().hex[:6]

    result = _call("oams_submit_page",
                   {"slug": slug, "name": "工具建的页", "descriptor": GA_DESCRIPTOR})
    assert result.ok is True, result.payload
    interface_id = result.payload["interface_id"]
    assert result.payload["verified_status"] == "pending"
    assert "回读确认" in result.payload["summary"]
    assert _status_of(world, interface_id) == "pending"
    rows = [row for row in _audit_rows(world, interface_id)
            if row["event_type"] == "interface.review_requested"]
    assert rows, "工具送审也要在审计里留痕"


# ---------------------------------------------------------------------------
# ④ 让 AI 读得见、填得进、按得动：页面清单 / 条目 / 动作 / 签页
# ---------------------------------------------------------------------------

GA_ACTIONS = [
    {"key": "collect", "label": "已取走", "from": ["待取"], "to": "已取"},
    {"key": "return", "label": "退回", "from": ["待取"], "to": "退回", "note": True},
]


def _descriptor_with_actions(*, records: bool = False) -> dict:
    descriptor = json.loads(json.dumps(GA_DESCRIPTOR))
    descriptor["actions"] = GA_ACTIONS
    if records:
        descriptor["queries"] = {"work-items": {"sort": "reported_at_desc", "page_size": 10}}
        descriptor["modules"] = [
            {"key": "rows", "type": "rows", "children": [
                {"key": "list", "type": "record_list", "params": {
                    "fields": ["title", "state_word"], "filter": ["state_word"],
                    "search": True, "sort": "reported_at_desc", "page_size": 10,
                    "query_key": "work-items"}},
                {"key": "external", "type": "external_lookup", "params": {
                    "source": "catalog", "sections": ["stock"]}},
                {"key": "detail", "type": "record_detail", "params": {
                    "fields": ["title", "parcel_no", "state_word"]}},
            ]},
        ]
    return descriptor


def _ticket_tools(world, monkeypatch, tmp_path, scopes: list[str] | None = None) -> dict:
    """一张能建页、能填、能读、能签的票，装到工具的环境里。"""
    scopes = scopes or ["interfaces:draft", "entries:read:dept", "entries:write",
                        "interfaces:review", "queries:execute"]
    ticket = _app_ticket(world, scopes)
    _tool_client(world, monkeypatch, _write_token(tmp_path / "token.json", ticket["token"]))
    return ticket


def _a_page_via_tool(descriptor: dict | None = None, *, active: bool = False) -> tuple[str, str]:
    """用工具建一页并送审；可选由测试授权签为 active。"""
    slug = "mcp-act-" + uuid.uuid4().hex[:6]
    result = _call("oams_submit_page", {"slug": slug, "name": "有动作的页",
                                        "descriptor": descriptor or _descriptor_with_actions()})
    assert result.ok is True, result.payload
    interface_id = result.payload["interface_id"]
    if active:
        reviewed = _call("oams_review_page", {"interface_id": interface_id, "decision": "approve"})
        assert reviewed.ok is True, reviewed.payload
        assert reviewed.payload["status"] == "active"
    return interface_id, slug


def test_the_ai_finds_the_pages_of_a_department_instead_of_asking_for_ids(world, monkeypatch,
                                                                         tmp_path):
    _ticket_tools(world, monkeypatch, tmp_path)
    interface_id, slug = _a_page_via_tool()

    result = _call("oams_department_pages", {"org_code": "GA"})
    assert result.ok is True, result.payload
    pages = result.payload["pages"]
    mine = [page for page in pages if page["slug"] == slug]
    assert mine and mine[0]["interface_id"] == interface_id
    assert mine[0]["status"] == "pending", "送审后清单里该是待审核"
    assert "待审核" in result.payload["summary"] and interface_id in result.payload["summary"]

    missing = _call("oams_department_pages", {"org_code": "NOPE"})
    assert missing.ok is False and missing.error_code == "LIVE_API_ERROR"
    assert "部门不存在" in missing.payload["message"]


def test_declared_query_executes_internal_record_list_through_live_tool(world, monkeypatch, tmp_path):
    _ticket_tools(world, monkeypatch, tmp_path)
    interface_id, _ = _a_page_via_tool(_descriptor_with_actions(records=True), active=True)
    submitted = _call("oams_submit_entry", {
        "interface_id": interface_id,
        "values": {"title": "查询验收条目", "parcel_no": "OA-QUERY-1", "state_word": "待取"},
    })
    assert submitted.ok is True, submitted.payload

    result = _call("oams_execute_declared_query", {
        "interface_id": interface_id, "module_key": "list", "query": "查询验收",
        "filters": {"state_word": "待取", "parcel_no": "越权字段"},
        "sort": "reported_at_desc", "page_size": 10,
    })
    assert result.ok is True, result.payload
    assert result.payload["query_type"] == "entries"
    assert result.payload["total"] == 1
    assert result.payload["rows"][0]["entry_id"] == submitted.payload["entry_id"]
    assert set(result.payload["rows"][0]["values"]) <= {"title", "state_word"}
    assert "actions" not in result.payload["rows"][0]


def test_declared_query_tool_is_registered_read_only():
    from oams.mcp.live import LIVE_TOOLS_BY_NAME

    tool = LIVE_TOOLS_BY_NAME["oams_execute_declared_query"]
    assert tool.read_only is True
    assert set(tool.input_schema["properties"]) == {
        "interface_id", "module_key", "query", "filters", "sort", "page", "page_size"}
    assert "interface_id" in tool.input_schema["required"]
    assert "module_key" in tool.input_schema["required"]


def test_declared_query_needs_separate_scope_for_external_lookup(world, monkeypatch, tmp_path):
    _ticket_tools(world, monkeypatch, tmp_path,
                  ["interfaces:draft", "interfaces:review"])
    interface_id, _ = _a_page_via_tool(_descriptor_with_actions(records=True), active=True)
    result = _call("oams_execute_declared_query", {
        "interface_id": interface_id, "module_key": "external", "query": "x"})
    assert result.ok is False and result.error_code == "LIVE_API_ERROR"
    assert "执行页面已声明的只读查询" in result.payload["message"]


def test_declared_external_query_uses_admin_source_and_page_projection(world, monkeypatch, tmp_path):
    from contextlib import asynccontextmanager
    from types import SimpleNamespace

    from oams import external_sources

    _ticket_tools(world, monkeypatch, tmp_path,
                  ["interfaces:draft", "interfaces:review", "queries:execute"])
    interface_id, slug = _a_page_via_tool(_descriptor_with_actions(records=True), active=True)
    source = external_sources.Source(
        endpoint="https://example.invalid/mcp", tool="search", pages={f"GA/{slug}"},
        title_key="name", identifier_key="code",
        sections={"stock": {"label": "库存", "columns": [
            {"key": "available", "label": "可用量", "kind": "number"}]}})
    monkeypatch.setattr("oams.web.settings.external_sources", {"catalog": source})
    calls = []

    @asynccontextmanager
    async def transport(endpoint):
        assert endpoint == source.endpoint
        yield None, None

    class Session:
        def __init__(self, incoming, outgoing):
            pass

        async def __aenter__(self):
            return self

        async def __aexit__(self, *exc):
            pass

        async def initialize(self):
            pass

        async def call_tool(self, tool, arguments):
            calls.append((tool, arguments))
            return SimpleNamespace(is_error=False, structured_content={"items": [
                {"name": "样品", "code": "P-1", "available": 0, "private": "不应返回"},
            ]})

    monkeypatch.setattr(external_sources, "streamable_http_client", transport)
    monkeypatch.setattr(external_sources, "ClientSession", Session)
    result = _call("oams_execute_declared_query", {
        "interface_id": interface_id, "module_key": "external", "query": "样品"})
    assert result.ok is True, result.payload
    assert result.payload["query_type"] == "external"
    assert result.payload["rows"] == [{"title": "样品", "code": "P-1", "sections": [
        {"label": "库存", "fields": [{"label": "可用量", "value": "0", "kind": "number"}]},
    ]}]
    assert calls == [("search", {"q": "样品"})]


def test_the_ai_fills_a_record_and_reads_it_back(world, monkeypatch, tmp_path):
    _ticket_tools(world, monkeypatch, tmp_path)
    interface_id, _ = _a_page_via_tool(_descriptor_with_actions(records=True), active=True)

    written = _call("oams_submit_entry", {
        "interface_id": interface_id,
        "values": {"title": "打印机卡纸", "parcel_no": "OA-2026-88", "state_word": "待取"},
    })
    assert written.ok is True, written.payload
    entry_id = written.payload["entry_id"]
    assert written.payload["title"] == "打印机卡纸"

    read = _call("oams_read_entries", {"interface_id": interface_id})
    assert read.ok is True, read.payload
    assert read.payload["count"] == 1
    entry = read.payload["entries"][0]
    assert entry["entry_id"] == entry_id
    assert entry["status_word"] == "待取"
    assert set(entry["actions"]) == {"collect", "return"}, entry["actions"]
    assert entry["entry_mode"] == "live" and entry["status_entry"] == "active"
    assert "能做：" in read.payload["summary"]
    assert read.payload["entries"][0]["version_no"] == 1
    assert read.payload["total"] == 1 and read.payload["page"] == 1

    detail = _call("oams_read_entries", {"interface_id": interface_id, "entry_id": entry_id})
    assert detail.ok is True, detail.payload
    assert detail.payload["detail"]["entry_id"] == entry_id
    assert detail.payload["detail"]["values"] == {
        "title": "打印机卡纸", "parcel_no": "OA-2026-88", "state_word": "待取"}
    assert "" not in detail.payload["detail"]["values"]

    filtered = _call("oams_read_entries", {"interface_id": interface_id,
                                           "filters": {"state_word": "已取"}})
    assert filtered.ok is True and filtered.payload["count"] == 0
    ignored = _call("oams_read_entries", {"interface_id": interface_id,
                                          "filters": {"unlisted": "anything"}})
    assert ignored.ok is True and ignored.payload["count"] == 1
    searched = _call("oams_read_entries", {"interface_id": interface_id, "q": "打印机"})
    assert searched.ok is True and searched.payload["count"] == 1
    sorted_titles = _call("oams_read_entries", {"interface_id": interface_id,
                                                "sort": "title_asc"})
    assert sorted_titles.ok is True and sorted_titles.payload["sort"] == "title_asc"
    assert sorted_titles.payload["entries"][0]["title"] == "打印机卡纸"
    not_found = _call("oams_read_entries", {"interface_id": interface_id,
                                            "entry_id": str(uuid.uuid4())})
    assert not_found.ok is True and not_found.payload["detail"] is None

    for index in range(1, 6):
        added = _call("oams_submit_entry", {
            "interface_id": interface_id,
            "values": {"title": f"扫描仪耗材{index}", "parcel_no": f"OA-2026-{89 + index}",
                       "state_word": "已取"},
        })
        assert added.ok is True, added.payload
    first_page = _call("oams_read_entries", {"interface_id": interface_id,
                                              "page_size": 5, "page": 1})
    second_page = _call("oams_read_entries", {"interface_id": interface_id,
                                               "page_size": 5, "page": 2})
    assert first_page.ok is True and second_page.ok is True
    assert first_page.payload["total"] == 6 and first_page.payload["pages"] == 2, first_page.payload
    assert len(first_page.payload["entries"]) == 5
    assert len(second_page.payload["entries"]) == 1
    assert first_page.payload["entries"][0]["entry_id"] != second_page.payload["entries"][0]["entry_id"]
    filtered_match = _call("oams_read_entries", {"interface_id": interface_id,
                                                 "filters": {"state_word": "已取"}})
    assert filtered_match.ok is True and filtered_match.payload["count"] == 5


def test_the_ai_presses_an_action_and_the_record_moves(world, monkeypatch, tmp_path):
    _ticket_tools(world, monkeypatch, tmp_path)
    interface_id, _ = _a_page_via_tool(active=True)
    written = _call("oams_submit_entry", {
        "interface_id": interface_id,
        "values": {"title": "退回的件", "parcel_no": "OA-2026-89", "state_word": "待取"},
    })
    entry_id = written.payload["entry_id"]

    # 要写原因的动作，不写原因就不动它
    refused = _call("oams_record_action", {"interface_id": interface_id, "entry_id": entry_id,
                                           "action": "return"})
    assert refused.ok is False and refused.error_code == "LIVE_API_ERROR"
    assert "原因" in refused.payload["message"]

    moved = _call("oams_record_action", {"interface_id": interface_id, "entry_id": entry_id,
                                         "action": "collect"})
    assert moved.ok is True, moved.payload
    assert moved.payload["from_word"] == "待取" and moved.payload["to_word"] == "已取"
    assert moved.payload["changed"] is True
    assert moved.payload["result"] == {
        "kind": "transitioned",
        "action": "collect",
        "from_word": "待取",
        "to_word": "已取",
        "status": "done",
        "changed_fields": ["status", "state_word"],
    }
    assert moved.payload["audit"] == {
        "event_type": "interface_entry.transitioned",
        "subject_type": "interface_entry",
        "subject_id": entry_id,
    }

    read = _call("oams_read_entries", {"interface_id": interface_id})
    entry = read.payload["entries"][0]
    assert entry["status_word"] == "已取"
    assert entry["actions"] == [], "已经取走之后就不该再显示「已取走」"
    audit = _sql(world["url"],
                 """SELECT reason FROM oams.workforce_audit_events
                     WHERE event_type = 'interface_entry.transitioned' AND subject_id = %s""",
                 (entry_id,))
    assert audit and "待取" in audit[0]["reason"] and "已取" in audit[0]["reason"]


def test_the_ai_can_sign_the_page_it_sent_for_review(world, monkeypatch, tmp_path):
    _ticket_tools(world, monkeypatch, tmp_path)
    interface_id, _ = _a_page_via_tool()

    bad = _call("oams_review_page", {"interface_id": interface_id, "decision": "reject"})
    assert bad.ok is False and bad.error_code == "INVALID_ARGUMENTS"
    assert "为什么" in bad.payload["message"] or "note" in bad.payload["message"]

    signed = _call("oams_review_page", {"interface_id": interface_id, "decision": "approve"})
    assert signed.ok is True, signed.payload
    assert signed.payload["status"] == "active"
    assert _status_of(world, interface_id) == "active"


def test_the_new_tools_and_their_routes_are_declared(world):
    """工具与白名单一起钉住：少一个，AI 就回到「只读定义」那一版。"""
    from oams import api as api_module
    from oams.mcp.live import LIVE_TOOLS_BY_NAME

    for name in ("oams_department_pages", "oams_read_entries", "oams_submit_entry",
                 "oams_record_action", "oams_review_page"):
        assert name in LIVE_TOOLS_BY_NAME, name
    assert api_module.app_route_allowed("GET", "/v1/pages")
    assert api_module.app_route_allowed(
        "POST", "/v1/interfaces/{interface_id}/entries/{entry_id}/actions")
    for name in ("oams_attach_evidence",):
        assert name in LIVE_TOOLS_BY_NAME, name
    assert api_module.app_route_allowed(
        "POST", "/v1/interfaces/{interface_id}/entries/{entry_id}/files")
    assert api_module.app_route_allowed("GET", "/files/{file_id}")


# ---------------------------------------------------------------------------
# ④ 凭证文件：AI 挂一张真图片，人点得开
# ---------------------------------------------------------------------------

#: 1×1 的 PNG，真字节（头八个字节就是类型判据）。
TINY_PNG = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="
)


def _ga_org_unit_id(world) -> str:
    rows = _sql(world["url"], "SELECT org_unit_id FROM oams.org_units WHERE org_code = 'GA'")
    return str(rows[0]["org_unit_id"])


def _get_bytes(url: str, token: str | None = None,
               cookie: str | None = None) -> tuple[int, bytes, dict]:
    request = urllib.request.Request(url)
    if token:
        request.add_header("Authorization", "Bearer " + token)
    if cookie:
        request.add_header("Cookie", cookie)
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(request, timeout=20) as response:
            return response.status, response.read(), dict(response.headers)
    except urllib.error.HTTPError as error:
        return error.code, error.read(), dict(error.headers)


def test_the_ai_attaches_a_real_picture_and_a_person_can_open_it(world, monkeypatch, tmp_path):
    from oams.config import settings

    ticket = _ticket_tools(world, monkeypatch, tmp_path)
    monkeypatch.setenv("OAMS_UPLOAD_DIR", str(tmp_path / "uploads"))
    interface_id, _ = _a_page_via_tool(active=True)
    written = _call("oams_submit_entry", {
        "interface_id": interface_id,
        "values": {"title": "快递已代收", "parcel_no": "OA-2026-90", "state_word": "待取"},
    })
    entry_id = written.payload["entry_id"]

    photo = tmp_path / "快递单.png"
    photo.write_bytes(TINY_PNG)
    attached = _call("oams_attach_evidence", {"interface_id": interface_id,
                                              "entry_id": entry_id, "path": str(photo)})
    assert attached.ok is True, attached.payload
    assert attached.payload["content_type"] == "image/png"
    assert attached.payload["byte_size"] == len(TINY_PNG)
    assert attached.payload["filename"] == "快递单.png", attached.payload["filename"]

    # 回读：这条记录挂着它，说得出文件名和字节数
    read = _call("oams_read_entries", {"interface_id": interface_id})
    entry = read.payload["entries"][0]
    assert [f["filename"] for f in entry["files"]] == ["快递单.png"], entry["files"]
    assert "凭证 1 份" in read.payload["summary"]

    # 打开：拿这张票，字节一个不差，类型是图片
    file_url = world["base"] + entry["files"][0]["url"]
    status, body, headers = _get_bytes(file_url, token=ticket["token"])
    assert status == 200, body[:200]
    assert body == TINY_PNG
    assert headers.get("content-type", "").startswith("image/png")

    # 页面上看得见：缩略图 + 文件名（人打开工作台就挂在这条记录下面）
    session = _session_token(world["admin_member_id"])
    page_url = (world["base"] + f"/departments/{_ga_org_unit_id(world)}/{interface_id}")
    status, page_html, _ = _get_bytes(
        page_url, cookie=f"{settings.web_session_cookie}={session}")
    assert status == 200, page_html[:300]
    text = page_html.decode("utf-8", errors="replace")
    assert "file-thumb" in text and "快递单.png" in text, "页面上没有那张凭证"

    # 致敬审计：谁在什么时候挂的
    audit = _sql(world["url"],
                 """SELECT reason FROM oams.workforce_audit_events
                     WHERE event_type = 'interface_entry.file_attached' AND subject_id = %s""",
                 (entry_id,))
    assert audit and "快递单.png" in audit[0]["reason"]
    assert _sql(world["url"],
                "SELECT uploaded_via FROM oams.entry_files WHERE entry_id = %s",
                (entry_id,))[0]["uploaded_via"] == "agent"


def test_something_that_is_neither_picture_nor_pdf_is_refused(world, monkeypatch, tmp_path):
    _ticket_tools(world, monkeypatch, tmp_path)
    monkeypatch.setenv("OAMS_UPLOAD_DIR", str(tmp_path / "uploads"))
    interface_id, _ = _a_page_via_tool()
    written = _call("oams_submit_entry", {"interface_id": interface_id,
                                          "values": {"title": "一句话", "state_word": "待取"}})
    entry_id = written.payload["entry_id"]

    note = tmp_path / "note.txt"
    note.write_text("这就是一段文字，不是凭证。", encoding="utf-8")
    refused = _call("oams_attach_evidence", {"interface_id": interface_id,
                                             "entry_id": entry_id, "path": str(note)})
    assert refused.ok is False and refused.error_code == "LIVE_API_ERROR"
    assert "认不出来" in refused.payload["message"]
    assert _sql(world["url"], "SELECT file_id FROM oams.entry_files WHERE entry_id = %s",
                (entry_id,)) == [], "被拒的文件不许留下记录"

    missing = _call("oams_attach_evidence", {"interface_id": interface_id,
                                             "entry_id": entry_id,
                                             "path": str(tmp_path / "没有这份.png")})
    assert missing.ok is False and missing.error_code == "INVALID_ARGUMENTS"
    assert "找不到这个文件" in missing.payload["message"]


def test_eight_megabytes_is_the_ceiling():
    """上限写在一处（`oams/files.py`），别让每个入口自己记一遍数字。"""

    from oams import files as evidence_files

    assert evidence_files.check(TINY_PNG) == "image/png"
    with pytest.raises(evidence_files.FileRefused) as refused:
        evidence_files.check(b"\x89PNG\r\n\x1a\n" + b"0" * (8 * 1024 * 1024 + 1))
    assert "8 MB" in str(refused.value)


def test_a_ticket_allowed_only_to_build_pages_cannot_open_evidence(world, monkeypatch, tmp_path):
    _ticket_tools(world, monkeypatch, tmp_path)
    monkeypatch.setenv("OAMS_UPLOAD_DIR", str(tmp_path / "uploads"))
    interface_id, _ = _a_page_via_tool()
    written = _call("oams_submit_entry", {"interface_id": interface_id,
                                          "values": {"title": "有凭证的一条", "state_word": "待取"}})
    photo = tmp_path / "x.png"
    photo.write_bytes(TINY_PNG)
    attached = _call("oams_attach_evidence", {"interface_id": interface_id,
                                              "entry_id": written.payload["entry_id"],
                                              "path": str(photo)})
    assert attached.ok is True, attached.payload
    url = world["base"] + attached.payload["url"]

    # 只被允许建页的票：进不去这道门
    narrow = _app_ticket(world, ["interfaces:draft"])
    status, body, _ = _get_bytes(url, token=narrow["token"])
    assert status == 403, body[:300]
    assert "未获授权" in body.decode("utf-8", errors="replace")

    # 没有任何身份：连门都没有
    status, _, _ = _get_bytes(url)
    assert status in (401, 403), status
