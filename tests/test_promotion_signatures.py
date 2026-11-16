"""页面升公司级双签：写入路径与库约束的专门用例（`50dc247`）。

覆盖：
- 同一人只能签一次：函数给人话（409），库唯一约束也挡住，票数不叠；
- 两个不同的人签够才 ready，一个人不够；
- 签字理由空串/纯空白拒绝（422）；
- 删页面级联删签名，删签过名的人被 RESTRICT 挡住。
"""

from __future__ import annotations

import contextlib
import json
import sys
from pathlib import Path
from uuid import uuid4

import pytest
from fastapi import HTTPException
from psycopg.errors import ForeignKeyViolation, UniqueViolation
from psycopg.types.json import Jsonb

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "app"))

from oams.security import record_promotion_signature  # noqa: E402

pytestmark = pytest.mark.db

# 最小可用 descriptor：接口行要求非空 jsonb，签名逻辑不读它。
_MIN_DESCRIPTOR = Jsonb({
    "schema_version": "0.2",
    "interface_id": "sig-fixture",
    "name": "双签测试页",
    "org_unit_code": "SIG",
    "capabilities": [],
    "modules": [],
    "fields": [],
})


@contextlib.contextmanager
def _scratch(db_ready):
    """自造一页 + 两个成员，全在 SAVEPOINT 里，结束回滚不留脏数据。"""
    with db_ready.connect() as conn:
        conn.execute("SAVEPOINT sig_fixture")
        try:
            tag = uuid4().hex[:8]
            org_id = conn.execute(
                """INSERT INTO oams.org_units (org_code, name, unit_type)
                   VALUES (%s, '双签测试部', 'department')
                   RETURNING org_unit_id""",
                (f"SIG{tag}",),
            ).fetchone()["org_unit_id"]
            interface_id = conn.execute(
                """INSERT INTO oams.interfaces
                       (org_unit_id, slug, name, status, visibility, schema_version, descriptor, version_no)
                   VALUES (%s, %s, '双签测试页', 'active', 'department', '0.2', %s, 1)
                   RETURNING interface_id""",
                (org_id, f"sig-{tag}", _MIN_DESCRIPTOR),
            ).fetchone()["interface_id"]
            members = {}
            for code, name in [("SIGA", "签字人甲"), ("SIGB", "签字人乙")]:
                members[code] = conn.execute(
                    """INSERT INTO oams.workforce_members (employee_code, display_name, employment_status)
                       VALUES (%s, %s, 'active')
                       RETURNING member_id""",
                    (f"{code}{tag}", name),
                ).fetchone()["member_id"]
            yield {"conn": conn, "interface_id": interface_id, "members": members}
        finally:
            conn.execute("ROLLBACK TO SAVEPOINT sig_fixture")


def _count_signatures(conn, interface_id) -> int:
    return conn.execute(
        "SELECT count(*) AS n FROM oams.interface_promotion_signatures WHERE interface_id = %s",
        (interface_id,),
    ).fetchone()["n"]


def test_one_person_cannot_sign_twice_function_and_db_both_reject(db_ready):
    with _scratch(db_ready) as w:
        conn, page, signer = w["conn"], w["interface_id"], w["members"]["SIGA"]
        first = record_promotion_signature(conn, page, signer, "同意升为公司级")
        assert first["ready"] is False
        assert len(first["signatures"]) == 1

        # 函数内部会 INSERT 并撞唯一约束后转成 409；用子保存点保住前一票与连接状态。
        conn.execute("SAVEPOINT dup_fn")
        try:
            with pytest.raises(HTTPException) as caught:
                record_promotion_signature(conn, page, signer, "再签一次")
        finally:
            conn.execute("ROLLBACK TO SAVEPOINT dup_fn")
        assert caught.value.status_code == 409
        assert "另一个人" in str(caught.value.detail)

        # 函数拒绝后票数不叠。
        assert _count_signatures(conn, page) == 1

        # 绕过函数直接插库：唯一约束 (interface_id, signer_member_id) 同样挡住。
        conn.execute("SAVEPOINT dup_db")
        try:
            with pytest.raises(UniqueViolation) as db_caught:
                conn.execute(
                    """INSERT INTO oams.interface_promotion_signatures
                           (interface_id, signer_member_id, note)
                       VALUES (%s, %s, '绕过函数再签')""",
                    (page, signer),
                )
        finally:
            conn.execute("ROLLBACK TO SAVEPOINT dup_db")
        assert db_caught.value.diag.constraint_name == "interface_promotion_signatures_one_per_person"


def test_two_different_people_make_it_ready_one_is_not_enough(db_ready):
    with _scratch(db_ready) as w:
        conn, page = w["conn"], w["interface_id"]
        a, b = w["members"]["SIGA"], w["members"]["SIGB"]

        first = record_promotion_signature(conn, page, a, "第一票：同意")
        assert first["required"] == 2
        assert first["ready"] is False
        assert len(first["signers"]) == 1
        assert first["signers"] == [str(a)]

        second = record_promotion_signature(conn, page, b, "第二票：复核同意")
        assert second["required"] == 2
        assert second["ready"] is True
        assert len(second["signatures"]) == 2
        assert sorted(second["signers"]) == sorted([str(a), str(b)])


@pytest.mark.parametrize("bad_note", ["", "   ", "\n\t  "])
def test_blank_or_whitespace_note_is_rejected(db_ready, bad_note):
    with _scratch(db_ready) as w:
        with pytest.raises(HTTPException) as caught:
            record_promotion_signature(w["conn"], w["interface_id"], w["members"]["SIGA"], bad_note)
        assert caught.value.status_code == 422
        assert "理由" in str(caught.value.detail)
        assert _count_signatures(w["conn"], w["interface_id"]) == 0


def test_deleting_page_cascades_signatures_but_deleting_signer_is_restricted(db_ready):
    with _scratch(db_ready) as w:
        conn, page = w["conn"], w["interface_id"]
        a, b = w["members"]["SIGA"], w["members"]["SIGB"]
        record_promotion_signature(conn, page, a, "甲签")
        record_promotion_signature(conn, page, b, "乙签")
        assert _count_signatures(conn, page) == 2

        # 删签过名的人：signer_member_id FK 为 ON DELETE RESTRICT，必须被挡住。
        with pytest.raises(ForeignKeyViolation):
            conn.execute(
                "DELETE FROM oams.workforce_members WHERE member_id = %s",
                (a,),
            )
        # 触发错误后当前事务子状态需回滚到保存点才能继续操作。
        conn.execute("ROLLBACK TO SAVEPOINT sig_fixture")
        conn.execute("SAVEPOINT sig_fixture")

        # 重建最小场景验证“删页面级联删签名”（上一步回滚已清空）。
        tag = uuid4().hex[:8]
        org_id = conn.execute(
            """INSERT INTO oams.org_units (org_code, name, unit_type)
               VALUES (%s, '双签测试部2', 'department') RETURNING org_unit_id""",
            (f"SIGC{tag}",),
        ).fetchone()["org_unit_id"]
        page2 = conn.execute(
            """INSERT INTO oams.interfaces
                   (org_unit_id, slug, name, status, visibility, schema_version, descriptor, version_no)
               VALUES (%s, %s, '双签测试页2', 'active', 'department', '0.2', %s, 1)
               RETURNING interface_id""",
            (org_id, f"sig2-{tag}", _MIN_DESCRIPTOR),
        ).fetchone()["interface_id"]
        m = conn.execute(
            """INSERT INTO oams.workforce_members (employee_code, display_name, employment_status)
               VALUES (%s, '签字人丙', 'active') RETURNING member_id""",
            (f"SIGC{tag}",),
        ).fetchone()["member_id"]
        record_promotion_signature(conn, page2, m, "丙签")
        assert _count_signatures(conn, page2) == 1

        conn.execute("DELETE FROM oams.interfaces WHERE interface_id = %s", (page2,))
        assert _count_signatures(conn, page2) == 0
