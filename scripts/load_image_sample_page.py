"""在某个部门下建一张「图片样例」页：三块图并排，图存在本站。

为什么要有这一页：图片块（`image_block`）的视觉、「选完就传、传完就地回显」这两件事
只在真页面上看得出来，预览图看不出来。这个脚本把样例页装进当前库（按
`OAMS_DATABASE_URL` 认库），重复跑只更新描述符与图、不重复建页。

    OAMS_DATABASE_URL=postgresql://... python scripts/load_image_sample_page.py
    OAMS_DATABASE_URL=... python scripts/load_image_sample_page.py --org-code OPS

图不是外链：三张 JPG 在 `data/sample-images/`，脚本把它们存进本库的文件表，页面上
引用 `/images/<id>`。这样演练环境没有外网也能出图，也不会因为图床挂掉变成一块灰。
图归一条「样例图片」记录所有，那条记录是撤回状态——它只当图的挂靠，不进汇报列表。
"""
import argparse
import hashlib
import json
import os
import pathlib
import sys

from oams import descriptor as descriptor_rules
from oams import files as evidence_files
from oams.db import connection

# 图注只写「示例图片（一）」。照片来自公开图床，把它标成某个款号等于说这张照片就是
# 那款货——第一次看的人会当真。款号留在业务自己的页面里，样例页一个字都不印。
PICTURES = [
    ("示例图片（一）", "selection-1.jpg"),
    ("示例图片（二）", "selection-2.jpg"),
    ("示例图片（三）", "selection-3.jpg"),
]
IMAGE_DIR = pathlib.Path(__file__).resolve().parents[1] / "data" / "sample-images"
SLUG = "ops-selection-images"
CARRIER = "示例图片"


def build_descriptor(org_code: str, position_code: str, pictures) -> dict:
    return {
        "schema_version": "0.2",
        "interface_id": SLUG,
        "org_unit_code": org_code,
        "position_codes": [position_code],
        "capabilities": ["entries:write", "entries:read:dept"],
        "status_map": {"计划中": "planned", "进行中": "in_progress",
                       "被卡住": "blocked", "已完成": "done"},
        "meta": {"review": {"status": "draft"}, "version": 3,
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
            {"key": "evidence_ref", "type": "text", "label": "依据",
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
                     for index, (title, url) in enumerate(pictures, start=1)
                 ]},
            ]},
        ],
    }


def carrier_entry(conn, interface_id, org_unit_id, author_id):
    """图要挂在一条记录上（文件表的外键）。这条记录就叫「示例图片」，
    三张图挂在它下面；重复跑复用同一条，不会越攒越多。"""
    row = conn.execute(
        """SELECT entry_id FROM oams.interface_entries
            WHERE interface_id = %s AND title = %s
            ORDER BY reported_at LIMIT 1""",
        (interface_id, CARRIER)).fetchone()
    if row is not None:
        return row["entry_id"]
    return conn.execute(
        """INSERT INTO oams.interface_entries
               (interface_id, title, status, note, reported_by, submitted_via,
                status_entry, entry_mode)
           VALUES (%s, %s, 'planned', %s, %s, 'agent', 'active', 'live')
           RETURNING entry_id""",
        (interface_id, CARRIER, "本页三张图存在这条记录上。", author_id)).fetchone()["entry_id"]


def store_pictures(conn, interface_id, org_unit_id, author_id):
    """把三张图存进本库；同样的字节已经在了就复用，重复跑不会堆垃圾。"""
    entry_id = carrier_entry(conn, interface_id, org_unit_id, author_id)
    stored = []
    for caption, name in PICTURES:
        path = IMAGE_DIR / name
        if not path.exists():
            raise SystemExit(f"缺图：{path}")
        data = path.read_bytes()
        digest = hashlib.sha256(data).hexdigest()
        row = conn.execute(
            """SELECT file_id FROM oams.entry_files
                WHERE interface_id = %s AND sha256 = %s AND status_entry = 'active'
                LIMIT 1""", (interface_id, digest)).fetchone()
        if row is None:
            row = evidence_files.save(
                conn, entry_id=entry_id, interface_id=interface_id,
                org_unit_id=org_unit_id, member_id=author_id,
                filename=name, data=data, uploaded_via="agent")
        stored.append((caption, evidence_files.image_url(row["file_id"])))
    return stored


def main() -> int:
    parser = argparse.ArgumentParser(description="装一张图片块样例页")
    parser.add_argument("--org-code", default="OPS", help="页挂在哪个部门（默认 OPS）")
    parser.add_argument("--position-code", default="OPS_LEAD", help="建页岗位的代号")
    args = parser.parse_args()
    if not os.environ.get("OAMS_DATABASE_URL"):
        print("先给 OAMS_DATABASE_URL：脚本按它认库，没给就不写。", file=sys.stderr)
        return 2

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
                   VALUES (%s, %s, '26C 秋选品会 · 图片样例', 'active', 'department', '0.2',
                           '{}'::jsonb, 1, %s, %s)
                   RETURNING interface_id""",
                (unit["org_unit_id"], SLUG, author["member_id"],
                 author["member_id"])).fetchone()
            interface_id = row["interface_id"]
            print("已建页：", interface_id)
        else:
            interface_id = existing["interface_id"]
            print("已就绪：", interface_id)

        pictures = store_pictures(conn, interface_id, unit["org_unit_id"],
                                 author["member_id"])
        descriptor = build_descriptor(args.org_code, args.position_code, pictures)
        problems = descriptor_rules.validate_descriptor(descriptor)
        if problems:
            print("描述符不合法，页没更新：",
                  json.dumps(problems, ensure_ascii=False, indent=2))
            return 1
        conn.execute(
            """UPDATE oams.interfaces
                  SET descriptor = %s::jsonb, updated_at = now()
                WHERE interface_id = %s""",
            (json.dumps(descriptor, ensure_ascii=False), interface_id))
        for caption, url in pictures:
            print(f"  {caption} -> {url}")
        print(f"打开：/departments/{unit['org_unit_id']}/{interface_id}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
