"""给「IT 部报修工单」这一页补上只读列表与记录详情，并灌一批真报修单。

为什么要有这一页：只读列表（`record_list`）与记录详情（`record_detail`）两块
只有在真页面上、真数据前才看得出「从登记表变成能用的页面」成不成立。IT 报修
工单是业内已经定型的标准场景（老大 2026-11-02 定的试点口径），所以拿它当样例。

幂等：重复跑只更新描述符里的这两块与这 11 条样例单，不会重复插。

    OAMS_DATABASE_URL='postgresql://…:55460/oams' python scripts/load_repair_list_sample.py
"""
import json
import os
import sys

import psycopg
from psycopg.rows import dict_row

SLUG = "it-repair-tickets"
# (工单号, 故障事项, 状态标准值, 完成度, 卡在哪, 说明, 上报代码, 日期偏移小时)
TICKETS = [
    ("IT-2026-1112-01", "四楼打印机卡纸且报缺粉", "in_progress", 40, "",
     "已换粉盒，卡纸还在查走纸轮", "ADMIN001", 168),
    ("IT-2026-1113-01", "陈工笔记本开机黑屏", "blocked", 20, "主板疑似虚焊，等厂商检测",
     "已送外修，等厂商回话", "IT001", 144),
    ("IT-2026-1113-02", "会议室投屏笔记本连不上", "planned", 0, "",
     "先自查，等分配", "IT002", 140),
    ("IT-2026-1114-01", "财务室扫描仪驱动失效", "done", 100, "",
     "重装驱动后扫描正常", "ADMIN001", 120),
    ("IT-2026-1114-02", "门禁读卡器偶发不识别", "in_progress", 60, "",
     "已换读卡模块，观察中", "ADMIN001", 116),
    ("IT-2026-1115-01", "VPN 连不上公司内网", "done", 100, "",
     "账号被锁，解锁后正常", "IT001", 96),
    ("IT-2026-1116-01", "二楼无线网时断时续", "in_progress", 55, "",
     "加了一台 AP，等观察一周", "ADMIN001", 72),
    ("IT-2026-1117-01", "考勤机时间不准", "done", 100, "",
     "校时后正常", "ADMIN001", 48),
    ("IT-2026-1118-01", "投影仪灯泡亮度衰减明显", "blocked", 30, "灯泡缺货，等采购",
     "已提采购申请", "ADMIN001", 24),
    ("IT-2026-1118-02", "邮箱收不到外部邮件", "planned", 0, "",
     "等分配", "IT001", 20),
    ("IT-2026-1119-01", "五楼会议室话筒有杂音", "planned", 0, "",
     "等分配", "ADMIN001", 4),
]
# 部门词表（页面 descriptor 的 status_map）里「被卡住」不在其中：blocked 这一态页面给了
# 两个说法（等厂商 / 等配件），所以按工单号指定，别拿一个通用词凑——凑出来的词筛不出来、
# 状态胶囊也认不出。
STATUS_WORDS = {"planned": "待接单", "in_progress": "处理中", "done": "已完成"}
BLOCKED_WORDS = {"IT-2026-1113-01": "等厂商", "IT-2026-1118-01": "等配件"}


def main() -> int:
    url = os.environ.get("OAMS_DATABASE_URL")
    if not url:
        print("缺少 OAMS_DATABASE_URL", file=sys.stderr)
        return 2
    with psycopg.connect(url, row_factory=dict_row) as conn:
        page = conn.execute(
            """SELECT i.interface_id, i.descriptor, o.org_code
               FROM oams.interfaces i JOIN oams.org_units o ON o.org_unit_id = i.org_unit_id
               WHERE i.slug = %s AND i.status = 'active'""", (SLUG,)).fetchone()
        if page is None:
            print(f"没有找到 {SLUG} 的生效版", file=sys.stderr)
            return 2
        if page["org_code"] != "IT":
            print(f"目标页的部门是 {page['org_code']}，不是 IT，停手", file=sys.stderr)
            return 2
        interface_id = page["interface_id"]
        print("目标页:", interface_id, "org=", page["org_code"])

        descriptor = page["descriptor"]
        if isinstance(descriptor, str):
            descriptor = json.loads(descriptor)
        modules = [m for m in descriptor.get("modules") or []
                   if isinstance(m, dict) and m.get("type") not in ("record_list", "record_detail")]
        # 这两块排到最后：登记表单在上（这一页是来提报的），清单和详情接在下面。
        # 缺 order 会被当成 0 排到最前——`render._sorted_modules` 按 order 升序排。
        last = max([m.get("order") or 0 for m in modules] or [0])
        modules.append({
            "type": "record_list",
            "order": last + 1,
            "params": {"fields": ["ticket_no", "fault", "status"],
                       "sort": "reported_at_desc", "page_size": 10,
                       "show_mine": False, "title": "最近的报修单"},
        })
        modules.append({
            "type": "record_detail",
            "order": last + 2,
            "params": {"fields": [], "title": "这张报修单"},
        })
        descriptor["modules"] = modules
        conn.execute("UPDATE oams.interfaces SET descriptor = %s WHERE interface_id = %s",
                     (json.dumps(descriptor, ensure_ascii=False), interface_id))
        print("描述符已补上 record_list / record_detail")

        members = {row["employee_code"]: row["member_id"] for row in conn.execute(
            "SELECT member_id, employee_code FROM oams.workforce_members").fetchall()}
        inserted = 0
        for index, (ticket_no, fault, status, progress, blocker, note, code, hours) in enumerate(TICKETS):
            exists = conn.execute(
                """SELECT entry_id FROM oams.interface_entries
                   WHERE interface_id = %s AND extra->>'ticket_no' = %s""",
                (interface_id, ticket_no)).fetchone()
            if exists is not None:
                continue
            word = BLOCKED_WORDS.get(ticket_no) if status == "blocked" else STATUS_WORDS[status]
            extra = {"ticket_no": ticket_no, "status": word}
            conn.execute(
                """INSERT INTO oams.interface_entries
                   (interface_id, title, status, progress_value, blocked_reason,
                    note, evidence, extra, reported_by, reported_at,
                    status_entry, entry_mode)
                   VALUES (%s, %s, %s, %s, %s, %s, %s, %s, %s,
                           now() - make_interval(hours => %s), 'active', 'live')""",
                (interface_id, fault, status, progress, blocker or None, note,
                 f"ITSM-{ticket_no}", json.dumps(extra, ensure_ascii=False),
                 members[code], hours))
            inserted += 1
        conn.commit()
        total = conn.execute(
            """SELECT count(*) AS n FROM oams.interface_entries
               WHERE interface_id = %s AND status_entry = 'active' AND entry_mode = 'live'""",
            (interface_id,)).fetchone()["n"]
        print(f"新插入 {inserted} 条，这一页现在共 {total} 条")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
