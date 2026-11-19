"""活动投票的行级安全：降权角色下「谁只能看见自己那一票」，而汇总依旧准。

这套用例是 2026-11-19 「换地基」那轮的验收：权限不再靠每个接口自己记得加过滤，
而是由数据库策略兜住。它盯四件事：
1. 投票人只看得见自己那一行；
2. 主持人看得见全场的行；
3. 一条连接没设身份时，什么都看不见（漏设 = 收紧，不是放开）；
4. 汇总数仍然算全量——投票人自己聚合只能数到自己那一票，所以汇总必须走
   SECURITY DEFINER 函数。这条最容易写崩，单独钉住。
"""

import os
import time
from urllib.parse import urlsplit, urlunsplit

import psycopg
import pytest
from psycopg.rows import dict_row

import conftest as suite
from oams import activity
from oams.config import settings
from oams.db import acting_as, connection


def _dsn_with_role(url: str, role: str, password: str) -> str:
    parts = urlsplit(url)
    host = parts.hostname or "127.0.0.1"
    port = f":{parts.port}" if parts.port else ""
    return urlunsplit((parts.scheme, f"{role}:{password}@{host}{port}", parts.path, "", ""))


@pytest.fixture()
def env(seeded_database):
    """一场真实的活动（三个参与人、两项、各投一票），外加一个运行时角色。

    数据由管理角色建并提交，因为运行时角色必须在自己的连接里看见它（未提交的
    行它看不见）。用例结束时按活动 id 删掉，级联清掉项与票。
    """

    suite.require(
        seeded_database,
        members=("MVP1001", "MVP1002", "DESIGN001"),
        orgs=("HR",),
    )
    # 不在这里跑 db init：它要拿 activity_votes 的排他锁，跟别的用例正在开的
    # 事务撞上就会卡到超时（全量里踩过一次，单独跑却是绿的）。测试库由
    # seeded_database 夹具在会话开始时建好，策略已经在里面了。

    role = f"oams_ar_{os.getpid()}_{int(time.time() * 1000) % 100000}"
    password = "ar-" + role
    admin = psycopg.connect(seeded_database.url, row_factory=dict_row)
    activity_id = None
    try:
        previous = os.environ.get("OAMS_RUNTIME_PASSWORD")
        os.environ["OAMS_RUNTIME_PASSWORD"] = password
        try:
            suite._cli(["db", "runtime-role", "--role", role], seeded_database.url)
        finally:
            if previous is None:
                os.environ.pop("OAMS_RUNTIME_PASSWORD", None)
            else:
                os.environ["OAMS_RUNTIME_PASSWORD"] = previous

        host = seeded_database.member_id("MVP1001")
        alice = seeded_database.member_id("MVP1002")
        bob = seeded_database.member_id("DESIGN001")
        made = activity.create_activity(
            admin,
            actor_id=host,
            org_unit_id=seeded_database.org_unit_id("HR"),
            title="行级安全验收",
            participant_ids=(alice, bob),
        )
        activity_id = made["activity_id"]
        items = [
            activity.add_item(admin, activity_id, actor_id=host, title=f"款式 {index + 1}")
            for index in range(2)
        ]
        activity.start_activity(admin, activity_id, actor_id=host)
        for member, value in ((alice, "S"), (bob, "A")):
            admin.execute(
                """INSERT INTO oams.activity_votes (activity_id, item_id, member_id, value)
                   VALUES (%s, %s, %s, %s)""",
                (activity_id, items[0]["item_id"], member, value),
            )
        admin.commit()

        yield {
            "url": seeded_database.url,
            "role": role,
            "dsn": _dsn_with_role(seeded_database.url, role, password),
            "activity_id": activity_id,
            "item_id": items[0]["item_id"],
            "host": host,
            "alice": alice,
            "bob": bob,
        }
    finally:
        if activity_id is not None:
            try:
                admin.rollback()
                admin.execute("DELETE FROM oams.activities WHERE activity_id = %s", (activity_id,))
                admin.commit()
            except psycopg.Error:  # pragma: no cover - 清理兜底
                pass
        admin.close()
        try:
            with psycopg.connect(seeded_database.url, autocommit=True) as conn:
                conn.execute(f'DROP ROLE IF EXISTS "{role}"')
        except psycopg.Error:  # pragma: no cover - 清理兜底
            pass


def _runtime(env, member):
    conn = psycopg.connect(env["dsn"], row_factory=dict_row)
    if member is not None:
        conn.execute("SELECT set_config('oams.member_id', %s, true)", (str(member),))
    return conn


def _voters(env, member):
    with _runtime(env, member) as conn:
        rows = conn.execute(
            "SELECT member_id FROM oams.activity_votes WHERE activity_id = %s",
            (env["activity_id"],),
        ).fetchall()
    return {row["member_id"] for row in rows}


def test_a_voter_sees_only_his_own_vote(env):
    assert _voters(env, env["alice"]) == {env["alice"]}


def test_a_host_sees_every_vote_in_the_session(env):
    assert _voters(env, env["host"]) == {env["alice"], env["bob"]}


def test_without_an_identity_nothing_is_visible(env):
    # 漏设身份必须是「什么都看不见」，不能是「全都看得见」——这条是策略的安全方向。
    assert _voters(env, None) == set()


def test_counts_stay_whole_for_a_voter(env):
    """投票人自己 group by 只数得到自己那一票，汇总函数必须数全量。"""

    with _runtime(env, env["alice"]) as conn:
        own = conn.execute(
            """SELECT count(*) AS n FROM oams.activity_votes
                WHERE activity_id = %s AND item_id = %s""",
            (env["activity_id"], env["item_id"]),
        ).fetchone()["n"]
        whole = conn.execute(
            "SELECT coalesce(sum(n), 0) AS n FROM oams.activity_vote_counts(%s) WHERE item_id = %s",
            (env["activity_id"], env["item_id"]),
        ).fetchone()["n"]
        rated = conn.execute(
            "SELECT n FROM oams.activity_rated_counts(%s) WHERE item_id = %s",
            (env["activity_id"], env["item_id"]),
        ).fetchone()["n"]
        # 走应用真正用的那条路（activity.vote_summary），不是只验 SQL 函数本身：
        # 否则把 helper 改回直接 group by，这条用例照样绿。
        summary = activity.vote_summary(conn, env["activity_id"], member_id=env["alice"])
    item = next(row for row in summary["items"] if row["item_id"] == env["item_id"])
    assert own == 1, "策略没生效：投票人看见的不止自己那一行"
    assert item["counts"]["S"] == 1 and item["counts"]["A"] == 1, "汇总经应用这条路没有算全量"
    assert sum(item["counts"].values()) == 2, "汇总总数不对：分档被 RLS 滤掉了一部分"
    assert item["rated"] == 2
    assert whole == 2, "汇总函数没算全量——那样分档计数就永远是 1"
    assert rated == 2


def test_writing_someone_elses_vote_is_refused(env):
    with _runtime(env, env["alice"]) as conn:
        with pytest.raises(psycopg.errors.InsufficientPrivilege):
            conn.execute(
                """INSERT INTO oams.activity_votes (activity_id, item_id, member_id, value)
                   VALUES (%s, %s, %s, 'C')
                   ON CONFLICT (activity_id, item_id, member_id) DO UPDATE SET value = 'C'""",
                (env["activity_id"], env["item_id"], env["bob"]),
            )


def test_the_app_connection_carries_the_identity(env, monkeypatch):
    """应用侧那条路：`connection()` + `acting_as()` 就该按身份收窄。"""

    monkeypatch.setattr(settings, "runtime_database_url", env["dsn"], raising=False)
    with acting_as(env["alice"]):
        with connection() as conn:
            rows = conn.execute(
                "SELECT member_id FROM oams.activity_votes WHERE activity_id = %s",
                (env["activity_id"],),
            ).fetchall()
    assert {row["member_id"] for row in rows} == {env["alice"]}
