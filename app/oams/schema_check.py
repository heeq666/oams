"""启动时对一眼库结构：代码认的值，库里还认不认。

背景（2026-11-16 演示库真出过 500）：`connected_apps.status` 加了 `disabled`，
`oams db init` 幂等、新库自带，但**正在跑的老库不会自己变**。没人跑初始化时，
代码按新值写、库按旧约束拒，表现成一次运行时报错——只看报错很难想到是「库旧了」。

所以这里只做一件事：启动时把要紧的几条 CHECK 的允许值与代码期望比对，落后就往
stderr 喊一句中文。**只报告、不改库、不拦启动**：连不上库、查询失败、表还没建，
一律安静跳过——服务起不来比结构旧更糟。
"""

from __future__ import annotations

import re
import sys
from typing import Any

from oams.db import connection

#: 代码认的值。只列真正会「新库带上、老库要跑一次 db init 才变」的那几条。
EXPECTED_CHECK_VALUES: dict[str, set[str]] = {
    "connected_apps_status_check": {"active", "disabled", "revoked"},
}

#: 约束名 -> 它管的那张表（报错时好说人话）。
CONSTRAINT_TABLES: dict[str, str] = {
    "connected_apps_status_check": "connected_apps",
}

_LITERAL = re.compile(r"'([a-z_]+)'")


def _constraint_definition(conn: Any, name: str, table: str) -> str | None:
    row = conn.execute(
        """SELECT pg_get_constraintdef(c.oid) AS definition
             FROM pg_constraint c
             JOIN pg_class t ON t.oid = c.conrelid
             JOIN pg_namespace n ON n.oid = t.relnamespace
            WHERE n.nspname = 'oams' AND t.relname = %s AND c.conname = %s""",
        (table, name),
    ).fetchone()
    if row is None:
        return None
    # 不同驱动/游标返回形状不同：字典行或元组行都认。
    try:
        return row["definition"]
    except (TypeError, KeyError, IndexError):
        return row[0]


def schema_drift(conn: Any) -> list[str]:
    """返回「库落后于代码」的中文提示；没有落后就是空列表。

    只比允许值的**缺项**（代码要、库里没有）；库比代码多认几个值不算落后——那不会
    让请求炸，只是多收一种旧值。
    """

    notes: list[str] = []
    for name, expected in EXPECTED_CHECK_VALUES.items():
        table = CONSTRAINT_TABLES.get(name, name)
        definition = _constraint_definition(conn, name, table)
        if definition is None:
            notes.append(
                f"库结构落后于代码：没有 `{table}` 的那条 {name}（代码要 "
                f"{'/'.join(sorted(expected))}）；先跑 `oams db init`"
            )
            continue
        found = set(_LITERAL.findall(definition))
        missing = expected - found
        if missing:
            notes.append(
                f"库结构落后于代码：`{table}` 只允许 {'/'.join(sorted(found))}，"
                f"代码还认 {'/'.join(sorted(missing))}；先跑 `oams db init`"
            )
    return notes


def report_schema_drift() -> list[str]:
    """启动时喊一次：每条打到 stderr。任何失败都静默跳过，绝不让服务起不来。"""

    try:
        with connection() as conn:
            notes = schema_drift(conn)
    except Exception:
        return []
    for note in notes:
        print(f"[oams] {note}", file=sys.stderr, flush=True)
    return notes
