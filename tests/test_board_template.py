"""看板（board）模板：一列一个状态，整张卡是一个链接。

数据形状由后端定（board_state()），这里只钉模板自己的画法：列按顺序出、空列也出、
卡片上最多两行字段、整卡是 <a> 且卡里没有表单与脚本、截断时才在页尾补一句。
"""

from __future__ import annotations

import oams.api  # noqa: F401  (先导 api：web 与 api 互相 import，单独 import web 会成环)
from oams import web


def _card(entry_id: str, title: str, values: dict, href: str = "/departments/GA/page?record=x") -> dict:
    return {
        "entry_id": entry_id,
        "href": href,
        "title": title,
        "reported_at": "11-20 19:45",
        "values": values,
    }


def _state(*, truncated: bool = False) -> dict:
    return {
        "columns": [
            {"key": "todo", "label": "待接单", "count": 2,
             "cards": [_card("e1", "打印机卡纸", {"priority": "高", "owner": "张三", "amount": "¥120"}),
                       _card("e2", "门禁失效", {"priority": "中"})]},
            {"key": "doing", "label": "处理中", "count": 0, "cards": []},
        ],
        "fields": [{"key": "priority", "label": "优先级"},
                   {"key": "owner", "label": "负责人"},
                   {"key": "amount", "label": "金额"}],
        "shown": 2,
        "total": 260 if truncated else 2,
        "truncated": truncated,
        "limit": 200,
    }


def _render(state=None, params: dict | None = None) -> str:
    template = web.TEMPLATES.get_template("modules/board.html")
    return template.render(
        module={"key": "board", "type": "board", "params": params or {}},
        params_of=lambda m: m.get("params") or {},
        board_state=lambda: state,
    )


def test_columns_follow_the_declared_order_and_empty_ones_are_kept():
    html = _render(_state())

    assert html.index("待接单") < html.index("处理中")
    assert 'data-state="doing"' in html
    # 空列也出，写一句「没有」，数量是 0
    assert ">0<" in html
    assert '<p class="wh-board-empty">没有</p>' in html


def test_a_card_is_one_link_with_no_form_inside():
    html = _render(_state())

    assert 'class="wh-board-card" href="/departments/GA/page?record=x"' in html
    assert "<form" not in html
    assert "<button" not in html
    assert "<input" not in html


def test_a_card_shows_at_most_two_named_fields():
    html = _render(_state())

    assert "优先级" in html and ">高<" in html
    assert "负责人" in html and ">张三<" in html
    assert "金额" not in html          # 作者点名的第三个字段不往卡上堆
    assert "11-20 19:45" in html


def test_values_are_not_invented_for_fields_a_card_does_not_have():
    html = _render(_state())

    # 只有优先级那条卡：负责人、金额都不该冒出来一个空壳
    assert html.count(">负责人<") == 1
    assert html.count(">金额<") == 0


def test_the_truncation_note_only_appears_when_truncated():
    assert "仅列出最近 200 条" not in _render(_state())
    note = _render(_state(truncated=True))
    assert "共 260 条，仅列出最近 200 条。" in note


def test_without_any_data_it_still_draws_the_block_with_a_plain_sentence():
    """整块不画会让人以为页面坏了；没有数据时给一句话，与其它列表类模块一致。"""
    html = _render(None)

    assert 'data-type="board"' in html
    assert '<p class="wh-empty">还没有记录。</p>' in html
    assert "wh-board-cols" not in html


def test_the_module_title_is_optional():
    assert "<h4" not in _render(_state())
    assert '<h4 class="wh-module-title">故障看板</h4>' in _render(_state(), {"title": "故障看板"})
