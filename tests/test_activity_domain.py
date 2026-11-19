"""活动（会期）领域层用例。

盯三件事：
1. 每人每项只有一条（重复投票是覆盖，不是追加）；
2. 权限三档（主持 / 投票 / 看汇总）谁都不能越；
3. 任何返回值里都不出现「谁投了什么」。

全部在自己的事务里跑，结束 ROLLBACK，不往共享库留行。
"""

import json

import psycopg
import pytest
from psycopg.rows import dict_row

from oams import activity
from conftest import require


@pytest.fixture()
def env(seeded_database):
    require(
        seeded_database,
        members=("MVP1001", "MVP1002", "DESIGN001", "ADMIN001"),
        orgs=("HR", "DESIGN"),
    )
    conn = psycopg.connect(seeded_database.url, row_factory=dict_row)
    data = {
        "conn": conn,
        "host": seeded_database.member_id("MVP1001"),
        "voter": seeded_database.member_id("MVP1002"),
        "outsider": seeded_database.member_id("DESIGN001"),
        "platform": seeded_database.member_id("ADMIN001"),
        "hr": seeded_database.org_unit_id("HR"),
        "design": seeded_database.org_unit_id("DESIGN"),
    }
    try:
        yield data
    finally:
        conn.rollback()
        conn.close()


def _make(env, *, participants=(), title="26C 秋选品会", items=2, live=False):
    """建一场 + 几个项目；返回 (activity_id, items)。"""
    conn = env["conn"]
    made = activity.create_activity(
        conn,
        actor_id=env["host"],
        org_unit_id=env["hr"],
        title=title,
        participant_ids=participants,
    )
    made_items = [
        activity.add_item(conn, made["activity_id"], actor_id=env["host"], title=f"款式 {index + 1}")
        for index in range(items)
    ]
    if live:
        activity.start_activity(conn, made["activity_id"], actor_id=env["host"])
    return made["activity_id"], made_items


def _votes(env, activity_id):
    return env["conn"].execute(
        "SELECT item_id, member_id, value, note FROM oams.activity_votes WHERE activity_id = %s",
        (activity_id,),
    ).fetchall()


def _events(env, activity_id):
    return env["conn"].execute(
        """SELECT event_type, reason, after_state, metadata
             FROM oams.workforce_audit_events
            WHERE subject_type = 'activity' AND subject_id = %s""",
        (activity_id,),
    ).fetchall()


# --------------------------------------------------------------------------- #
# 每人每项一条
# --------------------------------------------------------------------------- #


def test_a_person_keeps_exactly_one_vote_per_item(env):
    activity_id, items = _make(env, participants=(env["voter"],), live=True)

    first = activity.cast_vote(
        env["conn"], activity_id, items[0]["item_id"], member_id=env["voter"], value="S", note="版型好"
    )
    second = activity.cast_vote(
        env["conn"], activity_id, items[0]["item_id"], member_id=env["voter"], value="A"
    )

    rows = _votes(env, activity_id)
    assert len(rows) == 1, "同一个人同一项投两次必须只有一条"
    assert rows[0]["value"] == "A", "再投一次是覆盖原选择"
    assert rows[0]["note"] is None, "覆盖时备注也要跟着换"
    assert second["updated_at"] >= first["updated_at"]


def test_two_people_voting_the_same_item_stay_two_rows(env):
    activity_id, items = _make(env, participants=(env["voter"],), live=True)

    activity.cast_vote(env["conn"], activity_id, items[0]["item_id"], member_id=env["voter"], value="S")
    activity.cast_vote(env["conn"], activity_id, items[0]["item_id"], member_id=env["host"], value="B")

    rows = _votes(env, activity_id)
    assert len(rows) == 2
    assert {row["member_id"] for row in rows} == {env["voter"], env["host"]}


# --------------------------------------------------------------------------- #
# 谁能投
# --------------------------------------------------------------------------- #


def test_only_participants_can_vote(env):
    # 只有主持人入选，HR 的另一个人不是参与人。
    activity_id, items = _make(env, participants=(), live=True)

    with pytest.raises(activity.ActivityError, match="仅本场参与人可以投票"):
        activity.cast_vote(env["conn"], activity_id, items[0]["item_id"], member_id=env["voter"], value="S")

    assert _votes(env, activity_id) == []


def test_a_draft_activity_takes_no_votes(env):
    activity_id, items = _make(env, participants=(env["voter"],), live=False)

    with pytest.raises(activity.ActivityError, match="不在进行中"):
        activity.cast_vote(env["conn"], activity_id, items[0]["item_id"], member_id=env["voter"], value="S")


def test_only_the_current_item_takes_votes(env):
    activity_id, items = _make(env, participants=(env["voter"],), items=2, live=True)
    activity.switch_current_item(env["conn"], activity_id, items[1]["item_id"], actor_id=env["host"])

    with pytest.raises(activity.ActivityError, match="当前不在评这一项"):
        activity.cast_vote(env["conn"], activity_id, items[0]["item_id"], member_id=env["voter"], value="S")

    activity.cast_vote(env["conn"], activity_id, items[1]["item_id"], member_id=env["voter"], value="A")
    assert len(_votes(env, activity_id)) == 1


def test_a_value_outside_the_options_is_refused(env):
    activity_id, items = _make(env, participants=(env["voter"],), live=True)

    with pytest.raises(activity.ActivityError, match="不在本场的可选值里"):
        activity.cast_vote(env["conn"], activity_id, items[0]["item_id"], member_id=env["voter"], value="Z")

    assert _votes(env, activity_id) == []


# --------------------------------------------------------------------------- #
# 汇总里不出现「谁投了什么」
# --------------------------------------------------------------------------- #


def test_summary_says_how_many_not_who(env):
    activity_id, items = _make(env, participants=(env["voter"],), live=True)
    activity.cast_vote(env["conn"], activity_id, items[0]["item_id"], member_id=env["voter"], value="S")
    activity.cast_vote(env["conn"], activity_id, items[0]["item_id"], member_id=env["host"], value="C")

    summary = activity.vote_summary(env["conn"], activity_id, member_id=env["voter"])
    payload = json.dumps(summary, default=str, ensure_ascii=False)

    assert str(env["voter"]) not in payload
    assert str(env["host"]) not in payload
    assert "member_id" not in payload, "汇总里连别人的编号都不该出现"
    assert summary["items"][0]["counts"] == {"S": 1, "A": 0, "B+": 0, "B": 0, "C": 1}
    for entry in summary["items"]:
        assert sum(entry["counts"].values()) == entry["rated"]


def test_host_screen_lists_people_but_no_vote_of_theirs(env):
    activity_id, items = _make(env, participants=(env["voter"],), live=True)
    activity.cast_vote(env["conn"], activity_id, items[0]["item_id"], member_id=env["voter"], value="S")

    screen = activity.host_screen(env["conn"], activity_id, env["host"])
    payload = json.dumps(screen, default=str, ensure_ascii=False)

    assert {person["member_id"] for person in screen["participants"]} == {env["host"], env["voter"]}
    assert screen["items"][0]["counts"]["S"] == 1
    assert '"value"' not in payload, "控制台只给计数，不给某个人选了哪一档"


def test_vote_screen_returns_only_my_own_value(env):
    activity_id, items = _make(env, participants=(env["voter"],), live=True)
    activity.cast_vote(env["conn"], activity_id, items[0]["item_id"], member_id=env["host"], value="C")

    mine = activity.vote_screen(env["conn"], activity_id, env["voter"])
    assert mine["my_value"] is None, "本人没投时不能顺手显示别人的选择"
    assert mine["counts"]["C"] == 1
    assert mine["can_vote"] is True

    activity.cast_vote(env["conn"], activity_id, items[0]["item_id"], member_id=env["voter"], value="B")
    again = activity.vote_screen(env["conn"], activity_id, env["voter"])
    assert again["my_value"] == "B"


def test_summary_needs_a_participant_or_a_host(env):
    activity_id, _ = _make(env, participants=(env["voter"],), live=True)

    with pytest.raises(activity.ActivityError, match="只有本场参与人与部门管理员可以查看汇总"):
        activity.vote_summary(env["conn"], activity_id, member_id=env["outsider"])


# --------------------------------------------------------------------------- #
# 谁能主持
# --------------------------------------------------------------------------- #


def test_a_plain_participant_cannot_run_the_meeting(env):
    activity_id, items = _make(env, participants=(env["voter"],), live=False)

    with pytest.raises(activity.ActivityError, match="只有该部门管理员或本场主持人"):
        activity.add_item(env["conn"], activity_id, actor_id=env["voter"], title="私加一项")
    with pytest.raises(activity.ActivityError, match="只有该部门管理员或本场主持人"):
        activity.start_activity(env["conn"], activity_id, actor_id=env["voter"])


def test_another_departments_lead_cannot_run_it(env):
    activity_id, _ = _make(env, participants=(env["voter"],), live=False)

    with pytest.raises(activity.ActivityError, match="只有该部门管理员或本场主持人"):
        activity.start_activity(env["conn"], activity_id, actor_id=env["outsider"])


def test_a_participant_made_host_by_the_owner_can_run_it(env):
    activity_id, items = _make(env, participants=(env["voter"],), live=False)
    assert activity.can_host(env["conn"], env["voter"], activity_id) is False

    activity.join_activity(env["conn"], activity_id, env["voter"], role="host", actor_id=env["host"])
    assert activity.can_host(env["conn"], env["voter"], activity_id) is True

    added = activity.add_item(env["conn"], activity_id, actor_id=env["voter"], title="主持人加的一项")
    assert added["position"] == len(items) + 1


def test_only_a_host_can_promote_someone_to_host(env):
    activity_id, _ = _make(env, participants=(env["voter"],), live=False)

    with pytest.raises(activity.ActivityError, match="只有该部门管理员或本场主持人能指定主持人"):
        activity.join_activity(env["conn"], activity_id, env["voter"], role="host", actor_id=env["voter"])


def test_only_a_department_admin_can_create_an_activity(env):
    with pytest.raises(activity.ActivityError, match="只有该部门管理员能建活动"):
        activity.create_activity(
            env["conn"], actor_id=env["outsider"], org_unit_id=env["hr"], title="越权建会"
        )


# --------------------------------------------------------------------------- #
# 谁能看
# --------------------------------------------------------------------------- #


def test_outsiders_cannot_read_the_activity(env):
    activity_id, _ = _make(env, participants=(env["voter"],), live=True)

    with pytest.raises(activity.ActivityError, match="不在本人可查看的范围内"):
        activity.get_activity(env["conn"], activity_id, env["outsider"])
    with pytest.raises(activity.ActivityError, match="不在本人可查看的范围内"):
        activity.vote_screen(env["conn"], activity_id, env["outsider"])

    assert activity.get_activity(env["conn"], activity_id, env["platform"])["status"] == "live"


def test_the_list_shows_what_the_person_may_open(env):
    activity_id, _ = _make(env, participants=(), live=True)

    mine = [row["activity_id"] for row in activity.list_activities(env["conn"], env["voter"])]
    assert activity_id in mine, "同部门的人看得见本部门的会"

    theirs = [row["activity_id"] for row in activity.list_activities(env["conn"], env["outsider"])]
    assert activity_id not in theirs


# --------------------------------------------------------------------------- #
# 项目顺序
# --------------------------------------------------------------------------- #


def test_positions_stay_dense_and_unique(env):
    activity_id, items = _make(env, items=3, live=False)
    reordered = activity.reorder_items(
        env["conn"], activity_id, actor_id=env["host"],
        item_ids=[items[2]["item_id"], items[0]["item_id"], items[1]["item_id"]],
    )
    assert [row["position"] for row in reordered] == [1, 2, 3]
    assert [row["item_id"] for row in reordered] == [items[2]["item_id"], items[0]["item_id"], items[1]["item_id"]]

    inserted = activity.add_item(env["conn"], activity_id, actor_id=env["host"], title="插队的一项", position=2)
    after = activity.reorder_items(
        env["conn"], activity_id, actor_id=env["host"],
        item_ids=[items[2]["item_id"], inserted["item_id"], items[0]["item_id"], items[1]["item_id"]],
    )
    assert [row["position"] for row in after] == [1, 2, 3, 4]
    assert inserted["position"] == 2


def test_a_broken_order_is_refused(env):
    activity_id, items = _make(env, items=2, live=False)

    with pytest.raises(activity.ActivityError, match="项目顺序与现有项目对不上"):
        activity.reorder_items(env["conn"], activity_id, actor_id=env["host"],
                               item_ids=[items[0]["item_id"]])
    with pytest.raises(activity.ActivityError, match="项目顺序里有重复项"):
        activity.reorder_items(env["conn"], activity_id, actor_id=env["host"],
                               item_ids=[items[0]["item_id"], items[0]["item_id"]])


# --------------------------------------------------------------------------- #
# 删项、收场
# --------------------------------------------------------------------------- #


def test_deleting_the_current_item_clears_the_pointer_and_its_votes(env):
    activity_id, items = _make(env, participants=(env["voter"],), items=2, live=True)
    activity.cast_vote(env["conn"], activity_id, items[0]["item_id"], member_id=env["voter"], value="S")
    activity.switch_current_item(env["conn"], activity_id, items[1]["item_id"], actor_id=env["host"])
    activity.cast_vote(env["conn"], activity_id, items[1]["item_id"], member_id=env["voter"], value="B")

    activity.delete_item(env["conn"], activity_id, items[1]["item_id"], actor_id=env["host"])

    meeting = activity.get_activity(env["conn"], activity_id, env["host"])
    assert meeting["current_item_id"] is None
    assert [row["item_id"] for row in _votes(env, activity_id)] == [items[0]["item_id"]]


def test_an_ended_activity_refuses_further_changes(env):
    activity_id, items = _make(env, participants=(env["voter"],), items=2, live=True)
    activity.end_activity(env["conn"], activity_id, actor_id=env["host"])

    with pytest.raises(activity.ActivityError, match="活动已结束，不能再加项"):
        activity.add_item(env["conn"], activity_id, actor_id=env["host"], title="收场后加项")
    with pytest.raises(activity.ActivityError, match="活动已结束，不能再删项"):
        activity.delete_item(env["conn"], activity_id, items[0]["item_id"], actor_id=env["host"])
    with pytest.raises(activity.ActivityError, match="活动不在进行中"):
        activity.cast_vote(env["conn"], activity_id, items[0]["item_id"], member_id=env["voter"], value="S")

    # 结束后清单才给明细入口；聚合到这一步也不含单条选值。
    listing = activity.items_screen(env["conn"], activity_id, env["voter"])
    assert listing["show_details"] is True
    assert "member_id" not in json.dumps(listing, default=str, ensure_ascii=False)


# --------------------------------------------------------------------------- #
# 审计：四个动作写，投票不写
# --------------------------------------------------------------------------- #


def test_start_switch_delete_and_end_are_audited_but_votes_are_not(env):
    activity_id, items = _make(env, participants=(env["voter"],), items=3, live=False)

    activity.start_activity(env["conn"], activity_id, actor_id=env["host"])
    activity.cast_vote(env["conn"], activity_id, items[0]["item_id"], member_id=env["voter"], value="S")
    activity.switch_current_item(env["conn"], activity_id, items[1]["item_id"], actor_id=env["host"])
    activity.delete_item(env["conn"], activity_id, items[2]["item_id"], actor_id=env["host"])
    activity.end_activity(env["conn"], activity_id, actor_id=env["host"])

    events = _events(env, activity_id)
    kinds = [row["event_type"] for row in events]
    assert sorted(kinds) == sorted(
        ["activity.start", "activity.switch_item", "activity.item_delete", "activity.end"]
    ), "投票不进审计，四个控制动作各一条"
    assert all(row["reason"] for row in events), "每条审计都要有一句能读的理由"
    assert any("款式 3" in row["reason"] for row in events if row["event_type"] == "activity.item_delete")
    assert all(row["metadata"]["activity_id"] == str(activity_id) for row in events)


def test_switching_outside_a_live_activity_is_refused(env):
    activity_id, items = _make(env, items=2, live=False)

    with pytest.raises(activity.ActivityError, match="不在进行中"):
        activity.switch_current_item(env["conn"], activity_id, items[0]["item_id"], actor_id=env["host"])

    activity.start_activity(env["conn"], activity_id, actor_id=env["host"])
    assert activity.get_activity(env["conn"], activity_id, env["host"])["current_item_id"] == items[0]["item_id"]

    activity.end_activity(env["conn"], activity_id, actor_id=env["host"])
    with pytest.raises(activity.ActivityError, match="不在进行中"):
        activity.switch_current_item(env["conn"], activity_id, items[1]["item_id"], actor_id=env["host"])


def test_an_empty_meeting_cannot_start(env):
    activity_id, _ = _make(env, items=0, live=False)

    with pytest.raises(activity.ActivityError, match="还没有项目"):
        activity.start_activity(env["conn"], activity_id, actor_id=env["host"])


def test_progress_counts_rated_people_per_item(env):
    activity_id, items = _make(env, participants=(env["voter"],), items=2, live=True)
    activity.cast_vote(env["conn"], activity_id, items[0]["item_id"], member_id=env["voter"], value="S")

    progress = activity.participant_progress(env["conn"], activity_id, member_id=env["host"])
    assert progress["participants"] == 2
    assert progress["current"]["item_id"] == items[0]["item_id"]
    assert progress["current"]["rated"] == 1
    assert progress["current"]["total"] == 2
    assert [row["rated"] for row in progress["items"]] == [1, 0]


# --------------------------------------------------------------------------- #
# 会期里增删参与人
# --------------------------------------------------------------------------- #


def test_removing_the_last_host_is_refused(env):
    activity_id, _ = _make(env, participants=(env["voter"],), live=True)

    with pytest.raises(activity.ActivityError, match="不能移出最后一位主持人"):
        activity.leave_activity(env["conn"], activity_id, env["host"], actor_id=env["host"])

    # 多一位主持人之后就能移了：不会出现「没人能切项」的局面。
    activity.join_activity(env["conn"], activity_id, env["voter"], role="host", actor_id=env["host"])
    removed = activity.leave_activity(env["conn"], activity_id, env["host"], actor_id=env["voter"])
    assert removed["role"] == "host"
    assert activity.can_host(env["conn"], env["voter"], activity_id) is True


def test_a_removed_participant_keeps_their_votes_and_the_tally(env):
    activity_id, items = _make(env, participants=(env["voter"],), live=True)
    activity.cast_vote(env["conn"], activity_id, items[0]["item_id"], member_id=env["voter"], value="S")

    removed = activity.leave_activity(env["conn"], activity_id, env["voter"], actor_id=env["host"])
    assert removed["removed_with_votes"] is True
    assert removed["votes"] == 1

    summary = activity.vote_summary(env["conn"], activity_id, member_id=env["host"])
    assert summary["items"][0]["counts"]["S"] == 1, "人被移出，他那一票仍然是这场会的记录"
    assert summary["items"][0]["rated"] == 1

    with pytest.raises(activity.ActivityError, match="仅本场参与人可以投票"):
        activity.cast_vote(env["conn"], activity_id, items[0]["item_id"], member_id=env["voter"], value="A")


def test_removing_a_participant_needs_host_rights(env):
    activity_id, _ = _make(env, participants=(env["voter"],), live=True)

    with pytest.raises(activity.ActivityError, match="只有该部门管理员或本场主持人"):
        activity.leave_activity(env["conn"], activity_id, env["host"], actor_id=env["voter"])


def test_leaving_someone_who_is_not_in_the_meeting_is_refused(env):
    activity_id, _ = _make(env, participants=(env["voter"],), live=True)

    with pytest.raises(activity.ActivityError, match="不在本场参与人里"):
        activity.leave_activity(env["conn"], activity_id, env["outsider"], actor_id=env["host"])

    activity.end_activity(env["conn"], activity_id, actor_id=env["host"])
    with pytest.raises(activity.ActivityError, match="活动已结束，不能再调整参与人"):
        activity.leave_activity(env["conn"], activity_id, env["voter"], actor_id=env["host"])


# --------------------------------------------------------------------------- #
# 结束可恢复
# --------------------------------------------------------------------------- #


def test_an_ended_activity_can_be_resumed(env):
    activity_id, items = _make(env, participants=(env["voter"],), items=2, live=True)
    activity.switch_current_item(env["conn"], activity_id, items[1]["item_id"], actor_id=env["host"])
    activity.end_activity(env["conn"], activity_id, actor_id=env["host"])
    assert activity.get_activity(env["conn"], activity_id, env["host"])["current_item_id"] is None

    resumed = activity.resume_activity(env["conn"], activity_id, actor_id=env["host"])
    assert resumed["status"] == "live"
    assert resumed["ended_at"] is None
    assert resumed["current_item_id"] == items[0]["item_id"], "恢复后当前项回到第 1 项"

    kinds = [row["event_type"] for row in _events(env, activity_id)]
    assert "activity.resume" in kinds
    assert "恢复了活动" in next(row["reason"] for row in _events(env, activity_id)
                                if row["event_type"] == "activity.resume")

    # 接回来以后能继续投票、也能再结束一次。
    activity.cast_vote(env["conn"], activity_id, items[0]["item_id"], member_id=env["voter"], value="B")
    assert activity.items_screen(env["conn"], activity_id, env["voter"])["show_details"] is False


def test_only_an_ended_activity_can_be_resumed(env):
    activity_id, _ = _make(env, participants=(env["voter"],), live=True)

    with pytest.raises(activity.ActivityError, match="只有已结束的活动可以恢复"):
        activity.resume_activity(env["conn"], activity_id, actor_id=env["host"])


def test_resuming_needs_host_rights(env):
    activity_id, _ = _make(env, participants=(env["voter"],), live=True)
    activity.end_activity(env["conn"], activity_id, actor_id=env["host"])

    with pytest.raises(activity.ActivityError, match="只有该部门管理员或本场主持人"):
        activity.resume_activity(env["conn"], activity_id, actor_id=env["voter"])
