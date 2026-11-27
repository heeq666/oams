"""协作室的 JSON 出口：AI 能在群里看见、说一句，但不多一分。

协作室此前是个空壳（`oams.collab_messages` 0 行）：人能在这里说话，AI 进不来——
`mcp/live.py` 里一个协作室工具都没有。这次补三个出口（会话清单 / 读消息 / 发一句），
页面与工具共用 `collab.can_see` 那一处判据，票只回答「这个应用被允许读 / 发」，
不扩大这个人能进的群。

本文件钉四件事，每一件都能单独被改坏：
1. **票的范围**：只有 `collab:read` 的票发不出去（403，文案带「代为发言」）；
2. **群成员**：非成员读也读不到、发也发不进（403，文案是 can_see 那句）；
3. **身份**：票发出去的行是 `author_kind='agent'` 且 `agent_model` 非空；人自己发的仍是
   `human`——AI 代发不能装成本人。
4. **@ 提及**：落进 `mentions`；认不出的点名报错，不静默丢掉。

**读不收未读**是刻意的：AI 扫一眼不等于本人看过，未读数得留给本人点开时才清。
"""

from __future__ import annotations

import json
import re
import sys

import urllib.error
import urllib.request
import base64
from datetime import datetime, timedelta, timezone
from pathlib import Path

import psycopg
import pytest
from psycopg.rows import dict_row

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "app"))

import conftest as suite  # noqa: E402  pytest 会把 tests/ 放进 sys.path
import test_connected_apps as edges  # noqa: E402  同一套建票流程，别再造一遍

pytestmark = pytest.mark.db

#: 票范围不给时的拒绝里必须出现的词（`APP_SCOPE_LABELS` 的中文名）。
POST_SCOPE_REFUSAL = "代为发言"
READ_SCOPE_REFUSAL = "读协作室"
#: 非成员被拦时 can_see 的措辞（端点与页面共用一句）。
NON_MEMBER_REFUSAL = "该会话未获授权访问"

WORLD_SQL = """
INSERT INTO oams.org_units (org_code, name, unit_type)
VALUES ('GA', '行政部', 'department'), ('FIN', '财务部', 'department'),
       ('OPS', '运维部', 'department'), ('QA', '质量部', 'department');

INSERT INTO oams.positions (position_code, title, org_unit_id)
SELECT 'GA_STAFF', '行政专员', org_unit_id FROM oams.org_units WHERE org_code = 'GA';
INSERT INTO oams.positions (position_code, title, org_unit_id)
SELECT 'FIN_STAFF', '财务专员', org_unit_id FROM oams.org_units WHERE org_code = 'FIN';
INSERT INTO oams.positions (position_code, title, org_unit_id)
SELECT 'OPS_STAFF', '运维专员', org_unit_id FROM oams.org_units WHERE org_code = 'OPS';
INSERT INTO oams.positions (position_code, title, org_unit_id)
SELECT 'QA_STAFF', '质量专员', org_unit_id FROM oams.org_units WHERE org_code = 'QA';

INSERT INTO oams.workforce_members (employee_code, display_name, employment_status)
VALUES ('GA001', '张行政', 'active'), ('FIN001', '李财务', 'active'),
       ('OPS001', '王运维', 'active'), ('QA001', '赵质量', 'active');

INSERT INTO oams.position_assignments
       (member_id, position_id, assignment_type, status, starts_at, reason, approved_at, approved_by)
SELECT m.member_id, p.position_id, 'primary', 'active', now() - interval '1 day', '测试用', now(), m.member_id
  FROM oams.workforce_members m, oams.positions p
 WHERE m.employee_code = 'GA001' AND p.position_code = 'GA_STAFF';

INSERT INTO oams.position_assignments
       (member_id, position_id, assignment_type, status, starts_at, reason, approved_at, approved_by)
SELECT m.member_id, p.position_id, 'primary', 'active', now() - interval '1 day', '测试用', now(), m.member_id
  FROM oams.workforce_members m, oams.positions p
 WHERE m.employee_code = 'FIN001' AND p.position_code = 'FIN_STAFF';

INSERT INTO oams.position_assignments
       (member_id, position_id, assignment_type, status, starts_at, reason, approved_at, approved_by)
SELECT m.member_id, p.position_id, 'primary', 'active', now() - interval '1 day', '测试用', now(), m.member_id
  FROM oams.workforce_members m, oams.positions p
 WHERE m.employee_code = 'OPS001' AND p.position_code = 'OPS_STAFF';

INSERT INTO oams.position_assignments
       (member_id, position_id, assignment_type, status, starts_at, reason, approved_at, approved_by)
SELECT m.member_id, p.position_id, 'primary', 'active', now() - interval '1 day', '测试用', now(), m.member_id
  FROM oams.workforce_members m, oams.positions p
 WHERE m.employee_code = 'QA001' AND p.position_code = 'QA_STAFF';

-- 两个人分别是自己部门的负责人：管理群只有部门负责人进得去（collab.can_see 的口径，
-- 别在测试里另造一个），顺带让「非成员」那条用例落在真正的跨部门上。
INSERT INTO oams.permission_grants
       (subject_type, member_id, resource, action, scope_type, scope_org_unit_id,
        effect, valid_from, valid_until, reason, approved_by, approved_at)
SELECT 'member', m.member_id, 'workforce.interfaces', 'manage', 'org_unit',
       (SELECT org_unit_id FROM oams.org_units WHERE org_code = u.code),
       'allow', now() - interval '1 day', now() + interval '30 days', '测试用', m.member_id, now()
  FROM oams.workforce_members m
  JOIN (VALUES ('GA001', 'GA'), ('FIN001', 'FIN'),
               ('OPS001', 'OPS'), ('QA001', 'QA')) AS u(employee_code, code)
    ON u.employee_code = m.employee_code;
"""


@pytest.fixture(scope="module")
def world(db_ready):
    """一个自己的库：公司 + 行政部 / 财务部，两个部门各一人，再开两个群和一条私聊。"""

    from oams import collab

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
            # 留着 UUID 本身：collab.can_see 拿它和表里的 uuid 直接比，转成 str 就永远不相等
            ids = {row["employee_code"]: row["member_id"] for row in conn.execute(
                "SELECT employee_code, member_id FROM oams.workforce_members")}
            ga_unit = conn.execute(
                "SELECT org_unit_id FROM oams.org_units WHERE org_code = 'GA'").fetchone()["org_unit_id"]
            fin_unit = conn.execute(
                "SELECT org_unit_id FROM oams.org_units WHERE org_code = 'FIN'").fetchone()["org_unit_id"]
            units = {row["org_code"]: row["org_unit_id"] for row in conn.execute(
                "SELECT org_code, org_unit_id FROM oams.org_units")}
            ga_thread = collab.ensure_thread(conn, ids["GA001"], kind=collab.KIND_MANAGE,
                                             org_unit_id=ga_unit)
            fin_thread = collab.ensure_thread(conn, ids["FIN001"], kind=collab.KIND_MANAGE,
                                              org_unit_id=fin_unit)
            dm = collab.ensure_thread(conn, ids["GA001"], kind=collab.KIND_DM,
                                      peer_id=ids["FIN001"])
            # 群里先各有一句人说的话：读得到、也造得出未读
            collab.post_message(conn, ga_thread, ids["GA001"], "行政部管理群第一条")
            collab.post_message(conn, fin_thread, ids["FIN001"], "财务部管理群第一条")
            collab.post_message(conn, dm, ids["FIN001"], "李财务：那份表我下午给你")
        with suite.serve(url) as base:
            yield {"url": url, "base": base, "ids": ids,
                   "ga_thread": str(ga_thread["thread_id"]),
                   "fin_thread": str(fin_thread["thread_id"]),
                   "dm_thread": str(dm["thread_id"]),
                   "units": units,
                   "admin_member_id": ids.get("ADMIN001")}
    finally:
        suite._drop_database(db_ready, name)


# ---------------------------------------------------------------------------
# 小工具：换票、发请求、直接读库
# ---------------------------------------------------------------------------


def _issue_ticket(world, scopes: list[str], as_employee: str = "GA001") -> str:
    """给某个人换一张票：码由应用申请，由**这个人**点允许，然后换票。"""

    member_id = world["ids"][as_employee]
    code = edges._issue_code(world, scopes)
    human = edges._signed_in_as(world, member_id)
    status, html = human.get(f"/connect/{code['code']}")
    assert status == 200, status
    match = re.search(r'name="csrf" value="([^"]+)"', html)
    assert match, "允许那一屏没有表单令牌"
    assert human.post(f"/connect/{code['code']}",
                      {"csrf": match.group(1), "scope": scopes, "days": "7"}) in (302, 303)
    status, ticket = edges._exchange(world, code["code"])
    assert status == 200, ticket
    return ticket["token"]


def _call(world, method: str, path: str, payload=None, token: str | None = None):
    data = json.dumps(payload).encode() if payload is not None else None
    request = urllib.request.Request(world["base"] + path, data=data, method=method)
    if data is not None:
        request.add_header("Content-Type", "application/json")
    if token:
        request.add_header("Authorization", "Bearer " + token)
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(request, timeout=20) as response:
            return response.status, json.loads(response.read().decode())
    except urllib.error.HTTPError as error:
        return error.code, json.loads(error.read().decode())


def _session_token(employee_code: str, world) -> str:
    """这个人自己的浏览器会话（不是票）：判权走岗位，不看票上勾了什么。"""

    from oams.security import issue_session

    token, _ = issue_session(world["ids"][employee_code])
    return token


def _rows(url: str, sql: str, params=()) -> list[dict]:
    with psycopg.connect(url, row_factory=dict_row) as conn:
        return conn.execute(sql, params).fetchall()


# ---------------------------------------------------------------------------
# ① 会话清单：只列自己进得去的，未读按「别人说的」算
# ---------------------------------------------------------------------------


def test_the_thread_list_only_carries_the_groups_this_person_can_enter(world):
    """GA001 的票看得到行政部管理群和那条私聊，看不到财务部管理群。"""

    token = _issue_ticket(world, ["collab:read"])
    status, body = _call(world, "GET", "/v1/collab/threads", token=token)
    assert status == 200, body
    listed = {thread["thread_id"]: thread for thread in body["threads"]}
    assert world["ga_thread"] in listed, listed
    assert world["dm_thread"] in listed, listed
    assert world["fin_thread"] not in listed, listed
    # 标题与类型都在，AI 不用再猜一遍
    assert listed[world["ga_thread"]]["kind"] == "manage"
    assert listed[world["ga_thread"]]["kind_label"] == "管理群"
    assert "行政部" in listed[world["ga_thread"]]["title"], listed[world["ga_thread"]]
    # 私聊的 target 是「对方」，不是本人
    assert listed[world["dm_thread"]]["target"] == {
        "kind": "dm", "peer_member_id": str(world["ids"]["FIN001"])}, listed[world["dm_thread"]]
    # 私聊里对方说了一句，本人还没点开：未读 1（自己说的不算）
    assert listed[world["dm_thread"]]["unread"] == 1, listed[world["dm_thread"]]


def test_reading_does_not_clear_the_unread_count(world):
    """AI 扫一眼不等于本人看过：读完之后未读数原样不动。"""

    token = _issue_ticket(world, ["collab:read"])
    status, first = _call(world, "GET", "/v1/collab/threads", token=token)
    assert status == 200, first
    before = {thread["thread_id"]: thread["unread"] for thread in first["threads"]}
    assert before[world["dm_thread"]] == 1, before
    status, _ = _call(world, "GET", f"/v1/collab/threads/{world['dm_thread']}/messages",
                      token=token)
    assert status == 200
    status, body = _call(world, "GET", "/v1/collab/threads", token=token)
    assert status == 200, body
    after = {thread["thread_id"]: thread["unread"] for thread in body["threads"]}
    assert after == before, (before, after)


# ---------------------------------------------------------------------------
# ② 非成员：读也读不到、发也发不进（can_see 那一处判据在端点上也生效）
# ---------------------------------------------------------------------------


def test_a_non_member_neither_reads_nor_posts(world):
    """FIN001 不在行政部管理群里：两个入口都拒，文案是 can_see 那一句。"""

    token = _session_token("FIN001", world)
    status, body = _call(world, "GET", f"/v1/collab/threads/{world['ga_thread']}/messages",
                         token=token)
    assert status == 403, (status, body)
    assert NON_MEMBER_REFUSAL in body["detail"], body

    status, body = _call(world, "POST", f"/v1/collab/threads/{world['ga_thread']}/messages",
                         {"body": "我是别的部门的", "agent_model": "opencode"}, token=token)
    assert status == 403, (status, body)
    assert NON_MEMBER_REFUSAL in body["detail"], body
    # 被拒的话一句都没落库
    assert _rows(world["url"], "SELECT 1 FROM oams.collab_messages WHERE body = %s",
                 ("我是别的部门的",)) == []


# ---------------------------------------------------------------------------
# ③ 身份：票发出去的记成 AI 代发，人自己发的记成人
# ---------------------------------------------------------------------------


def test_a_ticket_post_lands_as_an_agent_with_its_model(world):
    token = _issue_ticket(world, ["collab:read", "collab:post"])
    status, body = _call(world, "POST", f"/v1/collab/threads/{world['ga_thread']}/messages",
                         {"body": "AI 替张行政说一句", "agent_model": "opencode"}, token=token)
    assert status == 200, body
    message_id = body["message"]["message_id"]
    assert body["message"]["author_kind"] == "agent", body
    row = _rows(world["url"],
                "SELECT author_kind, agent_model, author_id, body, seq, mentions"
                "  FROM oams.collab_messages WHERE message_id = %s", (message_id,))[0]
    assert row["author_kind"] == "agent", row
    assert row["agent_model"] == "opencode", row
    assert row["author_id"] == world["ids"]["GA001"], row
    assert row["body"] == "AI 替张行政说一句", row


def test_a_human_session_post_is_still_recorded_as_human(world):
    """同一个出口，人来发就记 human：票有票的身份，人有人的身份，别混。"""

    token = _session_token("GA001", world)
    status, body = _call(world, "POST", f"/v1/collab/threads/{world['ga_thread']}/messages",
                         {"body": "张行政自己说一句"}, token=token)
    assert status == 200, body
    assert body["message"]["author_kind"] == "human", body
    assert body["message"]["agent_model"] is None, body


# ---------------------------------------------------------------------------
# ④ 票的范围：没有 collab:post 就发不出去，没有 collab:read 就读不了
# ---------------------------------------------------------------------------


def test_a_ticket_without_the_post_scope_cannot_speak(world):
    token = _issue_ticket(world, ["collab:read"])
    status, body = _call(world, "POST", f"/v1/collab/threads/{world['ga_thread']}/messages",
                         {"body": "这张票没被允许发言", "agent_model": "opencode"}, token=token)
    assert status == 403, (status, body)
    assert POST_SCOPE_REFUSAL in body["detail"], body
    assert _rows(world["url"], "SELECT 1 FROM oams.collab_messages WHERE body = %s",
                 ("这张票没被允许发言",)) == []


def test_a_ticket_without_the_read_scope_cannot_list_or_read(world):
    token = _issue_ticket(world, ["collab:post"])
    status, body = _call(world, "GET", "/v1/collab/threads", token=token)
    assert status == 403, (status, body)
    assert READ_SCOPE_REFUSAL in body["detail"], body
    status, body = _call(world, "GET", f"/v1/collab/threads/{world['ga_thread']}/messages",
                         token=token)
    assert status == 403, (status, body)
    assert READ_SCOPE_REFUSAL in body["detail"], body


def test_a_ticket_must_say_which_client_is_speaking(world):
    """票代发却没给 agent_model：422，不许落一条没有署名的 AI 消息。"""

    token = _issue_ticket(world, ["collab:read", "collab:post"])
    status, body = _call(world, "POST", f"/v1/collab/threads/{world['ga_thread']}/messages",
                         {"body": "没有署名的代发"}, token=token)
    assert status == 422, (status, body)
    assert "agent_model" in body["detail"], body
    assert _rows(world["url"], "SELECT 1 FROM oams.collab_messages WHERE body = %s",
                 ("没有署名的代发",)) == []


# ---------------------------------------------------------------------------
# ⑤ @ 提及：认成员编号也认工号，认不出的点名报错
# ---------------------------------------------------------------------------


def test_mentions_land_in_the_row_by_id_and_by_employee_code(world):
    token = _issue_ticket(world, ["collab:read", "collab:post"])
    fin_id = world["ids"]["FIN001"]
    status, body = _call(world, "POST", f"/v1/collab/threads/{world['ga_thread']}/messages",
                         {"body": "@李财务 帮我看一下", "agent_model": "opencode",
                          "mentions": [str(fin_id), "FIN001"]}, token=token)
    assert status == 200, body
    # 两种写法指同一个人：只落一条，不重复
    assert body["message"]["mentions"] == [str(fin_id)], body["message"]
    row = _rows(world["url"], "SELECT mentions FROM oams.collab_messages WHERE message_id = %s",
                (body["message"]["message_id"],))[0]
    assert row["mentions"] == [fin_id], row  # 列本身是 uuid[]


def test_an_unknown_mention_is_named_not_dropped(world):
    """@ 了一个查不到的人：报错点名，而不是发出去却没人被叫到。"""

    token = _issue_ticket(world, ["collab:read", "collab:post"])
    status, body = _call(world, "POST", f"/v1/collab/threads/{world['ga_thread']}/messages",
                         {"body": "@查无此人 在吗", "agent_model": "opencode",
                          "mentions": ["NOBODY"]}, token=token)
    assert status == 422, (status, body)
    assert "NOBODY" in body["detail"], body
    assert _rows(world["url"], "SELECT 1 FROM oams.collab_messages WHERE body = %s",
                 ("@查无此人 在吗",)) == []


# ---------------------------------------------------------------------------
# ⑥ 三个 MCP 工具本身：连真入口、走真票，别只测端点
#
# 端点绿不代表 AI 那头能用：工具要自己把 thread_id、署名、@ 说的话翻译对，
# 票上缺范围时还要在本地先说清「去 /connect 勾哪一项」，而不是发出去等 403。
# ---------------------------------------------------------------------------


def _tool_client(world, monkeypatch, token_file: Path) -> None:
    """把工具指到这个站点与这张票文件上。"""

    monkeypatch.setenv("OAMS_BASE_URL", world["base"])
    monkeypatch.setenv("OAMS_TOKEN_FILE", str(token_file))


def _write_token(path: Path, token: str, scopes: list[str] | None = None) -> Path:
    payload = {"token": token, "expires_at": (datetime.now(timezone.utc)
                                              + timedelta(days=1)).isoformat()}
    if scopes is not None:
        payload["scopes"] = scopes
    path.write_text(json.dumps(payload))
    return path


def _tool(name: str, arguments: dict | None = None):
    from oams.mcp.live import build_live_registry

    return build_live_registry().call(name, arguments or {})


def test_the_thread_tool_lists_what_the_person_can_enter(world, monkeypatch, tmp_path):
    _tool_client(world, monkeypatch, tmp_path / "token.json")
    _write_token(tmp_path / "token.json", _session_token("GA001", world))
    result = _tool("oams_collab_threads")
    assert result.ok is True, result.payload
    listed = {thread["thread_id"] for thread in result.payload["threads"]}
    assert world["ga_thread"] in listed and world["fin_thread"] not in listed, listed
    assert "行政部" in result.payload["summary"], result.payload["summary"]
    # 要把 thread_id 递给下一个工具，摘要里得能抄到
    assert world["ga_thread"] in result.payload["summary"], result.payload["summary"]


def test_the_read_tool_shows_who_said_it_and_flags(world, monkeypatch, tmp_path):
    _tool_client(world, monkeypatch, tmp_path / "token.json")
    _write_token(tmp_path / "token.json", _session_token("GA001", world))
    result = _tool("oams_collab_read", {"thread_id": world["ga_thread"]})
    assert result.ok is True, result.payload
    bodies = [message["body"] for message in result.payload["messages"]]
    assert "行政部管理群第一条" in bodies, bodies
    assert "张行政" in result.payload["summary"], result.payload["summary"]


def test_agents_can_reply_and_resume_from_a_message_cursor(world, monkeypatch, tmp_path):
    ticket_path = tmp_path / "token.json"
    _tool_client(world, monkeypatch, ticket_path)
    _write_token(ticket_path, _issue_ticket(world, ["collab:read", "collab:post"]))
    thread = {"thread_id": world["ga_thread"]}
    question = _tool("oams_collab_post", {**thread, "body": "款号和款名用同一个搜索入口吗？"})
    assert question.ok, question.payload
    seq = question.payload["message"]["seq"]
    _write_token(ticket_path, _session_token("ADMIN001", world), ["collab:read", "collab:post"])
    seen = _tool("oams_collab_read", {**thread, "after_seq": seq - 1, "limit": 1})
    assert seen.ok, seen.payload
    assert [m["seq"] for m in seen.payload["messages"]] == [seq]
    args = {**thread, "body": "用同一个搜索入口。", "agent_model": "负责人验收",
            "reply_to_seq": seq, "client_msg_id": "collab-reply-test"}
    reply = _tool("oams_collab_post", args)
    assert reply.ok, reply.payload
    retry = _tool("oams_collab_post", args)
    assert retry.ok and retry.payload["message"]["message_id"] == reply.payload["message"]["message_id"]
    _write_token(ticket_path, _session_token("GA001", world), ["collab:read", "collab:post"])
    seen = _tool("oams_collab_read", {**thread, "after_seq": seq, "limit": 1})
    assert seen.ok, seen.payload
    message, = seen.payload["messages"]
    assert message["reply_to_seq"] == seq and message["agent_model"] == "负责人验收"
    assert message["author_id"] != question.payload["message"]["author_id"]
    unknown = _tool("oams_collab_post", {**thread, "body": "应拒绝", "reply_to_seq": seq + 1000})
    assert not unknown.ok, unknown.payload


def test_agent_can_post_and_read_back_a_collaboration_image(world, monkeypatch, tmp_path):
    monkeypatch.setenv("OAMS_UPLOAD_DIR", str(tmp_path / "uploads"))
    ticket_path = tmp_path / "token.json"
    _tool_client(world, monkeypatch, ticket_path)
    _write_token(ticket_path, _issue_ticket(world, ["collab:read", "collab:post"]))
    image_bytes = b"\x89PNG\r\n\x1a\n" + b"agent-image"
    posted = _tool("oams_collab_post", {
        "thread_id": world["ga_thread"], "body": "",
        "image": {"filename": "协作截图.png",
                  "content_base64": base64.b64encode(image_bytes).decode()},
    })
    assert posted.ok, posted.payload
    attachment, = posted.payload["message"]["attachments"]
    assert attachment["filename"] == "协作截图.png"
    assert attachment["content_type"] == "image/png"
    assert attachment["byte_size"] == len(image_bytes)

    read = _tool("oams_collab_read", {"thread_id": world["ga_thread"]})
    assert read.ok, read.payload
    message = next(item for item in read.payload["messages"]
                   if item["message_id"] == posted.payload["message"]["message_id"])
    assert message["attachments"][0]["url"] == attachment["url"]
    assert Path(tmp_path / "uploads" / attachment["file_id"]).read_bytes() == image_bytes


def test_the_post_tool_signs_the_message_as_an_agent(world, monkeypatch, tmp_path):
    _tool_client(world, monkeypatch, tmp_path / "token.json")
    _write_token(tmp_path / "token.json", _issue_ticket(world, ["collab:read", "collab:post"]))
    result = _tool("oams_collab_post",
                   {"thread_id": world["ga_thread"], "body": "工具代发一句",
                    "mentions": ["FIN001"]})
    assert result.ok is True, result.payload
    row = _rows(world["url"],
                "SELECT author_kind, agent_model, mentions FROM oams.collab_messages"
                " WHERE body = %s", ("工具代发一句",))[0]
    assert row["author_kind"] == "agent", row
    assert row["agent_model"] == "opencode", row
    assert row["mentions"] == [world["ids"]["FIN001"]], row
    assert "AI 代发" in result.payload["summary"], result.payload["summary"]


def test_the_post_tool_says_which_scope_to_tick_instead_of_sending(world, monkeypatch, tmp_path):
    """票上只勾了「读协作室」：本地就说清去勾哪一项，一句话都不发出去。"""

    _tool_client(world, monkeypatch, tmp_path / "token.json")
    _write_token(tmp_path / "token.json", _session_token("GA001", world), ["collab:read"])
    result = _tool("oams_collab_post",
                   {"thread_id": world["ga_thread"], "body": "这张票不够范围"})
    assert result.ok is False, result.payload
    assert result.error_code == "LIVE_CONFIG_ERROR", result.payload
    assert POST_SCOPE_REFUSAL in result.payload["message"], result.payload["message"]
    assert "/connect" in result.payload["message"], result.payload["message"]
    assert _rows(world["url"], "SELECT 1 FROM oams.collab_messages WHERE body = %s",
                 ("这张票不够范围",)) == []


def test_the_read_tool_asks_for_a_thread_instead_of_guessing(world, monkeypatch, tmp_path):
    _tool_client(world, monkeypatch, tmp_path / "token.json")
    _write_token(tmp_path / "token.json", _session_token("GA001", world))
    result = _tool("oams_collab_read", {})
    assert result.ok is False, result.payload
    assert result.error_code == "INVALID_ARGUMENTS", result.payload
    assert "thread_id" in result.payload["message"], result.payload["message"]


# ---------------------------------------------------------------------------
# ⑦ 还没人说过话的群：读得到、但读不建；发第一条时才建
#
# 「读请求写库」在多副本、缓存、失败重试下都是后患，所以列表只把「怎么进去」
# （target）告诉调用方，会话留给第一条消息去建。QA 那个部门专门用来看、不用来发
# ——它一旦被谁建了会话，下面「读不写库」那两条就验不出东西了。
# ---------------------------------------------------------------------------


def _thread_count(world) -> int:
    return _rows(world["url"], "SELECT count(*) AS n FROM oams.collab_threads")[0]["n"]


def test_a_group_nobody_has_spoken_in_still_shows_up_with_a_target(world):
    """空队列也是队列：管理群还没人说话时，清单里要有它，并说清怎么进去。"""

    token = _issue_ticket(world, ["collab:read"], as_employee="QA001")
    status, body = _call(world, "GET", "/v1/collab/threads", token=token)
    assert status == 200, body
    groups = [thread for thread in body["threads"] if thread["kind"] == "manage"]
    assert len(groups) == 1, groups
    entry = groups[0]
    assert entry["thread_id"] is None, entry
    assert entry["target"] == {"kind": "manage",
                               "org_unit_id": str(world["units"]["QA"])}, entry
    assert entry["unread"] == 0 and entry["last_message"] is None, entry


def test_reading_the_list_never_creates_a_thread(world):
    """读一次清单，库里一行都不许多——会话要留给第一条消息去建。"""

    before = _thread_count(world)
    for employee_code in ("QA001", "GA001"):
        token = _issue_ticket(world, ["collab:read"], as_employee=employee_code)
        status, _ = _call(world, "GET", "/v1/collab/threads", token=token)
        assert status == 200
    assert _thread_count(world) == before
    assert _rows(world["url"],
                 "SELECT 1 FROM oams.collab_threads WHERE kind = 'manage' AND org_unit_id = %s",
                 (world["units"]["QA"],)) == []


def test_sending_by_target_creates_the_thread_and_signs_as_agent(world):
    """按 target 发第一条：会话建出来，行记成 AI 代发，清单里这一项也就有 thread_id 了。"""

    token = _issue_ticket(world, ["collab:read", "collab:post"], as_employee="OPS001")
    target = {"kind": "manage", "org_unit_id": str(world["units"]["OPS"])}
    status, body = _call(world, "POST", "/v1/collab/messages",
                         {"target": target, "body": "运维部第一句是 AI 说的",
                          "agent_model": "opencode"}, token=token)
    assert status == 200, body
    message = body["message"]
    assert message["author_kind"] == "agent", message
    rows = _rows(world["url"],
                 "SELECT t.kind, t.org_unit_id, m.author_kind, m.agent_model, m.seq"
                 "  FROM oams.collab_messages m JOIN oams.collab_threads t USING (thread_id)"
                 " WHERE m.body = %s", ("运维部第一句是 AI 说的",))
    assert len(rows) == 1, rows
    assert rows[0]["kind"] == "manage" and rows[0]["org_unit_id"] == world["units"]["OPS"], rows
    assert rows[0]["author_kind"] == "agent" and rows[0]["agent_model"] == "opencode", rows
    assert rows[0]["seq"] == 1, rows

    status, listing = _call(world, "GET", "/v1/collab/threads", token=token)
    assert status == 200, listing
    entry = [thread for thread in listing["threads"] if thread["kind"] == "manage"][0]
    assert entry["thread_id"] == message["thread_id"], entry
    assert entry["target"] == target, entry


def test_a_read_only_ticket_cannot_start_a_thread_by_target(world):
    """新入口也认票：「按 target 发」要的是 collab:post，跟已有会话那条一个范围。"""

    token = _issue_ticket(world, ["collab:read"], as_employee="OPS001")
    status, body = _call(world, "POST", "/v1/collab/messages",
                         {"target": {"kind": "manage", "org_unit_id": str(world["units"]["OPS"])},
                          "body": "只有读权限也想说话", "agent_model": "opencode"}, token=token)
    assert status == 403, (status, body)
    assert POST_SCOPE_REFUSAL in body["detail"], body
    assert _rows(world["url"], "SELECT 1 FROM oams.collab_messages WHERE body = %s",
                 ("只有读权限也想说话",)) == []


def test_sending_into_someone_elses_target_is_refused_by_the_same_judgement(world):
    """建会话的判权仍在 collab 里：GA 的负责人按 OPS 的 target 发，被同一句话拦下。"""

    token = _issue_ticket(world, ["collab:read", "collab:post"], as_employee="GA001")
    status, body = _call(world, "POST", "/v1/collab/messages",
                         {"target": {"kind": "manage", "org_unit_id": str(world["units"]["OPS"])},
                          "body": "我不是运维部的人", "agent_model": "opencode"}, token=token)
    assert status == 403, (status, body)
    assert "该部门管理员" in body["detail"], body
    assert _rows(world["url"], "SELECT 1 FROM oams.collab_messages WHERE body = %s",
                 ("我不是运维部的人",)) == []


def test_the_post_tool_takes_a_target_instead_of_a_thread(world, monkeypatch, tmp_path):
    _tool_client(world, monkeypatch, tmp_path / "token.json")
    _write_token(tmp_path / "token.json", _issue_ticket(
        world, ["collab:read", "collab:post"], as_employee="OPS001"))
    result = _tool("oams_collab_post",
                   {"target": {"kind": "manage", "org_unit_id": str(world["units"]["OPS"])},
                    "body": "工具按 target 发的"})
    assert result.ok is True, result.payload
    assert result.payload["message"]["author_kind"] == "agent", result.payload["message"]
    assert "AI 代发" in result.payload["summary"], result.payload["summary"]


def test_the_post_tool_asks_where_to_send_instead_of_guessing(world, monkeypatch, tmp_path):
    _tool_client(world, monkeypatch, tmp_path / "token.json")
    _write_token(tmp_path / "token.json", _issue_ticket(world, ["collab:read", "collab:post"]))
    result = _tool("oams_collab_post", {"body": "没说要发到哪"})
    assert result.ok is False, result.payload
    assert result.error_code == "INVALID_ARGUMENTS", result.payload
    assert "target" in result.payload["message"], result.payload["message"]


def test_collab_tool_descriptions_keep_the_room_as_a_discussion_channel():
    from oams.mcp.live import LIVE_TOOL_SPECS

    descriptions = " ".join(
        spec.description for spec in LIVE_TOOL_SPECS
        if spec.name in {"oams_collab_threads", "oams_collab_read", "oams_collab_post"}
    )
    assert "讨论" in descriptions or "交流" in descriptions
    assert "工具调用入口" in descriptions
    assert "各自的 Agent 工具环境" in descriptions


def test_collab_connect_skill_defines_discussion_only_boundary():
    skill = Path(__file__).resolve().parents[1] / "skills/oams-connect/SKILL.md"
    text = skill.read_text(encoding="utf-8")
    start = text.index("**协作室的用途与边界**")
    end = text.index("## 范围对照表", start)
    section = text[start:end]
    assert "用于项目参与方之间的文字讨论和图片交流" in section
    assert "`content_base64`" in section
    assert "`attachments`" in section
    assert "工具不返回图片字节" in section
    assert "需要有权查看该会话的网页登录会话" in section
    assert "不是工具调用入口" in section
    assert "都在各自的 Agent 工具环境中" in section
    assert "回同一会话" in section
    assert "协作室里的“已完成”也不能替代页面、接口或测试证据" in section
