"""启动时查库结构落后（2026-11-16 负责人派）。

演示库真出过一回 500：代码认 `connected_apps.status = 'disabled'`，老库的 CHECK
只认 `active|revoked`——`oams db init` 幂等、新库自带，但**正在跑的库不会自己变**。
这一组用例钉三件事：

1. 新库（跑过 `db init`）问不出落后；
2. 库的约束被削回旧版，问得出中文提示，而且提示里点了「先跑 oams db init」；
3. 连不上库时静默跳过——服务起不来比结构旧更糟。

第 2 条在自己的事务里改约束、结束时 ROLLBACK，不改任何共享库。
"""

from __future__ import annotations

import asyncio
import sys
from pathlib import Path

import psycopg
import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "app"))

import conftest as suite  # noqa: E402  pytest 会把 tests/ 放进 sys.path

from oams import schema_check  # noqa: E402

pytestmark = pytest.mark.db


@pytest.fixture(scope="module")
def world(db_ready):
    """一套自己的库：建表即可，用例不需要任何种子。"""

    name, url = suite._create_database(db_ready)
    try:
        suite._cli(["db", "init"], url)
        yield {"url": url}
    finally:
        suite._drop_database(db_ready, name)


def _drift(world) -> list[str]:
    with psycopg.connect(world["url"]) as conn:
        return schema_check.schema_drift(conn)


def test_a_fresh_database_is_not_behind(world):
    assert _drift(world) == []


def test_an_old_constraint_is_reported_and_rolled_back(world):
    with psycopg.connect(world["url"]) as conn:
        conn.execute("ALTER TABLE oams.connected_apps DROP CONSTRAINT connected_apps_status_check")
        conn.execute(
            """ALTER TABLE oams.connected_apps
               ADD CONSTRAINT connected_apps_status_check
               CHECK (status IN ('active', 'revoked'))"""
        )
        notes = schema_check.schema_drift(conn)
        assert len(notes) == 1, notes
        note = notes[0]
        assert "落后" in note
        assert "disabled" in note          # 代码要、库里没有的那个值
        assert "oams db init" in note      # 下一步做什么
        conn.rollback()

    # 回滚之后又干净了：这条用例没有在共享库上留下任何东西。
    assert _drift(world) == []


def test_a_missing_constraint_is_reported_not_crashed(world):
    """连那条约束都没有（很旧的库）时也只是一句提示，不是异常。"""

    with psycopg.connect(world["url"]) as conn:
        conn.execute("ALTER TABLE oams.connected_apps DROP CONSTRAINT connected_apps_status_check")
        notes = schema_check.schema_drift(conn)
        assert len(notes) == 1, notes
        assert "落后" in notes[0] and "oams db init" in notes[0]
        conn.rollback()

    assert _drift(world) == []


def test_startup_runs_the_check_once(monkeypatch):
    """启动钩子真的调了那一下：接线断了，前三条用例照样绿，但启动就没人喊了。"""

    from oams import api

    calls: list[bool] = []
    monkeypatch.setattr(api, "report_schema_drift", lambda: calls.append(True) or [])

    async def boot():
        async with api.lifespan(api.app):
            pass

    asyncio.run(boot())
    assert calls == [True]


def test_report_skips_silently_when_the_database_is_unreachable(monkeypatch):
    """连不上库就什么都不说：启动不该因为查结构失败而报错。"""

    def exploded():
        raise RuntimeError("连不上")

    monkeypatch.setattr(schema_check, "connection", exploded)
    assert schema_check.report_schema_drift() == []
