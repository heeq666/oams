from contextlib import contextmanager
from contextvars import ContextVar
from typing import Iterator

import psycopg
from psycopg.rows import dict_row

from oams.config import settings

# 「这条请求是以谁的身份在跑」。数据库的行级安全策略靠它判定（见 schema.sql 的
# oams.current_member_id）。用 contextvar 而不是传参：连接是在几十个地方各自
# 打开的，逐个加参数要改遍全仓，而且漏传一处就静默放开一层权限。
_ACTING_MEMBER: ContextVar[str | None] = ContextVar("oams_acting_member", default=None)


@contextmanager
def acting_as(member_id):
    """在 with 块里以某个成员的身份连库；退出时恢复上一个身份。"""

    token = _ACTING_MEMBER.set(str(member_id) if member_id else None)
    try:
        yield
    finally:
        _ACTING_MEMBER.reset(token)


def _connect(url: str) -> psycopg.Connection:
    conn = psycopg.connect(url, row_factory=dict_row)
    member = _ACTING_MEMBER.get()
    if member:
        # set_config(..., true) 是事务内生效，正好配这条连接的生命周期；
        # 事务结束即失效，不会把身份漏给下一条复用的连接（连接池将来也一样）。
        conn.execute("SELECT set_config('oams.member_id', %s, true)", (member,))
    return conn


@contextmanager
def connection() -> Iterator[psycopg.Connection]:
    """应用运行时用的连接：网页与接口都走它。

    配了 OAMS_RUNTIME_DATABASE_URL 就用那个角色——它没有建表权限、也不是超级用户，
    数据库的行级安全策略才会真的对它生效；超级用户与 BYPASSRLS 角色会绕过一切策略。
    没配就和以前一样，用 database_url。
    """

    with _connect(settings.runtime_database_url or settings.database_url) as conn:
        yield conn


@contextmanager
def admin_connection() -> Iterator[psycopg.Connection]:
    """建表、改表、建角色这类需要 DDL 权限的活专用：永远用 database_url。

    运行时角色不该有 DDL 权限，所以 `oams db init` 之类不能跟着它是谁而变——
    否则一条 `oams db init` 就会在「降过权」的部署里报权限不足，或者反过来
    逼着运维把超级用户交给应用。
    """

    with _connect(settings.database_url) as conn:
        yield conn
