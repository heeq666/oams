"""`export:dept`：部门管理员把自己部门的条目导成 CSV。

口径（C经理 2026-11-16 定）：部门管理员（或公司级）对自己部门的页面导出；范围只用
`security.readable_org_unit_ids`（与 `/v1/members`、`/v1/audit-events` 同一个判据）；
越权一律 403，**不许静默少给行**；敏感字段按 `oams.sensitive_field_registry` 拒掉
（实现选「整张拒」，理由写在路由的 docstring 里）；导出留一条审计。

为什么「整张拒」而不是把敏感列打码：这份表会离开系统。一列 `***` 还留着「这里本来
有值」的位置，读的人分不清是没填还是被藏了；而真要这些数的场景（薪资核算）走人事
自己的授权，不该从部门页面借道。

数据都造在这一轮自己建的一次性库里（跑完 DROP），不写共享库 55433。
"""

from __future__ import annotations

import sys
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

import psycopg
import pytest
from psycopg.rows import dict_row

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "app"))

import conftest as suite  # noqa: E402  pytest 会把 tests/ 放进 sys.path

pytestmark = pytest.mark.db


# ---------------------------------------------------------------------------
# 世界：行政部（一个负责人、一个普通同事）+ 财务部（一个负责人）
# ---------------------------------------------------------------------------

_API_FIELDS = """
[
  {"key": "title", "label": "事项", "map_to": "title"},
  {"key": "status", "label": "状态", "map_to": "status"},
  {"key": "amount", "label": "金额", "map_to": null},
  {"key": "note", "label": "说明", "map_to": "note"}
]"""

_PAYROLL_FIELDS = """
[
  {"key": "title", "label": "事项", "map_to": "title"},
  {"key": "salary", "label": "薪资", "map_to": null}
]"""


WORLD_SQL = f"""
INSERT INTO oams.org_units (org_code, name, unit_type)
VALUES ('GA', '行政部', 'department'), ('FIN', '财务部', 'department');

INSERT INTO oams.positions (position_code, title, org_unit_id)
SELECT 'GA_LEAD', '行政负责人', org_unit_id FROM oams.org_units WHERE org_code = 'GA';
INSERT INTO oams.positions (position_code, title, org_unit_id)
SELECT 'GA_STAFF', '行政专员', org_unit_id FROM oams.org_units WHERE org_code = 'GA';
INSERT INTO oams.positions (position_code, title, org_unit_id)
SELECT 'FIN_LEAD', '财务负责人', org_unit_id FROM oams.org_units WHERE org_code = 'FIN';

INSERT INTO oams.workforce_members (employee_code, display_name, employment_status)
VALUES ('GA001', '行政负责人甲', 'active'),
       ('GA002', '行政专员乙', 'active'),
       ('FIN001', '财务负责人丙', 'active');

INSERT INTO oams.position_assignments
       (member_id, position_id, assignment_type, status, starts_at, reason, approved_at, approved_by)
SELECT m.member_id, p.position_id, 'primary', 'active', now() - interval '400 days',
       '测试用', now(), m.member_id
  FROM oams.workforce_members m, oams.positions p
 WHERE (m.employee_code, p.position_code) IN
       (('GA001', 'GA_LEAD'), ('GA002', 'GA_STAFF'), ('FIN001', 'FIN_LEAD'));

-- 三个人的读权一样（都要能读自己部门的填报），差别只在 workforce.interfaces/review：
-- 那是「部门管理员」的判据，导出的第三道门。
INSERT INTO oams.permission_grants
       (subject_type, position_id, resource, action, scope_type, effect,
        valid_from, valid_until, reason)
SELECT 'position', p.position_id, 'workforce.reports', pair.action, 'all', 'allow',
       now() - interval '1 day', now() + interval '30 days', '测试用：填报读写'
  FROM oams.positions p, (VALUES ('read'), ('submit')) AS pair(action)
 WHERE p.position_code IN ('GA_LEAD', 'GA_STAFF', 'FIN_LEAD');

INSERT INTO oams.permission_grants
       (subject_type, position_id, resource, action, scope_type, effect,
        valid_from, valid_until, reason)
SELECT 'position', p.position_id, 'workforce.interfaces', 'review', 'all', 'allow',
       now() - interval '1 day', now() + interval '30 days', '测试用：部门管理员'
  FROM oams.positions p WHERE p.position_code IN ('GA_LEAD', 'FIN_LEAD');

-- 行政负责人被点名代管财务部的**审核**：这让他的 `accessible_org_unit_ids` 含财务部
-- （第三道门放行），但 `workforce.reports/read` 的范围仍然只有行政部（第二道门得拒）。
-- 两条范围不是同一个问题，这条数据就是「别把它们合并」的现场。
INSERT INTO oams.permission_grants
       (subject_type, member_id, resource, action, scope_type, scope_org_unit_id, effect,
        valid_from, valid_until, reason)
SELECT 'member', m.member_id, 'workforce.interfaces', 'review', 'org_unit',
       o.org_unit_id, 'allow', now() - interval '1 day', now() + interval '30 days',
       '测试用：点名代管财务部审核'
  FROM oams.workforce_members m, oams.org_units o
 WHERE m.employee_code = 'GA001' AND o.org_code = 'FIN';

INSERT INTO oams.interfaces
       (org_unit_id, slug, name, status, visibility, schema_version, descriptor, version_no)
SELECT org_unit_id, 'expenses', '报销台账', 'active', 'department', '0.2',
       ('{{"schema_version": "0.2", "title": "报销台账", "fields": ' || $$ {_API_FIELDS} $$ || '}}')::jsonb,
       1
  FROM oams.org_units WHERE org_code = 'GA';

INSERT INTO oams.interfaces
       (org_unit_id, slug, name, status, visibility, schema_version, descriptor, version_no)
SELECT org_unit_id, 'payroll', '工资核对', 'active', 'department', '0.2',
       ('{{"schema_version": "0.2", "title": "工资核对", "fields": ' || $$ {_PAYROLL_FIELDS} $$ || '}}')::jsonb,
       1
  FROM oams.org_units WHERE org_code = 'GA';

INSERT INTO oams.interfaces
       (org_unit_id, slug, name, status, visibility, schema_version, descriptor, version_no)
SELECT org_unit_id, 'budget', '预算执行', 'active', 'department', '0.2',
       ('{{"schema_version": "0.2", "title": "预算执行", "fields": ' || $$ {_API_FIELDS} $$ || '}}')::jsonb,
       1
  FROM oams.org_units WHERE org_code = 'FIN';

-- 行政部两条在册、一条已撤回（导出不该带上它）；财务部一条，用来证明「只给本部门」。
INSERT INTO oams.interface_entries
       (interface_id, title, status, note, extra, reported_by, reported_at, status_entry,
        retracted_by, retracted_at)
SELECT i.interface_id, '打车去客户现场', 'in_progress', '含停车费', '{{"amount": "120"}}'::jsonb,
       m.member_id, now() - interval '2 hours', 'active', NULL, NULL
  FROM oams.interfaces i, oams.workforce_members m
 WHERE i.slug = 'expenses' AND m.employee_code = 'GA001';

INSERT INTO oams.interface_entries
       (interface_id, title, status, note, extra, reported_by, reported_at, status_entry,
        retracted_by, retracted_at)
SELECT i.interface_id, '买打印纸', 'done', NULL, '{{"amount": "80"}}'::jsonb,
       m.member_id, now() - interval '3 hours', 'active', NULL, NULL
  FROM oams.interfaces i, oams.workforce_members m
 WHERE i.slug = 'expenses' AND m.employee_code = 'GA002';

INSERT INTO oams.interface_entries
       (interface_id, title, status, note, extra, reported_by, reported_at, status_entry,
        retracted_by, retracted_at, submitted_via)
SELECT i.interface_id, '报错了的那条', 'planned', NULL, '{{"amount": "9"}}'::jsonb,
       m.member_id, now() - interval '4 hours', 'retracted', m.member_id,
       now() - interval '1 hour', 'agent'
  FROM oams.interfaces i, oams.workforce_members m
 WHERE i.slug = 'expenses' AND m.employee_code = 'GA001';

INSERT INTO oams.interface_entries
       (interface_id, title, status, blocked_reason, extra, reported_by, reported_at,
        status_entry)
SELECT i.interface_id, '差旅超出预算', 'blocked', '等总经理批', '{{"amount": "5000"}}'::jsonb,
       m.member_id, now() - interval '5 hours', 'active'
  FROM oams.interfaces i, oams.workforce_members m
 WHERE i.slug = 'budget' AND m.employee_code = 'FIN001';
INSERT INTO oams.interface_entries
       (interface_id, title, status, extra, reported_by, reported_at, status_entry)
SELECT i.interface_id, '基本工资', 'done', '{{"salary": "8000"}}'::jsonb,
       m.member_id, now() - interval '6 hours', 'active'
  FROM oams.interfaces i, oams.workforce_members m
 WHERE i.slug = 'payroll' AND m.employee_code = 'GA001';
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
        with suite.serve(url) as base:
            yield {"url": url, "base": base}
    finally:
        suite._drop_database(db_ready, name)


# ---------------------------------------------------------------------------
# 帮手
# ---------------------------------------------------------------------------


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    """别跟 302：未登录那条验的就是「被送去登录」，跟到底只会看到登录页 200。"""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def _member_id(url: str, employee_code: str) -> str:
    with psycopg.connect(url, row_factory=dict_row) as conn:
        return str(conn.execute(
            "SELECT member_id FROM oams.workforce_members WHERE employee_code = %s",
            (employee_code,)).fetchone()["member_id"])


def _token(url: str, employee_code: str) -> str:
    from oams.security import issue_session

    token, _expires = issue_session(_member_id(url, employee_code))
    return token


def _get(world, path: str, employee_code: str | None, *, follow: bool = True):
    """走浏览器会话（cookie），不是 Bearer：导出是从页面上点下来的。"""
    from oams.config import settings

    request = urllib.request.Request(world["base"] + path)
    if employee_code is not None:
        request.add_header("Cookie",
                           f"{settings.web_session_cookie}={_token(world['url'], employee_code)}")
    handlers = [urllib.request.ProxyHandler({})]
    if not follow:
        handlers.append(_NoRedirect())
    opener = urllib.request.build_opener(*handlers)
    try:
        with opener.open(request, timeout=20) as response:
            return response.status, response.headers, response.read().decode("utf-8")
    except urllib.error.HTTPError as error:
        return error.code, error.headers, error.read().decode("utf-8")


def _org_unit_id(url: str, org_code: str) -> str:
    with psycopg.connect(url, row_factory=dict_row) as conn:
        return str(conn.execute("SELECT org_unit_id FROM oams.org_units WHERE org_code = %s",
                                (org_code,)).fetchone()["org_unit_id"])


def _interface_id(url: str, slug: str) -> str:
    with psycopg.connect(url, row_factory=dict_row) as conn:
        return str(conn.execute("SELECT interface_id FROM oams.interfaces WHERE slug = %s",
                                (slug,)).fetchone()["interface_id"])


def _export_rows(url: str) -> int:
    with psycopg.connect(url, row_factory=dict_row) as conn:
        return int(conn.execute(
            "SELECT count(*) AS n FROM oams.workforce_audit_events "
            "WHERE event_type = 'interface.entries_exported'").fetchone()["n"])


# ---------------------------------------------------------------------------
# ① 本部门导得到，且只有本部门的行
# ---------------------------------------------------------------------------


def test_the_department_head_gets_a_csv_of_their_own_rows(world):
    status, headers, body = _get(world, "/departments/GA/pages/expenses/export", "GA001")
    assert status == 200, body
    assert headers.get("content-type").startswith("text/csv"), headers
    disposition = headers.get("content-disposition")
    assert disposition.startswith("attachment;"), disposition
    # 文件名带页面名与日期（日期部分按本地时区）
    assert urllib.parse.quote("报销台账-") in disposition, disposition
    lines = [line for line in body.splitlines() if line.strip()]
    assert lines[0].lstrip("\ufeff") == "事项,状态,金额,说明,上报时间,填报方式,记录编号"
    text = "\n".join(lines)
    assert "打车去客户现场" in text
    assert "买打印纸" in text
    # 只导自己部门：财务部那一条不能在里面
    assert "差旅超出预算" not in text
    # 撤回的那条不带（页面上是灰的，导出去会变成一份核对不上的台账）
    assert "报错了的那条" not in text
    # 在册两行 + 表头
    assert len(lines) == 3, lines


def test_the_uuid_address_gives_the_same_file(world):
    """页面那一屏用 uuid 拼地址，`/pages/` 用 org_code；两个都得能导。"""
    unit_id = _org_unit_id(world["url"], "GA")
    status, _headers, body = _get(world, f"/departments/{unit_id}/pages/expenses/export",
                                  "GA001")
    assert status == 200, body
    assert "打车去客户现场" in body


# ---------------------------------------------------------------------------
# ② 越权：403，不是「少给几行」
# ---------------------------------------------------------------------------


def test_another_departments_head_is_refused_not_silently_short(world):
    status, _headers, body = _get(world, "/departments/GA/pages/expenses/export", "FIN001")
    assert status == 403, body
    assert "不在你的范围内" in body
    assert "打车去客户现场" not in body


def test_a_plain_colleague_may_read_the_page_but_not_take_it_away(world):
    """读权一样，导出是另一件事：能看见一页不等于能把整页带走。"""
    status, _headers, body = _get(world, "/departments/GA/pages/expenses/export", "GA002")
    assert status == 403, body
    assert "部门管理员或公司级" in body


def test_the_scope_gate_asks_the_read_scope_not_the_review_scope(world):
    """代管审核权把财务部带进了「管得到」，但导出读的是**读**范围。

    GA001 有一条点名到财务部的审核授权（`workforce.interfaces/review`），于是
    `accessible_org_unit_ids` 含财务部、第三道门（部门管理员或公司级）放行；而
    `readable_org_unit_ids` 问的是 `workforce.reports/read` 的范围——那件事上他只在
    自己部门，所以第二道门必须拒。两道门问的不是同一个问题，合并了就会把「能签一页的
    审核」变成「能把整页带走」。
    """
    status, _headers, body = _get(world, "/departments/FIN/pages/budget/export", "GA001")
    assert status == 403, body
    assert "不在你的范围内" in body
    assert "差旅超出预算" not in body


def test_the_system_admin_can_export_any_department(world):
    """公司级读者 `readable_org_unit_ids` 返回 None（不收窄），所以财务部也导得到。"""
    status, _headers, body = _get(world, "/departments/FIN/pages/budget/export", "ADMIN001")
    assert status == 200, body
    assert "差旅超出预算" in body


def test_signed_out_is_sent_to_the_login_page(world):
    status, headers, _body = _get(world, "/departments/GA/pages/expenses/export", None,
                                  follow=False)
    assert status == 302, status
    assert headers.get("location").startswith("/login"), headers


def test_an_unknown_page_is_a_404_not_an_empty_file(world):
    status, _headers, body = _get(world, "/departments/GA/pages/no-such-page/export", "GA001")
    assert status == 404, body
    assert "没有可导出的版本" in body


# ---------------------------------------------------------------------------
# ③ 敏感字段：整张拒，不打码
# ---------------------------------------------------------------------------


def test_a_page_with_a_sensitive_column_is_refused_whole(world):
    status, _headers, body = _get(world, "/departments/GA/pages/payroll/export", "GA001")
    assert status == 403, body
    assert "敏感字段" in body
    assert "薪资" in body
    # 拒的时候连值都不出现：不是「导出来再把列打码」
    assert "8000" not in body
    assert "基本工资" not in body


# ---------------------------------------------------------------------------
# ④ 审计：谁、哪一页、几行、什么时候
# ---------------------------------------------------------------------------


def test_the_export_leaves_exactly_one_audit_row(world):
    before = _export_rows(world["url"])
    status, _headers, body = _get(world, "/departments/GA/pages/expenses/export", "GA001")
    assert status == 200, body
    assert _export_rows(world["url"]) == before + 1

    with psycopg.connect(world["url"], row_factory=dict_row) as conn:
        row = conn.execute(
            """SELECT a.actor_member_id, a.subject_id, a.reason, a.after_state, a.occurred_at,
                      m.employee_code
                 FROM oams.workforce_audit_events a
                 JOIN oams.workforce_members m ON m.member_id = a.actor_member_id
                WHERE a.event_type = 'interface.entries_exported'
                ORDER BY a.occurred_at DESC, a.event_id DESC
                LIMIT 1""").fetchone()
    assert row["employee_code"] == "GA001"
    assert str(row["subject_id"]) == _interface_id(world["url"], "expenses")
    assert "报销台账" in row["reason"] and "2 行" in row["reason"]
    assert row["after_state"]["rows"] == 2
    assert row["after_state"]["org_code"] == "GA"
    assert row["occurred_at"] is not None
