from contextlib import contextmanager
from typing import Iterator

import psycopg
from psycopg.rows import dict_row

from oams.config import settings


def _connect(url: str) -> psycopg.Connection:
    return psycopg.connect(url, row_factory=dict_row)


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
