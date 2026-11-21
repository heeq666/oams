"""嵌入页的顶栏同色（page_tint / page_tint_ink）。

作者给一页声明底色，顶栏就换成那个颜色、铺满一条，跟下面的内容连成一块。
两个值都由后端给：`page_tint` 是实际色值（白 / 浅灰 / 深色三档，或作者自己填的
色值），`page_tint_ink` 是配这个底色该用的字色——模板只消费，不判断深浅。

没有 page_tint 的页必须一点不变（透明胶囊 + 玻璃层），所以这里同时钉住
「有变量时怎么画」与「没变量时不碰」。
"""

from __future__ import annotations

import re
from pathlib import Path

import pytest

BASE = Path(__file__).resolve().parents[1] / "app" / "oams" / "templates" / "base.html"


@pytest.fixture(scope="module")
def source() -> str:
    return BASE.read_text(encoding="utf-8")


def _rule(source: str, selector: str) -> str:
    """取出第一条正文里声明的规则块（跳过注释里的同名字样）。"""
    text = re.sub(r"/\*.*?\*/", "", source, flags=re.S)
    pattern = re.compile(
        r"(?:^|\n)\s*" + re.escape(selector) + r"\s*\{([^}]*)\}", re.S
    )
    match = pattern.search(text)
    assert match is not None, f"没有找到规则 {selector}"
    return match.group(1)


def test_the_body_carries_the_page_colour_and_nothing_else_needs_judging(source):
    body = re.search(r"<body class=\"[^\"]*\"[^>]*>", source, re.S)
    assert body is not None
    tag = body.group(0)
    assert "has-page-tint" in tag and "{% if page_tint %}" in tag
    assert "--page-tint: {{ page_tint }}" in tag
    assert "--page-tint-ink" in tag and "page_tint_ink" in tag
    # 字色缺省时回落到外壳的墨色令牌，不写字面色值。
    assert "var(--ink)" in tag


def test_the_tinted_topbar_becomes_one_full_width_band(source):
    rule = _rule(source, "body.has-page-tint header.topbar")
    assert "top: 0" in rule
    assert "height: 60px" in rule
    assert "border-radius: 0" in rule
    assert "background: var(--page-tint)" in rule
    assert "transform: none" in rule


def test_the_hairline_and_the_nav_capsule_follow_the_ink(source):
    rule = _rule(source, "body.has-page-tint header.topbar")
    # 下沿那道线用字色降透明度画，深底不会露白线。
    assert "box-shadow: inset 0 -1px 0 color-mix(in srgb, var(--page-tint-ink) 12%, transparent)" in rule

    nav = _rule(source, "body.has-page-tint header.topbar .bar-nav")
    assert "var(--page-tint-ink)" in nav
    assert "rgba(255, 255, 255" not in nav

    links = _rule(source, "body.has-page-tint header.topbar a,\n  body.has-page-tint header.topbar .who,\n  body.has-page-tint header.topbar .bar-nav a")
    assert "color: var(--page-tint-ink)" in links


def test_dark_tint_inverts_the_brand_mark(source):
    body = _rule(source, "body.has-page-tint-light-ink header.topbar .brand img")
    assert "filter: invert(1)" in body
    assert "has-page-tint-light-ink" in source
    assert "'#ffffff', '#fafafa'" in source


def test_the_glass_layer_is_dropped_only_where_the_band_is_solid(source):
    rule = _rule(source, "body.has-page-tint header.topbar .bar-glass")
    assert "display: none" in rule


def test_the_bare_content_area_takes_the_same_colour(source):
    rule = _rule(source, "body.has-page-tint .app-frame > main.is-bare")
    assert "background: var(--page-tint)" in rule
    body = _rule(source, "body.has-page-tint .app-frame > main.is-bare .wh-embed-body")
    assert "background: var(--page-tint)" in body
    # 骨架从底色与字色混出来，深底页面不会闪一块浅灰。
    skeleton = _rule(source, "body.has-page-tint .app-frame > main.is-bare .wh-embed-skeleton")
    assert "color-mix(in srgb, var(--page-tint-ink) 8%, var(--page-tint))" in skeleton


def test_without_the_variable_the_default_bar_is_untouched(source):
    # 默认那条胶囊规则一格里不许出现 page-tint：没有声明底色的页面保持原样。
    default = _rule(source, "header.topbar")
    assert "page-tint" not in default
    nav = _rule(source, "header.topbar .bar-nav")
    assert "rgba(255, 255, 255, .70)" in nav


def test_the_bare_skeleton_has_no_corner_of_its_own(source):
    """铺满页里内容区是方的；骨架留着 9 的行圆角会在左上角露出一块背后的颜色。"""
    rule = _rule(source, "main.is-bare .wh-embed-skeleton")
    assert "border-radius: 0" in rule
