from collections import Counter
from contextlib import asynccontextmanager
from urllib.parse import parse_qs
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any
from uuid import UUID
import asyncio
import base64
import binascii
import secrets
from time import monotonic

from starlette.concurrency import run_in_threadpool

from fastapi import Depends, FastAPI, HTTPException, Request, Response, status
from fastapi.responses import JSONResponse
from psycopg.errors import CheckViolation, ForeignKeyViolation, RaiseException, UniqueViolation, ExclusionViolation
from psycopg.types.json import Jsonb
import json

from oams import admin_labels
from oams.config import settings
from oams.db import acting_as, connection
from oams.schemas import (APP_SCOPES, AppCodeCreate, AppRevokeRequest, AppStatusUpdate, AppTokenRequest,
                             AssignmentCreate, CollabMessageIn, CollabSendIn, GrantCreate,
                             MemberCreate, MemberStatusUpdate, OrgUnitCreate,
                             PositionConfigCreate, PositionCreate, ReportCreate, ReportRetract,
                             WorkItemCreate, WorkItemUpdate)
from oams.security import (APP_PROVIDER_PREFIX, accessible_org_unit_ids, active_org_unit_ids,
                              shared_org_unit_ids,
                              has_all_scope_grant, current_principal,
                              has_company_scope, has_permission, issue_session, principal_for_token,
                              principal_from_request, readable_org_unit_ids,
                              readable_sensitive_fields, reference_pages_for,
                              require_org_unit_access,
                              require_permission, revoke_session)
from oams.sensitive_fields import MEMBER_READ_FIELDS, project_member_row
from oams.schema_check import report_schema_drift


@asynccontextmanager
async def lifespan(_app: FastAPI):
    """启动时对一眼库结构：落后就喊一句，不拦启动（连不上库也照常起）。

    老库不会自己跟着 `schema.sql` 变，「代码认的值库里不认」最后表现为一次运行时
    报错；启动时先说清楚，省掉下一次从报错倒查代码。判据在 `schema_check.py`。
    """

    report_schema_drift()
    yield


app = FastAPI(title="Company OAMS API", version="0.1.0", lifespan=lifespan)


def audit(conn, actor_id: UUID, event_type: str, subject_type: str, subject_id: UUID, reason: str,
          after: dict[str, Any], before: dict[str, Any] | None = None,
          metadata: dict[str, Any] | None = None):
    """写一条审计。

    ``metadata`` 是给「事后要按某个键查」的东西留的：接入方那几条事件把 app_id
    放在这里，于是 `metadata->>'app_id'` 一句就能把「这个应用做过的所有事」捞出来，
    不用去 after_state 里猜结构。
    """

    conn.execute(
        """INSERT INTO oams.workforce_audit_events
           (actor_member_id, event_type, subject_type, subject_id, reason, before_state, after_state,
            metadata)
           VALUES (%s, %s, %s, %s, %s, %s, %s, %s)""",
        (actor_id, event_type, subject_type, subject_id, reason,
         Jsonb(before, dumps=lambda obj: json.dumps(obj, default=str)) if before is not None else None,
         Jsonb(after, dumps=lambda obj: json.dumps(obj, default=str)),
         Jsonb(metadata or {}, dumps=lambda obj: json.dumps(obj, default=str))),
    )


def _submitted_via_label(value: str | None) -> str:
    """库里的枚举只有 human / agent 两种，别把英文值直接写进人看的句子。"""
    return "AI 助手" if value == "agent" else "本人"


@app.get("/health/live")
def live():
    return {"status": "ok"}


@app.get("/health/ready")
def ready():
    with connection() as conn:
        conn.execute("SELECT 1")
    return {"status": "ready", "database": "connected"}


def writable_org_units(conn, member_id: Any) -> tuple[list[dict[str, Any]], bool, str]:
    """这个人的票能给哪些部门建页，返回（部门表、是否公司级、一句人话说明）。

    「能建页」= 手里有 workforce.reports 的读与提交，并且这个部门在他的岗位范围
    之内（公司级管理员则不限部门）。岗位码一并带出来：外部 AI 要拿它写 descriptor
    的 `position_codes`，本地校验也要用它，而 `/v1/positions` 要管理权限、应用票
    拿不到——所以它只能从这里出去。
    """
    can_build = (has_permission(conn, member_id, "workforce.reports", "read")
                 and has_permission(conn, member_id, "workforce.reports", "submit"))
    company = has_company_scope(conn, member_id)
    if not can_build:
        return [], False, "缺少 workforce.reports 的读与提交权限：无法在任何部门建页"
    if company:
        rows = conn.execute(
            """SELECT org_unit_id, org_code, name FROM oams.org_units
                WHERE status = 'active' ORDER BY org_code""").fetchall()
    else:
        ids = sorted(accessible_org_unit_ids(conn, member_id), key=str)
        rows = conn.execute(
            """SELECT org_unit_id, org_code, name FROM oams.org_units
                WHERE status = 'active' AND org_unit_id = ANY(%s) ORDER BY org_code""",
            (ids,)).fetchall() if ids else []
    units = [{"org_unit_id": str(row["org_unit_id"]), "org_code": row["org_code"],
              "name": row["name"], "positions": []} for row in rows]
    if units:
        positions = conn.execute(
            """SELECT org_unit_id, position_code, title FROM oams.positions
                WHERE status = 'active' AND org_unit_id = ANY(%s)
                ORDER BY position_code""",
            ([row["org_unit_id"] for row in rows],)).fetchall()
        by_unit = {unit["org_unit_id"]: unit for unit in units}
        for position in positions:
            unit = by_unit.get(str(position["org_unit_id"]))
            if unit is not None:
                unit["positions"].append({"position_code": position["position_code"],
                                          "title": position["title"]})
    if not units:
        note = "不在任何在用部门内，无法建页：请管理员先指派岗位"
    elif company:
        note = "公司级管理员可在任何在用部门建页"
    elif (not active_org_unit_ids(conn, member_id)
          and has_all_scope_grant(conn, member_id, "workforce.reports", "read")):
        # 没有岗位座位、却拿着全公司范围的填报授权：他本来就是公司级角色。
        # 有座位的人不写这句——「只有 GA 一个部门」时这两种情况看起来一模一样。
        note = "授权覆盖所有在用部门，均可在其中建页"
    else:
        note = "仅可在以下部门建页：" + "、".join(unit["org_code"] for unit in units)
    return units, company, note


@app.get("/v1/me")
def me(principal: dict = Depends(current_principal)):
    with connection() as conn:
        assignments = conn.execute(
            """SELECT a.assignment_id, a.position_id, p.position_code, p.title,
                      a.assignment_type, a.starts_at, a.ends_at
               FROM oams.position_assignments a JOIN oams.positions p USING (position_id)
               WHERE a.member_id = %s AND a.status IN ('active', 'scheduled') AND a.starts_at <= now()
                 AND (a.ends_at IS NULL OR now() < a.ends_at) ORDER BY a.starts_at""",
            (principal["member_id"],),
        ).fetchall()
        writable, writable_all, writable_note = writable_org_units(conn, principal["member_id"])
        reference_pages = reference_pages_for(conn, principal["member_id"])
        authorization = live_app_authorization(principal)
    app_block = None
    if authorization is not None:
        app_block = {
            "app_id": str(authorization["app_id"]),
            "app_name": authorization["app_name"],
            "authorization_id": str(authorization["authorization_id"]),
            "scopes": list(authorization["scopes"] or []),
            "scope_labels": {scope: APP_SCOPE_LABELS.get(scope, scope)
                             for scope in (authorization["scopes"] or [])},
            "valid_until": authorization["valid_until"],
        }
    return {"member_id": principal["member_id"], "display_name": principal["display_name"],
            "assignments": assignments,
            "writable_org_units": writable, "writable_all": writable_all,
            "writable_note": writable_note, "reference_pages": reference_pages,
            "app": app_block}


@app.get("/v1/org-units")
def list_org_units(actor: dict = Depends(require_permission("workforce.org_units", "read"))):
    """读得到的部门：只列他范围内的，不列祖先当「目录」。

    这条会让人看到 `parent_org_unit_id` 指向一个没在结果里的部门——那是**故意的**：
    祖先也是别的部门，把它顺带列出来就等于泄漏了「公司还有哪些部门」。客户端要按
    树渲染时，自己的根从列表里挑（他岗位所在的那个）当根，别假设能拿全一棵树。
    """
    with connection() as conn:
        units = readable_org_unit_ids(conn, actor["member_id"], "workforce.org_units", "read")
        if units is None:
            return conn.execute(
                "SELECT org_unit_id, parent_org_unit_id, org_code, name, unit_type, status"
                "  FROM oams.org_units ORDER BY org_code").fetchall()
        return conn.execute(
            """SELECT org_unit_id, parent_org_unit_id, org_code, name, unit_type, status
                 FROM oams.org_units WHERE org_unit_id = ANY(%s) ORDER BY org_code""",
            (list(units),),
        ).fetchall()


def insert_org_unit(conn, payload: OrgUnitCreate, actor_member_id: Any) -> dict[str, Any]:
    """Shared department creation for the JSON API and the setup page."""
    try:
        row = conn.execute(
            """INSERT INTO oams.org_units (org_code, name, parent_org_unit_id, unit_type)
               VALUES (%s, %s, %s, %s)
               RETURNING org_unit_id, parent_org_unit_id, org_code, name, unit_type, status""",
            (payload.org_code, payload.name, payload.parent_org_unit_id, payload.unit_type),
        ).fetchone()
        audit(conn, actor_member_id, "org_unit.created", "org_unit", row["org_unit_id"],
              f"通过管理接口新建了部门「{row['name']}」", row)
        return row
    except UniqueViolation:
        raise HTTPException(status_code=409, detail="org_code already exists")
    except ForeignKeyViolation:
        raise HTTPException(status_code=422, detail="parent org unit does not exist")


# 409 的几种真相各有自己的机器可读标记（放在响应头里，不进 detail）。
#
# 为什么需要它：这些冲突都走 409，但说的是几件完全不同的事——「这个员工编号已经
# 有人用了」「这个岗位已经坐着别人了」「这个人已经有在用主岗了」「这个人这一岗这段
# 时间已经有安排了」。调用方（/setup 建成员那张表单）如果把几个都翻成同一句，第二次
# 把人往同一岗位放的人会被一句假话堵住，回头去改一个根本没错的编号。detail 是给人看
# 的句子，随时可以改措辞，不能当判据；psycopg 抛出来的约束名在 api 这一层已经变成了
# HTTPException，所以在这里把它转成一个稳定的标记，调用方按标记分，不按字符串分。
CONFLICT_EMPLOYEE_CODE = "employee_code_taken"
CONFLICT_POSITION_OCCUPIED = "position_occupied"
CONFLICT_MEMBER_PRIMARY_TAKEN = "member_primary_taken"
CONFLICT_ASSIGNMENT_OVERLAP = "assignment_overlap"
CONFLICT_HEADER = "X-OAMS-Conflict"


def _conflict(code: str, detail: str) -> HTTPException:
    """409 with a stable machine-readable reason beside the human sentence."""
    return HTTPException(status_code=409, detail=detail, headers={CONFLICT_HEADER: code})


def insert_assignment(conn, payload: AssignmentCreate, actor_member_id: Any) -> dict[str, Any]:
    """Shared position assignment for the JSON API and the setup page."""
    if payload.ends_at and payload.ends_at <= payload.starts_at:
        raise HTTPException(status_code=422, detail="ends_at must be after starts_at")
    state = "active" if payload.starts_at <= datetime.now(timezone.utc) else "scheduled"
    try:
        eligibility = conn.execute(
            """SELECT m.employment_status, p.status AS position_status
                 FROM oams.workforce_members m CROSS JOIN oams.positions p
                WHERE m.member_id = %s AND p.position_id = %s""",
            (payload.member_id, payload.position_id),
        ).fetchone()
        if not eligibility:
            raise HTTPException(status_code=422, detail="member or position does not exist")
        if eligibility["employment_status"] != "active" or eligibility["position_status"] != "active":
            raise HTTPException(status_code=409, detail="member and position must be active")
        row = conn.execute(
            """INSERT INTO oams.position_assignments
                  (member_id, position_id, assignment_type, status, starts_at, ends_at, approved_by,
                   approved_at, reason, created_by)
               VALUES (%s, %s, %s, %s, %s, %s, %s, now(), %s, %s)
               RETURNING assignment_id, member_id, position_id, assignment_type, status, starts_at, ends_at""",
            (payload.member_id, payload.position_id, payload.assignment_type, state, payload.starts_at,
             payload.ends_at, actor_member_id, payload.reason, actor_member_id),
        ).fetchone()
        conn.execute("UPDATE oams.workforce_members SET token_version = token_version + 1, updated_at = now() WHERE member_id = %s", (payload.member_id,))
        conn.execute("UPDATE oams.workforce_sessions SET revoked_at = now() WHERE member_id = %s AND revoked_at IS NULL", (payload.member_id,))
        audit(conn, actor_member_id, "assignment.created", "assignment", row["assignment_id"], payload.reason, row)
        return row
    except UniqueViolation:
        raise _conflict(CONFLICT_EMPLOYEE_CODE, "assignment conflicts with existing data")
    except ExclusionViolation as exc:
        # 三种排他约束说的不是一件事，别让它们共用一句话：
        #   * single_primary_per_position —— 这个岗位同时坐着别人；
        #   * single_primary_per_member   —— 这个人已经有在用主岗（换岗要先把旧的结束）；
        #   * no_overlap                  —— 同一个人同一个岗位的两段时间摞在一起。
        # 判据是约束名（库给的稳定标识），不是异常文本。
        name = (exc.diag.constraint_name or "") if exc.diag is not None else ""
        if name == "position_assignments_single_primary_per_member":
            raise _conflict(CONFLICT_MEMBER_PRIMARY_TAKEN,
                            "该成员已有一条在用主岗：换岗须先结束原岗"
                            "（填写结束时间，或改为已结束），再新建。")
        if name == "position_assignments_no_overlap":
            raise _conflict(CONFLICT_ASSIGNMENT_OVERLAP,
                            "该成员在同一时段已在该岗位上：两段任职不可重叠，"
                            "如需接续，请从上一段结束时间之后开始。")
        # 走到这里几乎总是 schema.sql 的 position_assignments_single_primary_per_position
        # （一个岗位同时只能坐一个人）。两条约束说的都是「这段安排和已有安排撞了」，
        # 而 /setup 这张表单只会遇到这条——它每次都新造成员。
        raise _conflict(CONFLICT_POSITION_OCCUPIED, "overlapping assignment for this member and position")
    except CheckViolation as exc:
        name = (exc.diag.constraint_name or "") if exc.diag is not None else ""
        if name == "position_assignments_acting_max_90_days":
            raise HTTPException(
                status_code=422,
                detail="代理岗位一次最多 90 天：把结束时间放在开始时间之后 90 天以内，"
                       "到期还要继续代理就再开一条新的。")
        if name == "position_assignments_check1":
            raise HTTPException(status_code=422, detail="代理岗位必须写结束时间：代理是临时的，不能没有到期日。")
        raise
    except ForeignKeyViolation:
        raise HTTPException(status_code=422, detail="member or position does not exist")


def insert_grant(conn, payload: GrantCreate, actor_member_id: Any) -> dict[str, Any]:
    """Shared permission grant for the JSON API and the setup page."""
    if payload.valid_until and payload.valid_until <= payload.valid_from:
        raise HTTPException(status_code=422, detail="valid_until must be after valid_from")
    try:
        row = conn.execute(
            """INSERT INTO oams.permission_grants
                  (subject_type, position_id, member_id, resource, action, scope_type, scope_org_unit_id,
                   scope_definition, effect, valid_from, valid_until, reason, approved_by, approved_at, created_by)
               VALUES (%s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s, now(), %s)
               RETURNING grant_id, subject_type, position_id, member_id, resource, action, scope_type,
                         scope_org_unit_id, effect, valid_from, valid_until""",
            (payload.subject_type, payload.position_id, payload.member_id, payload.resource, payload.action,
             payload.scope_type, payload.scope_org_unit_id, Jsonb(payload.scope_definition), payload.effect,
             payload.valid_from, payload.valid_until, payload.reason, actor_member_id, actor_member_id),
        ).fetchone()
        subject_type = "position" if payload.position_id else "member"
        subject_id = payload.position_id or payload.member_id
        audit(conn, actor_member_id, "grant.created", subject_type, subject_id, payload.reason, row)
        return row
    except ForeignKeyViolation:
        raise HTTPException(status_code=422, detail="grant subject or scope does not exist")


@app.post("/v1/org-units", status_code=status.HTTP_201_CREATED)
def create_org_unit(payload: OrgUnitCreate, actor: dict = Depends(require_permission("workforce.org_units", "manage"))):
    with connection() as conn:
        return insert_org_unit(conn, payload, actor["member_id"])


@app.get("/v1/members")
def list_members(actor: dict = Depends(require_permission("workforce.members", "read"))):
    """读得着的人：他管得到的部门里的，加上**哪里都没挂岗位的人**。

    最后一类是故意的，不是漏了：没有任何岗位的人不属于任何部门，按部门收窄就永远
    看不见他——那样新入职、还没排岗位的人会从成员名单里凭空消失，谁也没法给他排
    岗位。所以他们只对**全公司级读者**出现（`readable_org_unit_ids` 返回 None 的人），
    部门级读者看不到：对他来说那是「范围外的人」，应当不出现，而不是打码。
    """
    with connection() as conn:
        units = readable_org_unit_ids(conn, actor["member_id"], "workforce.members", "read")
        if units is None:
            rows = conn.execute(
                """SELECT member_id, employee_code, display_name, employment_status, joined_at, departed_at
                   FROM oams.workforce_members ORDER BY display_name"""
            ).fetchall()
        else:
            rows = conn.execute(
                """SELECT m.member_id, m.employee_code, m.display_name, m.employment_status,
                          m.joined_at, m.departed_at
                   FROM oams.workforce_members m
                   WHERE EXISTS (
                         SELECT 1 FROM oams.position_assignments a
                           JOIN oams.positions p USING (position_id)
                          WHERE a.member_id = m.member_id
                            AND a.status IN ('active', 'scheduled')
                            AND a.starts_at <= now() AND (a.ends_at IS NULL OR now() < a.ends_at)
                            AND p.org_unit_id = ANY(%s))
                   ORDER BY m.display_name""",
                (list(units),),
            ).fetchall()
        # 返回什么、要不要打码，只由 sensitive_fields 的那一个读取口决定；它同时负责
        # 记审计。所以按「这一行被看的人」逐行调，不在循环外算一次——算一次的话审计的
        # subject_id 只能记成一个人，其余的人看了等于没记。今天六个字段全是 public，
        # 每行都走「没有敏感列」的早退分支：不查库、不写审计。
        return [
            project_member_row(
                row,
                readable=readable_sensitive_fields(
                    conn, actor["member_id"], row["member_id"], MEMBER_READ_FIELDS, via="api"))
            for row in rows
        ]


def insert_member(conn, payload: MemberCreate, actor_member_id: Any) -> dict[str, Any]:
    """Shared by the JSON API and the setup page: one insert, one audit, active."""
    try:
        member = conn.execute(
            """INSERT INTO oams.workforce_members (employee_code, display_name, joined_at, employment_status)
               VALUES (%s, %s, %s, 'active')
               RETURNING member_id, employee_code, display_name, employment_status, joined_at""",
            (payload.employee_code, payload.display_name, payload.joined_at),
        ).fetchone()
        audit(conn, actor_member_id, "member.created", "member", member["member_id"],
              f"通过管理接口新建了成员「{member['display_name']}」", member)
        return member
    except UniqueViolation:
        raise _conflict(CONFLICT_EMPLOYEE_CODE, "employee code already exists")


@app.post("/v1/members", status_code=status.HTTP_201_CREATED)
def create_member(payload: MemberCreate, actor: dict = Depends(require_permission("workforce.members", "manage"))):
    with connection() as conn:
        return insert_member(conn, payload, actor["member_id"])


@app.get("/v1/positions")
def list_positions(actor: dict = Depends(require_permission("workforce.positions", "read"))):
    with connection() as conn:
        units = readable_org_unit_ids(conn, actor["member_id"], "workforce.positions", "read")
        if units is None:
            return conn.execute(
                """SELECT p.position_id, p.position_code, p.title, p.org_unit_id, o.org_code, p.status
                   FROM oams.positions p JOIN oams.org_units o USING (org_unit_id)
                   ORDER BY o.org_code, p.position_code"""
            ).fetchall()
        return conn.execute(
            """SELECT p.position_id, p.position_code, p.title, p.org_unit_id, o.org_code, p.status
               FROM oams.positions p JOIN oams.org_units o USING (org_unit_id)
               WHERE p.org_unit_id = ANY(%s)
               ORDER BY o.org_code, p.position_code""",
            (list(units),),
        ).fetchall()


@app.post("/v1/positions", status_code=status.HTTP_201_CREATED)
def create_position(payload: PositionCreate, actor: dict = Depends(require_permission("workforce.positions", "manage"))):
    try:
        with connection() as conn:
            return insert_position(conn, payload, actor["member_id"])
    except UniqueViolation:
        raise HTTPException(status_code=409, detail="position_code already exists")
    except ForeignKeyViolation:
        raise HTTPException(status_code=422, detail="org unit does not exist")


@app.get("/v1/assignments")
def list_assignments(member_id: UUID | None = None, position_id: UUID | None = None,
                     actor: dict = Depends(require_permission("workforce.assignments", "read"))):
    filters = []
    params: list[Any] = []
    if member_id is not None:
        filters.append("a.member_id = %s")
        params.append(member_id)
    if position_id is not None:
        filters.append("a.position_id = %s")
        params.append(position_id)
    with connection() as conn:
        units = readable_org_unit_ids(conn, actor["member_id"], "workforce.assignments", "read")
        if units is not None:
            # 岗位在哪，任命就落在哪个部门——按岗位所属部门收窄，口径与成员一致。
            filters.append("p.org_unit_id = ANY(%s)")
            params.append(list(units))
        where = ("WHERE " + " AND ".join(filters)) if filters else ""
        return conn.execute(
            f"""SELECT a.assignment_id, a.member_id, m.display_name, a.position_id, p.position_code,
                      p.title, a.assignment_type, a.status, a.starts_at, a.ends_at, a.reason,
                      a.approved_by, a.approved_at
               FROM oams.position_assignments a
               JOIN oams.workforce_members m USING (member_id)
               JOIN oams.positions p USING (position_id)
               {where} ORDER BY a.starts_at DESC""",
            params,
        ).fetchall()


@app.get("/v1/grants")
def list_grants(subject_type: str | None = None, subject_id: UUID | None = None,
               actor: dict = Depends(require_permission("workforce.grants", "read"))):
    """读得到的授权行：只列**管着他范围内部门**的那些。

    判据是这条授权自己的范围（`scope_org_unit_id`）落不落在他的读范围里，不去追主体
    在哪——「谁被授了权」本身不是读权边界，这条列的是授权的**内容**。所以全公司范围
    （`scope_type='all'`）的行对部门级读者不出现：它没有具体部门，描述的是公司级权力。
    """
    if subject_type not in (None, "member", "position"):
        raise HTTPException(status_code=422, detail="subject_type must be member or position")
    filters = []
    params: list[Any] = []
    if subject_type is not None:
        filters.append("g.subject_type = %s")
        params.append(subject_type)
    if subject_id is not None:
        filters.append("CASE WHEN g.subject_type = 'member' THEN g.member_id ELSE g.position_id END = %s")
        params.append(subject_id)
    with connection() as conn:
        units = readable_org_unit_ids(conn, actor["member_id"], "workforce.grants", "read")
        if units is not None:
            filters.append(
                """(g.scope_type = 'org_unit' AND g.scope_org_unit_id = ANY(%s))""")
            params.append(list(units))
        where = ("WHERE " + " AND ".join(filters)) if filters else ""
        return conn.execute(
            f"""SELECT g.grant_id, g.subject_type, g.position_id, g.member_id, g.resource, g.action,
                      g.scope_type, g.scope_org_unit_id, g.scope_definition, g.effect, g.valid_from,
                      g.valid_until, g.revoked_at, g.reason, g.approved_by, g.approved_at
               FROM oams.permission_grants g {where} ORDER BY g.created_at DESC""",
            params,
        ).fetchall()


@app.post("/v1/assignments", status_code=status.HTTP_201_CREATED)
def create_assignment(payload: AssignmentCreate, actor: dict = Depends(require_permission("workforce.assignments", "manage"))):
    with connection() as conn:
        return insert_assignment(conn, payload, actor["member_id"])


@app.post("/v1/assignments/{assignment_id}/end")
def end_assignment(assignment_id: UUID, reason: str, actor: dict = Depends(require_permission("workforce.assignments", "manage"))):
    with connection() as conn:
        prior = conn.execute(
            "SELECT assignment_id, member_id, position_id, status, starts_at, ends_at FROM oams.position_assignments WHERE assignment_id = %s FOR UPDATE",
            (assignment_id,),
        ).fetchone()
        if not prior or prior["status"] not in ("active", "scheduled"):
            raise HTTPException(status_code=404, detail="active assignment not found")
        future = prior["starts_at"] >= datetime.now(timezone.utc)
        row = conn.execute(
            """UPDATE oams.position_assignments
               SET status = CASE WHEN %s THEN 'cancelled' ELSE 'ended' END,
                   ends_at = CASE WHEN %s THEN ends_at ELSE LEAST(COALESCE(ends_at, now()), now()) END,
                   ended_at = CASE WHEN %s THEN NULL ELSE now() END, ended_by = %s
               WHERE assignment_id = %s
               RETURNING assignment_id, member_id, position_id, status, starts_at, ends_at""",
            (future, future, future, actor["member_id"], assignment_id),
        ).fetchone()
        if not row:
            raise HTTPException(status_code=404, detail="active assignment not found")
        conn.execute("UPDATE oams.workforce_members SET token_version = token_version + 1, updated_at = now() WHERE member_id = %s", (row["member_id"],))
        conn.execute("UPDATE oams.workforce_sessions SET revoked_at = now() WHERE member_id = %s AND revoked_at IS NULL", (row["member_id"],))
        audit(conn, actor["member_id"], "assignment.ended", "assignment", row["assignment_id"], reason, row, prior)
        return row


@app.post("/v1/grants", status_code=status.HTTP_201_CREATED)
def create_grant(payload: GrantCreate, actor: dict = Depends(require_permission("workforce.grants", "manage"))):
    with connection() as conn:
        return insert_grant(conn, payload, actor["member_id"])


@app.get("/v1/positions/{position_id}/config-versions")
def list_position_config_versions(position_id: UUID, _actor: dict = Depends(require_permission("workforce.positions", "read"))):
    with connection() as conn:
        return conn.execute(
            """SELECT config_version_id, position_id, version_no, status, effective_from, effective_to,
                      based_on_version_id, config, change_reason, created_by, approved_by, approved_at
               FROM oams.position_config_versions WHERE position_id = %s ORDER BY version_no DESC""",
            (position_id,),
        ).fetchall()


@app.post("/v1/positions/{position_id}/config-versions", status_code=status.HTTP_201_CREATED)
def create_position_config_version(position_id: UUID, payload: PositionConfigCreate,
                                   actor: dict = Depends(require_permission("workforce.positions", "manage"))):
    with connection() as conn:
        exists = conn.execute("SELECT 1 FROM oams.positions WHERE position_id = %s", (position_id,)).fetchone()
        if not exists:
            raise HTTPException(status_code=404, detail="position not found")
        conn.execute("SELECT position_id FROM oams.positions WHERE position_id = %s FOR UPDATE", (position_id,))
        version = conn.execute(
            "SELECT COALESCE(max(version_no), 0) + 1 AS next_version FROM oams.position_config_versions WHERE position_id = %s",
            (position_id,),
        ).fetchone()["next_version"]
        row = conn.execute(
            """INSERT INTO oams.position_config_versions
               (position_id, version_no, status, effective_from, based_on_version_id, config, change_reason, created_by)
               VALUES (%s, %s, 'draft', %s, %s, %s, %s, %s)
               RETURNING config_version_id, position_id, version_no, status, effective_from, based_on_version_id, config""",
            (position_id, version, payload.effective_from, payload.based_on_version_id,
             Jsonb(payload.config), payload.change_reason, actor["member_id"]),
        ).fetchone()
        audit(conn, actor["member_id"], "position_config.created", "position_config_version", row["config_version_id"], payload.change_reason, row)
        return row


@app.post("/v1/position-config-versions/{version_id}/approve")
def approve_position_config_version(version_id: UUID, actor: dict = Depends(require_permission("workforce.positions", "manage"))):
    with connection() as conn:
        row = conn.execute(
            "SELECT * FROM oams.position_config_versions WHERE config_version_id = %s FOR UPDATE", (version_id,)
        ).fetchone()
        if not row or row["status"] != "draft":
            raise HTTPException(status_code=404, detail="draft config version not found")
        conn.execute("SELECT position_id FROM oams.positions WHERE position_id = %s FOR UPDATE", (row["position_id"],))
        if row["based_on_version_id"] is not None and not conn.execute(
            "SELECT 1 FROM oams.position_config_versions WHERE config_version_id = %s AND position_id = %s",
            (row["based_on_version_id"], row["position_id"]),
        ).fetchone():
            raise HTTPException(status_code=422, detail="based_on_version_id must belong to this position")
        next_version = conn.execute(
            """SELECT config_version_id FROM oams.position_config_versions
               WHERE position_id = %s AND status IN ('active', 'scheduled') AND effective_from > %s
               ORDER BY effective_from LIMIT 1""",
            (row["position_id"], row["effective_from"]),
        ).fetchone()
        if next_version:
            raise HTTPException(status_code=409, detail="configuration cannot be scheduled before an existing active or scheduled version")
        previous = conn.execute(
            """SELECT config_version_id, effective_from FROM oams.position_config_versions
               WHERE position_id = %s AND status IN ('active', 'scheduled')
                 AND effective_from < %s AND (effective_to IS NULL OR effective_to > %s)
               ORDER BY effective_from DESC LIMIT 1 FOR UPDATE""",
            (row["position_id"], row["effective_from"], row["effective_from"]),
        ).fetchone()
        if previous:
            if row["effective_from"] <= datetime.now(timezone.utc):
                raise HTTPException(status_code=409, detail="a new version for an existing configuration must start in the future")
            conn.execute(
                "UPDATE oams.position_config_versions SET effective_to = %s WHERE config_version_id = %s",
                (row["effective_from"], previous["config_version_id"]),
            )
        target_status = "active" if row["effective_from"] <= datetime.now(timezone.utc) else "scheduled"
        approved = conn.execute(
            """UPDATE oams.position_config_versions SET status = %s, approved_by = %s, approved_at = now()
               WHERE config_version_id = %s
               RETURNING config_version_id, position_id, version_no, status, effective_from, effective_to, approved_by, approved_at""",
            (target_status, actor["member_id"], version_id),
        ).fetchone()
        audit(conn, actor["member_id"], "position_config.approved", "position_config_version", version_id, row["change_reason"], approved, row)
        return approved


@app.patch("/v1/members/{member_id}/status")
def update_member_status(member_id: UUID, payload: MemberStatusUpdate,
                         actor: dict = Depends(require_permission("workforce.members", "manage"))):
    with connection() as conn:
        # 显式四列，不取整行：这一行要进审计的 before_state，取整行等于把 token_version
        # 这类内部列也写进审计；四列与下面 UPDATE 的 RETURNING 同键，前后才比得出来。
        member = conn.execute(
            """SELECT member_id, display_name, employment_status, departed_at
                 FROM oams.workforce_members WHERE member_id = %s FOR UPDATE""",
            (member_id,)).fetchone()
        if not member:
            raise HTTPException(status_code=404, detail="member not found")
        updated = conn.execute(
            """UPDATE oams.workforce_members SET employment_status = %s,
                      departed_at = CASE WHEN %s = 'departed' THEN CURRENT_DATE
                                         WHEN %s = 'active' THEN NULL ELSE departed_at END,
                      token_version = token_version + 1, updated_at = now()
                WHERE member_id = %s
                RETURNING member_id, display_name, employment_status, departed_at""",
            (payload.employment_status, payload.employment_status, payload.employment_status, member_id),
        ).fetchone()
        conn.execute("UPDATE oams.workforce_sessions SET revoked_at = now() WHERE member_id = %s AND revoked_at IS NULL", (member_id,))
        if payload.employment_status in ("departed", "suspended"):
            if payload.employment_status == "departed":
                conn.execute("UPDATE oams.permission_grants SET revoked_at = now() WHERE member_id = %s AND revoked_at IS NULL", (member_id,))
                conn.execute(
                    """UPDATE oams.position_assignments SET status = 'ended', ends_at = LEAST(COALESCE(ends_at, now()), now()), ended_at = now(), ended_by = %s
                       WHERE member_id = %s AND status = 'active' AND starts_at < now()""",
                    (actor["member_id"], member_id),
                )
                conn.execute(
                    """UPDATE oams.position_assignments SET status = 'cancelled'
                       WHERE member_id = %s AND status = 'scheduled'""", (member_id,)
                )
        audit(conn, actor["member_id"], "member.status_changed", "member", member_id, payload.reason, updated, member)
        return updated


@app.post("/v1/grants/{grant_id}/revoke")
def revoke_grant(grant_id: UUID, reason: str,
                 actor: dict = Depends(require_permission("workforce.grants", "manage"))):
    with connection() as conn:
        prior = conn.execute("SELECT * FROM oams.permission_grants WHERE grant_id = %s AND revoked_at IS NULL FOR UPDATE", (grant_id,)).fetchone()
        if not prior:
            raise HTTPException(status_code=404, detail="active grant not found")
        row = conn.execute(
            """UPDATE oams.permission_grants SET revoked_at = now()
               WHERE grant_id = %s
               RETURNING grant_id, subject_type, position_id, member_id, resource, action, scope_type, revoked_at""",
            (grant_id,),
        ).fetchone()
        audit(conn, actor["member_id"], "grant.revoked", row["subject_type"], row["position_id"] or row["member_id"], reason, row, prior)
        return row


# ---------------------------------------------------------------------------
# Work items and progress reports
#
# SCOPE NOTE (2026-11-09). Read and item-level write in this section ARE scoped by
# org unit: the list / create / patch / report-history / board handlers resolve the
# caller's reachable departments through security.effective_grants
# (has_company_scope / active_org_unit_ids / require_org_unit_access), so a caller
# whose grant covers one department only sees that department's items.
#
# Two handlers here are NOT narrowed by org unit, so do not read the above as "the
# whole section". create_report (below) instead binds the caller to the work item's
# position, and retract_report goes by row ownership only -- reported_by_member_id
# must equal the caller's, which is stricter than a department check for that one
# row and needs no scope.
#
# The stale warning that used to sit here ("require_permission only understands
# scope_type='all', so every endpoint in this section is an all-scope reader") is no
# longer true for work items, and acting on it today would mislead you into
# rebuilding what already works.
#
# The management reads are narrowed by one judgement, and it lives in one place:
# require_permission still answers only "does this member hold the action", not
# "over which departments" — so every read endpoint asks readable_org_unit_ids()
# for its own range. /v1/members and /v1/grants have been narrowed that way since
# 2026-11-09 (da80474); /v1/audit-events and the /admin/audit page share
# audit_event_scope() below, because an audit row belongs to a department through
# its *actor*, not through a column of its own.
# (App tickets are a separate axis: they are narrowed by APP_ROUTE_WHITELIST
# below, which keeps them off the admin surface entirely. Do not conflate the two
# when fixing either.)
#
# One deliberate omission: submitting a report does not change the work item's
# status. The two are kept separate so that appending progress cannot be used to
# rewrite the state of an item behind someone's back; status changes stay explicit
# and auditable through the work item endpoints.
# ---------------------------------------------------------------------------

OPEN_ITEM_STATUSES = ("planned", "in_progress", "blocked")

WORK_ITEM_SELECT = """w.work_item_id, w.org_unit_id, w.position_id, w.title, w.kind, w.status,
                      w.blocked_reason, w.needs_decision, w.created_at, w.updated_at,
                      p.position_code, p.title AS position_title, o.org_code, o.name AS org_name"""


@app.get("/v1/work-items")
def list_work_items(org_unit_id: UUID | None = None, position_id: UUID | None = None, open_only: bool = False,
                    mine: bool = False,
                    _actor: dict = Depends(require_permission("workforce.work_items", "read"))):
    require_app_scope(_actor, "work_items:read:dept")
    filters = []
    params: list[Any] = []
    if mine:
        # 「我现在坐在哪个岗位上」——跟 company_seat 同一套起止时间判据，
        # 不另起一套，免得任期边界两处不一样。
        filters.append(
            """w.position_id IN (SELECT a.position_id FROM oams.position_assignments a
                                 WHERE a.member_id = %s AND a.status IN ('active', 'scheduled')
                                   AND a.starts_at <= now() AND (a.ends_at IS NULL OR now() < a.ends_at))"""
        )
        params.append(_actor["member_id"])
    if org_unit_id is not None:
        filters.append("w.org_unit_id = %s")
        params.append(org_unit_id)
    if position_id is not None:
        filters.append("w.position_id = %s")
        params.append(position_id)
    if open_only:
        filters.append("w.status IN ('planned', 'in_progress', 'blocked')")
    with connection() as conn:
        if org_unit_id is not None:
            require_org_unit_access(conn, _actor["member_id"], org_unit_id)
        # 范围与 POST / PATCH / 看板同一处判：它们都用 require_org_unit_access
        # （内部是 accessible_org_unit_ids）。这里原先另写了一套
        # has_company_scope + active_org_unit_ids，结果是「能往被点名授权的部门写、
        # 写完在列表里看不见」，而同一份权限下看板看得见。范围只认一处。
        scoped_orgs = readable_org_unit_ids(conn, _actor["member_id"], "workforce.work_items", "read")
        if scoped_orgs is not None:
            scoped_orgs = list(scoped_orgs)
            if not scoped_orgs:
                return []
            filters.append("w.org_unit_id = ANY(%s)")
            params.append(scoped_orgs)
        where = ("WHERE " + " AND ".join(filters)) if filters else ""
        return conn.execute(
            f"""SELECT {WORK_ITEM_SELECT}
                  FROM oams.work_items w
                  JOIN oams.positions p USING (position_id)
                  JOIN oams.org_units o ON o.org_unit_id = w.org_unit_id
                  {where}
                 ORDER BY CASE w.status WHEN 'blocked' THEN 0 WHEN 'in_progress' THEN 1 ELSE 2 END,
                          w.needs_decision DESC, w.updated_at DESC""",
            params,
        ).fetchall()


@app.post("/v1/work-items", status_code=status.HTTP_201_CREATED)
def create_work_item(payload: WorkItemCreate, actor: dict = Depends(require_permission("workforce.work_items", "manage"))):
    try:
        with connection() as conn:
            position = conn.execute("SELECT org_unit_id FROM oams.positions WHERE position_id = %s",
                                    (payload.position_id,)).fetchone()
            if position:
                require_org_unit_access(conn, actor["member_id"], position["org_unit_id"])
            return insert_work_item(conn, payload, actor["member_id"])
    except CheckViolation:
        raise HTTPException(status_code=422, detail="blocked work items require a non-empty blocked_reason")


@app.patch("/v1/work-items/{work_item_id}")
def update_work_item(work_item_id: UUID, payload: WorkItemUpdate,
                     actor: dict = Depends(require_permission("workforce.work_items", "manage"))):
    updates = payload.model_dump(exclude_unset=True)
    if not updates:
        raise HTTPException(status_code=422, detail="no fields supplied")
    try:
        with connection() as conn:
            prior = conn.execute(
                "SELECT * FROM oams.work_items WHERE work_item_id = %s FOR UPDATE", (work_item_id,)
            ).fetchone()
            if not prior:
                raise HTTPException(status_code=404, detail="work item not found")
            require_org_unit_access(conn, actor["member_id"], prior["org_unit_id"])
            if "status" in updates and updates["status"] == "blocked":
                reason = updates.get("blocked_reason", prior["blocked_reason"])
                if not (reason and reason.strip()):
                    raise HTTPException(status_code=422, detail="blocked work items require a non-empty blocked_reason")
            column_map = {"title": "title", "status": "status", "blocked_reason": "blocked_reason",
                          "needs_decision": "needs_decision"}
            assignments = ", ".join(f"{column_map[field]} = %s" for field in updates)
            params = list(updates.values()) + [work_item_id]
            row = conn.execute(
                f"""UPDATE oams.work_items SET {assignments}, updated_at = now()
                    WHERE work_item_id = %s
                    RETURNING work_item_id, org_unit_id, position_id, title, kind, status, blocked_reason,
                              needs_decision, created_at, updated_at""",
                params,
            ).fetchone()
            audit(conn, actor["member_id"], "work_item.updated", "work_item", work_item_id,
                  f"通过管理接口更新了工作项「{row['title']}」", row, prior)
            return row
    except CheckViolation:
        raise HTTPException(status_code=422, detail="blocked work items require a non-empty blocked_reason")


@app.post("/v1/work-items/{work_item_id}/reports", status_code=status.HTTP_201_CREATED)
def submit_report(work_item_id: UUID, payload: ReportCreate,
                  actor: dict = Depends(require_permission("workforce.reports", "submit"))):
    require_app_scope(actor, "reports:submit")
    return create_report(work_item_id, payload, actor["member_id"],
                         submitted_via=submitted_via_for(actor))


def submitted_via_for(principal: dict[str, Any] | None) -> str:
    """这条进展是谁填的，由**服务端**说了算。

    'agent' 是成绩单上的分子，不是自谦的话：客户端能传就等于能往好看的方向编，
    于是整个「AI 到底替人填了多少」这个数就废了。判据只有一条——这张票是不是
    接入方换来的。人自己在浏览器里点，走到这里一定是 None。
    """
    return "agent" if app_id_of(principal) is not None else "human"


def create_report(work_item_id: UUID, payload: ReportCreate, actor_member_id: Any, *,
                  submitted_via: str):
    """Share the audited write between the browser and JSON API.

    `submitted_via` 故意做成必填的关键字参数：每个调用点都得自己说清这条路是谁
    在填，不留默认值——留了默认值，下一个新入口就会悄悄记成 'human'。
    """
    if submitted_via not in ("human", "agent"):
        raise HTTPException(status_code=422, detail="submitted_via must be human or agent")
    try:
        with connection() as conn:
            item = conn.execute(
                "SELECT work_item_id, status FROM oams.work_items WHERE work_item_id = %s FOR UPDATE",
                (work_item_id,),
            ).fetchone()
            if not item:
                raise HTTPException(status_code=404, detail="work item not found")
            if item["status"] not in OPEN_ITEM_STATUSES:
                raise HTTPException(status_code=409, detail="cannot report progress on a closed work item")
            assigned = conn.execute(
                """SELECT 1 FROM oams.position_assignments
                   WHERE member_id = %s AND position_id = (SELECT position_id FROM oams.work_items WHERE work_item_id = %s)
                     AND status IN ('active', 'scheduled') AND starts_at <= now()
                     AND (ends_at IS NULL OR now() < ends_at)""",
                (actor_member_id, work_item_id),
            ).fetchone()
            # Only an explicit security administrator can report outside their
            # assigned position; work-item managers are still position-bound.
            if not assigned and not has_permission(conn, actor_member_id, "workforce.grants", "manage"):
                raise HTTPException(status_code=403, detail="reporter is not assigned to this work item position")
            row = conn.execute(
                """INSERT INTO oams.work_item_reports
                   (work_item_id, reported_by_member_id, submitted_via, progress_value, note, evidence)
                   VALUES (%s, %s, %s, %s, %s, %s)
                   RETURNING report_id, work_item_id, reported_by_member_id, submitted_via, progress_value,
                             note, evidence, status, reported_at""",
                (work_item_id, actor_member_id, submitted_via, payload.progress_value,
                 payload.note, payload.evidence),
            ).fetchone()
            conn.execute("UPDATE oams.work_items SET updated_at = now() WHERE work_item_id = %s", (work_item_id,))
            audit(conn, actor_member_id, "work_item_report.created", "work_item_report", row["report_id"],
                  f"通过 {_submitted_via_label(submitted_via)} 提交了进展", row)
            return row
    except CheckViolation:
        raise HTTPException(status_code=422, detail="evidence is required and progress_value must be between 0 and 100")


@app.get("/v1/work-items/{work_item_id}/reports")
def list_work_item_reports(work_item_id: UUID,
                           actor: dict = Depends(require_permission("workforce.reports", "read"))):
    # 读进展与读工作项是同一件事的两面，票上给同一个范围，别让人去猜该申请哪个。
    require_app_scope(actor, "work_items:read:dept")
    with connection() as conn:
        exists = conn.execute("SELECT org_unit_id FROM oams.work_items WHERE work_item_id = %s", (work_item_id,)).fetchone()
        if not exists:
            raise HTTPException(status_code=404, detail="work item not found")
        require_org_unit_access(conn, actor["member_id"], exists["org_unit_id"])
        return conn.execute(
            """SELECT r.report_id, r.reported_by_member_id, m.display_name AS reported_by, r.submitted_via,
                      r.progress_value, r.note, r.evidence, r.status, r.retracted_at, r.reported_at
               FROM oams.work_item_reports r
               JOIN oams.workforce_members m ON m.member_id = r.reported_by_member_id
               WHERE r.work_item_id = %s ORDER BY r.reported_at DESC""",
            (work_item_id,),
        ).fetchall()


@app.post("/v1/reports/{report_id}/retract")
def retract_report(report_id: UUID, payload: ReportRetract,
                   actor: dict = Depends(require_permission("workforce.reports", "submit"))):
    with connection() as conn:
        prior = conn.execute(
            "SELECT * FROM oams.work_item_reports WHERE report_id = %s FOR UPDATE", (report_id,)
        ).fetchone()
        if not prior:
            raise HTTPException(status_code=404, detail="report not found")
        if prior["status"] == "retracted":
            raise HTTPException(status_code=409, detail="report already retracted")
        # A member owns what they submitted, including what their own AI typed. The
        # row is marked rather than deleted: retracting must not rewrite history.
        if prior["reported_by_member_id"] != actor["member_id"]:
            raise HTTPException(status_code=403, detail="members can only retract their own reports")
        row = conn.execute(
            """UPDATE oams.work_item_reports
               SET status = 'retracted', retracted_by_member_id = %s, retracted_at = now()
               WHERE report_id = %s
               RETURNING report_id, work_item_id, submitted_via, status, retracted_at""",
            (actor["member_id"], report_id),
        ).fetchone()
        audit(conn, actor["member_id"], "work_item_report.retracted", "work_item_report", report_id, payload.reason, row, prior)
        return row


# ---------------------------------------------------------------------------
# Board aggregation
#
# The board answers one question for management: what is stuck, what needs a
# decision, and what has nobody touched. It deliberately reports silence too --
# an item with no report, or a position with no holder, is visible rather than
# quietly absent. A board that only shows what people filled in hides exactly the
# cases management needs.
#
# Responsibility is shown as a position, not a person. Work items hang off
# positions so that a departure hands them over automatically, and the board keeps
# that property: holdership changes must not require the board to be redrawn.
# ---------------------------------------------------------------------------

BOARD_QUERY = """SELECT w.work_item_id, w.title, w.kind, w.status, w.blocked_reason, w.needs_decision,
                        w.created_at, w.updated_at,
                        p.position_id, p.position_code, p.title AS position_title,
                        (SELECT count(*) FROM oams.position_assignments a
                          WHERE a.position_id = p.position_id
                            AND a.status IN ('active', 'scheduled')
                            AND a.starts_at <= now()
                            AND (a.ends_at IS NULL OR now() < a.ends_at)) AS holder_count,
                        s.latest_report_id, s.latest_submitted_via, s.latest_progress_value,
                        s.latest_note, s.latest_evidence, s.latest_reported_at
                   FROM oams.work_items w
                   JOIN oams.positions p ON p.position_id = w.position_id
                   LEFT JOIN oams.work_item_current_state s ON s.work_item_id = w.work_item_id
                  WHERE w.org_unit_id = %s AND w.status IN ('planned', 'in_progress', 'blocked')
                  ORDER BY CASE w.status WHEN 'blocked' THEN 0 WHEN 'in_progress' THEN 1 ELSE 2 END,
                           w.needs_decision DESC, w.updated_at DESC"""


def _board_card(row: dict[str, Any], now: datetime, stale_after: timedelta) -> dict[str, Any]:
    reported_at = row["latest_reported_at"]
    reported = reported_at is not None
    overdue = row["status"] in ("in_progress", "blocked") and (
        not reported or reported_at < now - stale_after
    )
    return {
        "work_item_id": row["work_item_id"],
        "title": row["title"],
        "kind": row["kind"],
        "status": row["status"],
        "blocked_reason": row["blocked_reason"],
        "needs_decision": row["needs_decision"],
        "updated_at": row["updated_at"],
        "position": {
            "position_id": row["position_id"],
            "position_code": row["position_code"],
            "title": row["position_title"],
            "holder_count": row["holder_count"],
        },
        "latest_report": None if not reported else {
            "report_id": row["latest_report_id"],
            "submitted_via": row["latest_submitted_via"],
            "progress_value": row["latest_progress_value"],
            "note": row["latest_note"],
            "evidence": row["latest_evidence"],
            "reported_at": reported_at,
        },
        "reported": reported,
        "overdue": overdue,
    }


# Board layers are declared once and shared by the JSON endpoint and the page, so
# a layer's badge can never disagree with the count printed beside it. Each layer
# is a plain predicate over the same card list -- a layer is a filter, not a
# second aggregation, which is why the numbers always reconcile.
BOARD_LAYERS: tuple[tuple[str, str, str], ...] = (
    ("all", "全部", "该部门下所有未完成工作项"),
    ("blocked", "阻塞", "状态为阻塞，必须写明卡在哪"),
    ("decision", "待决策", "已被标记需要管理层拍板"),
    ("agent", "AI 代笔", "最新一条进度由 AI 代笔提交"),
    ("silent", "沉默", "从没报过，或超过阈值没更新"),
)

# "blocked" is not really a stage on the way to done -- it is in_progress that got
# stuck. Management still needs it as its own lane, so it sits in the flow as a
# marked branch instead of pretending work marches through it in sequence.
FLOW_STAGES: tuple[tuple[str, str], ...] = (
    ("planned", "未开始"),
    ("in_progress", "进行中"),
    ("blocked", "阻塞"),
    ("done", "已完成"),
)


# Stages that can be used as a second filter inside a layer. 'done' is a count
# and not a list -- BOARD_QUERY deliberately excludes finished work, so asking for
# it as a stage could only ever answer with "these zero cards".
SELECTABLE_STAGES: tuple[str, ...] = ("planned", "in_progress", "blocked")

def layer_matches(layer_id: str, card: dict[str, Any]) -> bool:
    if layer_id == "blocked":
        return card["status"] == "blocked"
    if layer_id == "decision":
        return bool(card["needs_decision"])
    if layer_id == "agent":
        return card["reported"] and card["latest_report"]["submitted_via"] == "agent"
    if layer_id == "silent":
        return not card["reported"] or card["overdue"]
    return True


def normalize_layer(value: str | None) -> str:
    """Unknown layer ids fall back to 'all' rather than rendering an empty board."""
    known = {layer_id for layer_id, _, _ in BOARD_LAYERS}
    return value if value in known else "all"


def normalize_stage(value: str | None) -> str | None:
    """Unknown stage ids fall back to no stage filter, i.e. the whole layer."""
    return value if value in SELECTABLE_STAGES else None


def select_cards(cards, layer: str, stage: str | None) -> list[dict[str, Any]]:
    """The one predicate the page and the JSON endpoint both use. A stage narrows a
    layer rather than replacing it: the two filters stack, they do not compete."""
    layer = normalize_layer(layer)
    stage = normalize_stage(stage)
    return [card for card in cards
            if layer_matches(layer, card) and (stage is None or card["status"] == stage)]


def build_board(conn, org_unit_id: UUID, stale_days: int = 7, layer: str = "all",
                stage: str | None = None) -> dict[str, Any]:
    """The one board aggregation. Both the JSON endpoint and the HTML board render
    from this, so the page can never drift from the API it is supposed to show."""
    stale_days = min(max(stale_days, 1), 365)
    now = datetime.now(timezone.utc)
    stale_after = timedelta(days=stale_days)
    org_unit = conn.execute(
        "SELECT org_unit_id, parent_org_unit_id, org_code, name, unit_type, status FROM oams.org_units WHERE org_unit_id = %s",
        (org_unit_id,),
    ).fetchone()
    if not org_unit:
        raise HTTPException(status_code=404, detail="org unit not found")
    layer = normalize_layer(layer)
    stage = normalize_stage(stage)
    rows = conn.execute(BOARD_QUERY, (org_unit_id,)).fetchall()
    child_org_units = conn.execute(
        """SELECT org_unit_id, org_code, name, unit_type FROM oams.org_units
           WHERE parent_org_unit_id = %s AND status = 'active' ORDER BY org_code""",
        (org_unit_id,),
    ).fetchall()

    cards = [_board_card(row, now, stale_after) for row in rows]
    by_position: dict[UUID, dict[str, Any]] = {}
    for card in cards:
        position_id = card["position"]["position_id"]
        bucket = by_position.setdefault(position_id, {
            "position": card["position"],
            "items": [],
        })
        bucket["items"].append(card)

    channel = Counter(card["latest_report"]["submitted_via"] for card in cards if card["reported"])

    # A layer badge answers "how many would I see if I clicked you", so it counts
    # inside the stage already selected -- otherwise clicking could never deliver
    # the number on the tab. The stage strip does the mirror image: `flow` counts
    # ignore the stage filter and honour the layer. Both readings meet in the list.
    layers = [{"id": layer_id, "label": label, "hint": hint,
               "count": len(select_cards(cards, layer_id, stage))}
              for layer_id, label, hint in BOARD_LAYERS]
    visible_cards = select_cards(cards, layer, stage)

    # The flow is one strip of counters, not a second board: every stage count is
    # measured inside the current layer, so the three selectable stages always add
    # up to the list below. "done" is the one exception and says so out loud --
    # BOARD_QUERY excludes finished work on purpose, so it stays a department-wide
    # count instead of pretending to be a layer of cards.
    finished = conn.execute(
        """SELECT count(*) AS n FROM oams.work_items
           WHERE org_unit_id = %s AND status IN ('done', 'cancelled')""",
        (org_unit_id,),
    ).fetchone()["n"]
    flow = []
    for stage_id, label in FLOW_STAGES:
        if stage_id == "done":
            flow.append({"id": stage_id, "label": label, "count": finished, "selectable": False,
                         "branch": False, "note": "部门累计，明细见工作项列表"})
            continue
        stage_cards = [card for card in cards if card["status"] == stage_id]
        flow.append({"id": stage_id, "label": label,
                     "count": sum(1 for card in stage_cards if layer_matches(layer, card)),
                     "selectable": True, "branch": stage_id == "blocked",
                     "note": "进行中卡住的分支，不是必经阶段" if stage_id == "blocked" else None})

    return {
        "org_unit": org_unit,
        "generated_at": now,
        "stale_days": stale_days,
        "layer": layer,
        "stage": stage,
        "summary": {
            "open_items": len(cards),
            "blocked": sum(1 for card in cards if card["status"] == "blocked"),
            "needs_decision": sum(1 for card in cards if card["needs_decision"]),
            "never_reported": sum(1 for card in cards if not card["reported"]),
            "overdue": sum(1 for card in cards if card["overdue"]),
            "positions_without_holder": sum(1 for bucket in by_position.values() if bucket["position"]["holder_count"] == 0),
            # The human/agent split of the current state is the scoreboard for v1:
            # if this stays all-human, AI dictation was not adopted in practice.
            "latest_report_by_channel": {"human": channel["human"], "agent": channel["agent"]},
        },
        "cards": cards,
        "layers": layers,
        "flow": flow,
        "visible_cards": visible_cards,
        "sections": {
            "blocked": [card for card in cards if card["status"] == "blocked"],
            "needs_decision": [card for card in cards if card["needs_decision"] and card["status"] != "blocked"],
            "by_position": sorted(by_position.values(), key=lambda bucket: bucket["position"]["position_code"]),
        },
        "child_org_units": child_org_units,
    }


@app.get("/v1/board/org-units/{org_unit_id}")
def board_for_org_unit(org_unit_id: UUID, stale_days: int = 7, layer: str = "all",
                       stage: str | None = None,
                       actor: dict = Depends(require_permission("workforce.work_items", "read"))):
    with connection() as conn:
        require_org_unit_access(conn, actor["member_id"], org_unit_id)
        return build_board(conn, org_unit_id, stale_days, layer, stage)


def insert_work_item(conn, payload: WorkItemCreate, actor_member_id: Any) -> dict[str, Any]:
    """Shared by the JSON endpoint and the admin page; one insert, one audit."""
    position = conn.execute(
        "SELECT p.position_id, p.org_unit_id, p.status FROM oams.positions p WHERE p.position_id = %s",
        (payload.position_id,),
    ).fetchone()
    if not position:
        raise HTTPException(status_code=404, detail="position not found")
    if position["status"] != "active":
        raise HTTPException(status_code=409, detail="work items can only be attached to an active position")
    row = conn.execute(
        """INSERT INTO oams.work_items
           (org_unit_id, position_id, title, kind, status, blocked_reason, needs_decision, created_by)
           VALUES (%s, %s, %s, %s, %s, %s, %s, %s)
           RETURNING work_item_id, org_unit_id, position_id, title, kind, status, blocked_reason,
                     needs_decision, created_at, updated_at""",
        (position["org_unit_id"], payload.position_id, payload.title, payload.kind, payload.status,
         payload.blocked_reason, payload.needs_decision, actor_member_id),
    ).fetchone()
    audit(conn, actor_member_id, "work_item.created", "work_item", row["work_item_id"],
          f"通过管理接口新建了工作项「{row['title']}」", row)
    return row


def insert_position(conn, payload: PositionCreate, actor_member_id: Any) -> dict[str, Any]:
    position = conn.execute(
        """INSERT INTO oams.positions (position_code, title, org_unit_id)
           VALUES (%s, %s, %s)
           RETURNING position_id, position_code, title, org_unit_id, status""",
        (payload.position_code, payload.title, payload.org_unit_id),
    ).fetchone()
    audit(conn, actor_member_id, "position.created", "position", position["position_id"],
          f"通过管理接口新建了岗位「{position['title']}」", position)
    return position


# ---------------------------------------------------------------------------
# The audit trail's department boundary
#
# `/v1/audit-events` and `/admin/audit` both come through here: a company-level
# reader (readable_org_unit_ids -> None) sees everything; anyone else sees only
# the events whose *actor* was seated in one of their departments at the moment
# the event happened.
#
# Why the actor and not the subject: an audit row is evidence of "who did what",
# and "who" is the part that cannot be re-pointed. Filtering by subject_type
# would need one join arm per subject kind (member / position / interface /
# work_item / interface_entry / app_authorization / session ...), so every new
# kind of subject is a new way to leak; and subject filtering still would not
# cover company admins acting *on* a department (the row's subject sits in the
# department, the actor does not), which is exactly the case a department reader
# has to be told about — that would force the company rows back in and the
# narrowing would mean nothing.
#
# Three corners, spelled out so the next reader does not have to guess:
#   - actor_member_id IS NULL (system events: startup, migration, seeds): no
#     department owns them, so only company-level readers see them.
#   - the actor held no department at that time (company-level seat, or no seat
#     yet): same as above — nobody in a department did it.
#   - an actor who held two seats: one row is enough to make the event visible,
#     so a department reader may see that person's cross-department action. That
#     is the record as it stands, not an expansion of their rights.
#
# "At that time" is the position_assignments time window, deliberately ignoring
# assignment.status: a finished assignment is marked 'ended', so filtering on
# status would drop exactly the events of people who have since left — the ones
# a department most wants to keep.
# ---------------------------------------------------------------------------

AUDIT_SCOPE_SQL = """EXISTS (SELECT 1 FROM oams.position_assignments asg
                               JOIN oams.positions pos USING (position_id)
                              WHERE asg.member_id = e.actor_member_id
                                AND asg.starts_at <= e.occurred_at
                                AND (asg.ends_at IS NULL OR e.occurred_at < asg.ends_at)
                                AND pos.org_unit_id = ANY(%s))"""


def audit_event_scope(conn, member_id: Any) -> tuple[str, list[Any]] | None:
    """Who may read which audit rows: `None` for a company-level reader, else (sql, params).

    The SQL fragment refers to the audit table by the alias `e`; the caller appends
    it after `WHERE`. The interface and the page each select their own columns, but
    this predicate has exactly one copy — a second one would be a second way in.
    """
    units = readable_org_unit_ids(conn, member_id, "workforce.audit", "read")
    if units is None:
        return None
    return AUDIT_SCOPE_SQL, [list(units)]


def audit_scope_clause(conn, member_id: Any) -> tuple[str, list[Any]]:
    """`WHERE` 片段 + 参数，给两个入口拼进各自的 SQL（公司级读者拿到空串）。"""
    scope = audit_event_scope(conn, member_id)
    if scope is None:
        return "", []
    return "WHERE " + scope[0], list(scope[1])


@app.get("/v1/audit-events")
def list_audit_events(limit: int = 100, actor: dict = Depends(require_permission("workforce.audit", "read"))):
    limit = min(max(limit, 1), 500)
    with connection() as conn:
        where, params = audit_scope_clause(conn, actor["member_id"])
        return conn.execute(
            f"""SELECT e.event_id, e.actor_member_id, e.event_type, e.subject_type, e.subject_id,
                       e.occurred_at, e.reason, e.before_state, e.after_state, e.metadata
                  FROM oams.workforce_audit_events e {where}
                 ORDER BY e.occurred_at DESC LIMIT %s""",
            [*params, limit],
        ).fetchall()


@app.post("/v1/sessions/current/revoke", status_code=status.HTTP_204_NO_CONTENT)
def revoke_current_session(principal: dict = Depends(current_principal)):
    # Shortcut principals carry no session row; there is nothing to revoke.
    if principal.get("session_id") is not None:
        with connection() as conn:
            revoke_session(conn, principal["session_id"], principal["member_id"])
    return Response(status_code=status.HTTP_204_NO_CONTENT)


# ---------------------------------------------------------------------------
# Department entries -> company rollup
#
# Until now the two halves of the product never touched: a department filed
# interface_entries, the company board read work_items, and nothing ever wrote
# interface_entries.work_item_id. So a department's numbers could not reach the
# company however honest the form was (plugin-host-concept ch.2).
#
# The rule below is the contract's single condition set (ch.6): an entry feeds a
# company number only when
#     status_entry = 'active' AND entry_mode = 'live' AND work_item_id IS NOT NULL
# It is written once, in ROLLUP_PREDICATE / ROLLUP_STATE_SQL, so the badge on a
# department page, the board panel and the JSON endpoint can never disagree about
# which entries counted. Draft data and unlinked entries never enter a rollup.
# ---------------------------------------------------------------------------

#: The only entries that may feed a company number.
ROLLUP_PREDICATE = ("e.status_entry = 'active' AND e.entry_mode = 'live' "
                    "AND e.work_item_id IS NOT NULL")

#: Why an entry is (not) in the rollup, as one SQL CASE shared by every reader.
ROLLUP_STATE_SQL = ("CASE WHEN e.status_entry <> 'active' THEN 'retracted' "
                    "WHEN e.entry_mode <> 'live' THEN 'draft' "
                    "WHEN e.work_item_id IS NULL THEN 'unlinked' "
                    "ELSE 'rolled' END")

ROLLUP_STATES = ("rolled", "unlinked", "draft", "retracted")

# ---------------------------------------------------------------------------
# 部门自己那一面（页面面）
#
# The predicate above answers a *company* question -- what may lift a company
# number -- so it is deliberately strict: a ledger row that was never planned as
# a work item must not inflate the company total.
#
# A department reading its own page asks a different question: "what did we
# record?" A reimbursed expense does not need a project before it can be counted,
# so the department side drops the work_item_id half and keeps only the two
# conditions that say the entry is real (not draft, not retracted).
#
# The contract (ch.6) states the consequence as a rule rather than leaving it to
# be discovered: one entry counts on its department page and does not count in the
# company rollup until it is linked. `unlinked` means "not in the company number",
# never "not real". Anything that reads a department number uses
# DEPARTMENT_ROLLUP_*; anything that reads a company number keeps ROLLUP_*.
# ---------------------------------------------------------------------------

#: The entries that feed a department page's own numbers.
DEPARTMENT_ROLLUP_PREDICATE = "e.status_entry = 'active' AND e.entry_mode = 'live'"

#: Why an entry is (not) in a department number. `counted_unlinked` says the entry
#: counts here but would not reach the company until somebody links a work item.
DEPARTMENT_ROLLUP_STATE_SQL = ("CASE WHEN e.status_entry <> 'active' THEN 'retracted' "
                               "WHEN e.entry_mode <> 'live' THEN 'draft' "
                               "WHEN e.work_item_id IS NULL THEN 'counted_unlinked' "
                               "ELSE 'counted' END")

DEPARTMENT_ROLLUP_STATES = ("counted", "counted_unlinked", "draft", "retracted")

#: Whether one entry would reach the company rollup, as a plain boolean column.
FEEDS_COMPANY_SQL = ("(e.status_entry = 'active' AND e.entry_mode = 'live' "
                     "AND e.work_item_id IS NOT NULL)")

#: The standard columns a declared field may map onto. Aggregation reads these;
#: a display_only field has no column and stays private to the department.
ROLLUP_COLUMNS = ("title", "status", "blocked_reason", "progress_value", "note", "evidence")

#: Standard fields that have no column of their own and land in `extra` instead.
#: They still aggregate: a department's money (amount) is a real number its page
#: must be able to show, and "the field exists but cannot be summed" is not an
#: answer a department head accepts. Reading is TEXT-safe — _aggregate_value
#: casts, and a non-numeric value is skipped rather than turned into 0.
EXTRA_AGGREGATE_COLUMNS = ("amount",)

ENTRY_COLUMNS_SQL = ("e.entry_id, e.interface_id, e.work_item_id, e.title, e.status, "
                     "e.blocked_reason, e.progress_value, e.note, e.evidence, e.extra, "
                     "e.reported_by, e.reported_at, e.entry_mode, e.status_entry")

#: Which entries belong to *the page* as opposed to one version row of it.
#:
#: `interface_entries.interface_id` points at a version, and every re-publish
#: inserts a new version row (the identity of a page is `(org_unit_id, slug)`,
#: enforced by two partial unique indexes). Reading numbers per version therefore
#: dropped whatever was recorded before the last publish: on the dev database seven
#: rows were already invisible to the total, and the same rows were unreachable
#: from the workbench. This scope resolves the page from whichever version id the
#: caller holds and matches every version of it, so a ledger row keeps counting
#: after the page is re-published.
PAGE_ENTRY_SCOPE_SQL = (
    "e.interface_id IN (SELECT v.interface_id FROM oams.interfaces v "
    " WHERE (v.org_unit_id, v.slug) = (SELECT w.org_unit_id, w.slug "
    "   FROM oams.interfaces w WHERE w.interface_id = %s))")


def _distinct_entries(rows):
    """Rows of the same entry exactly once, keeping the first (newest) one.

    One entry row lives on one version, so the page scope above cannot return it
    twice; this is here because "sum it once" is the promise a number makes, and a
    join that grows later must not silently double a total.
    """
    seen, out = set(), []
    for row in rows:
        key = row.get("entry_id")
        if key in seen:
            continue
        seen.add(key)
        out.append(row)
    return out


def _reason(exc):
    """One short sentence, never a stack trace: the tone the metrics panel uses."""
    detail = str(exc).strip()
    return detail or exc.__class__.__name__


def _descriptor_bindings(descriptor):
    """Emit-mode metric bindings of one descriptor, defensively.

    Display bindings are skipped on purpose: they show a platform metric and
    carry no aggregation of their own (contract 2), so they can never answer
    "which entries produced this number".
    """
    raw = descriptor.get("metrics") if isinstance(descriptor, dict) else None
    if not isinstance(raw, list):
        return []
    bindings = []
    for binding in raw:
        if isinstance(binding, dict) and binding.get("mode") == "emit" and binding.get("metric_key"):
            bindings.append(binding)
    return bindings


def _field_map_to(descriptor, field_key):
    """The standard column a declared field writes to (None for display_only)."""
    if not field_key or not isinstance(descriptor, dict):
        return None
    for field in descriptor.get("fields") or []:
        if isinstance(field, dict) and field.get("key") == field_key:
            map_to = field.get("map_to")
            if map_to in ROLLUP_COLUMNS or map_to in EXTRA_AGGREGATE_COLUMNS:
                return map_to
            return None
    return None


def _field_label(descriptor, field_key):
    if not field_key or not isinstance(descriptor, dict):
        return None
    for field in descriptor.get("fields") or []:
        if isinstance(field, dict) and field.get("key") == field_key:
            label = field.get("label")
            return str(label) if label else None
    return None


def _binding_label(descriptor, binding):
    """What to call this metric on a page: 声明方写的 `label` 优先，其次是字段名，最后才是键。

    名字属声明方（emit 绑定，契约 §2/§7）；键名 `dept.OPS.weekly_done` 是给机器看的，
    只有前两条都拿不到时才拿它兜底——总比空白好，但页面上不该出现它。
    """
    if not isinstance(binding, dict):
        return None
    declared = binding.get("label")
    if isinstance(declared, str) and declared.strip():
        return declared.strip()
    return (_field_label(descriptor, binding.get("from_field"))
            or binding.get("metric_key") or None)


def _binding_unit(binding):
    """Unit the declaration carried, or "" — 空串合法，不猜。"""
    if not isinstance(binding, dict):
        return ""
    unit = binding.get("unit")
    return unit.strip() if isinstance(unit, str) else ""


INTERFACES_SQL = """
    SELECT i.interface_id, i.name, i.org_unit_id, i.version_no, i.descriptor,
           o.org_code, o.name AS org_unit_name
      FROM oams.interfaces i
      JOIN oams.org_units o ON o.org_unit_id = i.org_unit_id
     WHERE i.status = 'active'
       AND (%(scope)s)"""


def _active_interfaces(conn, org_unit_id, interface_id=None):
    """The pages whose numbers may enter a rollup (only approved pages count).

    A department aggregates its own approved pages plus those of its child
    departments. A company aggregates every active department: the company board
    is supposed to answer "what did the departments report", and a department
    whose parent pointer was never filled in must still be visible there.
    """
    unit = conn.execute(
        "SELECT org_unit_id, org_code, name, unit_type FROM oams.org_units WHERE org_unit_id = %s",
        (org_unit_id,)).fetchone()
    is_company = bool(unit) and (unit.get("unit_type") or "") == "company"
    params = {}
    if is_company:
        scope_sql = ("i.org_unit_id IN (SELECT org_unit_id FROM oams.org_units "
                     "WHERE status = 'active' AND unit_type <> 'company')")
    else:
        scope_sql = ("(i.org_unit_id = %(unit)s OR i.org_unit_id IN "
                     "(SELECT org_unit_id FROM oams.org_units "
                     " WHERE parent_org_unit_id = %(unit)s AND status = 'active'))")
        params["unit"] = org_unit_id
    sql = INTERFACES_SQL % {"scope": scope_sql}
    if interface_id is not None:
        sql += " AND i.interface_id = %(interface)s"
        params["interface"] = interface_id
    sql += " ORDER BY o.name, i.name, i.version_no DESC"
    return conn.execute(sql, params).fetchall()


def _binding_entries(conn, interface_id, binding, company=False):
    """Entries of one page that satisfy the predicate (and where_status).

    ``company=False`` is the department side: an entry counts as soon as it is
    real, so a ledger row does not need a work item first. ``company=True`` is the
    strict side used when a number is meant to speak for the whole company.

    Scoped to the page, not to the version row the caller happens to hold (see
    PAGE_ENTRY_SCOPE_SQL): re-publishing a page must not make its earlier entries
    disappear from its own numbers.
    """
    if company:
        predicate, state_sql = ROLLUP_PREDICATE, ROLLUP_STATE_SQL
    else:
        predicate, state_sql = DEPARTMENT_ROLLUP_PREDICATE, DEPARTMENT_ROLLUP_STATE_SQL
    sql = ("SELECT " + ENTRY_COLUMNS_SQL + ", " + state_sql + " AS rollup_state, "
           + FEEDS_COMPANY_SQL + " AS feeds_company "
           "FROM oams.interface_entries e WHERE " + PAGE_ENTRY_SCOPE_SQL + " AND " + predicate)
    params = [interface_id]
    where_status = binding.get("where_status")
    if where_status:
        sql += " AND e.status = %s"
        params.append(where_status)
    sql += " ORDER BY e.reported_at DESC, e.entry_id DESC"
    return _distinct_entries(conn.execute(sql, tuple(params)).fetchall())


def page_entries(conn, interface_id):
    """Every stored entry of a page with its department state, newest first.

    This is what the fill page lists: including the entries that are NOT counted,
    because the point of the badge is that people can see, per entry, why a number
    is smaller than the work they did. ``feeds_company`` travels alongside so the
    same row can say "counts here, not in the company number yet".

    Page-scoped like the numbers (PAGE_ENTRY_SCOPE_SQL): an entry recorded on an
    earlier version is still this page's entry, and the workbench is where people
    go to link or retract it.
    """
    rows = conn.execute(
        "SELECT " + ENTRY_COLUMNS_SQL + ", " + DEPARTMENT_ROLLUP_STATE_SQL + " AS rollup_state, "
        + FEEDS_COMPANY_SQL + " AS feeds_company "
        "FROM oams.interface_entries e WHERE " + PAGE_ENTRY_SCOPE_SQL + " "
        "ORDER BY e.reported_at DESC, e.entry_id DESC", (interface_id,)).fetchall()
    return _distinct_entries(rows)


def _column_value(row, column):
    """One row's value for an aggregation column.

    Columns are the standard ones; a few standard fields (money: `amount`) have
    no column of their own and live in `extra`, so both places are looked up.
    """
    value = row.get(column)
    if value is not None:
        return value
    extra = row.get("extra")
    if isinstance(extra, dict):
        return extra.get(column)
    return None


def _aggregate_values(agg, values):
    """count_distinct / sum / avg over values already pulled off the rows.

    单页与多页两个入口共用这一段算术：两处各写一遍时，改一边不改另一边不会
    报错（2026-11-02 OAMS测试 用变异证明过），所以算术只留一份。
    `count` 数的是行、与列值是否为 NULL 无关，由调用方自己算。

    NULL 在这里是跳过，不当 0；一个数都读不出来时给 None —— 空与零是两件事
    （契约 §6.1）。
    """
    present = [value for value in values if value is not None]
    if agg == "count_distinct":
        return len({str(value) for value in present})
    numbers = []
    for value in present:
        try:
            numbers.append(float(value))
        except (TypeError, ValueError):
            continue
    if not numbers:
        return None
    if agg == "sum":
        total = sum(numbers)
        return int(total) if float(total).is_integer() else total
    if agg == "avg":
        return sum(numbers) / len(numbers)
    return None


def _aggregate_value(agg, column, rows):
    """count / sum / avg / count_distinct over one column; NULLs are skipped."""
    if agg == "count":
        return len(rows)
    return _aggregate_values(agg, [_column_value(row, column) for row in rows])


def _combine_pages(agg, page_rows):
    """Fold several pages' rows into one number without double counting.

    page_rows is [(column, rows)] -- one pair per page that could resolve its
    from_field. The rows are pooled *before* the arithmetic because per-page
    arithmetic does not compose:

    * count       -- the rows themselves, so two pages both count;
    * sum         -- the measured values added across pages;
    * avg         -- the pooled mean, which weights a page by its row count; the
                     mean of the page means would let a page with one entry
                     outvote a page with fifty;
    * count_distinct -- the union of the values, because a value reported on two
                     pages is still one value. Adding the per-page distinct
                     counts would count it twice.
    """
    if not page_rows:
        # No page could resolve its from_field to a column the rollup owns, so
        # there is nothing to count -- return "unknown", not zero.
        return None
    if agg == "count":
        return sum(len(rows) for _, rows in page_rows)
    return _aggregate_values(
        agg,
        [_column_value(row, column) for column, rows in page_rows for row in rows],
    )


def _format_metric(metric_key, value, unit=""):
    """The shared formatter, so a department number reads like any other one.

    单位由调用方给：emit 绑定可选的 `unit` 原样传进来（`_binding_unit`），没写就传空串
    ——不带单位是允许的显示结果，不猜。声明方写单位这条口径见 p0-interface-contract §2/§7。
    """
    try:
        from oams.metric_format import format_metric
        return format_metric(metric_key, value, unit or "")
    except Exception:  # noqa: BLE001 - formatting is never worth a 500
        return "—" if value is None else str(value)


def entry_state_counts(conn, interface_id):
    """How many entries of this page sit in each department state.

    Page-scoped like the numbers and the list (PAGE_ENTRY_SCOPE_SQL): the counts
    line and the table beside it must describe the same set of entries, otherwise
    the page says "计入 3 条" above a table showing one.
    """
    rows = conn.execute(
        "SELECT state, count(*) AS n FROM (SELECT " + DEPARTMENT_ROLLUP_STATE_SQL + " AS state "
        "FROM oams.interface_entries e WHERE " + PAGE_ENTRY_SCOPE_SQL + ") t GROUP BY state",
        (interface_id,)).fetchall()
    counts = {state: 0 for state in DEPARTMENT_ROLLUP_STATES}
    for row in rows:
        state = row.get("state")
        if state in counts:
            counts[state] = int(row.get("n") or 0)
    return counts


def _entry_brief(row):
    """One entry, with the two facts that explain whether it is in the number.

    ``rollup_state`` 说的就是这一条为什么算/不算（counted / counted_unlinked /
    draft / retracted）；``feeds_company`` 是同一件事的布尔写法，前端不用再猜。
    """
    return {
        "entry_id": row.get("entry_id"),
        "title": row.get("title"),
        "status": row.get("status"),
        "progress_value": row.get("progress_value"),
        "reported_at": row.get("reported_at"),
        "work_item_id": row.get("work_item_id"),
        "rollup_state": row.get("rollup_state"),
        "feeds_company": row.get("feeds_company"),
    }


def rollup_entries(conn, interface_id, metric_key=None, *, company=True):
    """The entries that actually participated in a number (or in the page).

    Never raises: a missing page, an undeclared metric or a broken descriptor is
    an unavailable answer with a reason, because this is what a manager opens
    when a number looks wrong -- and a 500 would hide the explanation.

    ``company=True`` answers the strict question (what may lift a company
    figure). 部门页上的数字是部门口径（``aggregate_entries``），点它打开的必须
    是同一条口径，否则同一屏会出现「待批 1 条」与「0 条」并存：读的人只会判
    断查询坏了，而不是版本/关联不同。所以部门页传 ``company=False``，返回值里
    ``company`` 明写这一次回答的是哪一面。
    """
    try:
        page = conn.execute(
            """SELECT interface_id, name, org_unit_id, status, descriptor
                 FROM oams.interfaces WHERE interface_id = %s""",
            (interface_id,)).fetchone()
        if not page:
            return {"available": False, "reason": "界面不存在", "entries": [],
                    "metric_key": metric_key, "value": None}
        base = {"available": True, "reason": None, "interface_id": page["interface_id"],
                "interface_name": page["name"], "metric_key": metric_key, "company": company,
                "mode": None, "agg": None, "from_field": None, "where_status": None}
        binding = None
        if metric_key:
            binding = next((b for b in _descriptor_bindings(page["descriptor"])
                            if b.get("metric_key") == metric_key), None)
            if binding is None:
                base.update({
                    "available": False,
                    "reason": "该页面未声明指标 " + str(metric_key) + "，因此没有条目参与它",
                    "value": None, "entries": [], "entry_count": 0})
                return base
            rows = _binding_entries(conn, page["interface_id"], binding, company=company)
        else:
            state_sql = ROLLUP_STATE_SQL if company else DEPARTMENT_ROLLUP_STATE_SQL
            predicate = ROLLUP_PREDICATE if company else DEPARTMENT_ROLLUP_PREDICATE
            rows = conn.execute(
                "SELECT " + ENTRY_COLUMNS_SQL + ", " + state_sql + " AS rollup_state, "
                + FEEDS_COMPANY_SQL + " AS feeds_company "
                "FROM oams.interface_entries e WHERE e.interface_id = %s AND "
                + predicate + " ORDER BY e.reported_at DESC, e.entry_id DESC",
                (page["interface_id"],)).fetchall()
        column = _field_map_to(page["descriptor"], (binding or {}).get("from_field"))
        value = None
        if binding is not None and column is not None:
            value = _aggregate_value(binding.get("agg"), column, rows)
        if binding is not None:
            base.update({"mode": "emit", "agg": binding.get("agg"),
                         "from_field": binding.get("from_field"),
                         "where_status": binding.get("where_status")})
        base.update({
            "value": value,
            "formatted": _format_metric(metric_key, value, _binding_unit(binding)) if metric_key else None,
            "entry_count": len(rows),
            "entries": [_entry_brief(row) for row in rows],
        })
        return base
    except Exception as exc:  # noqa: BLE001 - a rollup lookup must never 500 a page
        return {"available": False, "reason": _reason(exc), "entries": [],
                "metric_key": metric_key, "value": None}


def aggregate_entries(conn, org_unit_id, metric_key, interface_id=None):
    """One emitted metric, computed from the entries that are allowed to count.

    Contract 2 binding: {metric_key, mode=emit, agg, from_field, where_status}.
    The binding is read from the page's own descriptor (never re-invented here),
    and the number is computed over entries passing DEPARTMENT_ROLLUP_PREDICATE:
    this is a department's number, so an unlinked ledger row still counts (see the
    comment on that constant). Company totals keep the stricter ROLLUP_PREDICATE.
    """
    try:
        # Every page that declares this metric contributes; the schema allows two
        # active pages of one department to declare the same key (the unique index
        # is on slug, not metric_key), and silently taking the first one would make
        # the company number smaller than the work the departments did.
        hits = []
        for page in _active_interfaces(conn, org_unit_id, interface_id):
            for binding in _descriptor_bindings(page["descriptor"]):
                if binding.get("metric_key") == metric_key:
                    hits.append((page, binding))
        if not hits:
            return {"available": False, "reason": "没有已启用的页面声明指标 " + str(metric_key),
                    "metric_key": metric_key, "value": None, "entries": [], "entry_count": 0}
        # Every page's rows are pooled before the arithmetic runs: taking the
        # first page's value, averaging the page means, or adding up per-page
        # distinct counts would all be wrong once two pages declare one key.
        first_page, first_binding = hits[0]
        agg = first_binding.get("agg")
        entries = []
        per_page = []
        page_rows = []
        for page, binding in hits:
            column = _field_map_to(page["descriptor"], binding.get("from_field"))
            rows = _binding_entries(conn, page["interface_id"], binding)
            value = None if column is None else _aggregate_value(binding.get("agg"), column, rows)
            if column is not None:
                page_rows.append((column, rows))
            entries.extend(_entry_brief(row) for row in rows)
            per_page.append({
                "interface_id": page["interface_id"],
                "interface_name": page["name"],
                "org_unit_name": page.get("org_unit_name"),
                "entry_count": len(rows),
                "value": value,
            })
        total = _combine_pages(agg, page_rows)
        usable = bool(page_rows)
        return {
            "available": True,
            "reason": None if usable else "指标读取的字段只在本部门可见，不参与汇总",
            "metric_key": metric_key,
            "mode": "emit",
            "agg": agg,
            "from_field": first_binding.get("from_field"),
            "where_status": first_binding.get("where_status"),
            "label": _binding_label(first_page["descriptor"], first_binding),
            "interface_id": first_page["interface_id"],
            "interface_name": first_page["name"],
            "org_unit_id": first_page["org_unit_id"],
            "org_unit_name": first_page.get("org_unit_name"),
            "pages": per_page,
            "value": total,
            "formatted": _format_metric(metric_key, total),
            "entry_count": len(entries),
            "entries": entries,
        }
    except Exception as exc:  # noqa: BLE001 - see rollup_entries
        return {"available": False, "reason": _reason(exc), "metric_key": metric_key,
                "value": None, "entries": [], "entry_count": 0}


#: render 的状态分布读这两组键：`status.<部门词>`（本页字段里那个词）与
#: `status.<标准态>`（planned / in_progress / blocked / done）。
STATUS_AGGREGATE_PREFIX = "status."

#: 计入数字的那两种 rollup 状态：草稿与已撤回不是干过的活，不该进分布图。
COUNTED_ROLLUP_STATES = ("counted", "counted_unlinked")

#: 动态流一次给几行（activity_feed 自己的默认也是 10）。
ACTIVITY_LIMIT = 10


def _status_field_key(descriptor):
    """descriptor 里映射到标准 status 的那个字段 key（部门词就存在 extra[它]）。"""
    for field in (descriptor or {}).get("fields") or []:
        if isinstance(field, dict) and field.get("map_to") == "status":
            return field.get("key")
    return None


def _status_tally(rows):
    """四个标准态的真实计数；没有状态的条目不编一个出来。"""
    tally = {}
    for row in rows:
        standard = str(row.get("status") or "")
        if standard:
            tally[standard] = tally.get(standard, 0) + 1
    return tally


def _status_word_tally(descriptor, rows):
    """本页字段里那个部门词的真实计数（`等配件` / `等厂商` 各自算各自的）。

    先看 extra[字段 key]（口径 A 起条目自己带着部门词）；老条目没有词，就只在该标准态
    唯一对应一个部门词时归过去，多对一不猜——把「等配件」算成「等厂商」比留空更糟。
    """
    status_map = (descriptor or {}).get("status_map") or {}
    key = _status_field_key(descriptor)
    tally = {}
    for row in rows:
        word = (row.get("extra") or {}).get(key) if key else None
        if not isinstance(word, str) or word not in status_map:
            standard = str(row.get("status") or "")
            matches = [word for word, mapped in status_map.items() if mapped == standard]
            word = matches[0] if len(matches) == 1 else None
        if word:
            tally[word] = tally.get(word, 0) + 1
    return tally


def _page_activity(conn, interface_id, limit=ACTIVITY_LIMIT):
    """这一页真发生过的动作，来源是既有的审计表（不另建流水表）。

    取两类：属于这一页的条目（`interface_entry.*`）与这一页自身（`interface.*`）；
    两者都按整页口径跨版本取，跟列表与数字同一个范围。没有事件就返回空，由模板说空态。
    """
    rows = conn.execute(
        "SELECT e.event_type, e.occurred_at, COALESCE(m.display_name, '') AS actor "
        "FROM oams.workforce_audit_events e "
        "LEFT JOIN oams.workforce_members m ON m.member_id = e.actor_member_id "
        "WHERE (e.subject_type = 'interface_entry' AND e.subject_id IN ("
        "        SELECT x.entry_id FROM oams.interface_entries x WHERE x.interface_id IN ("
        "          SELECT v.interface_id FROM oams.interfaces v WHERE (v.org_unit_id, v.slug) = ("
        "            SELECT w.org_unit_id, w.slug FROM oams.interfaces w WHERE w.interface_id = %s)))) "
        "   OR (e.subject_type = 'interface' AND e.subject_id IN ("
        "        SELECT v.interface_id FROM oams.interfaces v WHERE (v.org_unit_id, v.slug) = ("
        "          SELECT w.org_unit_id, w.slug FROM oams.interfaces w WHERE w.interface_id = %s))) "
        "ORDER BY e.occurred_at DESC, e.event_id DESC LIMIT %s",
        (interface_id, interface_id, limit)).fetchall()
    activity = []
    for row in rows:
        when = row.get("occurred_at")
        activity.append({
            "when": when.astimezone().strftime("%m-%d %H:%M") if when else "",
            "what": admin_labels.describe_event(row.get("event_type")),
            "who": row.get("actor") or "",
        })
    return activity


def build_department_aggregates(conn, org_unit_id, descriptor=None, interface_id=None):
    """Everything a department page and a board panel need about its numbers.

    Returns the declared metrics with real values, the one dict render_interface
    wants for metric_card / metric_grid (``aggregates``), and how many entries sit
    in each rollup state -- so the page can say out loud why a number is small
    instead of leaving people to guess. Total: a failure is available=False with
    a reason, never an exception, because this runs inside a page render.
    """
    empty = {"available": False, "reason": None, "org_unit_id": str(org_unit_id),
             "interfaces": [], "metrics": [], "aggregates": {},
             "counts": {state: 0 for state in DEPARTMENT_ROLLUP_STATES}, "total": 0}
    try:
        pages = list(_active_interfaces(conn, org_unit_id, interface_id))
        if descriptor is not None and not pages:
            pages = [{"interface_id": interface_id, "name": None, "descriptor": descriptor}]
        panel = dict(empty)
        panel.update({"available": True, "interfaces": [], "metrics": [], "aggregates": {}})
        totals = {state: 0 for state in DEPARTMENT_ROLLUP_STATES}
        activity = []
        for page in pages:
            page_interface_id = page.get("interface_id")
            counts = (entry_state_counts(conn, page_interface_id) if page_interface_id is not None
                      else {state: 0 for state in DEPARTMENT_ROLLUP_STATES})
            for state, count in counts.items():
                totals[state] = totals.get(state, 0) + count
            # 状态分布与动态流：真数据，不是预览里那套样例数。只算计入数字的条目，
            # 草稿与已撤回不进分布图（它们不是干过的活）。
            counted_rows = ([row for row in page_entries(conn, page_interface_id)
                             if row.get("rollup_state") in COUNTED_ROLLUP_STATES]
                            if page_interface_id is not None else [])
            for standard, number in _status_tally(counted_rows).items():
                key = STATUS_AGGREGATE_PREFIX + standard
                panel["aggregates"][key] = panel["aggregates"].get(key, 0) + number
            for word, number in _status_word_tally(page.get("descriptor"), counted_rows).items():
                key = STATUS_AGGREGATE_PREFIX + word
                panel["aggregates"][key] = panel["aggregates"].get(key, 0) + number
            if page_interface_id is not None:
                activity.extend(_page_activity(conn, page_interface_id))
            page_metrics = []
            for binding in _descriptor_bindings(page.get("descriptor")):
                column = _field_map_to(page.get("descriptor"), binding.get("from_field"))
                rows = (_binding_entries(conn, page_interface_id, binding)
                        if page_interface_id is not None else [])
                value = None if column is None else _aggregate_value(binding.get("agg"), column, rows)
                metric = {
                    "metric_key": binding.get("metric_key"),
                    "label": _binding_label(page.get("descriptor"), binding),
                    "mode": "emit",
                    "agg": binding.get("agg"),
                    "from_field": binding.get("from_field"),
                    "where_status": binding.get("where_status"),
                    "value": value,
                    "formatted": _format_metric(binding.get("metric_key"), value,
                                                _binding_unit(binding)),
                    "entry_count": len(rows),
                    "interface_id": page_interface_id,
                    "interface_name": page.get("name"),
                    "org_unit_id": page.get("org_unit_id"),
                    "org_unit_name": page.get("org_unit_name"),
                    "available": column is not None,
                    "reason": None if column is not None else "字段只在本部门可见，不参与汇总",
                }
                page_metrics.append(metric)
                panel["metrics"].append(metric)
                if column is not None:
                    panel["aggregates"][binding.get("metric_key")] = value
            panel["interfaces"].append({
                "interface_id": page_interface_id,
                "name": page.get("name"),
                "org_unit_id": page.get("org_unit_id"),
                "org_unit_name": page.get("org_unit_name"),
                "counts": counts,
                "entry_count": sum(counts.values()),
                "metrics": page_metrics,
            })
        if activity:
            panel["aggregates"]["activity"] = activity[:ACTIVITY_LIMIT]
        panel["counts"] = totals
        panel["total"] = sum(totals.values())
        return panel
    except Exception as exc:  # noqa: BLE001 - degrade, never 500 a board
        empty["reason"] = _reason(exc)
        return empty


def list_open_work_items(conn, org_unit_id=None, company_scope=False, limit=100):
    """The work items an entry may be attached to: open ones, in scope.

    Finished and cancelled items are excluded: linking to one would let a number
    outlive the work it describes. Company scope sees every department; a member
    of one department sees their own.
    """
    # A non-numeric limit (None, "abc") is a caller bug, not a 500: clamping a
    # string raises ValueError before the comparison ever runs.
    try:
        limit = min(max(int(limit), 1), 500)
    except (TypeError, ValueError):
        limit = 100
    sql = ("SELECT w.work_item_id, w.title, w.status, w.org_unit_id, o.name AS org_unit_name "
           "FROM oams.work_items w JOIN oams.org_units o ON o.org_unit_id = w.org_unit_id "
           "WHERE w.status IN ('planned', 'in_progress', 'blocked')")
    params = []
    if not company_scope:
        if org_unit_id is None:
            return []
        sql += " AND w.org_unit_id = %s"
        params.append(org_unit_id)
    sql += " ORDER BY o.name, w.updated_at DESC LIMIT %s"
    params.append(limit)
    return conn.execute(sql, tuple(params)).fetchall()


# ---------------------------------------------------------------------------
# Web UI
#
# The pages are mounted on the same app as the JSON API so there is one process to
# run and one session table to reason about. The only thing the UI layer adds is a
# cookie carrier: the token in that cookie is an ordinary session, resolved by
# security.principal_for_token and checked by security.has_permission -- the same
# functions the bearer scheme uses. Nothing here grants anything by itself.
# ---------------------------------------------------------------------------
from oams.web import router as web_router  # noqa: E402
from oams import web as web_ui  # noqa: E402
from oams.security import (active_org_unit_ids, has_company_scope,  # noqa: E402
                              has_permission, principal_from_request)
from fastapi.staticfiles import StaticFiles  # noqa: E402
from oams import collab  # noqa: E402



class _VersionedStaticFiles(StaticFiles):
    """带版本串的静态资源可以长缓存，不带的不许浏览器自己猜。

    URL 上的 `v=` 是文件内容的哈希（`oams.web.static_url` 生成）。只认「跟当前
    文件对得上」的版本串：对得上，说明这个 URL 指向的内容永远不变，可以 immutable；
    对不上或者根本没带（旧缓存里的残页、有人手打的地址），就 `no-cache`——让浏览器
    每次回源问一句。改版之后第一跳看到的就是新样式，不必等缓存过期，也不必让人按
    Ctrl+Shift+R。

    `no-cache` 不是「不缓存」，是「可以存，但每次用之前先问」；StaticFiles 本来就会
    发 ETag 与 Last-Modified，对上了照样 304，代价就是一次条件请求。
    """

    async def get_response(self, path: str, scope):
        response = await super().get_response(path, scope)
        supplied = parse_qs(scope.get("query_string", b"").decode("latin-1")).get("v", [""])[0]
        if supplied and supplied == web_ui.static_version(path):
            response.headers["Cache-Control"] = "public, max-age=31536000, immutable"
        else:
            response.headers["Cache-Control"] = "no-cache"
        return response


app.mount("/static", _VersionedStaticFiles(directory=str(Path(__file__).resolve().parent / "static")),
          name="static")
app.include_router(web_router)


def _shell_rail(path, nav, departments, dept_active, caps):
    """The left column is the sub-navigation of whichever top entry you are in.

    A screen can have several views -- the review queue and what it decided
    lately, the setup overview and the audit log that backs it. Those belong
    under the entry that owns them, not in the global bar; putting them in the
    bar made every view look equally important. An item is only offered when
    this person can open it: a link that answers 403 is worse than no link.
    """
    head = path.strip("/").split("/")[0] if path.strip("/") else ""
    items = []

    def add(label, href, on=False, code="", icon_key=None):
        # code 只给部门项：模板靠它挑图标（FIN 财务、OPS 运维…），没有就按名字认。
        # icon_key 是系统管理员自己挑的那颗；空值表示没挑过，仍旧按 code 与名字自动认。
        items.append({"label": label, "href": href, "on": bool(on), "code": code,
                      "icon_key": icon_key})

    # 建页是「部门页面」那一页上的动作，URL 仍在 /setup 下：它不占左栏，从
    # 「部门页面」上的按钮进去，停在它上面时加亮父项。
    if path.startswith("/setup/interfaces"):
        head = "interfaces"

    if head in ("progress", "departments", "reports"):
        if nav.get("progress"):
            add("公司总览", "/progress", path.startswith("/progress"))
        for row in departments:
            add(row["name"], "/departments/" + str(row["org_unit_id"]),
                dept_active == row["org_unit_id"], row.get("org_code") or "",
                row.get("icon_key"))
    elif head in ("interfaces", "board"):
        # /interfaces/board 是「汇报汇总」，/interfaces/<编号> 是某一页的详情与预览
        # ——后者属于「部门页面」，落在它上面时加亮那一项，但不许把 board 抢走。
        board = path.startswith("/interfaces/board")
        detail = path.startswith("/interfaces/") and not board
        add("汇报汇总", "/interfaces/board", board)
        if nav.get("departments"):
            add("部门页面", "/interfaces",
                path.rstrip("/") in ("/interfaces", "/setup/interfaces") or detail)
    elif head == "reviews":
        # 三条是**三个页面**，不是一页里的三个锚点：左侧栏是二级菜单，菜单项得是
        # 真页面。原来三条都指 /reviews 加锚点，而「待审核」正好就是页面本身，
        # 于是另外两条读起来像被塞进了它里面（用户原话就是这么问的）。
        add("待审核", "/reviews", path in ("/reviews", "/reviews/"))
        add("页面设置", "/reviews/settings", path.startswith("/reviews/settings"))
        add("最近决定", "/reviews/decided", path.startswith("/reviews/decided"))
    elif head in ("settings", "admin", "setup", "apps"):
        # 左栏是二级菜单，只放「点开栏目就能直接看到的那几屏」。「组织与成员」是从
        # 「部门与岗位」上的按钮点进去的**第三级**（URL /setup 也挂在它下面），所以
        # 不在左栏占位置——放进来的话，读起来就像它与父页平起平坐（用户原话：
        # 「三级页怎么能越级来二级」）。停在它上面时，加亮父项「部门与岗位」。
        if caps.get("settings"):
            add("部门与岗位", "/settings", path in ("/settings", "/setup"))
        if caps.get("positions"):
            add("岗位目录", "/admin/positions", path.startswith("/admin/positions"))
        if caps.get("work_items"):
            add("工作项管理", "/admin/work-items", path.startswith("/admin/work-items"))
        if caps.get("audit"):
            add("审计记录", "/admin/audit", path == "/admin/audit")
        # 「成员与权限」留在左栏：它自己是一棵子树的根（/admin/grants），不由任何页面
        # 上的按钮进入；而且它只要 grants/manage，比「组织与成员」那四个 manage 轻，
        # 收进向导里会让只有授权权的人永远找不到它。
        if caps.get("settings"):
            add("成员与权限", "/admin/grants", path.startswith("/admin/grants"))
        add("连接 AI", "/apps", head == "apps", icon_key="monitor")
        add("使用文档", "/settings/help", path.rstrip("/") == "/settings/help", icon_key="files")
    return items


@app.middleware("http")
async def attach_browser_principal(request, call_next):
    # 这条请求以谁的身份连库：行级安全策略据此判定（见 schema.sql 的 current_member_id）。
    # 没有登录身份时传 None——策略会当成「谁也不是」，不会因为漏设而放开。
    # Cheap when absent: API callers send no cookie, so no lookup happens at all.
    request.state.member = principal_from_request(request)
    with acting_as(request.state.member["member_id"] if request.state.member else None):
        # The navigation is built from what this person can actually do, so nobody is
        # shown a door they cannot open -- and nobody has to guess why it is missing.
        request.state.nav = {"departments": False, "progress": False, "review": False, "admin": False}
        request.state.dept_rail = []
        request.state.rail = []
        request.state.dept_active = None
        # 底栏那一排三级页（`web.rail_three` 现算，这一版只有部门这一支）。
        request.state.rail3 = []
        # 协作室入口按钮上的未读数。只在整页渲染时算：htmx 片段不画外壳，算了就是白查。
        request.state.collab_unread = 0
        # Highlight the department the URL is inside, so the sidebar shows where you are.
        parts = [p for p in request.url.path.split("/") if p]
        if len(parts) >= 2 and parts[0] == "departments":
            try:
                request.state.dept_active = UUID(parts[1])
            except (ValueError, TypeError):
                request.state.dept_active = None
        if request.state.member is not None:
            member_id = request.state.member["member_id"]
            with connection() as conn:
                # 进度中心 and 汇报中心 are open to everybody; the pages themselves
                # decide how much detail each level gets. 页面审核 and 设置 stay behind
                # their own grants.
                nav = {
                    "departments": has_permission(conn, member_id, "workforce.reports", "read"),
                    "progress": has_permission(conn, member_id, "workforce.work_items", "read"),
                    "review": has_permission(conn, member_id, "workforce.interfaces", "review"),
                    "admin": has_company_scope(conn, member_id),
                }
                request.state.nav = nav
                # The departments this person may enter, for the progress column.
                if nav["departments"]:
                    if has_company_scope(conn, member_id):
                        request.state.dept_rail = conn.execute(
                            """SELECT org_unit_id, org_code, name, icon_key FROM oams.org_units
                               WHERE status = 'active' AND unit_type <> 'company' ORDER BY name""").fetchall()
                    else:
                        # 自己的部门 + 有页面开给我的部门。第二类只在被勾了「查看/编辑」
                        # 之后才出现，这样「页面设置里给行政部开了查看」在行政部的左栏
                        # 里真的看得见、进得去，不用背网址。
                        scoped = set(active_org_unit_ids(conn, member_id))
                        scoped |= shared_org_unit_ids(conn, member_id)
                        if scoped:
                            request.state.dept_rail = conn.execute(
                                """SELECT org_unit_id, org_code, name, icon_key FROM oams.org_units
                                   WHERE status = 'active' AND org_unit_id = ANY(%s) ORDER BY name""",
                                (list(scoped),)).fetchall()
                caps = {
                    "settings": has_permission(conn, member_id, "workforce.grants", "manage"),
                    "audit": has_permission(conn, member_id, "workforce.audit", "read"),
                    "setup": all(has_permission(conn, member_id, resource, "manage")
                                 for resource in ("workforce.grants", "workforce.members",
                                                  "workforce.positions", "workforce.assignments")),
                    "interfaces": has_permission(conn, member_id, "workforce.interfaces", "manage"),
                    "work_items": has_permission(conn, member_id, "workforce.work_items", "read"),
                    "positions": has_permission(conn, member_id, "workforce.positions", "read"),
                }
                request.state.rail = _shell_rail(request.url.path, nav, request.state.dept_rail,
                                                 request.state.dept_active, caps)
                # 底栏那一排三级页：只在整页 GET 上算，片段不画外壳。
                # 活动三屏自己也带底栏那一项，所以 /activities 一起算。
                if request.method == "GET" and request.url.path.startswith(
                        ("/departments/", "/pages/", "/activities")):
                    request.state.rail3 = web_ui.rail_three(conn, request.state.member,
                                                            request.url.path)
                # 徽章只在整页出现。片段响应（/collab 里那几条）不画外壳，跳过这次查询。
                if request.method == "GET" and not request.url.path.startswith("/collab"):
                    request.state.collab_unread = collab.unread_total(conn, member_id)
        return await call_next(request)


# ---------------------------------------------------------------------------
# 接入方（connected app）：一次性码 -> 人点一次「允许」-> 短期票
#
# 外部 AI（WorkBuddy 这类）不该拿一个人的长期票——那张票能做的和那个人一样多。
# 这里给它一条更窄的路：
#   1. 它自己报个名字、报它想要的范围，换一个 6 位一次性码（10 分钟）；
#   2. 人在 /connect/<code> 登录，看见「谁 + 要什么范围 + 用到哪天」，
#      自己勾范围、点一次允许；
#   3. 应用拿这个码换一张票，有效期不超过人给的那一票的上限；
#   4. 撤销是同步的：撤销那一刻，这个应用换出去的票一起吊销。
#
# 范围只描述**动作**，不描述**数据**：应用替哪个人做事，就只看那个人的任职边界，
# 所以不存在「这个应用能看全公司」这种范围。
# ---------------------------------------------------------------------------

#: 接入方票的 `auth_provider` 前缀在 `security.APP_PROVIDER_PREFIX`——`principal_for_token`
#: 按它认应用状态，两处必须是同一个值，所以这里只引用、不再定义一份。
#: 码本身的寿命：拿码的人要在 10 分钟内打开它。
APP_CODE_TTL_SECONDS = 600
#: 人点过允许之后，应用有 10 分钟把票换走（码仍然是原来那个码）。
APP_TOKEN_EXCHANGE_SECONDS = 600
#: 授权默认/最长的有效期（天），人在页面上可以选短一点。
APP_DEFAULT_AUTH_DAYS = 7
APP_MAX_AUTH_DAYS = 30

APP_SCOPE_LABELS = {
    "entries:read:dept": "读本部门的填报条目",
    "interfaces:draft": "新建草稿页面并送审",
    "entries:write": "往本部门页面里填报条目",
    "interfaces:review": "代为签署页面审核",
    "work_items:read:dept": "读本部门的工作项",
    "reports:submit": "代为申报进度",
    # 协作室是「人跟 AI 一起说话」的地方：读会话与发言故意分成两个范围，因为
    # 「看群」和「以我的名义说话」不应当一次勾选绑在一起。
    "collab:read": "读协作室",
    "collab:post": "代为发言",
    "queries:execute": "执行页面已声明的只读查询",
}


# 左栏部门图标能挑哪几个：这份清单是**唯一一处的口径**，服务端校验与模板画图标
# 都读它（web 把它原样塞进设置页上下文）。
#
# 只收 Lucide 里真有、且语义分得开的名字：部门多半是「钱、人、机器、货、人脉、
# 章、书本」这几种行当，凑一堆近义图标等于让人挑半天还挑错。空串不在表里——
# 它表示「不挑，按代码自动认」，单独当合法值处理。
DEPARTMENT_ICON_KEYS = (
    "wallet", "banknote", "calculator", "building-2", "building", "monitor",
    "server", "wrench", "settings", "users", "user-round", "megaphone",
    "headset", "scale", "shopping-cart", "package", "truck", "palette",
    "factory", "flask-conical", "briefcase", "shield-check", "graduation-cap",
    "heart-pulse", "coffee", "globe", "layers", "box",
)


def app_id_of(principal: dict[str, Any] | None) -> str | None:
    """这张票是不是某个接人方换来的；不是就返回 None（普通会话照旧按人判）。"""
    provider = (principal or {}).get("auth_provider") or ""
    if not provider.startswith(APP_PROVIDER_PREFIX):
        return None
    return provider[len(APP_PROVIDER_PREFIX):]


def live_app_authorization(principal: dict[str, Any] | None):
    """这一票背后那一行「人点过允许」，没有（或已撤销/过期）就 None。"""
    app_id = app_id_of(principal)
    if app_id is None:
        return None
    with connection() as conn:
        return conn.execute(
            """SELECT a.*, p.name AS app_name
                 FROM oams.app_authorizations a
                 JOIN oams.connected_apps p USING (app_id)
                WHERE a.app_id = %s AND a.member_id = %s
                  AND a.revoked_at IS NULL AND a.valid_until > now()""",
            (app_id, principal["member_id"])).fetchone()


def require_app_scope(principal: dict[str, Any] | None, scope: str):
    """应用票只能做它被允许的那几件事；普通会话原样放行（它们按人判权）。

    调用点都在「这个人本来就够权限」之后：票据收窄的是范围，不替代岗位授权。
    """
    if app_id_of(principal) is None:
        return None
    authorization = live_app_authorization(principal)
    if authorization is None:
        raise HTTPException(status_code=403, detail="该授权已被撤销或已到期")
    if scope not in (authorization["scopes"] or []):
        label = APP_SCOPE_LABELS.get(scope, scope)
        raise HTTPException(status_code=403, detail=f"该接入方未获授权「{label}」")
    return authorization


# ---------------------------------------------------------------------------
# 接入方**能碰到哪些路由**：白名单，默认拒绝
#
# 上一条 `require_app_scope` 是「进门之后再查票」，它的毛病是**每个出口都得记得
# 调一次**——`api.py` 三十二个端点一个都没调，于是一张只申请「读本部门条目」的票
# 把 `POST /v1/grants` 打通了（2026-11-09 实测，一次发出公司级管理授权）。
# 逐端点补必然漏，所以反过来：先列出「票能碰的路由 + 方法」，不在表里的一律 403。
# 新加的路由默认对票不可见，要开得回来改这张表——漏是拒绝，不是放行。
#
# 表里的每一条都对着一个 `require_app_scope` 调用点（web.py 那六个 `/v1/` 出口
# 加工作台表单出口）；`/v1/me` 与 `/api/apps/*` 是票自己的事，进来只服务于这一张
# 票本身，不碰组织数据。管理面（部门/成员/岗位/授权/工作项/审计/看板）一条不进。
# ---------------------------------------------------------------------------

#: `(方法, 路由模板)` —— 模板就是 FastAPI 注册时那个带 `{...}` 的字符串。
APP_ROUTE_WHITELIST: tuple[tuple[str, str], ...] = (
    # 票自己：换票、看自己是谁、断开自己。读的是这一张票，不改组织数据。
    ("POST", "/api/apps/token"),
    ("GET", "/v1/me"),
    ("GET", "/api/apps/authorizations"),
    ("POST", "/api/apps/authorizations/{authorization_id}/revoke"),
    # 部门页面的 JSON 出口：每个都另有 require_app_scope 再收一层。
    ("POST", "/v1/interfaces"),
    ("GET", "/v1/interfaces/{interface_id}"),
    ("POST", "/v1/interfaces/{interface_id}/submit"),
    ("POST", "/v1/interfaces/{interface_id}/review"),
    ("GET", "/v1/interfaces/{interface_id}/entries"),
    ("POST", "/v1/interfaces/{interface_id}/entries"),
    ("PATCH", "/v1/interfaces/{interface_id}/entries/{entry_id}"),
    # 让 AI 自己找得到页、点得动记录上的动作：前者是读页面清单（部门范围内），
    # 后者和网页那颗「通过／驳回」共用 `_apply_entry_action`，票的面子就是人的面子。
    ("GET", "/v1/pages"),
    ("POST", "/v1/interfaces/{interface_id}/entries/{entry_id}/actions"),
    # 凭证文件：挂一份、再打开一份。上传与下载都按「能不能读这一页的条目」判，
    # 所以票能开的等于这个人能开的；地址本身不是通行证。
    ("POST", "/v1/interfaces/{interface_id}/entries/{entry_id}/files"),
    ("GET", "/files/{file_id}"),
    # 工作项与进展：让 AI 能替人报进度。**只读工作项、只写进展**——
    # `POST /v1/work-items`（建工作项）故意留在外面：工作项是组织对「该做什么」的
    # 判断，放进票里，看板就会长出一个 AI 自己想象出来的任务清单。
    ("GET", "/v1/work-items"),
    ("GET", "/v1/work-items/{work_item_id}/reports"),
    ("POST", "/v1/work-items/{work_item_id}/reports"),
    # 协作室：AI 替人看群、发一句。读与发是两个范围（`collab:read` / `collab:post`），
    # 各自在端点里 require_app_scope 再收一层。会话本身谁能看仍由 `collab.can_see`
    # 判——票只决定「这个应用被允许做这两件事」，不扩大这个人能进的群。
    ("GET", "/v1/collab/threads"),
    ("GET", "/v1/collab/threads/{thread_id}/messages"),
    ("POST", "/v1/collab/threads/{thread_id}/messages"),
    ("POST", "/v1/collab/messages"),
    # 页面声明式查询：外部来源与内部条目分别再检查 queries:execute / entries:read:dept，且均要求页面查看权。
    ("POST", "/v1/interfaces/{interface_id}/queries/{module_key}"),
    # 工作台表单那六个出口：历史上就是应用票能走的（也各自 require_app_scope）。
    # 票若被塞进 cookie 去开页面，能到的地方与这里一模一样，不多一分。
    ("POST", "/departments/{org_unit_id}/new"),
    ("POST", "/departments/{org_unit_id}/{interface_id}"),
    ("POST", "/departments/{org_unit_id}/{interface_id}/entries/{entry_id}/link"),
    ("POST", "/departments/{org_unit_id}/{interface_id}/submit-review"),
    ("POST", "/interfaces/{interface_id}"),
    ("GET", "/departments/{org_unit_id}/{interface_id}/entries.json"),
)


def app_route_allowed(method: str, route_template: str) -> bool:
    """票能不能碰这条路由。方法一起比：同一个地址读放行、写不放行是常态。"""
    return (method.upper(), route_template) in APP_ROUTE_WHITELIST


def _iter_routes(routes):
    """按注册顺序摊平所有路由，包括 `include_router` 进来那一层。

    FastAPI 0.162 把 `include_router` 的产物收成一个 `_IncludedRouter` 包在
    `app.routes` 里，模板藏在它自己的 `original_router.routes` 下——只看最外层，
    web.py 那七十来条会一条都看不见，白名单等于关了个寂寞。
    """

    for route in routes:
        inner = getattr(route, "original_router", None)
        if inner is not None and hasattr(inner, "routes"):
            yield from _iter_routes(inner.routes)
        else:
            yield route


def _matched_route(path: str) -> str | None:
    """这条路径命中的**路由模板**（`/v1/interfaces/{interface_id}` 这种）；命不中 None。

    不能在 `request.scope["route"]` 上取——HTTP 中间件比路由匹配更外层，
    那时 `route` 还没被塞进 scope。所以拿各条路由自己的 `path_regex` 去比：
    比的是注册时的模板，`/v1/GRANTS`、带查询串、多一层斜杠都不会被当成同一条。
    """
    for route in _iter_routes(app.routes):
        path_regex = getattr(route, "path_regex", None)
        if path_regex is None:
            continue
        if path_regex.match(path):
            return route.path
    return None


@app.middleware("http")
async def block_routes_outside_app_whitelist(request: Request, call_next):
    """**默认拒绝**：带接入方票的请求，只要不在白名单里就一律 403。

    这一层不查人、不查库里的授权行，只看「这张票想打哪条路由」；判断极轻，所以
    放在最前面。它拦的是「漏了范围检查」这一类 bug——`require_app_scope` 会漏，
    这里不会，因为漏掉的表现是拒绝而不是放行。认不出路由的请求（404、静态资源）
    同样拒：对票来说「没明说可以」就是不可以。

    票走 cookie 的情况单独处理：票**不能**当浏览器会话用。工作台那几屏要表单令牌，
    而表单令牌正是拿 cookie 值当密钥算的——票攥在自己手里，就等于能自己签发它，
    于是「票只能走 JSON 出口」这条约束就名存实亡。所以 cookie 里解析出接入方，
    一律 403，让它回 Bearer 去。
    """
    header = request.headers.get("authorization", "")
    bearer_token = header[7:].strip() if header.lower().startswith("bearer ") else ""
    if bearer_token:
        principal = principal_for_token(bearer_token)
        if app_id_of(principal) is None:
            # 不是接入方的票：普通会话（含人自己的 bearer）照旧走原来的路。
            return await call_next(request)
        template = _matched_route(request.scope.get("path") or request.url.path)
        if template is not None and app_route_allowed(request.method, template):
            return await call_next(request)
        return JSONResponse(
            status_code=403,
            content={"detail": "本次授权不包含该操作：当前仅可建草稿页、读条目、"
                               "往本部门页面记录条目、送审，以及查看自身授权。"},
        )
    cookie_token = request.cookies.get(settings.web_session_cookie, "")
    if cookie_token and app_id_of(principal_for_token(cookie_token)) is not None:
        return JSONResponse(
            status_code=403,
            content={"detail": "接入方的授权不能当浏览器会话使用：仅可调用 JSON 接口"
                               "（请求头带 Authorization: Bearer），不可打开工作台页面。"},
        )
    return await call_next(request)


@app.middleware("http")
async def refuse_to_be_framed_elsewhere(request: Request, call_next):
    """反过来的那半条：**我们的页面不许被别的站嵌**（X-Frame-Options: SAMEORIGIN）。

    前半条在 `render.embed_state`：本页里嵌别人时，同源地址不画 iframe，只给一句话。
    这一条是另一半：外部站点把 OAMS 页面塞进它的 iframe 时，浏览器直接不画。少了这一
    半，外面就能套一层「看着像 OAMS」的壳骗人点按钮。

    注册得最晚，于是它在最外层：403/404 这类由别的中间件直接返回的响应也带得上——被嵌
    的风险与状态码无关。
    """
    response = await call_next(request)
    response.headers.setdefault("X-Frame-Options", "SAMEORIGIN")
    return response


def _six_digit_code(conn) -> str:
    for _ in range(30):
        candidate = f"{secrets.randbelow(1000000):06d}"
        taken = conn.execute("SELECT 1 FROM oams.app_codes WHERE code = %s", (candidate,)).fetchone()
        if taken is None:
            return candidate
    raise HTTPException(status_code=503, detail="一次性码暂时发不出来，请重试")


@app.post("/api/apps/codes", status_code=status.HTTP_201_CREATED)
def create_app_code(payload: AppCodeCreate, request: Request):
    """应用自助取码。码本身代表不了任何人——认人发生在人打开它那一刻。"""
    scopes = list(dict.fromkeys(payload.scopes or []))
    unknown = [scope for scope in scopes if scope not in APP_SCOPES]
    if unknown:
        raise HTTPException(status_code=422,
                            detail="不认识的权限范围：" + "、".join(unknown)
                                   + "；可用的是 " + "、".join(APP_SCOPES))
    name = payload.name.strip()
    if not name:
        raise HTTPException(status_code=422, detail="应用名不能是空的")
    now = datetime.now(timezone.utc)
    with connection() as conn:
        app_row = conn.execute(
            "SELECT app_id, status FROM oams.connected_apps WHERE name = %s", (name,)).fetchone()
        if app_row is None:
            app_row = conn.execute(
                "INSERT INTO oams.connected_apps (name, status) VALUES (%s, 'active') RETURNING app_id",
                (name,)).fetchone()
        elif app_row["status"] != "active":
            raise HTTPException(status_code=409, detail="该应用已停用")
        pending = conn.execute(
            """SELECT count(*) AS n FROM oams.app_codes
                WHERE app_id = %s AND approved_at IS NULL AND expires_at > now()""",
            (app_row["app_id"],)).fetchone()["n"]
        if pending >= 5:
            # 码是让人点一次的东西，不是队列：攒着只会让人分不清哪一个是刚才那个。
            raise HTTPException(status_code=429, detail="该应用已有 5 个未使用的码：请先处理，或等待其过期。")
        code = _six_digit_code(conn)
        expires_at = now + timedelta(seconds=APP_CODE_TTL_SECONDS)
        conn.execute(
            """INSERT INTO oams.app_codes (code, app_id, purpose, requested_scopes, expires_at)
               VALUES (%s, %s, %s, %s, %s)""",
            (code, app_row["app_id"], (payload.purpose or "connect")[:200], scopes, expires_at))
    base = str(request.base_url).rstrip("/")
    return {
        "code": code,
        "app_id": str(app_row["app_id"]),
        "app_name": name,
        "scopes": scopes,
        "scope_labels": {scope: APP_SCOPE_LABELS[scope] for scope in scopes},
        "expires_at": expires_at.isoformat(),
        "connect_path": f"/connect/{code}",
        "connect_url": f"{base}/connect/{code}",
    }


@app.post("/api/apps/token")
def exchange_app_token(payload: AppTokenRequest):
    """拿「人已经点过允许」的码换一张短期票。一个码只换一次。"""
    code = payload.code.strip()
    with connection() as conn:
        row = conn.execute(
            """SELECT c.code, c.app_id, c.expires_at, c.approved_at, c.approved_member_id,
                      c.authorization_id, c.token_issued_at, c.requested_scopes,
                      p.name AS app_name, p.status AS app_status
                 FROM oams.app_codes c JOIN oams.connected_apps p USING (app_id)
                WHERE c.code = %s""", (code,)).fetchone()
        if row is None:
            raise HTTPException(status_code=404, detail="此码不存在")
        now = datetime.now(timezone.utc)
        if row["token_issued_at"] is not None:
            raise HTTPException(status_code=409, detail="此码已换取过授权：如需重新连接，请再次获取。")
        if row["approved_at"] is None:
            if row["expires_at"] <= now:
                raise HTTPException(status_code=410, detail="此码已过期，请重新获取。")
            raise HTTPException(status_code=409, detail="此码尚无成员授权。")
        if now >= row["approved_at"] + timedelta(seconds=APP_TOKEN_EXCHANGE_SECONDS):
            raise HTTPException(status_code=410, detail="成员授权后须在 10 分钟内换取授权，此码已作废。")
        if row["app_status"] != "active":
            raise HTTPException(status_code=409, detail="该应用已停用")
        authorization = conn.execute(
            "SELECT * FROM oams.app_authorizations WHERE authorization_id = %s",
            (row["authorization_id"],)).fetchone()
        if authorization is None or authorization["revoked_at"] is not None:
            raise HTTPException(status_code=403, detail="这次授权已经被撤销")
        if authorization["valid_until"] <= now:
            raise HTTPException(status_code=403, detail="这次授权已经到期")
        member = conn.execute(
            "SELECT display_name FROM oams.workforce_members WHERE member_id = %s",
            (authorization["member_id"],)).fetchone()
    token, expires_at = issue_session(
        str(authorization["member_id"]),
        provider=f"{APP_PROVIDER_PREFIX}{row['app_id']}",
        expires_at=authorization["valid_until"],
        reason=f"接入方「{row['app_name']}」凭一次码换取授权")
    with connection() as conn:
        conn.execute("UPDATE oams.app_codes SET token_issued_at = now() WHERE code = %s", (code,))
        conn.execute(
            "UPDATE oams.app_authorizations SET last_token_issued_at = now() WHERE authorization_id = %s",
            (authorization["authorization_id"],))
    return {
        "token": token,
        "expires_at": expires_at.isoformat(),
        "app_name": row["app_name"],
        "member": member["display_name"] if member else None,
        "scopes": list(authorization["scopes"] or []),
        "scope_labels": {scope: APP_SCOPE_LABELS.get(scope, scope) for scope in (authorization["scopes"] or [])},
        "authorization_id": str(authorization["authorization_id"]),
    }


# ---------------------------------------------------------------------------
# 已连接应用总览（2026-11-16）
#
# 「我的授权」那页只回答「我允许过谁」；管理员要的是另一张表：公司里连了哪些应用、
# 各自连着几个还在用的人、最近一次换票是什么时候、要不要停。停用不是删授权：
# 授权留着，票当场作废，启用之后那个人还能接着用原来那一票——所以改的是
# `connected_apps.status`，不是 `app_authorizations`。
# ---------------------------------------------------------------------------


def require_company_app_admin(
        actor: dict = Depends(require_permission("workforce.grants", "manage"))) -> dict:
    """总览与停用只给公司级管理员。

    部门级 `workforce.grants/manage` 管的是「自己部门里的人与权」，管不到全公司的
    接入方名单；所以这里比 `require_permission` 再多问一句 `has_company_scope`。
    """

    with connection() as conn:
        if not has_company_scope(conn, actor["member_id"]):
            raise HTTPException(status_code=403, detail="只有公司级管理员能查看和停用已连接应用")
    return actor


@app.get("/v1/apps")
def list_connected_apps(actor: dict = Depends(require_company_app_admin)):
    """公司里连了哪些应用：几个人在连、最近一次换票、谁建的、什么时候建的。

    `authorized_members` 数的是「未撤销且未过期」的授权（还在用的人）；
    `last_token_issued_at` 取这个应用所有授权里的最大值——那是「最近被用过」，
    撤销过授权不代表它没被用过，所以这一列不看 `revoked_at`。
    """

    with connection() as conn:
        rows = conn.execute(
            """SELECT p.app_id, p.name, p.status, p.created_at,
                      (SELECT count(*) FROM oams.app_authorizations a
                        WHERE a.app_id = p.app_id AND a.revoked_at IS NULL
                          AND a.valid_until > now()) AS authorized_members,
                      (SELECT max(a.last_token_issued_at) FROM oams.app_authorizations a
                        WHERE a.app_id = p.app_id) AS last_token_issued_at,
                      m.display_name AS owner_name
                 FROM oams.connected_apps p
                 LEFT JOIN oams.workforce_members m ON m.member_id = p.owner_member_id
                ORDER BY last_token_issued_at DESC NULLS LAST, p.created_at DESC"""
        ).fetchall()
    apps = [dict(row) for row in rows]
    return {"apps": apps, "total": len(apps)}


@app.post("/v1/apps/{app_id}/status")
def set_connected_app_status(app_id: UUID, payload: AppStatusUpdate,
                             actor: dict = Depends(require_company_app_admin)):
    """停用 / 启用一个应用：理由必填，停用当场吊销它手里所有票，并留一条审计。

    两道一起做，缺一都是洞：先把 `workforce_sessions` 里这个应用的票全部吊销，
    再靠 `security.principal_for_token` 认应用状态——有人漏吊销一张、或者以后
    别处又签发了一张，票也进不来。`connected_apps.revoked_at` 这一列不动：
    「停用」是可逆开关，那一列留给永久撤下。
    """

    reason = (payload.reason or "").strip()
    if not reason:
        raise HTTPException(status_code=422,
                            detail="停用或启用均须填写理由：说明本次状态变更的原因。")
    with connection() as conn:
        row = conn.execute(
            "SELECT app_id, name, status FROM oams.connected_apps WHERE app_id = %s FOR UPDATE",
            (app_id,)).fetchone()
        if row is None:
            raise HTTPException(status_code=404, detail="应用不存在：请核对地址中的编号。")
        previous = row["status"]
        changed = previous != payload.status
        sessions_revoked = 0
        if changed:
            if payload.status == "disabled":
                killed = conn.execute(
                    """UPDATE oams.workforce_sessions SET revoked_at = now()
                        WHERE auth_provider = %s || %s::text AND revoked_at IS NULL
                        RETURNING session_id""",
                    (APP_PROVIDER_PREFIX, str(app_id))).fetchall()
                sessions_revoked = len(killed)
            conn.execute("UPDATE oams.connected_apps SET status = %s WHERE app_id = %s",
                         (payload.status, app_id))
            verb = "停用" if payload.status == "disabled" else "启用"
            event = "app.status.disabled" if payload.status == "disabled" else "app.status.enabled"
            audit(conn, actor["member_id"], event, "connected_app", app_id,
                  f"{verb}应用「{row['name']}」。理由：{reason}",
                  {"status": payload.status, "previous_status": previous,
                   "sessions_revoked": sessions_revoked},
                  before={"status": previous},
                  metadata={"app_id": str(app_id), "app_name": row["name"]})
    return {"app_id": str(app_id), "name": row["name"], "status": payload.status,
            "previous_status": previous, "sessions_revoked": sessions_revoked,
            "changed": changed, "reason": reason}


def set_department_icon(org_unit_id: UUID, icon_key: str,
                        actor: dict = Depends(require_company_app_admin)) -> dict:
    """给一个部门挑左栏图标；空串表示「不挑了，回到自动认」。

    改的是全站导航的视觉，所以判据与 `/settings/apps` 同一道：公司级管理员。
    键名在这里对着 `DEPARTMENT_ICON_KEYS` 核一遍，库里不设 CHECK——界面那份图标
    清单会随界面增删，让库跟着约束走，等于每加一颗图标都要改一次库。
    """
    key = (icon_key or "").strip()
    if key and key not in DEPARTMENT_ICON_KEYS:
        raise HTTPException(status_code=422,
                            detail="图标不存在：请从给定图标中选择，或选择「自动认」。")
    with connection() as conn:
        row = conn.execute(
            """SELECT org_unit_id, name, icon_key FROM oams.org_units
                WHERE org_unit_id = %s FOR UPDATE""", (org_unit_id,)).fetchone()
        if row is None:
            raise HTTPException(status_code=404, detail="部门不存在：请核对地址中的编号。")
        previous = row["icon_key"]
        changed = (previous or "") != key
        if changed:
            conn.execute(
                """UPDATE oams.org_units SET icon_key = NULLIF(%s, ''), updated_at = now()
                    WHERE org_unit_id = %s""", (key, org_unit_id))
            if key:
                reason = f"把「{row['name']}」的图标改成 {key}"
            else:
                reason = f"把「{row['name']}」的图标改回自动认"
            audit(conn, actor["member_id"], "dept.icon.changed", "org_unit", org_unit_id,
                  reason, {"icon_key": key or None}, before={"icon_key": previous},
                  metadata={"org_unit_id": str(org_unit_id), "org_name": row["name"]})
    return {"org_unit_id": str(org_unit_id), "name": row["name"], "icon_key": key or None,
            "previous_icon_key": previous, "changed": changed}


def _api_or_browser_principal(request: Request) -> dict[str, Any]:
    """撤销与查看授权这两种「人来办」的请求：Bearer 或浏览器会话都收。

    App 自己不需要这两个出口——它们是为「本人或公司管理员在页面上办理」准备的，
    所以不能只认 Bearer（那个人手上没有运维令牌）。
    """

    header = request.headers.get("authorization", "")
    if header.lower().startswith("bearer "):
        row = principal_for_token(header[7:].strip())
        if row is None:
            raise HTTPException(status_code=401, detail="令牌无效、已过期或已被吊销")
        return row
    member = principal_from_request(request)
    if member is None:
        raise HTTPException(status_code=401, detail="需要浏览器会话或 Bearer 令牌")
    return member


@app.get("/api/apps/authorizations")
def list_app_authorizations(include_revoked: bool = False,
                            principal: dict = Depends(_api_or_browser_principal)):
    """我自己允许过哪些应用——默认只列还能用的，撤销过的留在审计里。"""
    filter_sql = "" if include_revoked else " AND a.revoked_at IS NULL AND a.valid_until > now()"
    with connection() as conn:
        rows = conn.execute(
            """SELECT a.authorization_id, a.app_id, a.member_id, a.scopes, a.valid_until,
                      a.approved_at, a.revoked_at, a.last_token_issued_at, p.name AS app_name
                 FROM oams.app_authorizations a JOIN oams.connected_apps p USING (app_id)
                WHERE a.member_id = %s""" + filter_sql + """
                ORDER BY a.approved_at DESC""",
            (principal["member_id"],)).fetchall()
    return [dict(row) for row in rows]


def revoke_authorization(conn, actor_member_id, authorization_id, reason: str, *,
                         app_ticket: bool = False) -> int:
    """把一票断开，并吊销这个应用替这个人换出去的所有票；返回吊销了几张。

    「我的授权」那页与 JSON 出口共用这一条：断开这件事只有一个行为，不能两处各写一份。
    任何一刻都不留「票还没到期」的窗口——人点了断开，票就是断的。

    `app_ticket=True` 是接入方自己拿票来断开：只许断**它自己那条**。不这么收的话，
    一张只申请了「读本部门条目」的票，只要它代表的人恰好是公司管理员，就能把公司里
    任何一个人的授权断掉——票据范围在这一条上等于不存在（2026-11-09 实测）。
    """

    row = conn.execute(
        """SELECT a.*, p.name AS app_name FROM oams.app_authorizations a
             JOIN oams.connected_apps p USING (app_id)
            WHERE a.authorization_id = %s""", (authorization_id,)).fetchone()
    if row is None:
        raise HTTPException(status_code=404, detail="没有这条授权")
    if row["member_id"] != actor_member_id:
        if app_ticket:
            raise HTTPException(
                status_code=403,
                detail="本次授权仅可断开自身授权：他人的授权须由本人在工作台断开。")
        if not has_company_scope(conn, actor_member_id):
            raise HTTPException(status_code=403, detail="只有被代表的本人或公司管理员能撤销")
    if row["revoked_at"] is not None:
        return 0
    conn.execute(
        "UPDATE oams.app_authorizations SET revoked_at = now(), revoke_reason = %s "
        "WHERE authorization_id = %s", (reason, authorization_id))
    killed = conn.execute(
        """UPDATE oams.workforce_sessions SET revoked_at = now()
            WHERE auth_provider = %s AND member_id = %s AND revoked_at IS NULL
            RETURNING session_id""",
        (f"{APP_PROVIDER_PREFIX}{row['app_id']}", row["member_id"])).fetchall()
    actor = conn.execute(
        "SELECT display_name FROM oams.workforce_members WHERE member_id = %s",
        (actor_member_id,)).fetchone()
    who = actor["display_name"] if actor else "未知成员"
    audit(conn, actor_member_id, "app.authorization.revoked", "app_authorization",
          authorization_id,
          f"通过 {row['app_name']} 代表 {who} 撤销授权（同时吊销 {len(killed)} 个授权会话）",
          {"app_id": str(row["app_id"]), "scopes": list(row["scopes"] or []),
           "sessions_revoked": len(killed), "reason": reason},
          metadata={"app_id": str(row["app_id"]), "app_name": row["app_name"]})
    return len(killed)


@app.post("/api/apps/authorizations/{authorization_id}/revoke")
def revoke_app_authorization(authorization_id: UUID, payload: AppRevokeRequest | None = None,
                             principal: dict = Depends(_api_or_browser_principal)):
    """撤销一票（JSON 出口）。行为本身在 revoke_authorization。"""

    reason = (payload.reason.strip() if payload and payload.reason else "") or "revoked from the API"
    with connection() as conn:
        killed_count = revoke_authorization(conn, principal["member_id"], authorization_id, reason,
                                            app_ticket=app_id_of(principal) is not None)
    return {"authorization_id": str(authorization_id), "revoked": True,
            "sessions_revoked": killed_count}


# ---------------------------------------------------------------------------
# 协作室的 JSON 出口：让 AI 也能在群里看见、说一句
#
# 「谁能进哪个会话」只有一处判据——`collab.can_see`（页面在用它，写消息前的检查在
# 用它，这两个端点在用它）。这里**不重写**那条判断：票的范围只回答「这个应用被允许
# 读 / 发这两件事」，能不能进某个群仍看这个人自己的岗位与页面审核权。
#
# 发出去的行以 agent 身份落库（`author_kind='agent'`，`agent_model` 写客户端标识，
# 例如 opencode）：人在页面上看到的是「这条是 AI 代谁说的」，不是装成人说的话。
# 门票没有 `collab:post` 就 403——「看群」和「以我的名义说话」是两件事，不能一次
# 勾选绑在一起。
# ---------------------------------------------------------------------------


def _resolve_mentions(conn, values: Any) -> list[str]:
    """把 @ 到的人换成 member_id：认成员编号，也认工号；认不出的点名报错。

    不静默丢弃：@ 了谁却没落进 mentions，等于叫了人又假装没叫——人不会收到提醒，
    发消息的 AI 还以为叫到了。
    """
    resolved: list[str] = []
    unknown: list[str] = []
    for raw in values or []:
        text = str(raw).strip()
        if not text:
            continue
        row = None
        try:
            candidate = UUID(text)
        except ValueError:
            candidate = None
        if candidate is not None:
            row = conn.execute(
                "SELECT member_id FROM oams.workforce_members WHERE member_id = %s",
                (candidate,)).fetchone()
        if row is None:
            row = conn.execute(
                "SELECT member_id FROM oams.workforce_members WHERE employee_code = %s",
                (text,)).fetchone()
        if row is None:
            unknown.append(text)
        elif str(row["member_id"]) not in resolved:
            resolved.append(str(row["member_id"]))
    if unknown:
        raise HTTPException(
            status_code=422,
            detail="这几个人没对上（成员编号或工号都查不到）：" + "、".join(unknown))
    return resolved


def _collab_message_row(message: dict[str, Any], thread_id: Any) -> dict[str, Any]:
    """一条消息的对外形状。`post_message` 的幂等路径只回四个字段，所以一律 .get。"""
    return {"message_id": str(message["message_id"]),
            "thread_id": str(thread_id),
            "seq": message["seq"],
            "author_id": str(message["author_id"]) if message.get("author_id") else None,
            "author_name": message.get("author_name"),
            "author_kind": message.get("author_kind"),
            "agent_model": message.get("agent_model"),
            "body": message.get("body"),
            "mentions": list(message.get("mentions") or []),
            "reply_to_seq": message.get("reply_to_seq"),
            "created_at": message.get("created_at"),
            "attachments": list(message.get("attachments") or [])}


@app.get("/v1/collab/threads")
def list_collab_threads(principal: dict = Depends(current_principal)):
    """我进得去的会话：管理群、交流群、私聊，最近有人说话的排在前面。

    **还没人说过话的群也列出来**，但 `thread_id` 是 null——会话是在第一次发消息时
    才建的（`collab.visible_objects` 的 docstring 写着这个约定：点进去才会建）。
    读一次不该在库里留下行，所以这里只把「怎么进去」告诉调用方：看 `target`，
    发的时候把整个 `target` 交给 `POST /v1/collab/messages`。

    `unread` 只算「别人说的」——自己发的不算未读，与页面侧栏一致。
    """
    require_app_scope(principal, "collab:read")
    with connection() as conn:
        rows = list(collab.visible_objects(conn, principal["member_id"]))
        rows += list(collab.visible_dms(conn, principal["member_id"]))
    threads = [{"thread_id": str(row["thread_id"]) if row.get("thread_id") else None,
                "kind": row["kind"],
                "kind_label": collab.KIND_LABELS.get(row["kind"], row["kind"]),
                "title": row["title"],
                "target": _collab_target_of(row, principal["member_id"]),
                "unread": int(row.get("unread") or 0),
                "last_message": row.get("last_body"),
                "last_at": row.get("last_at")}
               for row in rows]
    threads.sort(key=lambda item: item["last_at"] or datetime.min.replace(tzinfo=timezone.utc),
                 reverse=True)
    return {"threads": threads}


def _collab_target_of(row: dict, member_id: Any) -> dict:
    """从侧栏那一行取出「怎么进这个会话」：会话存在时用 thread_id，不存在时用这个。"""

    if row["kind"] == collab.KIND_MANAGE:
        return {"kind": "manage", "org_unit_id": str(row["org_unit_id"])}
    if row["kind"] == collab.KIND_FILL:
        return {"kind": "fill", "interface_id": str(row["interface_id"])}
    # 私聊的 target 永远是「对方」：两端存的是 member_a / member_b，别把本人当成对方
    peer = row.get("peer_id")
    if peer is None:
        peer = (row["member_b"] if str(row["member_a"]) == str(member_id) else row["member_a"])
    return {"kind": "dm", "peer_member_id": str(peer)}


@app.get("/v1/collab/threads/{thread_id}/messages")
async def read_collab_messages(thread_id: UUID, before_seq: int | None = None, limit: int = 30,
                               after_seq: int | None = None, wait_seconds: int = 0,
                               principal: dict = Depends(current_principal)):
    """按序读取；等待只对增量游标开放，不标已读。"""
    require_app_scope(principal, "collab:read")
    if ((before_seq is not None and after_seq is not None)
            or any(n is not None and not 0 <= n < 2**63 for n in (before_seq, after_seq))
            or not 0 <= wait_seconds <= 10 or (wait_seconds and after_seq is None)):
        raise HTTPException(status_code=422, detail="游标或等待时间无效。")
    limit = min(max(limit, 1), 100)
    deadline = monotonic() + wait_seconds
    while True:
        result = await run_in_threadpool(_read_collab_batch, thread_id, principal,
                                         before_seq, after_seq, limit)
        remaining = deadline - monotonic()
        if result["messages"] or remaining <= 0:
            return result
        await asyncio.sleep(min(remaining, 1))


def _read_collab_batch(thread_id, principal, before_seq, after_seq, limit):
    with connection() as conn:
        thread = collab.get_thread(conn, thread_id)
        if thread is None or thread["status"] != "active":
            raise HTTPException(status_code=404, detail="会话不存在")
        if not collab.can_see(conn, principal["member_id"], thread):
            raise HTTPException(status_code=403, detail="该会话未获授权访问")
        header = collab.thread_header(conn, principal["member_id"], thread)
        messages = collab.list_messages(conn, thread_id, before_seq=before_seq, after_seq=after_seq, limit=limit)
    return {"thread": {"thread_id": str(thread_id), "kind": header["kind"],
                       "kind_label": header["kind_label"], "title": header["title"],
                       "subtitle": header.get("subtitle"),
                       "member_count": header.get("member_count")},
            "messages": [_collab_message_row(message, thread_id) for message in messages]}


def _send_into_thread(conn, thread: dict, principal: dict, payload: CollabMessageIn) -> dict:
    """把一句发进这个会话；两个 POST 入口共用这一条路径，判据不写两遍。"""

    agent_model = (payload.agent_model or "").strip() or None
    image = None
    if payload.image is not None:
        try:
            image = (payload.image.filename, base64.b64decode(
                payload.image.content_base64, validate=True))
        except (ValueError, binascii.Error) as error:
            raise HTTPException(status_code=422, detail="图片内容不是有效的标准 Base64。") from error
    if not (payload.body or "").strip() and image is None:
        raise HTTPException(status_code=422, detail="消息不能是空的，请写点内容或附上一张图片。")
    if image is not None:
        from oams import files as collab_files
        try:
            collab_files.check_collab_image(image[1])
        except collab_files.FileRefused as error:
            raise HTTPException(status_code=422, detail=str(error)) from error
    if app_id_of(principal) is not None and agent_model is None:
        raise HTTPException(
            status_code=422,
            detail="AI 代发要写明是哪个客户端：agent_model 给一个标识，例如 opencode")
    if not collab.can_see(conn, principal["member_id"], thread):
        raise HTTPException(status_code=403, detail="该会话未获授权访问")
    mentions = _resolve_mentions(conn, payload.mentions)
    try:
        message = collab.post_message(
            conn, thread, principal["member_id"], payload.body,
            client_msg_id=payload.client_msg_id,
            author_kind="agent" if agent_model else "human",
            agent_model=agent_model, mentions=mentions, reply_to_seq=payload.reply_to_seq,
            image=image)
    except collab.CollabError as error:
        raise HTTPException(status_code=422, detail=str(error)) from error
    # 幂等命中时 post_message 只回四个字段：这一条本来就属于这个会话、这个人。
    message = {"thread_id": thread["thread_id"], "author_id": principal["member_id"],
               "author_name": principal["display_name"],
               "author_kind": "agent" if agent_model else "human",
               "agent_model": agent_model, "mentions": mentions, **message}
    return _collab_message_row(message, thread["thread_id"])


@app.post("/v1/collab/threads/{thread_id}/messages")
def post_collab_message(thread_id: UUID, payload: CollabMessageIn,
                        principal: dict = Depends(current_principal)):
    """往已有的会话里发一句。门票发的落 `author_kind='agent'`，`agent_model` 必填。

    `client_msg_id` 重复提交不会变成两条：同一个人在同一会话里重发同一个 id，
    拿回来的是原来那条（网络重试不该让群里出现两遍同样的话）。
    """
    require_app_scope(principal, "collab:post")
    with connection() as conn:
        thread = collab.get_thread(conn, thread_id)
        if thread is None or thread["status"] != "active":
            raise HTTPException(status_code=404, detail="会话不存在")
        message = _send_into_thread(conn, thread, principal, payload)
    return {"message": message}


@app.post("/v1/collab/messages")
def post_collab_message_by_target(payload: CollabSendIn,
                                  principal: dict = Depends(current_principal)):
    """还没建会话的群也能说话：按 `target` 建好会话再发（建会话的判权在 collab 里）。

    `target` 抄 `GET /v1/collab/threads` 里那一项，别自己拼。管理群要部门管理员、
    交流群要能访问这一页、私聊不能跟自己聊——这几条 `collab.ensure_thread` 原本就在判，
    这里不重写。
    """
    require_app_scope(principal, "collab:post")
    target = payload.target
    fields: dict = {}
    for name, key in (("org_unit_id", "org_unit_id"), ("interface_id", "interface_id"),
                      ("peer_member_id", "peer_id")):
        raw = getattr(target, name)
        if raw is None:
            continue
        try:
            fields[key] = UUID(str(raw))
        except ValueError as error:
            raise HTTPException(
                status_code=422,
                detail=f"target 里的 {name} 不是有效编号：{raw}") from error
    with connection() as conn:
        try:
            thread = collab.ensure_thread(conn, principal["member_id"],
                                          kind=target.kind, **fields)
        except collab.CollabError as error:
            raise HTTPException(status_code=403, detail=str(error)) from error
        message = _send_into_thread(conn, thread, principal, payload)
    return {"message": message}
