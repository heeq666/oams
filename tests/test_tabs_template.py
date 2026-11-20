"""多页容器（tabs）的切换条：整页链接、当前页高亮、一个子页一块面板。

「哪一页」由后端定（?tab=<key>，只渲当前页），这里钉模板自己的形状：当前页那枚是
静态文字并带 aria-current，其余是带地址的链接；没有 radio、没有脚本、没有空 href。
"""

from __future__ import annotations

import types

import oams.api  # noqa: F401  (先导 api：web 与 api 互相 import，单独 import web 会成环)
from oams import render

from test_render_modules import AGGREGATES, VALUES, page

PATH = "/interfaces/b2f3a1c0"


def _note(key: str, text: str) -> dict:
    return {"key": key, "type": "note_block", "params": {"text": text}}


def _two_pages() -> dict:
    return {"key": "pages", "type": "tabs",
            "params": {"labels": ["清单", "登记"], "keys": ["list", "fill"]},
            "children": [_note("note-a", "清单里的字"), _note("note-b", "登记里的字")]}


def _render(tree: dict, tab: str | None = None) -> str:
    request = None
    if tab is not None:
        request = types.SimpleNamespace(
            url=types.SimpleNamespace(path=PATH),
            query_params={"tab": tab},
        )
    return render.render_interface(page(tree), VALUES, AGGREGATES, request=request)


def test_the_other_pages_are_links_and_the_current_one_is_text():
    """切换是整页 GET：别的子页是链接（地址由后端拼好），当前这页点不动。"""
    html = _render(_two_pages(), tab="list")

    assert '<span class="wh-tab is-on" aria-current="page">清单</span>' in html
    assert f'href="{PATH}?tab=fill"' in html
    assert ">登记</a>" in html
    assert ">清单</a>" not in html          # 当前页不做成「点了没反应」的链接
    assert "<input" not in html             # 不再用 radio


def test_exactly_one_panel_and_one_current_marker():
    html = _render(_two_pages(), tab="fill")

    assert html.count('class="wh-tabpanel"') == 1
    assert html.count('aria-current="page"') == 1
    assert 'aria-current="false"' not in html
    assert "登记里的字" in html
    assert "清单里的字" not in html


def test_without_a_request_every_chip_is_plain_text():
    """预览 / 只读视角没有整页请求：不画空 href，切换条退化成纯文字。"""
    html = _render(_two_pages())

    assert 'href=""' not in html
    assert '<a class="wh-tab"' not in html
    chips = html.count('class="wh-tab"') + html.count('class="wh-tab is-on"')
    assert chips == 2
    assert "清单里的字" in html


def test_a_single_page_needs_no_switch_bar():
    tree = {"key": "pages", "type": "tabs", "params": {"labels": ["清单"]},
            "children": [_note("note-a", "唯一一页的字")]}
    html = _render(tree)

    assert "唯一一页的字" in html
    assert 'data-type="tabs"' in html
    assert "wh-tabbar" not in html
    assert 'class="wh-tab"' not in html


def test_the_strip_lists_every_page_in_declaration_order():
    html = _render(_two_pages(), tab="list")
    order = [html.index(">清单<"), html.index(">登记<")]
    assert order == sorted(order)
