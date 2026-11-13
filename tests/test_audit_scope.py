"""审计的部门边界：接口 `/v1/audit-events` 与页面 `/admin/audit` 收窄到同一份判据。

口径（C经理 2026-11-13 定）：读者是公司级（`readable_org_unit_ids` 返回 None）看
全部；其余读者只看到「**行为人在事件发生那一刻**所在的部门」落在他范围内的那些
事件。判据只有一处：`api.audit_event_scope`（页面从 `api.audit_scope_clause` 拿同一句
过滤），本文件验的就是这两条路给出同一批行。

写清三个边角，别人才知道这是设计不是漏：
- 系统事件（`actor_member_id IS NULL`）不属于任何部门，只有公司级读者看得到；
- 行为人当时坐公司本级岗位（或当时还没排岗位）同理；
- 「当时」按任职时间窗判，**不看 `assignment.status`** ——一次任职结束会标成 ended，
  按状态筛会把「他离开我们部门之前做的事」整段漏掉。有一条用例专门盯这个。

数据都造在这一轮自己建的一次性库里（跑完 DROP），不写共享库 55433、也不给任何人
的岗位留下常驻的审计读权：授权由 `fin_reader` fixture 临时发、用完删掉。
"""

from __future__ import annotations

import json
import sys
import urllib.error
import urllib.request
from pathlib import Path

import psycopg
import pytest
from psycopg.rows import dict_row

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "app"))

import conftest as suite  # noqa: E402  pytest 会把 tests/ 放进 sys.path

pytestmark = pytest.mark.db

# ---------------------------------------------------------------------------
# 世界：公司（本级）+ 财务部 + 行政部，再加一个「已经离开财务部」的同事
# ---------------------------------------------------------------------------

WORLD_SQL = """
INSERT INTO oams.org_units (org_code, name, unit_type)
VALUES ('FIN', '财务部', 'department'), ('GA', '行政部', 'department');

INSERT INTO oams.positions (position_code, title, org_unit_id)
SELECT 'FIN_LEAD', '财务负责人', org_unit_id FROM oams.org_units WHERE org_code = 'FIN';
INSERT INTO oams.positions (position_code, title, org_unit_id)
SELECT 'GA_STAFF', '行政专员', org_unit_id FROM oams.org_units WHERE org_code = 'GA';

INSERT INTO oams.workforce_members (employee_code, display_name, employment_status)
VALUES ('FIN001', '财务负责人甲', 'active'),
       ('GA001', '行政专员乙', 'active'),
       ('PASTY', '前财务丙', 'active');

INSERT INTO oams.position_assignments
       (member_id, position_id, assignment_type, status, starts_at, reason, approved_at, approved_by)
SELECT m.member_id, p.position_id, 'primary', 'active', now() - interval '400 days',
       '测试用', now(), m.member_id
  FROM oams.workforce_members m, oams.positions p
 WHERE m.employee_code = 'FIN001' AND p.position_code = 'FIN_LEAD';

INSERT INTO oams.position_assignments
       (member_id, position_id, assignment_type, status, starts_at, reason, approved_at, approved_by)
SELECT m.member_id, p.position_id, 'primary', 'active', now() - interval '400 days',
       '测试用', now(), m.member_id
  FROM oams.workforce_members m, oams.positions p
 WHERE m.employee_code = 'GA001' AND p.position_code = 'GA_STAFF';

-- 前财务丙：在财务部待过、10 天前离开，任职行是 ended（check2 要求 ended_at 一起写）
INSERT INTO oams.position_assignments
       (member_id, position_id, assignment_type, status, starts_at, ends_at, ended_at,
        reason, approved_at, approved_by)
SELECT m.member_id, p.position_id, 'concurrent', 'ended',
       now() - interval '400 days', now() - interval '10 days', now() - interval '10 days',
       '测试用', now(), m.member_id
  FROM oams.workforce_members m, oams.positions p
 WHERE m.employee_code = 'PASTY' AND p.position_code = 'FIN_LEAD';

-- 审计行：reason 就是本文件的识别标签，断言只认它，不认行数与顺序。
INSERT INTO oams.workforce_audit_events
       (actor_member_id, event_type, subject_type, subject_id, occurred_at, reason)
SELECT m.member_id, 'interface_entry.filed', 'interface', NULL,
       now() - interval '2 hours', '财务部报了本月费用'
  FROM oams.workforce_members m WHERE m.employee_code = 'FIN001';
INSERT INTO oams.workforce_audit_events
       (actor_member_id, event_type, subject_type, subject_id, occurred_at, reason)
SELECT m.member_id, 'interface_entry.filed', 'interface', NULL,
       now() - interval '100 days', '财务部报了上月预算'
  FROM oams.workforce_members m WHERE m.employee_code = 'FIN001';
-- 前财务丙在任时做的事：时间窗落在他的任职区间内，必须算财务部的
INSERT INTO oams.workforce_audit_events
       (actor_member_id, event_type, subject_type, subject_id, occurred_at, reason)
SELECT m.member_id, 'interface_entry.filed', 'interface', NULL,
       now() - interval '100 days', '前财务在任时报过一笔'
  FROM oams.workforce_members m WHERE m.employee_code = 'PASTY';
-- 他离开财务部之后做的事：不在时间窗内，财务部读者不该看到
INSERT INTO oams.workforce_audit_events
       (actor_member_id, event_type, subject_type, subject_id, occurred_at, reason)
SELECT m.member_id, 'session.issued', 'session', NULL,
       now() - interval '1 day', '前财务离任后的一次系统同步'
  FROM oams.workforce_members m WHERE m.employee_code = 'PASTY';
INSERT INTO oams.workforce_audit_events
       (actor_member_id, event_type, subject_type, subject_id, occurred_at, reason)
SELECT m.member_id, 'interface_entry.filed', 'interface', NULL,
       now() - interval '3 hours', '行政部盘点了库存'
  FROM oams.workforce_members m WHERE m.employee_code = 'GA001';
-- 公司本级行为人的事件（系统管理员）
INSERT INTO oams.workforce_audit_events
       (actor_member_id, event_type, subject_type, subject_id, occurred_at, reason)
SELECT m.member_id, 'member.updated', 'member', m.member_id,
       now() - interval '4 hours', '系统管理员改了名册'
  FROM oams.workforce_members m WHERE m.employee_code = 'ADMIN001';
-- 纯系统事件：没有行为人
INSERT INTO oams.workforce_audit_events
       (actor_member_id, event_type, subject_type, subject_id, occurred_at, reason)
VALUES (NULL, 'session.issued', 'session', NULL,
        now() - interval '5 hours', '系统跑了一次数据迁移');
"""

#: 财务负责人应该看到的（行为人在那一刻属于财务部）
FIN_REASONS = {"财务部报了本月费用", "财务部报了上月预算", "前财务在任时报过一笔"}

#: 财务负责人不该看到的：别的部门、公司级行为人、纯系统事件、以及前同事离任后的事
OTHERS_REASONS = {"行政部盘点了库存", "系统管理员改了名册", "系统跑了一次数据迁移",
                  "前财务离任后的一次系统同步"}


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
        with suite.serve(url) as base:
            yield {"url": url, "base": base}
    finally:
        suite._drop_database(db_ready, name)


_GRANT_SQL = """
INSERT INTO oams.permission_grants
       (subject_type, position_id, resource, action, scope_type, effect,
        valid_from, valid_until, reason)
SELECT 'position', p.position_id, 'workforce.audit', 'read', 'all', 'allow',
       now() - interval '1 day', now() + interval '30 days', '测试用：财务负责人读审计'
  FROM oams.positions p WHERE p.position_code = 'FIN_LEAD'
"""


@pytest.fixture()
def fin_reader(world):
    """临时给财务负责人岗位发 `workforce.audit/read`（`all` 档，跟真种子的形状一致）。

    `all` 档在真库里是「这个岗位有这件事的权」的标记，**不是全公司范围**——这条
    用例顺便就是那次「用例全绿、真库没生效」的回归：换谁来看，看到的都必须只是
    自己部门那几行。
    """

    with psycopg.connect(world["url"], autocommit=True) as conn:
        conn.execute(_GRANT_SQL)
    try:
        yield world
    finally:
        with psycopg.connect(world["url"], autocommit=True) as conn:
            conn.execute(
                """DELETE FROM oams.permission_grants
                    WHERE resource = 'workforce.audit'
                      AND position_id = (SELECT position_id FROM oams.positions
                                          WHERE position_code = 'FIN_LEAD')""")


def _member_id(url: str, employee_code: str) -> str:
    with psycopg.connect(url, row_factory=dict_row) as conn:
        return str(conn.execute(
            "SELECT member_id FROM oams.workforce_members WHERE employee_code = %s",
            (employee_code,)).fetchone()["member_id"])


def _token(url: str, employee_code: str) -> str:
    from oams.security import issue_session

    token, _ = issue_session(_member_id(url, employee_code))
    return token


def _get(url: str, base: str, path: str, employee_code: str):
    request = urllib.request.Request(base + path)
    request.add_header("Authorization", "Bearer " + _token(url, employee_code))
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(request, timeout=20) as response:
            return response.status, json.loads(response.read().decode())
    except urllib.error.HTTPError as error:
        return error.code, json.loads(error.read().decode())


def _page(url: str, base: str, path: str, employee_code: str) -> tuple[int, str]:
    from oams.config import settings

    request = urllib.request.Request(base + path)
    request.add_header("Cookie", f"{settings.web_session_cookie}={_token(url, employee_code)}")
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(request, timeout=20) as response:
            return response.status, response.read().decode()
    except urllib.error.HTTPError as error:
        return error.code, error.read().decode()


def _reasons(rows) -> set[str]:
    return {row["reason"] for row in rows}


# ---------------------------------------------------------------------------
# ① 部门级读者：只看得到自己部门那几行
# ---------------------------------------------------------------------------


def test_a_department_reader_only_sees_events_of_her_own_department(fin_reader):
    status, rows = _get(fin_reader["url"], fin_reader["base"], "/v1/audit-events?limit=200",
                        "FIN001")
    assert status == 200, rows
    seen = _reasons(rows)
    assert FIN_REASONS <= seen, seen
    assert seen.isdisjoint(OTHERS_REASONS), seen


def test_a_system_event_and_a_company_level_actor_stay_with_the_company(fin_reader):
    """没有行为人的事件、公司本级行为人做的事，部门读者不该看到——部门里没人做它。"""

    _, rows = _get(fin_reader["url"], fin_reader["base"], "/v1/audit-events?limit=200", "FIN001")
    seen = _reasons(rows)
    assert "系统跑了一次数据迁移" not in seen, seen
    assert "系统管理员改了名册" not in seen, seen
    # 反过来，公司级读者两条都看得到（防「拦太狠」）
    _, admin_rows = _get(fin_reader["url"], fin_reader["base"], "/v1/audit-events?limit=200",
                         "ADMIN001")
    admin_seen = _reasons(admin_rows)
    assert {"系统跑了一次数据迁移", "系统管理员改了名册"} <= admin_seen, admin_seen


def test_a_departed_colleagues_past_events_stay_visible(fin_reader):
    """「当时在哪」按任职时间窗判，不看 `assignment.status`。

    前财务丙的任职行现在是 ended（离任那天标过去的）。要是判据顺手写了
    `status = 'active'`，他在任时报过的那一笔会跟着他一起消失——部门最想留的
    恰恰是这种「人走了、账还在」的记录。
    """

    _, rows = _get(fin_reader["url"], fin_reader["base"], "/v1/audit-events?limit=200", "FIN001")
    seen = _reasons(rows)
    assert "前财务在任时报过一笔" in seen, seen
    assert "前财务离任后的一次系统同步" not in seen, seen


def test_the_company_admin_still_sees_everything(fin_reader):
    _, rows = _get(fin_reader["url"], fin_reader["base"], "/v1/audit-events?limit=500",
                   "ADMIN001")
    seen = _reasons(rows)
    assert (FIN_REASONS | OTHERS_REASONS) <= seen, seen


# ---------------------------------------------------------------------------
# ② 页面走同一份判据：/admin/audit 不另写一套过滤
# ---------------------------------------------------------------------------


def test_the_audit_page_is_narrowed_by_the_same_judgement(fin_reader):
    status, page = _page(fin_reader["url"], fin_reader["base"], "/admin/audit", "FIN001")
    assert status == 200, page
    for reason in FIN_REASONS:
        assert reason in page, reason
    for reason in OTHERS_REASONS:
        assert reason not in page, reason

    # 同一个人、同一棵树，管理员那一页照旧全都有
    status, admin_page = _page(fin_reader["url"], fin_reader["base"], "/admin/audit", "ADMIN001")
    assert status == 200, admin_page
    for reason in (FIN_REASONS | OTHERS_REASONS):
        assert reason in admin_page, reason


# ---------------------------------------------------------------------------
# ③ 判据本身：公司级返回 None，部门级返回一句带本部门 id 的过滤
# ---------------------------------------------------------------------------


def test_the_scope_helper_answers_one_question_in_one_place(fin_reader):
    from oams import api

    with psycopg.connect(fin_reader["url"], row_factory=dict_row) as conn:
        assert api.audit_event_scope(conn, _member_id(fin_reader["url"], "ADMIN001")) is None
        fin_scope = api.audit_event_scope(conn, _member_id(fin_reader["url"], "FIN001"))
        assert fin_scope is not None
        sql, params = fin_scope
        assert "position_assignments" in sql and "e.actor_member_id" in sql, sql
        fin_units = conn.execute(
            "SELECT org_unit_id FROM oams.org_units WHERE org_code = 'FIN'").fetchone()
        assert fin_units["org_unit_id"] in params[0], params
