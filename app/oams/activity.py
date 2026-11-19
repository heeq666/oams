"""一场活动（会期）的领域层：会期、参与人、每人每项一条、汇总。

为什么单独一个模块：这三个判断会被页面、接口、测试反复问到——谁能主持、谁能投、
汇总里能出现谁。写在路由里就会出现第二份答案，然后两处慢慢分叉。

四条硬规则：

1. **每人每项一条由主键保证**。`oams.activity_votes` 的主键是
   ``(activity_id, item_id, member_id)``，重复投票只能走 ``on conflict do update``，
   插不出第二行；``updated_at`` 一起改，所以「覆盖自己的原选择」不需要应用层去重。
2. **别人的单条选值永不返回**。本模块所有读函数（含三个屏的视图模型）只返回
   「本人投了什么」加上「每项已评人数」「每档计数」；没有一条 SQL 把别人的
   ``(member_id, value)`` 配成对交出去。将来要「逐条明细」也是一档新权限，
   不是一个顺手加的字段。
3. **投票不写审计**。一场会几百条，写进 ``workforce_audit_events`` 会把真记录淹掉；
   投票本身就在 ``activity_votes`` 里。开始、结束、切项、删项才写：
   ``activity.start`` / ``activity.end`` / ``activity.switch_item`` / ``activity.item_delete``。
4. **会期状态单向**：``draft → live → ended``。开始只在 draft，结束只在 live，
   结束后不能再加项、切项、投票。

函数名就是界面与接口调用的契约（见 ``docs/architecture/activity-sessions.md``），
改名前先改那份文档。
"""

from __future__ import annotations

import json
from typing import Any, Iterable
from uuid import UUID

from psycopg.types.json import Jsonb

from oams import security

__all__ = [
    "ActivityError",
    "STATUS_DRAFT",
    "STATUS_LIVE",
    "STATUS_ENDED",
    "DEFAULT_OPTIONS",
    "create_activity",
    "list_activities",
    "get_activity",
    "add_item",
    "reorder_items",
    "delete_item",
    "start_activity",
    "end_activity",
    "switch_current_item",
    "join_activity",
    "leave_activity",
    "resume_activity",
    "cast_vote",
    "vote_summary",
    "my_votes",
    "can_host",
    "participant_progress",
    "vote_screen",
    "host_screen",
    "items_screen",
]

STATUS_DRAFT = "draft"
STATUS_LIVE = "live"
STATUS_ENDED = "ended"

ROLE_HOST = "host"
ROLE_VOTER = "voter"

#: 没指定可选值时的默认档位：样衣评级的 S / A / B+ / B / C，按顺序渲染。
DEFAULT_OPTIONS = ("S", "A", "B+", "B", "C")

MAX_TITLE = 120
MAX_NOTE = 200
MAX_OPTIONS = 8


class ActivityError(Exception):
    """一次活动操作被拒绝。message 直接给界面看。"""


# --------------------------------------------------------------------------- #
# 小工具
# --------------------------------------------------------------------------- #


def _uuid(value: Any) -> UUID:
    """把路由里拿到的字符串转成 UUID；转不了就是「这个编号不存在」，别让它 500。"""
    if isinstance(value, UUID):
        return value
    try:
        return UUID(str(value))
    except (ValueError, AttributeError, TypeError) as exc:
        raise ActivityError("该活动编号无效。") from exc


def _jsonb(value: Any) -> Jsonb:
    return Jsonb(value, dumps=lambda obj: json.dumps(obj, ensure_ascii=False, default=str))


def _clean_title(title: Any, *, what: str = "活动") -> str:
    text = (title or "").strip()
    if not text:
        raise ActivityError(f"{what}名称不能是空的。")
    if len(text) > MAX_TITLE:
        raise ActivityError(f"{what}名称太长了，最多 {MAX_TITLE} 个字。")
    return text


def _clean_options(options: Iterable[Any] | None) -> list[str]:
    if options is None:
        return list(DEFAULT_OPTIONS)
    cleaned: list[str] = []
    for raw in options:
        text = str(raw).strip()
        if not text:
            raise ActivityError("可选值不能是空的。")
        if text in cleaned:
            raise ActivityError("可选值不能重复。")
        cleaned.append(text)
    if len(cleaned) < 2:
        raise ActivityError("至少要有两个可选值。")
    if len(cleaned) > MAX_OPTIONS:
        raise ActivityError(f"可选值最多 {MAX_OPTIONS} 个。")
    return cleaned


def _audit(conn, actor_id: Any, event_type: str, activity_id: Any, reason: str,
           after: dict[str, Any], metadata: dict[str, Any] | None = None) -> None:
    """写一条活动审计。列表里那四个事件才走这里；投票不走。"""
    conn.execute(
        """INSERT INTO oams.workforce_audit_events
           (actor_member_id, event_type, subject_type, subject_id, reason, after_state, metadata)
           VALUES (%s, %s, 'activity', %s, %s, %s, %s)""",
        (actor_id, event_type, activity_id, reason, _jsonb(after), _jsonb(metadata or {})),
    )


# --------------------------------------------------------------------------- #
# 读：一场活动、参与关系、权限
# --------------------------------------------------------------------------- #


def _activity(conn, activity_id: Any) -> dict[str, Any]:
    row = conn.execute(
        """SELECT a.*, o.org_code, o.name AS org_name, o.unit_type AS org_unit_type
             FROM oams.activities a
             JOIN oams.org_units o USING (org_unit_id)
            WHERE a.activity_id = %s""",
        (_uuid(activity_id),),
    ).fetchone()
    if row is None:
        raise ActivityError("这场活动不存在。")
    return row


def _participant_role(conn, activity_id: Any, member_id: Any) -> str | None:
    row = conn.execute(
        "SELECT role FROM oams.activity_participants WHERE activity_id = %s AND member_id = %s",
        (activity_id, member_id),
    ).fetchone()
    return None if row is None else row["role"]


def _may_view(conn, member_id: Any, row: dict[str, Any]) -> bool:
    """能看这场活动：本部门成员、本场参与人、公司本级的人。"""
    if member_id is None:
        return False
    if _participant_role(conn, row["activity_id"], member_id) is not None:
        return True
    if security.has_company_scope(conn, member_id):
        return True
    return row["org_unit_id"] in security.active_org_unit_ids(conn, member_id)


def _require_view(conn, member_id: Any, row: dict[str, Any]) -> None:
    if not _may_view(conn, member_id, row):
        raise ActivityError("该活动不在本人可查看的范围内。")


def _can_host_row(conn, member_id: Any, row: dict[str, Any]) -> bool:
    """主持人权限：该部门管理员，或本场 role='host' 的参与人。"""
    if member_id is None:
        return False
    if security.can_administer_org_unit(conn, member_id, row["org_unit_id"]):
        return True
    return _participant_role(conn, row["activity_id"], member_id) == ROLE_HOST


def _require_host(conn, member_id: Any, row: dict[str, Any]) -> None:
    if not _can_host_row(conn, member_id, row):
        raise ActivityError("只有该部门管理员或本场主持人可以操作。")


def can_host(conn, member_id: Any, activity_id: Any) -> bool:
    """这个人能不能主持这场活动（界面用来决定是否显示控制台入口）。"""
    return _can_host_row(conn, member_id, _activity(conn, activity_id))


def _items(conn, activity_id: Any) -> list[dict[str, Any]]:
    return conn.execute(
        """SELECT item_id, activity_id, position, title, subtitle, payload
             FROM oams.activity_items
            WHERE activity_id = %s
            ORDER BY position""",
        (activity_id,),
    ).fetchall()


def _counts_by_item(conn, activity_id: Any) -> dict[Any, dict[str, int]]:
    """每项的每档计数。只有计数，没有谁投了什么。

    走 `oams.activity_vote_counts()` 而不是直接 group by：投票人的连接受行级安全
    策略约束，只看得见自己那一行，自己聚合数出来就只有自己那一票；函数以表属主
    身份读全量、只吐计数（见 schema.sql）。
    """
    rows = conn.execute(
        "SELECT item_id, value, n FROM oams.activity_vote_counts(%s)",
        (activity_id,),
    ).fetchall()
    out: dict[Any, dict[str, int]] = {}
    for row in rows:
        out.setdefault(row["item_id"], {})[row["value"]] = row["n"]
    return out


def _rated_by_item(conn, activity_id: Any) -> dict[Any, int]:
    """每项已评人数；同样走 SECURITY DEFINER 函数，理由见 `_counts_by_item`。"""
    rows = conn.execute(
        "SELECT item_id, n FROM oams.activity_rated_counts(%s)",
        (activity_id,),
    ).fetchall()
    return {row["item_id"]: row["n"] for row in rows}


def _zero_filled(counts: dict[str, int], options: list[str]) -> dict[str, int]:
    return {value: counts.get(value, 0) for value in options}


def _participant_count(conn, activity_id: Any) -> int:
    return conn.execute(
        "SELECT count(*) AS n FROM oams.activity_participants WHERE activity_id = %s",
        (activity_id,),
    ).fetchone()["n"]


def _activity_dict(row: dict[str, Any]) -> dict[str, Any]:
    options = row["options"] if isinstance(row["options"], list) else list(DEFAULT_OPTIONS)
    return {
        "activity_id": row["activity_id"],
        "title": row["title"],
        "status": row["status"],
        "org_unit_id": row["org_unit_id"],
        "org_code": row["org_code"],
        "org_name": row["org_name"],
        "options": options,
        "current_item_id": row["current_item_id"],
        "created_by": row["created_by"],
        "created_at": row["created_at"],
        "started_at": row["started_at"],
        "ended_at": row["ended_at"],
    }


def get_activity(conn, activity_id: Any, member_id: Any = None) -> dict[str, Any]:
    """一场活动的概况；给了人就要先过「能不能看」。"""
    row = _activity(conn, activity_id)
    if member_id is not None:
        _require_view(conn, member_id, row)
    return {
        **_activity_dict(row),
        "item_count": conn.execute(
            "SELECT count(*) AS n FROM oams.activity_items WHERE activity_id = %s",
            (row["activity_id"],),
        ).fetchone()["n"],
        "participant_count": _participant_count(conn, row["activity_id"]),
        "can_host": _can_host_row(conn, member_id, row) if member_id is not None else False,
        "my_role": _participant_role(conn, row["activity_id"], member_id) if member_id else None,
    }


def list_activities(conn, member_id: Any, org_unit_id: Any = None) -> list[dict[str, Any]]:
    """这个人看得见的活动，新→旧；可按部门收窄。

    看得见 = 本部门成员 / 本场参与人 / 公司本级。与 `_may_view` 同一套判据，
    所以列表里不会出现点进去被拒的一场。
    """
    units = sorted(security.active_org_unit_ids(conn, member_id))
    company = security.has_company_scope(conn, member_id)
    params: list[Any] = [member_id, company, units]
    where = "(EXISTS (SELECT 1 FROM oams.activity_participants p WHERE p.activity_id = a.activity_id AND p.member_id = %s) OR %s OR a.org_unit_id = ANY(%s::uuid[]))"
    if org_unit_id is not None:
        where += " AND a.org_unit_id = %s"
        params.append(_uuid(org_unit_id))
    rows = conn.execute(
        f"""SELECT a.*, o.org_code, o.name AS org_name, o.unit_type AS org_unit_type,
                  (SELECT count(*) FROM oams.activity_items i
                    WHERE i.activity_id = a.activity_id) AS item_count,
                  (SELECT count(*) FROM oams.activity_participants p
                    WHERE p.activity_id = a.activity_id) AS participant_count
             FROM oams.activities a
             JOIN oams.org_units o USING (org_unit_id)
            WHERE {where}
            ORDER BY a.created_at DESC""",
        tuple(params),
    ).fetchall()
    out: list[dict[str, Any]] = []
    for row in rows:
        item = _activity_dict(row)
        item["item_count"] = row["item_count"]
        item["participant_count"] = row["participant_count"]
        item["my_role"] = _participant_role(conn, row["activity_id"], member_id)
        item["can_host"] = _can_host_row(conn, member_id, row)
        out.append(item)
    return out


# --------------------------------------------------------------------------- #
# 建活动、改项目
# --------------------------------------------------------------------------- #


def create_activity(conn, *, actor_id: Any, org_unit_id: Any, title: Any,
                    options: Iterable[Any] | None = None,
                    participant_ids: Iterable[Any] = ()) -> dict[str, Any]:
    """建一场活动（草稿）。建的人自动成为主持人。

    建活动是部门管理员的事：它决定「哪一批人、什么时候、按哪几个档评」。
    """
    unit = _uuid(org_unit_id)
    if not security.can_administer_org_unit(conn, actor_id, unit):
        raise ActivityError("只有该部门管理员能建活动。")
    exists = conn.execute(
        "SELECT 1 FROM oams.org_units WHERE org_unit_id = %s", (unit,)
    ).fetchone()
    if exists is None:
        raise ActivityError("该部门不存在。")

    clean_options = _clean_options(options)
    clean_title = _clean_title(title)
    row = conn.execute(
        """INSERT INTO oams.activities (org_unit_id, title, options, created_by)
           VALUES (%s, %s, %s, %s)
           RETURNING activity_id""",
        (unit, clean_title, _jsonb(clean_options), actor_id),
    ).fetchone()
    activity_id = row["activity_id"]

    # 建的人先坐主持人位：部门管理员也可能不是本场参与人，不补这一条就打不开控制台。
    conn.execute(
        """INSERT INTO oams.activity_participants (activity_id, member_id, role)
           VALUES (%s, %s, 'host')
           ON CONFLICT (activity_id, member_id) DO UPDATE SET role = 'host'""",
        (activity_id, actor_id),
    )

    seen: set[Any] = {actor_id}
    for member_id in participant_ids:
        member = _uuid(member_id)
        if member in seen:
            continue
        seen.add(member)
        if conn.execute(
            "SELECT 1 FROM oams.workforce_members WHERE member_id = %s", (member,)
        ).fetchone() is None:
            raise ActivityError("参与人名单里有不存在的人。")
        conn.execute(
            """INSERT INTO oams.activity_participants (activity_id, member_id, role)
               VALUES (%s, %s, 'voter')
               ON CONFLICT (activity_id, member_id) DO NOTHING""",
            (activity_id, member),
        )
    return get_activity(conn, activity_id, actor_id)


def add_item(conn, activity_id: Any, *, actor_id: Any, title: Any,
             subtitle: Any = None, payload: dict[str, Any] | None = None,
             position: int | None = None) -> dict[str, Any]:
    """加一项，默认排在最后；给了 position 就插到那一位。

    `position` 的挪位用「先取负、再取正」两步：唯一键 (activity_id, position)
    在中间那一刻也不会撞车，而且 CHECK 只要求不等于 0。
    """
    row = _activity(conn, activity_id)
    _require_host(conn, actor_id, row)
    if row["status"] == STATUS_ENDED:
        raise ActivityError("活动已结束，不能再加项。")

    clean_title = _clean_title(title, what="项目")
    if subtitle is not None:
        subtitle = str(subtitle).strip() or None
    if payload is None:
        payload = {}
    if not isinstance(payload, dict):
        raise ActivityError("项目附加信息必须是一个对象。")

    current = conn.execute(
        "SELECT coalesce(max(position), 0) AS n FROM oams.activity_items WHERE activity_id = %s",
        (row["activity_id"],),
    ).fetchone()["n"]
    if position is None:
        target = current + 1
    else:
        if not isinstance(position, int) or position < 1 or position > current + 1:
            raise ActivityError("项目序号超出范围。")
        target = position
        conn.execute(
            """UPDATE oams.activity_items SET position = -position
                WHERE activity_id = %s AND position >= %s""",
            (row["activity_id"], target),
        )
        conn.execute(
            """UPDATE oams.activity_items SET position = -position + 1
                WHERE activity_id = %s AND position < 0""",
            (row["activity_id"],),
        )
    made = conn.execute(
        """INSERT INTO oams.activity_items (activity_id, position, title, subtitle, payload)
           VALUES (%s, %s, %s, %s, %s)
           RETURNING item_id, activity_id, position, title, subtitle, payload""",
        (row["activity_id"], target, clean_title, subtitle, _jsonb(payload)),
    ).fetchone()
    return made


def reorder_items(conn, activity_id: Any, *, actor_id: Any,
                  item_ids: Iterable[Any]) -> list[dict[str, Any]]:
    """按给定顺序重排全部项目；item_ids 必须是现有项目的完整排列。"""
    row = _activity(conn, activity_id)
    _require_host(conn, actor_id, row)
    if row["status"] == STATUS_ENDED:
        raise ActivityError("活动已结束，不能再调整顺序。")

    wanted = [_uuid(item_id) for item_id in item_ids]
    if len(set(wanted)) != len(wanted):
        raise ActivityError("项目顺序里有重复项。")
    existing = {item["item_id"] for item in _items(conn, row["activity_id"])}
    if set(wanted) != existing:
        raise ActivityError("项目顺序与现有项目对不上，请刷新后再试。")

    conn.execute(
        "UPDATE oams.activity_items SET position = -position WHERE activity_id = %s",
        (row["activity_id"],),
    )
    for index, item_id in enumerate(wanted, start=1):
        conn.execute(
            """UPDATE oams.activity_items SET position = %s
                WHERE activity_id = %s AND item_id = %s""",
            (index, row["activity_id"], item_id),
        )
    return _items(conn, row["activity_id"])


def delete_item(conn, activity_id: Any, item_id: Any, *, actor_id: Any) -> None:
    """删一项（连带删掉这一项的投票）。删的是当前项时，会期指针置空。"""
    row = _activity(conn, activity_id)
    _require_host(conn, actor_id, row)
    if row["status"] == STATUS_ENDED:
        raise ActivityError("活动已结束，不能再删项。")
    item = conn.execute(
        """SELECT item_id, title, position FROM oams.activity_items
            WHERE activity_id = %s AND item_id = %s""",
        (row["activity_id"], _uuid(item_id)),
    ).fetchone()
    if item is None:
        raise ActivityError("这一项不属于这场活动。")

    if row["current_item_id"] == item["item_id"]:
        conn.execute(
            "UPDATE oams.activities SET current_item_id = NULL WHERE activity_id = %s",
            (row["activity_id"],),
        )
    conn.execute(
        "DELETE FROM oams.activity_items WHERE activity_id = %s AND item_id = %s",
        (row["activity_id"], item["item_id"]),
    )
    _audit(
        conn, actor_id, "activity.item_delete", row["activity_id"],
        f"删掉了活动「{row['title']}」的第 {item['position']} 项「{item['title']}」。",
        {"item_id": str(item["item_id"]), "position": item["position"], "title": item["title"]},
        {"activity_id": str(row["activity_id"]), "item_id": str(item["item_id"])},
    )


# --------------------------------------------------------------------------- #
# 会期控制
# --------------------------------------------------------------------------- #


def start_activity(conn, activity_id: Any, *, actor_id: Any) -> dict[str, Any]:
    """开播：draft → live，当前项落到第一项。"""
    row = _activity(conn, activity_id)
    _require_host(conn, actor_id, row)
    if row["status"] == STATUS_LIVE:
        raise ActivityError("活动已经开始了。")
    if row["status"] == STATUS_ENDED:
        raise ActivityError("活动已经结束了。")
    items = _items(conn, row["activity_id"])
    if not items:
        raise ActivityError("活动还没有项目，先加一项再开始。")

    conn.execute(
        """UPDATE oams.activities
              SET status = 'live', started_at = now(), current_item_id = %s
            WHERE activity_id = %s""",
        (items[0]["item_id"], row["activity_id"]),
    )
    _audit(
        conn, actor_id, "activity.start", row["activity_id"],
        f"开始了活动「{row['title']}」，共 {len(items)} 项。",
        {"status": STATUS_LIVE, "item_count": len(items),
         "current_item_id": str(items[0]["item_id"])},
        {"activity_id": str(row["activity_id"])},
    )
    return get_activity(conn, activity_id, actor_id)


def end_activity(conn, activity_id: Any, *, actor_id: Any) -> dict[str, Any]:
    """收场：live → ended，当前项置空。"""
    row = _activity(conn, activity_id)
    _require_host(conn, actor_id, row)
    if row["status"] == STATUS_DRAFT:
        raise ActivityError("活动还没有开始，不需要结束。")
    if row["status"] == STATUS_ENDED:
        raise ActivityError("活动已经结束了。")
    items = _items(conn, row["activity_id"])
    people = _participant_count(conn, row["activity_id"])
    conn.execute(
        """UPDATE oams.activities
              SET status = 'ended', ended_at = now(), current_item_id = NULL
            WHERE activity_id = %s""",
        (row["activity_id"],),
    )
    _audit(
        conn, actor_id, "activity.end", row["activity_id"],
        f"结束了活动「{row['title']}」，共 {len(items)} 项、{people} 人参与。",
        {"status": STATUS_ENDED, "item_count": len(items), "participants": people},
        {"activity_id": str(row["activity_id"])},
    )
    return get_activity(conn, activity_id, actor_id)


def resume_activity(conn, activity_id: Any, *, actor_id: Any) -> dict[str, Any]:
    """把误点「结束」的会接回来：ended → live。

    现场点错结束是必然会发生的，一次性结束等于让人重来一场。恢复时
    ``ended_at`` 置空、当前项回到第 1 项（结束会把指针清掉），已投的票原样保留。
    """
    row = _activity(conn, activity_id)
    _require_host(conn, actor_id, row)
    if row["status"] != STATUS_ENDED:
        raise ActivityError("只有已结束的活动可以恢复。")
    items = _items(conn, row["activity_id"])
    if not items:
        raise ActivityError("活动还没有项目，先加一项再恢复。")

    current = row["current_item_id"] or items[0]["item_id"]
    target = next((item for item in items if item["item_id"] == current), items[0])
    conn.execute(
        """UPDATE oams.activities
              SET status = 'live', ended_at = NULL, current_item_id = %s
            WHERE activity_id = %s""",
        (target["item_id"], row["activity_id"]),
    )
    _audit(
        conn, actor_id, "activity.resume", row["activity_id"],
        f"恢复了活动「{row['title']}」，当前项回到第 {target['position']} 项「{target['title']}」。",
        {"status": STATUS_LIVE, "current_item_id": str(target["item_id"]),
         "position": target["position"]},
        {"activity_id": str(row["activity_id"])},
    )
    return get_activity(conn, activity_id, actor_id)


def switch_current_item(conn, activity_id: Any, item_id: Any, *, actor_id: Any) -> dict[str, Any]:
    """切当前项：只有进行中的活动能切，切完其他人的屏靠轮询跟上。"""
    row = _activity(conn, activity_id)
    _require_host(conn, actor_id, row)
    if row["status"] != STATUS_LIVE:
        raise ActivityError("活动不在进行中，不能切换项目。")
    item = conn.execute(
        """SELECT item_id, position, title FROM oams.activity_items
            WHERE activity_id = %s AND item_id = %s""",
        (row["activity_id"], _uuid(item_id)),
    ).fetchone()
    if item is None:
        raise ActivityError("这一项不属于这场活动。")
    conn.execute(
        "UPDATE oams.activities SET current_item_id = %s WHERE activity_id = %s",
        (item["item_id"], row["activity_id"]),
    )
    _audit(
        conn, actor_id, "activity.switch_item", row["activity_id"],
        f"活动「{row['title']}」切到第 {item['position']} 项「{item['title']}」。",
        {"current_item_id": str(item["item_id"]), "position": item["position"]},
        {"activity_id": str(row["activity_id"]), "item_id": str(item["item_id"])},
    )
    return get_activity(conn, activity_id, actor_id)


# --------------------------------------------------------------------------- #
# 参与与投票
# --------------------------------------------------------------------------- #


def join_activity(conn, activity_id: Any, member_id: Any, *, role: str = ROLE_VOTER,
                  actor_id: Any = None) -> dict[str, Any]:
    """把一个人加进这一场。``role='host'`` 只有主持人或部门管理员能给。"""
    row = _activity(conn, activity_id)
    member = _uuid(member_id)
    if row["status"] == STATUS_ENDED:
        raise ActivityError("活动已结束，不能再加入。")
    if role not in (ROLE_VOTER, ROLE_HOST):
        raise ActivityError("未知的参与身份。")
    if role == ROLE_HOST:
        if actor_id is None or not _can_host_row(conn, actor_id, row):
            raise ActivityError("只有该部门管理员或本场主持人能指定主持人。")
    elif not _may_view(conn, member, row):
        raise ActivityError("该活动不在本人可查看的范围内。")

    existing = _participant_role(conn, row["activity_id"], member)
    if existing == ROLE_HOST and role == ROLE_VOTER:
        # 主持人被自己「加回普通参与人」会丢控制台，静默改成幂等。
        role = ROLE_HOST
    conn.execute(
        """INSERT INTO oams.activity_participants (activity_id, member_id, role)
           VALUES (%s, %s, %s)
           ON CONFLICT (activity_id, member_id) DO UPDATE SET role = EXCLUDED.role""",
        (row["activity_id"], member, role),
    )
    return conn.execute(
        """SELECT activity_id, member_id, role, joined_at
             FROM oams.activity_participants
            WHERE activity_id = %s AND member_id = %s""",
        (row["activity_id"], member),
    ).fetchone()


def leave_activity(conn, activity_id: Any, member_id: Any, *,
                   actor_id: Any) -> dict[str, Any]:
    """把一个人移出这一场（只有主持人／部门管理员能踢）。

    已投的票**不删**：人走了，他那一票仍是这场会的记录，清单照常统计。
    返回里的 ``removed_with_votes`` 说明这次移除带走了仍在用的票，
    界面据此提示，别让人以为清空了他的选择。
    """
    row = _activity(conn, activity_id)
    _require_host(conn, actor_id, row)
    if row["status"] == STATUS_ENDED:
        raise ActivityError("活动已结束，不能再调整参与人。")
    member = _uuid(member_id)
    role = _participant_role(conn, row["activity_id"], member)
    if role is None:
        raise ActivityError("这个人不在本场参与人里。")

    if role == ROLE_HOST:
        hosts = conn.execute(
            """SELECT count(*) AS n FROM oams.activity_participants
                WHERE activity_id = %s AND role = 'host'""",
            (row["activity_id"],),
        ).fetchone()["n"]
        if hosts <= 1:
            raise ActivityError("不能移出最后一位主持人，否则没人能切换项目。")

    # 走 SECURITY DEFINER：部门管理员不是主持人，行级策略只让他看见自己那一票，
    # 直接 count 会把「他投过票」算成 0，返回给前端的就是错的提醒。
    votes = conn.execute(
        "SELECT oams.activity_votes_of(%s, %s) AS n",
        (row["activity_id"], member),
    ).fetchone()["n"]
    conn.execute(
        "DELETE FROM oams.activity_participants WHERE activity_id = %s AND member_id = %s",
        (row["activity_id"], member),
    )
    return {
        "activity_id": row["activity_id"],
        "member_id": member,
        "role": role,
        "removed_with_votes": votes > 0,
        "votes": votes,
    }


def cast_vote(conn, activity_id: Any, item_id: Any, *, member_id: Any, value: Any,
              note: Any = None) -> dict[str, Any]:
    """投出本人对当前项的一票；重复投就是改自己那一行。

    只允许投**当前项**：现场是「一项一项过」，允许补投历史项等于给了事后改分
    的口子。切项之后旧项的值留在库里，但不再接受新的写入。
    """
    row = _activity(conn, activity_id)
    member = _uuid(member_id)
    if row["status"] != STATUS_LIVE:
        raise ActivityError("活动不在进行中，暂不能投票。")
    if _participant_role(conn, row["activity_id"], member) is None:
        raise ActivityError("仅本场参与人可以投票。")
    item = conn.execute(
        """SELECT item_id, position, title FROM oams.activity_items
            WHERE activity_id = %s AND item_id = %s""",
        (row["activity_id"], _uuid(item_id)),
    ).fetchone()
    if item is None:
        raise ActivityError("这一项不属于这场活动。")
    if row["current_item_id"] != item["item_id"]:
        raise ActivityError("当前不在评这一项，请刷新后再投。")

    options = row["options"] if isinstance(row["options"], list) else list(DEFAULT_OPTIONS)
    picked = str(value).strip()
    if picked not in options:
        raise ActivityError("所选等级不在本场的可选值里。")

    note_text = None
    if note is not None:
        note_text = str(note).strip() or None
        if note_text is not None and len(note_text) > MAX_NOTE:
            raise ActivityError(f"备注太长了，最多 {MAX_NOTE} 个字。")

    voted = conn.execute(
        """INSERT INTO oams.activity_votes (activity_id, item_id, member_id, value, note)
           VALUES (%s, %s, %s, %s, %s)
           ON CONFLICT (activity_id, item_id, member_id)
           DO UPDATE SET value = EXCLUDED.value,
                         note = EXCLUDED.note,
                         updated_at = now()
           RETURNING item_id, value, note, created_at, updated_at""",
        (row["activity_id"], item["item_id"], member, picked, note_text),
    ).fetchone()
    return voted


def my_votes(conn, activity_id: Any, *, member_id: Any) -> list[dict[str, Any]]:
    """本人投过的项（只有自己的行）。没投过就是空列表，不是错误。"""
    row = _activity(conn, activity_id)
    return conn.execute(
        """SELECT item_id, value, note, updated_at
             FROM oams.activity_votes
            WHERE activity_id = %s AND member_id = %s
            ORDER BY item_id""",
        (row["activity_id"], _uuid(member_id)),
    ).fetchall()


def vote_summary(conn, activity_id: Any, *, member_id: Any) -> dict[str, Any]:
    """每项的每档计数与已评人数。参与人与部门管理员可见，但不含任何人的单条选值。"""
    row = _activity(conn, activity_id)
    if not (_participant_role(conn, row["activity_id"], member_id) is not None
            or _can_host_row(conn, member_id, row)):
        raise ActivityError("只有本场参与人与部门管理员可以查看汇总。")
    options = row["options"] if isinstance(row["options"], list) else list(DEFAULT_OPTIONS)
    counts = _counts_by_item(conn, row["activity_id"])
    rated = _rated_by_item(conn, row["activity_id"])
    items = []
    for item in _items(conn, row["activity_id"]):
        items.append({
            "item_id": item["item_id"],
            "position": item["position"],
            "title": item["title"],
            "counts": _zero_filled(counts.get(item["item_id"], {}), options),
            "rated": rated.get(item["item_id"], 0),
        })
    return {
        "activity_id": row["activity_id"],
        "status": row["status"],
        "options": options,
        "participants": _participant_count(conn, row["activity_id"]),
        "items": items,
    }


def participant_progress(conn, activity_id: Any, *, member_id: Any = None) -> dict[str, Any]:
    """进度：总人数、每项已评人数、当前项已评 x/y。"""
    row = _activity(conn, activity_id)
    if member_id is not None:
        _require_view(conn, member_id, row)
    rated = _rated_by_item(conn, row["activity_id"])
    total = _participant_count(conn, row["activity_id"])
    items = [
        {"item_id": item["item_id"], "position": item["position"], "rated": rated.get(item["item_id"], 0)}
        for item in _items(conn, row["activity_id"])
    ]
    current = None
    if row["current_item_id"] is not None:
        current = {
            "item_id": row["current_item_id"],
            "rated": rated.get(row["current_item_id"], 0),
            "total": total,
        }
    return {"participants": total, "items": items, "current": current}


# --------------------------------------------------------------------------- #
# 三个屏的视图模型（界面直接读这些键，别再各拼一份）
# --------------------------------------------------------------------------- #


def vote_screen(conn, activity_id: Any, member_id: Any) -> dict[str, Any]:
    """投票屏：当前项、本人那一格、每档计数、进度。

    非参与人也能看到当前项（现场大屏的读法），但 ``can_vote`` 是 False。
    """
    row = _activity(conn, activity_id)
    _require_view(conn, member_id, row)
    options = row["options"] if isinstance(row["options"], list) else list(DEFAULT_OPTIONS)
    items = _items(conn, row["activity_id"])
    counts = _counts_by_item(conn, row["activity_id"])
    rated = _rated_by_item(conn, row["activity_id"])
    participant_role = _participant_role(conn, row["activity_id"], member_id)

    current = None
    index = None
    for position, item in enumerate(items, start=1):
        if item["item_id"] == row["current_item_id"]:
            current = {**item, "counts": _zero_filled(counts.get(item["item_id"], {}), options),
                       "rated": rated.get(item["item_id"], 0)}
            index = position
            break

    mine = None
    if current is not None:
        mine = conn.execute(
            """SELECT value, note, updated_at FROM oams.activity_votes
                WHERE activity_id = %s AND item_id = %s AND member_id = %s""",
            (row["activity_id"], current["item_id"], member_id),
        ).fetchone()

    return {
        "activity": _activity_dict(row),
        "index": index,
        "total": len(items),
        "current": current,
        "options": options,
        "counts": {} if current is None else current["counts"],
        "rated": 0 if current is None else current["rated"],
        "participants": _participant_count(conn, row["activity_id"]),
        "my_value": None if mine is None else mine["value"],
        "my_note": None if mine is None else mine["note"],
        "can_vote": bool(row["status"] == STATUS_LIVE and participant_role is not None
                         and current is not None),
        "can_host": _can_host_row(conn, member_id, row),
        "is_participant": participant_role is not None,
    }


def host_screen(conn, activity_id: Any, member_id: Any) -> dict[str, Any]:
    """控制台：全部项目（含每档计数）、参与人、当前项。只有主持人能打开。"""
    row = _activity(conn, activity_id)
    _require_host(conn, member_id, row)
    options = row["options"] if isinstance(row["options"], list) else list(DEFAULT_OPTIONS)
    counts = _counts_by_item(conn, row["activity_id"])
    rated = _rated_by_item(conn, row["activity_id"])
    items = [
        {**item,
         "counts": _zero_filled(counts.get(item["item_id"], {}), options),
         "rated": rated.get(item["item_id"], 0)}
        for item in _items(conn, row["activity_id"])
    ]
    people = conn.execute(
        """SELECT p.member_id, p.role, p.joined_at, m.display_name
             FROM oams.activity_participants p
             JOIN oams.workforce_members m USING (member_id)
            WHERE p.activity_id = %s
            ORDER BY p.role DESC, m.display_name""",
        (row["activity_id"],),
    ).fetchall()
    return {
        "activity": _activity_dict(row),
        "items": items,
        "participants": people,
        "current_item_id": row["current_item_id"],
        "can_host": True,
        "options": options,
    }


def items_screen(conn, activity_id: Any, member_id: Any) -> dict[str, Any]:
    """只读清单：全部项 × 各档计数 × 已评人数；结束后才给「明细」入口。

    即便到那一步，明细仍是每项的各档计数，不返回任何人的单条选值——
    「结束后可以看详情」放开的是聚合粒度，不是身份。
    """
    row = _activity(conn, activity_id)
    _require_view(conn, member_id, row)
    options = row["options"] if isinstance(row["options"], list) else list(DEFAULT_OPTIONS)
    counts = _counts_by_item(conn, row["activity_id"])
    rated = _rated_by_item(conn, row["activity_id"])
    items = [
        {**item,
         "counts": _zero_filled(counts.get(item["item_id"], {}), options),
         "rated": rated.get(item["item_id"], 0)}
        for item in _items(conn, row["activity_id"])
    ]
    return {
        "activity": _activity_dict(row),
        "items": items,
        "participants": _participant_count(conn, row["activity_id"]),
        "options": options,
        "show_details": row["status"] == STATUS_ENDED,
        "can_host": _can_host_row(conn, member_id, row),
    }
