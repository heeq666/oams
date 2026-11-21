"""在某个部门下建「外部系统」页：把第三方页面整块挂进来。

两页各挂一块，因为「铺满」的判据是这一页只有一块嵌入——一页里塞两块就不铺满了：
一个能打开的地址（看正常加载），一个打不开的地址（看 8 秒后兜底）。

    OAMS_DATABASE_URL=postgresql://... python scripts/load_embed_sample.py
    OAMS_DATABASE_URL=... python scripts/load_embed_sample.py --apply

重复跑只更新描述符，不重复建页。
"""
import argparse
import json
import os
import sys

from oams import descriptor as descriptor_rules
from oams.db import connection

STATUS_MAP = {"待处理": "planned", "处理中": "in_progress", "已完成": "done"}

GOOD_URL = "https://example.com"
BAD_URL = "https://example.invalid/no-such-page"

# (slug, 页名, 地址, 块标题)
PAGES = [
    ("ops-embed", "外部系统（嵌入页）", GOOD_URL, "能打开的地址"),
    ("ops-embed-bad", "外部系统（打不开的地址）", BAD_URL, "打不开的地址（看兜底）"),
]


def build_descriptor(org_code: str, position_code: str, *, slug: str, name: str,
                     url: str, title: str) -> dict:
    return {
        "schema_version": "0.2",
        "interface_id": slug,
        "org_unit_code": org_code,
        "position_codes": [position_code],
        "capabilities": ["entries:read:dept"],
        "status_map": STATUS_MAP,
        "meta": {"review": {"status": "draft"}, "version": 1,
                 "visibility": "department", "author_position_code": position_code},
        "name": name,
        "rules": {"progress_range": [0, 100]},
        "fields": [
            {"key": "topic", "type": "text", "label": "主题", "map_to": "title",
             "example": "外部系统", "required": True, "aggregatable": True},
            {"key": "state_word", "type": "enum", "label": "状态", "map_to": "status",
             "example": "处理中", "options": list(STATUS_MAP), "required": True,
             "aggregatable": True},
            {"key": "evidence_ref", "type": "text", "label": "依据",
             "map_to": "evidence", "example": "来源地址", "required": True,
             "aggregatable": True},
        ],
        "modules": [
            {"type": "embed_frame", "key": "frame",
             "params": {"url": url, "title": title}},
        ],
    }


def main() -> int:
    parser = argparse.ArgumentParser(description="装嵌入第三方系统的样例页")
    parser.add_argument("--org-code", default="OPS", help="页挂在哪个部门（默认 OPS）")
    parser.add_argument("--position-code", default="OPS_LEAD", help="建页岗位的代号")
    parser.add_argument("--apply", action="store_true", help="真的写库；不给只校验")
    args = parser.parse_args()
    if not os.environ.get("OAMS_DATABASE_URL"):
        print("先给 OAMS_DATABASE_URL：脚本按它认库，没给就不写。", file=sys.stderr)
        return 2

    descriptors = []
    for slug, name, url, title in PAGES:
        descriptor = build_descriptor(args.org_code, args.position_code,
                                      slug=slug, name=name, url=url, title=title)
        problems = descriptor_rules.validate_descriptor(descriptor)
        if problems:
            print(f"描述符不合法（{slug}），页没写：",
                  json.dumps(problems, ensure_ascii=False, indent=2))
            return 1
        descriptors.append((descriptor, name))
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

        for descriptor, name in descriptors:
            slug = descriptor["interface_id"]
            existing = conn.execute(
                """SELECT interface_id FROM oams.interfaces
                    WHERE org_unit_id = %s AND slug = %s AND status = 'active'""",
                (unit["org_unit_id"], slug)).fetchone()
            if existing is None:
                row = conn.execute(
                    """INSERT INTO oams.interfaces
                           (org_unit_id, slug, name, status, visibility, schema_version,
                            descriptor, version_no, created_by, updated_by)
                       VALUES (%s, %s, %s, 'active', 'department', '0.2',
                               '{}'::jsonb, 1, %s, %s)
                       RETURNING interface_id""",
                    (unit["org_unit_id"], slug, name, author["member_id"],
                     author["member_id"])).fetchone()
                interface_id = row["interface_id"]
                print(f"已建页（{slug}）：", interface_id)
            else:
                interface_id = existing["interface_id"]
                print(f"已就绪（{slug}）：", interface_id)
            conn.execute(
                """UPDATE oams.interfaces
                      SET descriptor = %s::jsonb, updated_at = now()
                    WHERE interface_id = %s""",
                (json.dumps(descriptor, ensure_ascii=False), interface_id))
            print(f"打开：/departments/{unit['org_unit_id']}/{interface_id}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
