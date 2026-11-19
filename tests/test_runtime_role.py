"""运行时角色与行级安全：证明「拆角色」之后策略才真的对应用生效。

这三件事以前不成立，是 2026-11-19 在真库上验出来的：
1. 应用用超级用户连库时，写好的行级策略对它一律无效；
2. 换成降权角色后，同一条策略立刻按身份收窄；
3. 建表这类 DDL 必须留在管理角色手里，否则降权就等于把库交给应用。
"""

import os
import time
from urllib.parse import urlsplit, urlunsplit

import psycopg
import pytest

import conftest as suite


def _dsn_with_role(url: str, role: str, password: str) -> str:
    parts = urlsplit(url)
    host = parts.hostname or "127.0.0.1"
    port = f":{parts.port}" if parts.port else ""
    return urlunsplit((parts.scheme, f"{role}:{password}@{host}{port}", parts.path, "", ""))


@pytest.fixture()
def runtime_setup(db_ready):
    """一套干净库：建表 → 建一张带策略的演示表 → 建运行时角色。用完拆掉。"""

    name, url = suite._create_database(db_ready)
    role = f"oams_rt_{os.getpid()}_{int(time.time() * 1000) % 100000}"
    password = "rt-" + role
    try:
        suite._cli(["db", "init"], url)
        with psycopg.connect(url, autocommit=True) as conn:
            conn.execute(
                "CREATE TABLE oams.t_rls_demo (demo_id integer PRIMARY KEY, member_id uuid NOT NULL, note text)"
            )
            conn.execute("ALTER TABLE oams.t_rls_demo ENABLE ROW LEVEL SECURITY")
            conn.execute(
                """CREATE POLICY demo_own ON oams.t_rls_demo
                   USING (member_id = nullif(current_setting('oams.member', true), '')::uuid)"""
            )
        previous = os.environ.get("OAMS_RUNTIME_PASSWORD")
        os.environ["OAMS_RUNTIME_PASSWORD"] = password
        try:
            suite._cli(["db", "runtime-role", "--role", role], url)
        finally:
            if previous is None:
                os.environ.pop("OAMS_RUNTIME_PASSWORD", None)
            else:
                os.environ["OAMS_RUNTIME_PASSWORD"] = previous
        yield {"url": url, "role": role, "password": password, "dsn": _dsn_with_role(url, role, password)}
    finally:
        try:
            with psycopg.connect(url, autocommit=True) as conn:
                conn.execute(f'DROP ROLE IF EXISTS "{role}"')
        except psycopg.Error:  # pragma: no cover - 清理兜底
            pass
        suite._drop_database(db_ready, name)


def test_runtime_role_is_not_privileged_and_cannot_create_tables(runtime_setup):
    dsn = runtime_setup["dsn"]

    with psycopg.connect(dsn, autocommit=True) as conn:
        flags = conn.execute(
            "SELECT rolsuper, rolbypassrls, rolcreatedb, rolcreaterole, current_user AS name "
            "FROM pg_roles WHERE rolname = current_user"
        ).fetchone()
        assert flags[0] is False and flags[1] is False, "运行时角色不能是超级用户、不能带 BYPASSRLS"
        assert flags[2] is False and flags[3] is False
        assert flags[4] == runtime_setup["role"]

        # 读写业务表：可以
        conn.execute("SELECT count(*) FROM oams.workforce_members").fetchone()

        # 建表、建角色：不可以——DDL 只在管理角色手里
        with pytest.raises(psycopg.errors.InsufficientPrivilege):
            conn.execute("CREATE TABLE oams.t_should_fail (id integer)")
        with pytest.raises(psycopg.errors.InsufficientPrivilege):
            conn.execute("CREATE ROLE oams_should_fail")


def test_row_level_security_only_bites_the_runtime_role(runtime_setup):
    alice = "11111111-1111-1111-1111-111111111111"
    bob = "22222222-2222-2222-2222-222222222222"

    # 管理角色（超级用户/表属主）绕过策略——这正是「不拆角色就等于没写」的那一半
    with psycopg.connect(runtime_setup["url"], autocommit=True) as admin:
        admin.execute(
            "INSERT INTO oams.t_rls_demo VALUES (1, %s, 'alice'), (2, %s, 'bob')", (alice, bob)
        )
        total = admin.execute("SELECT count(*) FROM oams.t_rls_demo").fetchone()[0]
        assert total == 2

    with psycopg.connect(runtime_setup["dsn"], autocommit=True) as app:
        app.execute("SELECT set_config('oams.member', %s, false)", (alice,))
        rows = app.execute("SELECT demo_id, note FROM oams.t_rls_demo ORDER BY demo_id").fetchall()
        assert rows == [(1, "alice")], f"alice 只该看见自己那一行，实际 {rows}"

        # 改别人的行：一行都改不到，而且不是「报错」，是「不存在」
        changed = app.execute(
            "UPDATE oams.t_rls_demo SET note = 'hacked' WHERE member_id = %s RETURNING demo_id", (bob,)
        ).fetchall()
        assert changed == []

        app.execute("SELECT set_config('oams.member', %s, false)", (bob,))
        assert app.execute("SELECT count(*) FROM oams.t_rls_demo").fetchone()[0] == 1


def test_runtime_role_command_refuses_the_migrating_role(runtime_setup):
    """把运行时角色设成「建表那个角色」是这次改动最容易犯的错，命令必须当场拒绝。"""

    with psycopg.connect(runtime_setup["url"]) as conn:
        current = conn.execute("SELECT current_user AS name").fetchone()[0]

    os.environ["OAMS_RUNTIME_PASSWORD"] = "whatever"
    try:
        with pytest.raises(RuntimeError) as excinfo:
            suite._cli(["db", "runtime-role", "--role", current], runtime_setup["url"])
        assert "另一个" in str(excinfo.value) or "运行时角色必须另开一个" in str(excinfo.value)
    finally:
        os.environ.pop("OAMS_RUNTIME_PASSWORD", None)


def test_runtime_role_command_requires_a_password(runtime_setup):
    os.environ.pop("OAMS_RUNTIME_PASSWORD", None)
    with pytest.raises(RuntimeError) as excinfo:
        suite._cli(["db", "runtime-role", "--role", "oams_no_password"], runtime_setup["url"])
    assert "OAMS_RUNTIME_PASSWORD" in str(excinfo.value)


def test_connection_uses_the_runtime_url_when_it_is_configured(monkeypatch):
    import oams.db as db_module

    seen: list[str] = []

    class FakeConn:
        def __enter__(self):
            return self

        def __exit__(self, *exc):
            return False

    def fake_connect(url, **kwargs):
        seen.append(url)
        return FakeConn()

    monkeypatch.setattr(db_module.psycopg, "connect", fake_connect)
    monkeypatch.setattr(db_module.settings, "database_url", "postgresql://admin@h/db")
    monkeypatch.setattr(db_module.settings, "runtime_database_url", "postgresql://app@h/db")

    with db_module.connection() as _:
        pass
    with db_module.admin_connection() as _:
        pass

    assert seen == ["postgresql://app@h/db", "postgresql://admin@h/db"]
