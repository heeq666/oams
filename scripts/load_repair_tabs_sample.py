"""把「IT 部报修工单」这一页排成三页：报修清单 / 工单登记 / 工单凭据。

为什么要有这一页：多页容器（`tabs`）要证明自己能把「一页塞满表单」变成「一页
一个小系统」——进来先看清单，要填单再点第二页，凭据单独一页。IT 报修工单是
业内已经定型的标准场景（老大 2026-11-02 定的试点口径），所以拿它当样例。

只重排模块，不动字段、不灌数据（那批单由 `load_repair_list_sample.py` 负责）。

幂等：重复跑只会把模块树重新组一次，结构不变。

    OAMS_DATABASE_URL='postgresql://…:55460/oams' python scripts/load_repair_tabs_sample.py
"""
import json
import os
import sys

import psycopg
from psycopg.rows import dict_row

SLUG = "it-repair-tickets"
LABELS = ["报修清单", "工单登记", "工单凭据"]
KEYS = ["list", "new", "proof"]
TABS_KEY = "repair_tabs"


def _node(nodes: list, mtype: str) -> dict | None:
    for node in nodes:
        if isinstance(node, dict) and node.get("type") == mtype:
            return node
    return None


def _flatten(modules: list) -> list:
    """已经是三页结构就先摊平，避免重跑把 tabs 套 tabs。"""
    for node in modules:
        if isinstance(node, dict) and node.get("type") == "tabs" and node.get("key") == TABS_KEY:
            flat = []
            for child in node.get("children") or []:
                if not isinstance(child, dict):
                    continue
                if child.get("type") == "columns" and child.get("key") == "list_page":
                    flat.extend(child.get("children") or [])
                else:
                    flat.append(child)
            return flat
    return modules


def build(modules: list) -> list:
    flat = _flatten(modules)
    kpi = _node(flat, "metric_grid")
    cols = _node(flat, "columns")
    proof = _node(flat, "card")
    listed = _node(flat, "record_list")
    detail = _node(flat, "record_detail")
    # 少一块就不猜：宁可整页不改，也不把页面改残。
    missing = [
        name
        for name, node in (
            ("指标卡", kpi),
            ("双列块", cols),
            ("凭据卡", proof),
            ("记录列表", listed),
            ("记录详情", detail),
        )
        if node is None
    ]
    if missing:
        raise SystemExit(f"这一页缺少 {'、'.join(missing)}，先跑 load_repair_list_sample.py")

    for order, node in enumerate((kpi, listed, detail), start=1):
        node["order"] = order
    # 放进容器里就必须有 key（校验按容器 children 逐节点要）：原页面上它们是顶层
    # 叶子、没写 key，重排到子页里要补上。
    listed.setdefault("key", "ticket_list")
    detail.setdefault("key", "ticket_detail")
    cols["order"] = 1
    proof["order"] = 1

    first = {
        "key": "list_page",
        "type": "columns",
        "order": 1,
        "params": {"gap": "md", "columns": 1},
        "children": [kpi, listed, detail],
    }
    return [{
        "key": TABS_KEY,
        "type": "tabs",
        "order": 1,
        "module_version": "^1.0",
        "params": {"labels": LABELS, "keys": KEYS},
        "children": [first, cols, proof],
    }]


def main() -> int:
    url = os.environ.get("OAMS_DATABASE_URL")
    if not url:
        print("缺少 OAMS_DATABASE_URL", file=sys.stderr)
        return 2
    with psycopg.connect(url, row_factory=dict_row) as conn:
        page = conn.execute(
            """SELECT i.interface_id, i.descriptor, o.org_code
               FROM oams.interfaces i JOIN oams.org_units o ON o.org_unit_id = i.org_unit_id
               WHERE i.slug = %s AND i.status = 'active'""",
            (SLUG,),
        ).fetchone()
        if page is None:
            print(f"没有找到 {SLUG} 的生效版", file=sys.stderr)
            return 2
        if page["org_code"] != "IT":
            print(f"页面不属于 IT 部，实际 {page['org_code']}", file=sys.stderr)
            return 2

        descriptor = page["descriptor"]
        descriptor["modules"] = build(descriptor.get("modules") or [])
        conn.execute(
            "UPDATE oams.interfaces SET descriptor = %s WHERE interface_id = %s",
            (json.dumps(descriptor, ensure_ascii=False), page["interface_id"]),
        )
        conn.commit()
    print(f"已排成三页：{' / '.join(LABELS)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
