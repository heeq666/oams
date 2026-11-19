"""在某个部门下建一张「图片样例」页：三块图并排，指着外链地址。

为什么要有这一页：图片块（`image_block`）的视觉与「选完就传、传完就地回显」这两件事
只在真页面上看得出来，预览图看不出来。这个脚本把样例页装进当前库（按
`OAMS_DATABASE_URL` 认库），重复跑只更新描述符、不重复建页。

    OAMS_DATABASE_URL=postgresql://... python scripts/load_image_sample_page.py
    OAMS_DATABASE_URL=... python scripts/load_image_sample_page.py --org-code OPS

页面的图是示意图片（公开图床地址）；正式款图换成本部门自己的图片地址即可，页面上
那句说明也是这么写的。写入走的是与页面提交同一份描述符校验（`descriptor.validate_descriptor`），
校验不过就整页不写。
"""
import argparse
import json
import os
import sys

from oams import descriptor as descriptor_rules
from oams.db import connection

# 图注只写「示例图片（一）」。照片来自公开图床，把它标成某个款号等于说这张照片就是
# 那款货——第一次看的人会当真。款号留在业务自己的页面里，样例页一个字都不印。
PICTURES = [
    ("示例图片（一）",
     "https://images.unsplash.com/photo-1523381210434-271e8be1f52b?w=1200&q=80"),
    ("示例图片（二）",
     "https://images.unsplash.com/photo-1489987707025-afc232f7ea0f?w=1200&q=80"),
    ("示例图片（三）",
     "https://images.unsplash.com/photo-1434389677669-e08b4cac3105?w=1200&q=80"),
]
SLUG = "ops-selection-images"


def build_descriptor(org_code: str, position_code: str) -> dict:
    return {
        "schema_version": "0.2",
        "interface_id": SLUG,
        "org_unit_code": org_code,
        "position_codes": [position_code],
        "capabilities": ["entries:write", "entries:read:dept"],
        "status_map": {"计划中": "planned", "进行中": "in_progress",
                       "被卡住": "blocked", "已完成": "done"},
        "meta": {"review": {"status": "draft"}, "version": 2,
                 "visibility": "department", "author_position_code": position_code},
        "name": "26C 秋选品会 · 图片样例",
        "rules": {"progress_range": [0, 100], "evidence_required": True,
                  "blocked_reason_required_when_blocked": True},
        "fields": [
            {"key": "style", "type": "text", "label": "这一款", "map_to": "title",
             "example": "秋季第一批送选的款", "required": True, "aggregatable": True},
            {"key": "state_word", "type": "enum", "label": "状态", "map_to": "status",
             "example": "进行中", "options": ["计划中", "进行中", "被卡住", "已完成"],
             "required": True, "aggregatable": True},
            {"key": "evidence_ref", "type": "text", "label": "依据（款号）",
             "map_to": "evidence", "example": "评审单号或文件名",
             "required": True, "aggregatable": True},
        ],
        "modules": [
            {"key": "layout", "type": "rows", "order": 1, "children": [
                {"key": "said", "type": "note_block", "order": 1,
                 "params": {"text": "正式款图填本部门自己的图片地址。"}},
                {"key": "pics", "type": "columns", "order": 2, "params": {"columns": 3},
                 "children": [
                     {"key": f"pic_{index}", "type": "image_block", "order": index,
                      "params": {"src": url, "fit": "cover", "caption": title}}
                     for index, (title, url) in enumerate(PICTURES, start=1)
                 ]},
            ]},
        ],
    }


def main() -> int:
    parser = argparse.ArgumentParser(description="装一张图片块样例页")
    parser.add_argument("--org-code", default="OPS", help="页挂在哪个部门（默认 OPS）")
    parser.add_argument("--position-code", default="OPS_LEAD", help="建页岗位的代号")
    args = parser.parse_args()
    if not os.environ.get("OAMS_DATABASE_URL"):
        print("先给 OAMS_DATABASE_URL：脚本按它认库，没给就不写。", file=sys.stderr)
        return 2

    descriptor = build_descriptor(args.org_code, args.position_code)
    problems = descriptor_rules.validate_descriptor(descriptor)
    if problems:
        print("描述符不合法，没写任何东西：", json.dumps(problems, ensure_ascii=False, indent=2))
        return 1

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
        existing = conn.execute(
            """SELECT interface_id FROM oams.interfaces
                WHERE org_unit_id = %s AND slug = %s AND status = 'active'""",
            (unit["org_unit_id"], SLUG)).fetchone()
        payload = json.dumps(descriptor, ensure_ascii=False)
        if existing is None:
            row = conn.execute(
                """INSERT INTO oams.interfaces
                       (org_unit_id, slug, name, status, visibility, schema_version,
                        descriptor, version_no, created_by, updated_by)
                   VALUES (%s, %s, %s, 'active', 'department', '0.2', %s::jsonb, 1, %s, %s)
                   RETURNING interface_id""",
                (unit["org_unit_id"], SLUG, descriptor["name"], payload,
                 author["member_id"] if author else None,
                 author["member_id"] if author else None)).fetchone()
            interface_id = row["interface_id"]
            print("已建页：", interface_id)
        else:
            interface_id = existing["interface_id"]
            conn.execute("""UPDATE oams.interfaces SET descriptor = %s::jsonb, updated_at = now()
                             WHERE interface_id = %s""", (payload, interface_id))
            print("已更新：", interface_id)
        print(f"打开：/departments/{unit['org_unit_id']}/{interface_id}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
