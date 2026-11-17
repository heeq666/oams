"""组织规则落库三件（2026-11-16 负责人派）：主岗唯一、代理岗位最多 90 天、双签。

三件事的共同点：**判据在库里，或只在一处**。
- 主岗唯一：表上两条排他约束分工不同——
  `position_assignments_single_primary_per_position` 管「一个岗位同时坐一个人」，
  `position_assignments_single_primary_per_member` 管「一个人同时只有一个主岗」。
  两条撞的是不同的事，api 侧按约束名给不同的 409 标记，别都翻成一句。
- 代理 90 天：`position_assignments_acting_max_90_days` 早就在表上，这一轮补的是
  「撞了给人话」，不是判据本身。
- 双签：表 + 一条写入路径（`security.record_promotion_signature`），「够不够两票」
  的判据只在那里一处；同一人签两次不算两票，由库的唯一约束兜底。

数据都造在这一轮自己建的一次性库里（跑完 DROP），不写共享库 55433。
"""

from __future__ import annotations

import contextlib
import json
import sys
from datetime import datetime, timedelta, timezone
from pathlib import Path

import psycopg
import pytest
from psycopg.errors import UniqueViolation
from psycopg.rows import dict_row

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "app"))

import conftest as suite  # noqa: E402  pytest 会把 tests/ 放进 sys.path

pytestmark = pytest.mark.db


# ---------------------------------------------------------------------------
# 世界：行政部一个负责人（GA001）、一个普通同事（GA002）、一个空岗位给「换岗」用
# ---------------------------------------------------------------------------

_SEED_DESCRIPTOR = json.loads(
    (Path(__file__).resolve().parents[1] / "data" / "neutral-demo-ga-parcel-lookup.json")
    .read_text(encoding="utf-8"))
# 页面要真能渲染（`_workbench_page` 会走 `render_interface`），所以拿一份真样本改个名字，
# 别手搓半截 descriptor——缺 modules 的样本会让 500 盖掉这里真正要验的东西。
_DESCRIPTOR = json.dumps({**_SEED_DESCRIPTOR,
                          "interface_id": "expenses",
                          "name": "报销台账",
                          "org_unit_code": "GA"}, ensure_ascii=False)

WORLD_SQL = """
INSERT INTO oams.org_units (org_code, name, unit_type)
VALUES ('GA', '行政部', 'department');

INSERT INTO oams.positions (position_code, title, org_unit_id)
SELECT 'GA_LEAD', '行政负责人', org_unit_id FROM oams.org_units WHERE org_code = 'GA';
INSERT INTO oams.positions (position_code, title, org_unit_id)
SELECT 'GA_STAFF', '行政专员', org_unit_id FROM oams.org_units WHERE org_code = 'GA';
INSERT INTO oams.positions (position_code, title, org_unit_id)
SELECT 'GA_NEXT', '行政负责人（新）', org_unit_id FROM oams.org_units WHERE org_code = 'GA';
INSERT INTO oams.positions (position_code, title, org_unit_id)
SELECT 'GA_FREE', '行政专员（空岗）', org_unit_id FROM oams.org_units WHERE org_code = 'GA';

INSERT INTO oams.workforce_members (employee_code, display_name, employment_status)
VALUES ('GA001', '行政负责人甲', 'active'),
       ('GA002', '行政专员乙', 'active');

-- GA001 坐在 GA_LEAD 上：主岗唯一那条约束要的就是「他再去坐 GA_FREE 会被拒」。
-- GA002 坐在 GA_STAFF 上：他的读权挂在岗位授权上，没有岗位等于没有权限（打开页面会被
-- 送去落地页），那样 can_export 那条用例验的就不是「普通同事」而是「没权的人」。
INSERT INTO oams.position_assignments
       (member_id, position_id, assignment_type, status, starts_at, reason, approved_at, approved_by)
SELECT m.member_id, p.position_id, 'primary', 'active', now() - interval '400 days',
       '测试用：初始主岗', now(), m.member_id
  FROM oams.workforce_members m, oams.positions p
 WHERE (m.employee_code, p.position_code) IN (('GA001', 'GA_LEAD'), ('GA002', 'GA_STAFF'));

INSERT INTO oams.workforce_members (employee_code, display_name, employment_status)
VALUES ('GA003', '行政专员丙', 'active');

INSERT INTO oams.permission_grants
       (subject_type, position_id, resource, action, scope_type, effect,
        valid_from, valid_until, reason)
SELECT 'position', p.position_id, 'workforce.reports', pair.action, 'all', 'allow',
       now() - interval '1 day', now() + interval '30 days', '测试用：填报读写'
  FROM oams.positions p, (VALUES ('read'), ('submit')) AS pair(action)
 WHERE p.position_code IN ('GA_LEAD', 'GA_STAFF');

-- 「部门管理员」的判据是 workforce.interfaces/review；导出的 can_export 就靠它。
INSERT INTO oams.permission_grants
       (subject_type, position_id, resource, action, scope_type, effect,
        valid_from, valid_until, reason)
SELECT 'position', p.position_id, 'workforce.interfaces', 'review', 'all', 'allow',
       now() - interval '1 day', now() + interval '30 days', '测试用：部门管理员'
  FROM oams.positions p WHERE p.position_code = 'GA_LEAD';
"""

# 页面的 descriptor 用参数传：样本里带引号与中文，塞进 SQL 字面量只会多一种炸法。
_PAGE_SQL = """
INSERT INTO oams.interfaces
       (org_unit_id, slug, name, status, visibility, schema_version, descriptor, version_no)
SELECT org_unit_id, 'expenses', '报销台账', 'active', 'department', '0.2', %s::jsonb, 1
  FROM oams.org_units WHERE org_code = 'GA';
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
            conn.execute(_PAGE_SQL, (_DESCRIPTOR,))
        with psycopg.connect(url, row_factory=dict_row, autocommit=True) as conn:
            made = {
                "url": url,
                "member": {row["employee_code"]: str(row["member_id"]) for row in conn.execute(
                    "SELECT employee_code, member_id FROM oams.workforce_members")},
                "position": {row["position_code"]: str(row["position_id"]) for row in conn.execute(
                    "SELECT position_code, position_id FROM oams.positions")},
                "org": {row["org_code"]: str(row["org_unit_id"]) for row in conn.execute(
                    "SELECT org_code, org_unit_id FROM oams.org_units")},
                "page": {row["slug"]: str(row["interface_id"]) for row in conn.execute(
                    "SELECT slug, interface_id FROM oams.interfaces")},
            }
        with suite.serve(url) as base:
            made["base"] = base
            yield made
    finally:
        suite._drop_database(db_ready, name)


# ---------------------------------------------------------------------------
# 帮手
# ---------------------------------------------------------------------------


@contextlib.contextmanager
def _conn(world):
    with psycopg.connect(world["url"], row_factory=dict_row, autocommit=True) as conn:
        yield conn


def _assignment(world, member_code: str, position_code: str, kind: str,
                *, days: int | None = None, ends_at: datetime | None = None,
                starts_at: datetime | None = None):
    """走真函数 `api.insert_assignment`（页面与 /v1/assignments 共用这一条路）。"""
    import oams.api as api
    from oams.schemas import AssignmentCreate

    start = starts_at or (datetime.now(timezone.utc) - timedelta(minutes=1))
    if days is not None:
        ends_at = start + timedelta(days=days)
    payload = AssignmentCreate(
        member_id=world["member"][member_code],
        position_id=world["position"][position_code],
        assignment_type=kind,
        starts_at=start,
        ends_at=ends_at,
        reason="测试用：约束验证",
    )
    with _conn(world) as conn:
        return api.insert_assignment(conn, payload, world["member"]["ADMIN001"])


def _end_existing_assignment(world, member_code: str, when: datetime) -> None:
    with _conn(world) as conn:
        conn.execute(
            """UPDATE oams.position_assignments
                  SET ends_at = %s
                WHERE member_id = %s AND assignment_type = 'primary' AND ends_at IS NULL""",
            (when, world["member"][member_code]))


def _reset_ga001_primary(world) -> None:
    """把 GA001 恢复成「有一条在用的主岗」——每条用例自己铺现场，别赖前一条的副作用。"""
    with _conn(world) as conn:
        conn.execute(
            """DELETE FROM oams.position_assignments
                WHERE member_id = %s AND assignment_type = 'primary'
                  AND position_id <> %s""",
            (world["member"]["GA001"], world["position"]["GA_LEAD"]))
        conn.execute(
            """UPDATE oams.position_assignments
                  SET ends_at = NULL
                WHERE member_id = %s AND assignment_type = 'primary'""",
            (world["member"]["GA001"],))


# ---------------------------------------------------------------------------
# ① 主岗唯一
# ---------------------------------------------------------------------------


def test_a_second_active_primary_for_the_same_member_is_refused_by_name(world):
    """同一个人的第二条在用主岗：拒，而且这份拒绝说得出是哪一档。

    GA_FREE 是个空岗位（没人坐），所以挡住它的只可能是「一个人一个主岗」那条。
    真库上正因为每个岗位都坐着人，先撞的总是「一个岗位一个人」，看起来像没有这条。
    """
    import oams.api as api

    _reset_ga001_primary(world)
    with pytest.raises(Exception) as caught:
        _assignment(world, "GA001", "GA_FREE", "primary")

    error = caught.value
    assert getattr(error, "status_code", None) == 409, error
    assert (error.headers or {}).get(api.CONFLICT_HEADER) == api.CONFLICT_MEMBER_PRIMARY_TAKEN
    # 报错要能直接给人看：说得出「先把旧主岗结束」，而不是 psycopg 的约束名原文。
    assert "主岗" in str(error.detail), error.detail
    assert "exclusion constraint" not in str(error.detail)


def test_the_same_seat_taken_by_someone_else_is_a_different_truth(world):
    """另一个人去坐 GA001 的岗：也是 409，但不是「你有主岗」那一条。

    两条约束混成一句，第二次把人往同一岗位放的人会去改一个根本没错的东西。
    """
    import oams.api as api

    _reset_ga001_primary(world)
    with pytest.raises(Exception) as caught:
        _assignment(world, "GA002", "GA_LEAD", "primary")

    error = caught.value
    assert getattr(error, "status_code", None) == 409, error
    assert (error.headers or {}).get(api.CONFLICT_HEADER) == api.CONFLICT_POSITION_OCCUPIED


def test_ending_the_old_primary_first_lets_the_member_move(world):
    """换岗的正常姿势：先把旧主岗结束，再开新的——约束不是「永远不许换岗」。"""
    _reset_ga001_primary(world)
    when = datetime.now(timezone.utc)
    _end_existing_assignment(world, "GA001", when)

    moved = _assignment(world, "GA001", "GA_NEXT", "primary",
                        starts_at=when + timedelta(minutes=1))

    assert moved["assignment_type"] == "primary"
    assert str(moved["position_id"]) == world["position"]["GA_NEXT"]

    with _conn(world) as conn:
        conn.execute(
            """DELETE FROM oams.position_assignments
                WHERE assignment_id = %s""", (moved["assignment_id"],))


def test_the_constraint_itself_exists_not_just_the_error_message(world):
    """绕过 api 直接插库也挡得住：证明判据在库里，不是一段 Python。"""
    _reset_ga001_primary(world)
    with _conn(world) as conn:
        with pytest.raises(psycopg.errors.ExclusionViolation) as caught:
            conn.execute(
                """INSERT INTO oams.position_assignments
                       (member_id, position_id, assignment_type, status, starts_at, reason,
                        approved_at, approved_by)
                   VALUES (%s, %s, 'primary', 'active', now(), '测试用：绕过 api', now(), %s)""",
                (world["member"]["GA001"], world["position"]["GA_FREE"],
                 world["member"]["ADMIN001"]))

    assert caught.value.diag.constraint_name == "position_assignments_single_primary_per_member"


# ---------------------------------------------------------------------------
# ② 代理岗位最多 90 天
# ---------------------------------------------------------------------------


def test_acting_longer_than_ninety_days_is_refused_in_chinese(world):
    """91 天的代理：422，且那句话能直接给人看（不是 psycopg 原文）。"""
    with pytest.raises(Exception) as caught:
        _assignment(world, "GA003", "GA_FREE", "acting", days=91)

    error = caught.value
    assert getattr(error, "status_code", None) == 422, error
    assert "90 天" in str(error.detail)
    assert "check constraint" not in str(error.detail)


def test_acting_without_an_end_date_is_refused_before_it_reaches_the_database(world):
    """不写结束时间：请求体这一层就拒（pydantic），库里那条 CHECK 是兜底。

    两道闸各管一段：请求体管「调用方说清楚」，库管「有人绕过去也插不进来」。
    只验前一道会让「有人写脚本直连库」这条路过掉，所以这条用例两段都看。
    """
    with pytest.raises(Exception) as caught:
        _assignment(world, "GA003", "GA_FREE", "acting")

    text = str(caught.value)
    assert "ends_at" in text, text

    with _conn(world) as conn:
        with pytest.raises(psycopg.errors.CheckViolation) as blocked:
            conn.execute(
                """INSERT INTO oams.position_assignments
                       (member_id, position_id, assignment_type, status, starts_at, reason,
                        approved_at, approved_by)
                   VALUES (%s, %s, 'acting', 'active', now(), '测试用：没有到期日', now(), %s)""",
                (world["member"]["GA003"], world["position"]["GA_FREE"],
                 world["member"]["ADMIN001"]))

    assert blocked.value.diag.constraint_name == "position_assignments_check1"


def test_acting_exactly_ninety_days_is_allowed(world):
    made = _assignment(world, "GA003", "GA_FREE", "acting", days=90)

    assert made["assignment_type"] == "acting"
    with _conn(world) as conn:
        conn.execute("DELETE FROM oams.position_assignments WHERE assignment_id = %s",
                     (made["assignment_id"],))


# ---------------------------------------------------------------------------
# ③ 双签：表 + 一条写入路径
# ---------------------------------------------------------------------------


def _sign(world, member_code: str, note: str = "这一页该给全公司看"):
    from oams.security import record_promotion_signature

    with _conn(world) as conn:
        return record_promotion_signature(conn, world["page"]["expenses"],
                                          world["member"][member_code], note)


def _clear_signatures(world) -> None:
    with _conn(world) as conn:
        conn.execute("DELETE FROM oams.interface_promotion_signatures")


def test_one_signature_is_not_enough_and_two_different_people_are(world):
    _clear_signatures(world)

    first = _sign(world, "GA001")
    assert first["required"] == 2
    assert first["ready"] is False
    assert len(first["signatures"]) == 1

    second = _sign(world, "GA002", "我复核过，数据不涉及个人")
    assert second["ready"] is True
    assert sorted(second["signers"]) == sorted([world["member"]["GA001"],
                                                world["member"]["GA002"]])
    assert [row["note"] for row in second["signatures"]][0] == "这一页该给全公司看"


def test_the_same_person_signing_twice_does_not_count_as_two(world):
    """第二次是改主意，不是第二票：拒，而且票数不加。"""
    _clear_signatures(world)
    _sign(world, "GA001")

    with pytest.raises(Exception) as caught:
        _sign(world, "GA001", "我再签一次")

    error = caught.value
    assert getattr(error, "status_code", None) == 409, error
    assert "其他成员" in str(error.detail)

    with _conn(world) as conn:
        count = conn.execute(
            "SELECT count(*) AS n FROM oams.interface_promotion_signatures").fetchone()["n"]
    assert count == 1


def test_the_database_itself_keeps_one_vote_per_person(world):
    """绕过 api 直接插第二票：库里的唯一约束挡住（不是只有函数在防）。"""
    _clear_signatures(world)
    _sign(world, "GA001")

    with _conn(world) as conn:
        with pytest.raises(UniqueViolation) as caught:
            conn.execute(
                """INSERT INTO oams.interface_promotion_signatures
                       (interface_id, signer_member_id, note)
                   VALUES (%s, %s, '再签一次')""",
                (world["page"]["expenses"], world["member"]["GA001"]))

    assert caught.value.diag.constraint_name == "interface_promotion_signatures_one_per_person"


def test_a_signature_must_say_why_and_a_page_must_exist(world):
    _clear_signatures(world)

    with pytest.raises(Exception) as blank:
        _sign(world, "GA001", "   ")
    assert getattr(blank.value, "status_code", None) == 422
    assert "理由" in str(blank.value.detail)

    from oams.security import record_promotion_signature

    with _conn(world) as conn:
        with pytest.raises(Exception) as missing:
            record_promotion_signature(conn, "00000000-0000-0000-0000-000000000000",
                                       world["member"]["GA001"], "这一页该给全公司看")
    assert getattr(missing.value, "status_code", None) == 404


# ---------------------------------------------------------------------------
# can_export：页面上下文里给模板的那一个开关
# ---------------------------------------------------------------------------


def _capture_page_context(monkeypatch):
    """拦下模板渲染，只看上下文——按钮还没画（界面那边加），这里验的是「变量到了」。"""
    import oams.web as web
    from starlette.responses import HTMLResponse

    seen: dict = {}

    def fake(request, name, context, status_code=200, headers=None):
        seen["template"] = name
        seen["context"] = context
        return HTMLResponse("<!doctype html><html><body>captured</body></html>",
                            status_code=status_code, headers=headers)

    monkeypatch.setattr(web.TEMPLATES, "TemplateResponse", fake)
    return seen


def _open_page(world, employee_code: str) -> int:
    import urllib.error
    import urllib.request

    from oams.config import settings
    from oams.security import issue_session

    token, _expires = issue_session(world["member"][employee_code])
    request = urllib.request.Request(
        f"{world['base']}/departments/{world['org']['GA']}/{world['page']['expenses']}")
    request.add_header("Cookie", f"{settings.web_session_cookie}={token}")
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(request, timeout=20) as response:
            return response.status
    except urllib.error.HTTPError as error:
        return error.code


def test_the_department_manager_gets_can_export_true(world, monkeypatch):
    seen = _capture_page_context(monkeypatch)

    assert _open_page(world, "GA001") == 200
    assert seen["template"] == "department_workbench.html"
    assert seen["context"]["can_export"] is True


def test_an_ordinary_colleague_gets_can_export_false(world, monkeypatch):
    seen = _capture_page_context(monkeypatch)

    assert _open_page(world, "GA002") == 200
    assert seen["context"]["can_export"] is False


def test_the_company_admin_gets_can_export_true(world, monkeypatch):
    seen = _capture_page_context(monkeypatch)

    assert _open_page(world, "ADMIN001") == 200
    assert seen["context"]["can_export"] is True
