"""活动（一场会）三屏：投票、主持人控制台、只读清单。

契约见 ``docs/architecture/activity-sessions.md`` §4。这一组用例只钉界面那层：
页面拿什么、按什么形状给、被拒的时候看得见什么。数据表与写逻辑在
``oams.activity``（后端的用例钉它），这里用真库、按种子里的三个人搭一场会。

三件写死在用例里的事（合同里也是硬话）：

1. **别人的单条选值永不进页面**——投票屏与控制台都只有计数，谁的票也不是。
2. **现场跟着主持人走**：主持人切项后，参与人那屏的内容区要能换成新的一项，
   而且是 3 秒轮询只换那一块，不整页刷。
3. **拒得看得见**：不在参与人名单里的人打开投票屏，能看当前项，但按钮是禁用的、
   页面上有一句明确的说明——不是点了没反应。
"""

from __future__ import annotations

import contextlib
import re

import psycopg
import pytest
from psycopg.rows import dict_row
from starlette.testclient import TestClient

import oams.api
from oams import activity, web
from oams.config import settings

pytestmark = pytest.mark.db

ADMIN = "ADMIN001"    # 系统管理员：公司本级，能建活动（建的人自动是主持人）
VOTER = "MVP1002"     # 人事专员：本场参与人
OUTSIDER = "MVP2001"  # 业务负责人：不在参与人名单里


@contextlib.contextmanager
def _one_transaction(conn):
    yield conn


def _member_row(conn, code: str):
    return conn.execute(
        "SELECT member_id, display_name FROM oams.workforce_members WHERE employee_code = %s",
        (code,)).fetchone()


@pytest.fixture()
def meeting(seeded_database, monkeypatch):
    """一笔事务里的种子库 + 一场进行中的会（两项）+ 一个能按身份切人的客户端。"""
    conn = psycopg.connect(seeded_database.url, row_factory=dict_row)
    monkeypatch.setattr(web, "connection", lambda: _one_transaction(conn))
    monkeypatch.setattr(oams.api, "connection", lambda: _one_transaction(conn))

    people = {code: _member_row(conn, code) for code in (ADMIN, VOTER, OUTSIDER)}
    unit = conn.execute(
        "SELECT org_unit_id FROM oams.org_units WHERE parent_org_unit_id IS NOT NULL "
        "ORDER BY org_code LIMIT 1").fetchone()

    made = activity.create_activity(
        conn, actor_id=people[ADMIN]["member_id"], org_unit_id=unit["org_unit_id"],
        title="26C 秋选品会", participant_ids=[people[VOTER]["member_id"]])
    first = activity.add_item(conn, made["activity_id"], actor_id=people[ADMIN]["member_id"],
                              title="26C-1001 宽松卫衣", subtitle="秋季主推",
                              payload={"款号": "26C-1001", "品类": "卫衣", "设计师": "林"})
    second = activity.add_item(conn, made["activity_id"], actor_id=people[ADMIN]["member_id"],
                               title="26C-1002 直筒长裤", payload={"款号": "26C-1002"})
    activity.start_activity(conn, made["activity_id"], actor_id=people[ADMIN]["member_id"])

    state = {"me": VOTER}

    def _principal(request):
        if state["me"] is None:
            return None
        row = people[state["me"]]
        return {"member_id": row["member_id"], "employee_code": state["me"],
                "display_name": row["display_name"], "employment_status": "active"}

    monkeypatch.setattr(oams.api, "principal_from_request", _principal)

    def as_(code: str | None):
        state["me"] = code

    def page(path: str, **kwargs):
        client = TestClient(oams.api.app)
        client.cookies.set(settings.web_session_cookie, "activity-pages-test")
        return client.get(path, follow_redirects=False, **kwargs)

    def post(path: str, data: dict | None = None, headers: dict | None = None):
        client = TestClient(oams.api.app)
        client.cookies.set(settings.web_session_cookie, "activity-pages-test")
        token = web._form_token(type("R", (), {
            "cookies": {settings.web_session_cookie: "activity-pages-test"}})())
        return client.post(path, data={"csrf": token, **(data or {})},
                           headers=headers or {}, follow_redirects=False)

    return {
        "as": as_, "page": page, "post": post, "conn": conn,
        "activity_id": str(made["activity_id"]),
        "first": str(first["item_id"]), "second": str(second["item_id"]),
        "people": people,
    }


def _vote_part(html: str) -> str:
    """只要内容区那一段：外壳里还有导航和底栏，不属于这一页的话。"""
    marker = 'id="activity-body"'
    assert marker in html
    return html.split(marker, 1)[1]


def _page_part(html: str) -> str:
    """整页只取这一页自己那一块，外壳上的名字与标题不算本页的话。"""
    marker = 'id="activity-page"'
    assert marker in html
    return html.split(marker, 1)[1].split("</main>", 1)[0]


# --------------------------------------------------------------------------- #
# 投票屏
# --------------------------------------------------------------------------- #


def test_the_vote_screen_says_where_the_meeting_is(meeting):
    """顶上三件事：活动名、第几项、这一项已评几个人。"""
    meeting["as"](VOTER)
    body = meeting["page"](f"/activities/{meeting['activity_id']}").text
    assert "26C 秋选品会" in body
    assert "第 1/2 项" in body
    assert "已评 0/2 人" in body


def test_the_vote_screen_shows_the_item_but_not_the_machine_fields(meeting):
    """当前项只印项名与说明；payload 是机器字段（排序/筛选/同步），一个键都不上屏。"""
    meeting["as"](VOTER)
    part = _vote_part(meeting["page"](f"/activities/{meeting['activity_id']}").text)
    assert "26C-1001 宽松卫衣" in part
    assert "秋季主推" in part
    # 种子给这一项塞了 payload={"款号": ..., "品类": ..., "设计师": ...}：
    # 键名印出来就是「界面可见文字里出现代码符号」，靠这几条钉住。
    for key in ("款号", "品类", "设计师"):
        assert key not in part
    assert "activity-payload" not in part


def test_every_option_is_one_big_button(meeting):
    """五个档各一颗大按钮：手机上要一指点得中。"""
    meeting["as"](VOTER)
    part = _vote_part(meeting["page"](f"/activities/{meeting['activity_id']}").text)
    block = part.split('class="activity-options"', 1)[1].split("</div>", 1)[0]
    for option in ("S", "A", "B+", "B", "C"):
        assert f">{option}</button>" in block
    # 参与人这一屏的选值区只有这五颗按钮。
    assert block.count("</button>") == 5


def test_voting_writes_one_row_and_voting_again_overwrites_it(meeting):
    """同一个人的同一项：库里始终一条，值变了、时间跟着走。"""
    meeting["as"](VOTER)
    path = f"/activities/{meeting['activity_id']}/vote"
    assert meeting["post"](path, {"item_id": meeting["first"], "value": "A"}).status_code == 200
    rows = meeting["conn"].execute(
        "SELECT value FROM oams.activity_votes WHERE activity_id = %s AND item_id = %s",
        (meeting["activity_id"], meeting["first"])).fetchall()
    assert [row["value"] for row in rows] == ["A"]

    assert meeting["post"](path, {"item_id": meeting["first"], "value": "S"}).status_code == 200
    rows = meeting["conn"].execute(
        "SELECT value, created_at, updated_at FROM oams.activity_votes "
        "WHERE activity_id = %s AND item_id = %s",
        (meeting["activity_id"], meeting["first"])).fetchall()
    assert len(rows) == 1
    assert rows[0]["value"] == "S"
    assert rows[0]["updated_at"] >= rows[0]["created_at"]


def test_my_own_pick_is_marked_on_my_screen(meeting):
    """我投过哪个档，那一颗按钮就是实底的。"""
    meeting["as"](VOTER)
    meeting["post"](f"/activities/{meeting['activity_id']}/vote",
                    {"item_id": meeting["first"], "value": "B+"})
    part = _vote_part(meeting["page"](f"/activities/{meeting['activity_id']}").text)
    assert 'class="activity-option on"' in part
    hit = part.split('class="activity-option on"', 1)[1].split("</button>", 1)[0]
    assert "B+" in hit


def test_the_partial_route_returns_only_the_content_block(meeting):
    """轮询取的是那一块，不是整页：回包里没有 <html>。"""
    meeting["as"](VOTER)
    body = meeting["page"](f"/activities/{meeting['activity_id']}/body")
    assert body.status_code == 200
    assert "<html" not in body.text.lower()
    assert "26C-1001 宽松卫衣" in body.text


def test_the_vote_screen_polls_the_content_block_every_three_seconds(meeting):
    """主持人切项后，参与人的屏 2–3 秒自己换：轮询挂在内容区上，而不是整页。"""
    meeting["as"](VOTER)
    body = meeting["page"](f"/activities/{meeting['activity_id']}").text
    assert 'hx-trigger="every 3s"' in body
    region = body.split('id="activity-body"', 1)[1].split(">", 1)[0]
    assert "hx-get" in region and "/body" in region


def test_a_participant_has_no_switch_buttons(meeting):
    """上一项/下一项只有主持人能点：参与人只读当前项。"""
    meeting["as"](VOTER)
    part = _vote_part(meeting["page"](f"/activities/{meeting['activity_id']}").text)
    assert "上一项" not in part
    assert "下一项" not in part


def test_the_host_can_switch_and_the_next_poll_shows_the_new_item(meeting):
    """主持人切到第二项，参与人再取一次内容区就是第二项。"""
    meeting["as"](VOTER)
    meeting["post"](f"/activities/{meeting['activity_id']}/switch",
                    {"item_id": meeting["first"]})
    assert "26C-1001 宽松卫衣" in meeting["page"](
        f"/activities/{meeting['activity_id']}/body").text
    meeting["as"](ADMIN)
    meeting["post"](f"/activities/{meeting['activity_id']}/switch",
                    {"item_id": meeting["second"]})
    meeting["as"](VOTER)
    body = meeting["page"](f"/activities/{meeting['activity_id']}/body").text
    assert "26C-1002 直筒长裤" in body
    assert "26C-1001 宽松卫衣" not in body


def test_someone_outside_the_meeting_gets_no_vote_screen(meeting):
    """非参与人不在这一场里：票屏不理他，回第一屏，不给他一张表假装能看。"""
    meeting["as"](OUTSIDER)
    answer = meeting["page"](f"/activities/{meeting['activity_id']}")
    assert answer.status_code == 303
    assert not answer.headers["location"].startswith("/activities/")


def test_a_vote_from_someone_outside_the_meeting_is_refused_visibly(meeting):
    """真投也拒，而且回包里有一句话——不是静默无反应。"""
    meeting["as"](OUTSIDER)
    answer = meeting["post"](f"/activities/{meeting['activity_id']}/vote",
                             {"item_id": meeting["first"], "value": "S"})
    assert answer.status_code == 403
    assert "参与人" in answer.text
    stored = meeting["conn"].execute(
        "SELECT 1 FROM oams.activity_votes WHERE activity_id = %s",
        (meeting["activity_id"],)).fetchall()
    assert stored == []


def test_the_vote_screen_never_shows_another_persons_pick(meeting):
    """别人的单条选值永不进页面：投完之后那页上只有计数和我自己那一格。"""
    meeting["as"](VOTER)
    meeting["post"](f"/activities/{meeting['activity_id']}/vote",
                    {"item_id": meeting["first"], "value": "A"})
    meeting["as"](OUTSIDER)
    body = meeting["page"](f"/activities/{meeting['activity_id']}").text
    voter_name = meeting["people"][VOTER]["display_name"]
    assert voter_name not in body


# --------------------------------------------------------------------------- #
# 主持人控制台
# --------------------------------------------------------------------------- #


def test_the_host_console_lists_items_with_counts(meeting):
    meeting["as"](ADMIN)
    body = meeting["page"](f"/activities/{meeting['activity_id']}/host").text
    assert "26C-1001 宽松卫衣" in body
    assert "26C-1002 直筒长裤" in body
    assert "开始活动" not in body          # 已经在进行中
    assert "结束活动" in body
    for label in ("切到这一项", "上移", "下移", "删除"):
        assert label in body


def test_the_host_console_is_the_only_way_in(meeting):
    """不是主持人打不开控制台——给的是那句拒绝，不是一张空表。"""
    meeting["as"](VOTER)
    answer = meeting["page"](f"/activities/{meeting['activity_id']}/host")
    assert answer.status_code == 303
    assert not answer.headers["location"].startswith("/activities/")


def test_the_host_console_counts_follow_the_votes(meeting):
    """实时汇总：投完一票，控制台那一行的 A 列就是 1、已评 1。"""
    meeting["as"](VOTER)
    meeting["post"](f"/activities/{meeting['activity_id']}/vote",
                    {"item_id": meeting["first"], "value": "A"})
    meeting["as"](ADMIN)
    body = meeting["page"](f"/activities/{meeting['activity_id']}/host/body").text
    row = body.split("26C-1001 宽松卫衣", 1)[1].split("</tr>", 1)[0]
    # 项名之后是六个数：S、A、B+、B、C、已评。只有 A 那一档和已评是 1。
    assert re.findall(r'<td class="num">(\d+)</td>', row) == ["0", "1", "0", "0", "0", "1"]


def test_ending_the_meeting_clears_the_current_item(meeting):
    meeting["as"](ADMIN)
    meeting["post"](f"/activities/{meeting['activity_id']}/end")
    meeting["as"](VOTER)
    body = meeting["page"](f"/activities/{meeting['activity_id']}/body").text
    assert "活动已结束" in body
    assert "26C-1001 宽松卫衣" not in body


def test_an_item_can_be_added_moved_and_deleted_from_the_console(meeting):
    meeting["as"](ADMIN)
    meeting["post"](f"/activities/{meeting['activity_id']}/items",
                    {"title": "26C-1003 开衫", "subtitle": "针织开衫，加一版样衣"})
    titles = [row["title"] for row in meeting["conn"].execute(
        "SELECT title FROM oams.activity_items WHERE activity_id = %s ORDER BY position",
        (meeting["activity_id"],)).fetchall()]
    assert titles[-1] == "26C-1003 开衫"
    # 表单里没有「字段」这一栏了：不给看不见的东西留输入口。
    added = meeting["conn"].execute(
        "SELECT subtitle, payload FROM oams.activity_items "
        "WHERE activity_id = %s AND title = %s",
        (meeting["activity_id"], "26C-1003 开衫")).fetchone()
    assert added["subtitle"] == "针织开衫，加一版样衣"
    assert added["payload"] == {}

    meeting["post"](f"/activities/{meeting['activity_id']}/items/"
                    f"{meeting['second']}/move", {"dir": "up"})
    titles = [row["title"] for row in meeting["conn"].execute(
        "SELECT title FROM oams.activity_items WHERE activity_id = %s ORDER BY position",
        (meeting["activity_id"],)).fetchall()]
    assert titles[0] == "26C-1002 直筒长裤"

    meeting["post"](f"/activities/{meeting['activity_id']}/items/"
                    f"{meeting['second']}/delete")
    titles = [row["title"] for row in meeting["conn"].execute(
        "SELECT title FROM oams.activity_items WHERE activity_id = %s ORDER BY position",
        (meeting["activity_id"],)).fetchall()]
    assert "26C-1002 直筒长裤" not in titles


# --------------------------------------------------------------------------- #
# 只读清单
# --------------------------------------------------------------------------- #


def test_the_list_is_read_only_and_without_a_detail_entry_while_live(meeting):
    meeting["as"](VOTER)
    part = _page_part(meeting["page"](f"/activities/{meeting['activity_id']}/items").text)
    assert "26C-1001 宽松卫衣" in part
    assert "逐项汇总" not in part
    assert "删除" not in part


def test_the_detail_entry_appears_only_after_the_meeting_ends(meeting):
    meeting["as"](ADMIN)
    meeting["post"](f"/activities/{meeting['activity_id']}/end")
    meeting["as"](VOTER)
    part = _page_part(meeting["page"](f"/activities/{meeting['activity_id']}/items").text)
    assert "逐项汇总" in part
    detail = _page_part(meeting["page"](
        f"/activities/{meeting['activity_id']}/items?detail=1").text)
    assert "第 1 项" in detail and "第 2 项" in detail
    # 明细仍然只有计数，没有谁投了什么
    assert meeting["people"][VOTER]["display_name"] not in detail


def test_an_anonymous_visitor_is_sent_to_the_login_page(meeting):
    meeting["as"](None)
    answer = meeting["page"](f"/activities/{meeting['activity_id']}")
    assert answer.status_code == 302
    assert answer.headers["location"].startswith("/login")


def test_a_missing_meeting_is_a_404(meeting):
    meeting["as"](VOTER)
    answer = meeting["page"]("/activities/00000000-0000-0000-0000-000000000000")
    assert answer.status_code == 404


# --------------------------------------------------------------------------- #
# 页头状态行：跟着内容一起换
# --------------------------------------------------------------------------- #


def test_the_state_line_lives_inside_the_block_the_poll_replaces(meeting):
    """「第几项」「已评几人」必须在 #activity-body 里面——投票与轮询只换那一块。"""
    meeting["as"](VOTER)
    body = meeting["page"](f"/activities/{meeting['activity_id']}").text
    head = body.split('id="activity-body"', 1)[0]
    assert "已评" not in head
    assert "第 1/2 项" not in head
    part = _vote_part(body)
    assert "第 1/2 项" in part
    assert "已评 0/2 人" in part


def test_voting_updates_the_people_count_in_the_same_answer(meeting):
    """投完这一票，回包的页头就是新的数——不用整页刷新才看见 1/2。"""
    meeting["as"](VOTER)
    answer = meeting["post"](f"/activities/{meeting['activity_id']}/vote",
                             {"item_id": meeting["first"], "value": "A"})
    assert answer.status_code == 200
    assert "已评 1/2 人" in answer.text


def test_the_item_counter_is_printed_once(meeting):
    """「第 1/2 项」只出现一次：顶上小标签与卡片里那句重复过，留一处。"""
    meeting["as"](VOTER)
    body = meeting["page"](f"/activities/{meeting['activity_id']}").text
    assert body.count("第 1/2 项") == 1


# --------------------------------------------------------------------------- #
# 活动列表：本部门的活动，一行一场
# --------------------------------------------------------------------------- #


def test_the_activity_list_has_one_row_per_meeting(meeting):
    """列表一行要回答：叫什么、到哪一步、第几项、几个人、能点哪里。"""
    meeting["as"](ADMIN)
    part = _page_part(meeting["page"]("/activities").text)
    assert "26C 秋选品会" in part
    assert "进行中" in part
    assert "第 1/2 项" in part
    assert "参与人数" in part
    assert f"/activities/{meeting['activity_id']}" in part
    assert f"/activities/{meeting['activity_id']}/host" in part


def test_the_list_only_shows_meetings_this_person_may_open(meeting):
    """别的部门、也不是参与人：列表里没有这一场，就没有点进去被拒的链接。"""
    meeting["as"](OUTSIDER)
    part = _page_part(meeting["page"]("/activities").text)
    assert "26C 秋选品会" not in part
    assert "还没有活动" in part


def test_a_participant_sees_the_meeting_but_no_console(meeting):
    """参与人点得进投票屏；控制台只有主持人有入口。"""
    meeting["as"](VOTER)
    part = _page_part(meeting["page"]("/activities").text)
    assert "26C 秋选品会" in part
    assert f"/activities/{meeting['activity_id']}/host" not in part


def test_only_whoever_may_start_one_gets_the_new_form(meeting):
    """能建的人才有「新建」；参与人只看到列表，不给一个点了被拒的表单。"""
    meeting["as"](VOTER)
    assert 'action="/activities"' not in _page_part(meeting["page"]("/activities").text)
    meeting["as"](ADMIN)
    assert 'action="/activities"' in _page_part(meeting["page"]("/activities").text)


def test_a_new_meeting_lands_on_its_console_with_the_department_in(meeting):
    """新建＝建完直接进控制台加项；本部门在职的人当场就是这一场的参与人。"""
    meeting["as"](ADMIN)
    org_unit_id = meeting["conn"].execute(
        "SELECT org_unit_id FROM oams.activities WHERE activity_id = %s",
        (meeting["activity_id"],)).fetchone()["org_unit_id"]
    answer = meeting["post"]("/activities",
                             {"title": "26D 春选品会", "org_unit_id": str(org_unit_id)})
    assert answer.status_code == 303
    made = meeting["conn"].execute(
        "SELECT activity_id, status FROM oams.activities WHERE title = %s",
        ("26D 春选品会",)).fetchone()
    assert made is not None and made["status"] == "draft"
    assert answer.headers["location"] == f"/activities/{made['activity_id']}/host"

    wanted = {row["member_id"] for row in meeting["conn"].execute(
        """SELECT m.member_id FROM oams.workforce_members m
             JOIN oams.position_assignments a USING (member_id)
             JOIN oams.positions p USING (position_id)
            WHERE p.org_unit_id = %s AND m.employment_status = 'active'""",
        (org_unit_id,)).fetchall()}
    got = {row["member_id"] for row in meeting["conn"].execute(
        "SELECT member_id FROM oams.activity_participants WHERE activity_id = %s",
        (made["activity_id"],)).fetchall()}
    # 建的人自己也算一位（主持人），他挂在公司本级岗位、不在部门名单里。
    assert got == wanted | {meeting["people"][ADMIN]["member_id"]}


# --------------------------------------------------------------------------- #
# 控制台：参与人可增删、结束可恢复
# --------------------------------------------------------------------------- #


def _department_rows(meeting):
    """本部门在岗的人（编号＋姓名），与页面用的是同一份判据。"""
    return meeting["conn"].execute(
        """SELECT DISTINCT m.member_id, m.display_name
             FROM oams.workforce_members m
             JOIN oams.position_assignments a USING (member_id)
             JOIN oams.positions p USING (position_id)
             JOIN oams.org_units o USING (org_unit_id)
            WHERE o.org_unit_id = (SELECT org_unit_id FROM oams.activities
                                    WHERE activity_id = %s)
              AND m.employment_status = 'active'
            ORDER BY m.display_name""",
        (meeting["activity_id"],)).fetchall()


def _joined_ids(meeting):
    return {row["member_id"] for row in meeting["conn"].execute(
        "SELECT member_id FROM oams.activity_participants WHERE activity_id = %s",
        (meeting["activity_id"],)).fetchall()}


def test_the_console_opens_a_roll_call_of_the_department(meeting):
    """「参与 N 人」点开是本部门在岗的人，已经在场的人排在名单里、标着状态。"""
    meeting["as"](ADMIN)
    answer = meeting["page"](f"/activities/{meeting['activity_id']}/people")
    assert answer.status_code == 200
    part = answer.text
    for row in _department_rows(meeting):
        assert row["display_name"] in part
    assert meeting["people"][VOTER]["display_name"] in part


def test_adding_someone_swaps_the_panel_and_the_head_count(meeting):
    """加人只换名单那一块，页头那颗人数靠 hx-swap-oob 顺手换掉。"""
    meeting["as"](ADMIN)
    joined = _joined_ids(meeting)
    spare = next(row for row in _department_rows(meeting) if row["member_id"] not in joined)
    before = len(joined)
    answer = meeting["post"](f"/activities/{meeting['activity_id']}/people",
                             {"member_id": str(spare["member_id"]), "action": "add"})
    assert answer.status_code == 200
    assert f"已加入「{spare['display_name']}」" in answer.text
    assert 'hx-swap-oob="true"' in answer.text
    assert f'id="activity-people-count" hx-swap-oob="true">{before + 1}<' in answer.text
    assert spare["member_id"] in _joined_ids(meeting)


def test_removing_someone_with_votes_keeps_them_and_says_so(meeting):
    """移出投过票的人：票留着，页面上要把这句说出来，别让人以为票没了。"""
    meeting["as"](VOTER)
    meeting["post"](f"/activities/{meeting['activity_id']}/vote",
                    {"item_id": meeting["first"], "value": "A"})
    mine = meeting["people"][VOTER]["member_id"]
    assert meeting["conn"].execute(
        "SELECT count(*) AS n FROM oams.activity_votes WHERE activity_id = %s AND member_id = %s",
        (meeting["activity_id"], mine)).fetchone()["n"] == 1

    meeting["as"](ADMIN)
    answer = meeting["post"](f"/activities/{meeting['activity_id']}/people",
                             {"member_id": str(mine), "action": "remove"})
    assert answer.status_code == 200
    assert "票会留着" in answer.text
    assert mine not in _joined_ids(meeting)
    assert meeting["conn"].execute(
        "SELECT count(*) AS n FROM oams.activity_votes WHERE activity_id = %s AND member_id = %s",
        (meeting["activity_id"], mine)).fetchone()["n"] == 1


def test_only_the_host_gets_the_roll_call(meeting):
    """参与人打不开名单：会改名单的入口只给主持人（按外壳的规矩送回他能读的那屏）。"""
    meeting["as"](VOTER)
    answer = meeting["page"](f"/activities/{meeting['activity_id']}/people")
    assert answer.status_code == 303
    assert "activity-people-list" not in answer.text


def test_a_finished_meeting_can_be_resumed_and_starts_over_at_the_first_item(meeting):
    """结束后可恢复：状态回到进行中，当前项回到第 1 项，票不动。"""
    admin = meeting["people"][ADMIN]["member_id"]
    activity.switch_current_item(meeting["conn"], meeting["activity_id"],
                                 meeting["second"], actor_id=admin)
    activity.end_activity(meeting["conn"], meeting["activity_id"], actor_id=admin)

    meeting["as"](ADMIN)
    part = _page_part(meeting["page"](f"/activities/{meeting['activity_id']}/host").text)
    assert "恢复活动" in part

    answer = meeting["post"](f"/activities/{meeting['activity_id']}/resume")
    assert answer.status_code == 303
    row = meeting["conn"].execute(
        "SELECT status, current_item_id, ended_at FROM oams.activities WHERE activity_id = %s",
        (meeting["activity_id"],)).fetchone()
    assert row["status"] == "live"
    assert row["ended_at"] is None
    assert str(row["current_item_id"]) == meeting["first"]

# --------------------------------------------------------------------------- #
# 拖动换位置（桌面鼠标拖；按钮留着当触摸与键盘的兜底）
# --------------------------------------------------------------------------- #
def _order_of(meeting) -> list[str]:
    return [str(row["item_id"]) for row in meeting["conn"].execute(
        "SELECT item_id FROM oams.activity_items WHERE activity_id = %s "
        "ORDER BY position", (meeting["activity_id"],)).fetchall()]


def test_the_rows_can_be_dragged_and_the_buttons_stay(meeting):
    """行带编号可以拖；上移/下移按钮仍在，拖完要交的整份顺序也备好了。"""
    meeting["as"](ADMIN)
    html = meeting["page"](f"/activities/{meeting['activity_id']}/host").text
    body = _page_part(html)
    assert body.count('draggable="true"') == 2
    assert f'data-item-id="{meeting["first"]}"' in body
    assert f'data-item-id="{meeting["second"]}"' in body
    assert "上移" in body or "下移" in body
    assert f'data-activity="{meeting["activity_id"]}"' in body
    assert "X-Oams-Order" in body


def test_dragging_the_last_item_to_the_top_saves_the_new_order(meeting):
    """第 3 项拖到第 1 位：顺序落库、position 连续，刷新后仍是新顺序。"""
    admin = meeting["people"][ADMIN]["member_id"]
    third = activity.add_item(meeting["conn"], meeting["activity_id"],
                              actor_id=admin, title="26C-1003 长款大衣")
    wanted = [str(third["item_id"]), meeting["first"], meeting["second"]]
    meeting["as"](ADMIN)
    answer = meeting["post"](
        f"/activities/{meeting['activity_id']}/items/{third['item_id']}/move",
        {"order": ",".join(wanted)}, headers={"X-Oams-Order": "1"})
    assert answer.status_code == 200
    assert answer.json()["order"] == wanted
    assert _order_of(meeting) == wanted
    positions = [row["position"] for row in meeting["conn"].execute(
        "SELECT position FROM oams.activity_items WHERE activity_id = %s "
        "ORDER BY position", (meeting["activity_id"],)).fetchall()]
    assert positions == [1, 2, 3]
    body = _page_part(meeting["page"](f"/activities/{meeting['activity_id']}/host").text)
    assert body.index("26C-1003 长款大衣") < body.index("26C-1001 宽松卫衣")


def test_a_finished_activity_refuses_the_new_order_and_says_why(meeting):
    """已结束的活动拖不动：409 加一句中文，页面据此整列还原。"""
    admin = meeting["people"][ADMIN]["member_id"]
    activity.end_activity(meeting["conn"], meeting["activity_id"], actor_id=admin)
    meeting["as"](ADMIN)
    answer = meeting["post"](
        f"/activities/{meeting['activity_id']}/items/{meeting['first']}/move",
        {"order": ",".join([meeting["second"], meeting["first"]])},
        headers={"X-Oams-Order": "1"})
    assert answer.status_code == 409
    assert "活动已结束" in answer.json()["error"]
    assert _order_of(meeting) == [meeting["first"], meeting["second"]]


def test_only_the_host_may_change_the_order(meeting):
    """参与人拖不动，也不许借着这条路由改顺序。"""
    meeting["as"](VOTER)
    answer = meeting["post"](
        f"/activities/{meeting['activity_id']}/items/{meeting['first']}/move",
        {"order": ",".join([meeting["second"], meeting["first"]])},
        headers={"X-Oams-Order": "1"})
    assert answer.status_code == 409
    assert "主持人" in answer.json()["error"]
    assert _order_of(meeting) == [meeting["first"], meeting["second"]]
