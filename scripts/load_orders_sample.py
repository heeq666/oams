"""在某个部门下建一张「领用申请」页：自动编号 + 关联记录各摆一格。

为什么要有这一页：`auto_no` 与 `relation` 这两种字段只有真页面上看得出来——
编号是提交后由服务端生成的（人填什么都会被忽略），关联是下拉里挑本部门另一页的
一条记录、只读时念目标的标题。用例钉的是服务端判据，这一页是给人看的。

    OAMS_DATABASE_URL=postgresql://... python scripts/load_orders_sample.py
    OAMS_DATABASE_URL=... python scripts/load_orders_sample.py --org-code OPS --apply

重复跑只更新描述符，不重复建页；已经提交过的记录一条不动。
"""
import argparse
import json
import os
import sys

from oams import descriptor as descriptor_rules
from oams.db import connection

SLUG = "ops-orders"
NAME = "领用申请（编号与关联）"

# 关联目标：本部门里一个已经上线的页面。换部门时用 --target 指过去。
DEFAULT_TARGET = "ops-field-types"

STATUS_MAP = {"待处理": "planned", "处理中": "in_progress", "已完成": "done"}


def build_descriptor(org_code: str, position_code: str, target: str) -> dict:
    return {
        "schema_version": "0.2",
        "interface_id": SLUG,
        "org_unit_code": org_code,
        "position_codes": [position_code],
        "capabilities": ["entries:write", "entries:read:dept"],
        "status_map": STATUS_MAP,
        "meta": {"review": {"status": "draft"}, "version": 1,
                 "visibility": "department", "author_position_code": position_code},
        "name": NAME,
        "rules": {"progress_range": [0, 100]},
        "fields": [
            {"key": "request", "type": "text", "label": "申请事由", "map_to": "title",
             "example": "领用一盒签字笔", "required": True, "aggregatable": True},
            {"key": "state_word", "type": "enum", "label": "状态", "map_to": "status",
             "example": "待处理", "options": list(STATUS_MAP), "required": True,
             "aggregatable": True},
            {"key": "evidence_ref", "type": "text", "label": "依据",
             "map_to": "evidence", "example": "申请单号或文件名", "required": True,
             "aggregatable": True},
            # 自动编号：前缀必填，序号宽度默认 4；人不填，提交后由服务端生成。
            {"key": "item_no", "type": "auto_no", "label": "申请编号",
             "map_to": "display_only", "aggregatable": False,
             "params": {"prefix": "REQ-", "seq_width": 4},
             "example": "提交后自动生成"},
            # 关联记录：下拉里挑目标页的一条记录，只读时念它的标题。
            {"key": "related", "type": "relation", "label": "关联事项",
             "map_to": "display_only", "aggregatable": False,
             "params": {"target": target}, "example": "从关联页里挑一条"},
            {"key": "note", "type": "text", "label": "备注",
             "map_to": "display_only", "aggregatable": False,
             "example": "一两句补充"},
        ],
        "modules": [
            {"type": "columns", "key": "main", "params": {"columns": 1}, "children": [
                {"type": "steps", "key": "flow",
                 "params": {"steps": ["提交申请", "部门审批", "领用出库"], "current": 2}},
                {"type": "card", "key": "intake", "params": {"title": "填一张申请"},
                 "children": [{"type": "progress_row", "key": "form"}]},
                {"type": "record_list", "key": "all_items",
                 "params": {"fields": [], "page_size": 10, "title": "已提交的申请"}},
            ]},
        ],
    }


def main() -> int:
    parser = argparse.ArgumentParser(description="装一张带自动编号与关联记录的样例页")
    parser.add_argument("--org-code", default="OPS", help="页挂在哪个部门（默认 OPS）")
    parser.add_argument("--position-code", default="OPS_LEAD", help="建页岗位的代号")
    parser.add_argument("--target", default=DEFAULT_TARGET, help="关联目标的页面 slug")
    parser.add_argument("--apply", action="store_true", help="真的写库；不给只校验")
    args = parser.parse_args()
    if not os.environ.get("OAMS_DATABASE_URL"):
        print("先给 OAMS_DATABASE_URL：脚本按它认库，没给就不写。", file=sys.stderr)
        return 2

    descriptor = build_descriptor(args.org_code, args.position_code, args.target)
    problems = descriptor_rules.validate_descriptor(descriptor)
    if problems:
        print("描述符不合法，页没写：", json.dumps(problems, ensure_ascii=False, indent=2))
        return 1
    if not args.apply:
        print("校验通过。加 --apply 才写库。")
        return 0

    with connection() as conn:
        unit = conn.execute("SELECT org_unit_id, name FROM oams.org_units WHERE org_code = %s",
                            (args.org_code,)).fetchone()
        if unit is None:
            print(f"没有这个部门：{args.org_code}", file=sys.stderr)
            return 1
        author = conn.execute(
            """SELECT pa.member_id FROM oams.position_assignments pa
                 JOIN oams.positions p ON p.position_id = pa.position_id
                WHERE p.position_code = %s
                ORDER BY pa.starts_at DESC NULLS LAST LIMIT 1""",
            (args.position_code,)).fetchone()
        if author is None:
            print(f"岗位上没有人：{args.position_code}", file=sys.stderr)
            return 1
        existing = conn.execute(
            """SELECT interface_id FROM oams.interfaces
                WHERE org_unit_id = %s AND slug = %s AND status = 'active'""",
            (unit["org_unit_id"], SLUG)).fetchone()
        if existing is None:
            row = conn.execute(
                """INSERT INTO oams.interfaces
                       (org_unit_id, slug, name, status, visibility, schema_version,
                        descriptor, version_no, created_by, updated_by)
                   VALUES (%s, %s, %s, 'active', 'department', '0.2',
                           '{}'::jsonb, 1, %s, %s)
                   RETURNING interface_id""",
                (unit["org_unit_id"], SLUG, NAME, author["member_id"],
                 author["member_id"])).fetchone()
            interface_id = row["interface_id"]
            print("已建页：", interface_id)
        else:
            interface_id = existing["interface_id"]
            print("已就绪：", interface_id)
        conn.execute(
            """UPDATE oams.interfaces
                  SET descriptor = %s::jsonb, updated_at = now()
                WHERE interface_id = %s""",
            (json.dumps(descriptor, ensure_ascii=False), interface_id))
        print(f"打开：/departments/{unit['org_unit_id']}/{interface_id}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
