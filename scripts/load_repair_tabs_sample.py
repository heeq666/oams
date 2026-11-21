"""把「IT 部报修工单」这一页排成两页：报修清单 / 工单登记。

为什么要有这一页：多页容器（`tabs`）要证明自己能把「一页塞满表单」变成「一页
一个小系统」——进来先看清单，要填单再点第二页。IT 报修工单是业内已经定型的
标准场景（老大 2026-11-02 定的试点口径），所以拿它当样例。

2026-11-20 从三页收回两页：原来第三页「工单凭据」装的是证据区（`evidence_gallery`），
而它按框架口径是「录入型模块」（贴凭证本身有产物），于是切到那一页时外壳照样
画一整张填单表单——「来看凭据」变成「又来填单」。凭据本来就跟填单是一件事
（贴给哪条单），所以并回去，样例只留老大要的那两页。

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
LABELS = ["报修清单", "工单登记", "报修看板"]
KEYS = ["list", "new", "board"]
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
                if child.get("type") == "columns" and child.get("key") in ("list_page", "new_page"):
                    flat.extend(child.get("children") or [])
                else:
                    flat.append(child)
            return flat
    return modules


# 页面自己声明的动作：行上按当前状态出按钮（待接单只出「接单」）。
# 只声明不落在 blocked 两态上的动作——落 blocked 要填原因，这一版还没有备注框。
SAMPLE_ACTIONS = [
    {"key": "accept", "label": "接单", "from": ["待接单"], "to": "处理中"},
    {"key": "finish", "label": "完成", "from": ["处理中"], "to": "已完成"},
]


def _find(nodes: list, **match) -> dict | None:
    """深度优先找一个节点：按 type / key 命中。"""
    for node in nodes:
        if not isinstance(node, dict):
            continue
        if all(node.get(k) == v for k, v in match.items()):
            return node
        hit = _find(node.get("children") or [], **match)
        if hit is not None:
            return hit
    return None


def _detach(nodes: list, target: dict) -> bool:
    """把 target 从树上摘下来（就地改），摘到返回 True。"""
    for index, node in enumerate(nodes):
        if node is target:
            nodes.pop(index)
            return True
        if isinstance(node, dict) and _detach(node.get("children") or [], target):
            return True
    return False


def build(modules: list) -> list:
    """把这一页重排成两页；已经是两页就原样收敛（幂等）。

    规则的根子：`tabs` 的每一页只能是**一个**节点，而分栏（columns）与卡片（card）
    都算层，容器最多两层（`LAYOUT_TOO_DEEP`）——所以「工单登记」那两列原样进
    第二页（`tabs > columns > card` 刚好），证据区（录入层、不是容器，不计层）挂回
    「工单登记」那张卡里，动态流（展示层）并到第一页清单下面。
    """
    tabs = _find(modules, type="tabs", key=TABS_KEY)
    if tabs is not None:
        kids = tabs.get("children") or []
        first = kids[0] if kids else None
        main = kids[1] if len(kids) > 1 else None
    else:  # 还没排过：从原页面的顶层模块起步
        first = _node(modules, "columns")
        main = _node(modules, "columns")
    missing = [name for name, node in (("第一页", first), ("双列块", main)) if node is None]
    if missing:
        raise SystemExit(f"这一页缺少 {'、'.join(missing)}，先跑 load_repair_list_sample.py")

    kpi = _find([first], type="metric_grid")
    listed = _find([first], type="record_list")
    detail = _find([first], type="record_detail")
    rhythm = _find([main], type="card", key="rhythm")
    evidence = _find(modules, type="evidence_gallery")
    feed = _find(modules, type="activity_feed")
    missing = [
        name
        for name, node in (
            ("指标卡", kpi), ("记录列表", listed), ("记录详情", detail),
            ("流转卡", rhythm),
            ("凭据区", evidence), ("动态流", feed),
        )
        if node is None
    ]
    if missing:
        raise SystemExit(f"这一页缺少 {'、'.join(missing)}，先跑 load_repair_list_sample.py")

    for order, node in enumerate((kpi, listed, detail, feed), start=1):
        node["order"] = order
    # 放进容器里就必须有 key（校验按容器 children 逐节点要）：原页面上它们是顶层
    # 叶子、没写 key，重排到子页里要补上。
    listed.setdefault("key", "ticket_list")
    # 清单上方那一行：按状态筛、能搜标题。
    listed.setdefault("params", {})
    listed["params"]["filter"] = ["status"]
    listed["params"]["search"] = True
    # 少了这一条，数据层不会算每行能做什么动作，按钮一个都不出（不是模板的问题）。
    listed["params"]["action"] = True
    detail.setdefault("key", "ticket_detail")
    rhythm.setdefault("key", "rhythm")

    # 证据区单独一块进「工单登记」页：贴凭证跟填单是同一件事，而它不计层
    # （录入层不是容器），可以直接当分栏的子项。
    _detach(modules, evidence)
    _detach(modules, feed)
    # 页面上已经有外壳那张整表单，录入块再各自把同一个字段（故障事项）画一遍，
    # 一页会出现三份同样的「故障事项」。证据区只留它自己独有的那两项。
    evidence["source_fields"] = ["shot_url", "note"]

    notice = {
        "key": "stale_notice",
        "type": "notice_rule",
        "order": 0,
        "params": {
            "age_hours": 24,
            "status_in": ["待接单"],
            "text": "{count} 张单超过 24 小时还没人接",
            "tone": "warn",
        },
    }
    first_page = {
        "key": "list_page",
        "type": "columns",
        "order": 1,
        "params": {"gap": "md", "columns": 1},
        "children": [notice, kpi, listed, detail, feed],
    }
    evidence["order"] = 1
    second_page = {
        "key": "new_page",
        "type": "columns",
        "order": 1,
        "params": {"gap": "md", "columns": 2},
        "children": [evidence, rhythm],
    }
    board_page = {
        "key": "board_page",
        "type": "columns",
        "order": 1,
        "params": {"gap": "md", "columns": 1},
        "children": [{
            "key": "status_board",
            "type": "board",
            "order": 1,
            "params": {"group_by": "status"},
        }],
    }
    return [{
        "key": TABS_KEY,
        "type": "tabs",
        "order": 1,
        "module_version": "^1.0",
        "params": {"labels": LABELS, "keys": KEYS},
        "children": [first_page, second_page, board_page],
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
        descriptor["actions"] = SAMPLE_ACTIONS
        conn.execute(
            "UPDATE oams.interfaces SET descriptor = %s WHERE interface_id = %s",
            (json.dumps(descriptor, ensure_ascii=False), page["interface_id"]),
        )
        conn.commit()
    print(f"已排成三页：{' / '.join(LABELS)}；动作 {len(SAMPLE_ACTIONS)} 个")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
