"""条件提醒（`notice_rule`）的模板（2026-11-21）。

只钉渲染侧的口径：条件不满足（`notice_state()` 返回 None）时整块不画；有数据时画一条，
展开用原生 details/summary（没有脚本、没有「关闭」）；列表最多 3 条；tone 只认
warn/info，写错按 info；没有可点的条目时不画「看这几条」。
"""
from __future__ import annotations

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "app"))

import oams.api  # noqa: F401  —— 先装配好路由
import oams.render as render_mod  # noqa: E402
from oams import web  # noqa: E402


def render(state, *, tone=None, title=None):
    params = {}
    if tone is not None:
        params["tone"] = tone
    if title is not None:
        params["title"] = title
    template = web.TEMPLATES.get_template("modules/notice_rule.html")
    return str(
        template.render(
            module={"type": "notice_rule", "key": "n1", "params": params},
            spec={},
            values={},
            aggregates={},
            mode="edit",
            # 用真的 params_of：它会把注册表默认值（tone 默认 warn）并进来，
             # 用例看到的参数与真页面一致。
            params_of=render_mod.params_of,
            notice_state=lambda module=None: state,
        )
    )


ITEMS = [
    {"title": "每周例会纪要", "href": "/departments/D1/p1?record=r1"},
    {"title": "本月办公用品领用", "href": "/departments/D1/p2?record=r2"},
    {"title": "访客来访登记", "href": "/departments/D1/p3?record=r3"},
]


def test_no_state_draws_nothing_at_all():
    assert render(None).strip() == ""


def test_one_bar_with_a_summary_and_links():
    html = render({"count": 3, "text": "有 3 条今天该处理。", "items": ITEMS})
    assert 'data-type="notice_rule"' in html
    assert "<details" in html and "<summary" in html
    assert "有 3 条今天该处理。" in html
    assert "看这几条" in html
    assert html.count('class="wh-notice-item"') == 3
    assert "/departments/D1/p2?record=r2" in html
    # 没有脚本、没有关闭按钮
    assert "<script" not in html
    assert "关闭" not in html


def test_at_most_three_items_are_listed():
    many = ITEMS + [{"title": "第四条", "href": "/x"}]
    html = render({"count": 4, "text": "有 4 条。", "items": many})
    assert html.count('class="wh-notice-item"') == 3
    assert "第四条" not in html


def test_tone_follows_the_registry_default_and_only_known_values_are_taken():
    # 不写 tone：注册表默认 warn（暖底），用例走真的 params_of 合并。
    default = render({"count": 1, "text": "一。", "items": ITEMS[:1]})
    assert "is-warn" in default
    info = render({"count": 1, "text": "一。", "items": ITEMS[:1]}, tone="info")
    assert "is-info" in info
    assert "is-warn" not in info
    # 写错的值校验器会拦；模板自己兜底按 info，不把未知值当类名输出。
    bogus = render({"count": 1, "text": "一。", "items": ITEMS[:1]}, tone="danger")
    assert "is-info" in bogus
    assert "is-danger" not in bogus


def test_without_items_there_is_nothing_to_expand():
    html = render({"count": 1, "text": "有 1 条待办。", "items": []})
    assert "有 1 条待办。" in html
    assert "<details" not in html
    assert "看这几条" not in html
    assert 'data-type="notice_rule"' in html
