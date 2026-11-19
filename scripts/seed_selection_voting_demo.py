"""灌一场真实的选品会到库里，作为「一场活动」骨架的验收样例。

数据来自 `data/selection-voting-demo.json`（18 款，取自真实工程的设计开发表缓存，
图片签名 URL 已剔除）。这个脚本只做一件事：把文件里的东西按框架的域函数写进库——
不绕过权限：建活动、加项、拉人，走的都是 `oams.activity` 里同一套判据。

    OAMS_DATABASE_URL=... python scripts/seed_selection_voting_demo.py            # 只打印要写什么
    OAMS_DATABASE_URL=... python scripts/seed_selection_voting_demo.py --apply    # 真写

幂等：同部门下已有同名活动就跳过，重复跑不会造出第二场。
"""

from __future__ import annotations

import argparse
import json
import os
import sys
from pathlib import Path

import psycopg
from psycopg.rows import dict_row

REPO = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO / "app"))

from oams import activity  # noqa: E402

SPEC = REPO / "data" / "selection-voting-demo.json"


def _member(conn, employee_code: str):
    row = conn.execute(
        "SELECT member_id, display_name FROM oams.workforce_members WHERE employee_code = %s",
        (employee_code,),
    ).fetchone()
    if row is None:
        raise SystemExit(f"没有这个成员：{employee_code}")
    return row


def _org_unit(conn, code: str):
    row = conn.execute(
        "SELECT org_unit_id, name FROM oams.org_units WHERE org_code = %s", (code,)
    ).fetchone()
    if row is None:
        raise SystemExit(f"没有这个部门：{code}")
    return row


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--apply", action="store_true", help="真写；不加只打印")
    parser.add_argument("--org-code", default="IT")
    parser.add_argument("--host", default="ADMIN001", help="主持人账号")
    parser.add_argument("--voters", default="ADMIN001,FIN001,GA001")
    parser.add_argument("--spec", default=str(SPEC))
    args = parser.parse_args()

    url = os.environ.get("OAMS_DATABASE_URL")
    if not url:
        raise SystemExit("要设 OAMS_DATABASE_URL")

    spec = json.loads(Path(args.spec).read_text())
    title = spec["activity"]["title"]
    options = spec["activity"]["options"]
    items = spec["items"]

    with psycopg.connect(url, row_factory=dict_row) as conn:
        unit = _org_unit(conn, args.org_code)
        host = _member(conn, args.host)
        voters = [_member(conn, code.strip()) for code in args.voters.split(",") if code.strip()]

        exists = conn.execute(
            "SELECT activity_id FROM oams.activities WHERE org_unit_id = %s AND title = %s",
            (unit["org_unit_id"], title),
        ).fetchone()
        if exists:
            print(f"已存在同名活动（{exists['activity_id']}），跳过。")
            return 0

        print(f"部门：{unit['name']}（{args.org_code}）")
        print(f"活动：{title}　档位：{' / '.join(options)}")
        print(f"主持：{host['display_name']}　参与人：{'、'.join(v['display_name'] for v in voters)}")
        print(f"项目：{len(items)} 个")
        for item in items[:3]:
            print(f"  {item['position']}. {item['title']}　{item['subtitle']}")
        if len(items) > 3:
            print(f"  …… 其余 {len(items) - 3} 个")

        if not args.apply:
            print("\n（没写。加 --apply 才真写。）")
            return 0

        created = activity.create_activity(
            conn,
            actor_id=host["member_id"],
            org_unit_id=unit["org_unit_id"],
            title=title,
            options=options,
            participant_ids=[v["member_id"] for v in voters],
        )
        activity_id = created["activity_id"]
        for item in items:
            activity.add_item(
                conn,
                activity_id,
                actor_id=host["member_id"],
                title=item["title"],
                subtitle=item.get("subtitle"),
                payload=item.get("payload") or {},
            )
        conn.commit()
        print(f"\n写好：activity_id = {activity_id}（草稿，未开播）")
        print(f"投票屏：/activities/{activity_id}")
        return 0


if __name__ == "__main__":
    raise SystemExit(main())
