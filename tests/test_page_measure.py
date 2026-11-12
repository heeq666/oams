"""版心与模块宽度：规则是活的，但三件事必须钉死。

2026-11-12 老大定：一个模块该多宽，由「它装了什么控件 + 它自己怎么排 + 这一页是
干什么用的」一起定。落地上只能这么分工——

* 页面声明版心（``<main class="page-fill|page-detail|page-board">``）：这页是让人一条
  一条往下写，还是让人一眼扫全局。
* 模块只声明自己最想占多宽（``--m-pref``）、最窄能缩到多少（``--m-min``）、最宽到
  多少（``--m-max``）；实际宽度由版心和这一排剩下的空间算出来。

所以这里钉的不是「某个模块写死多少像素」，而是：三档版心在不在、模块是不是弹性
排的、小东西有没有封顶、表格这类必须独占一行的有没有独占。
"""
from __future__ import annotations

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BASE_TEMPLATE = ROOT / "app" / "oams" / "templates" / "base.html"
MODULES_CSS = ROOT / "app" / "oams" / "static" / "oams-modules.css"
TEMPLATES = ROOT / "app" / "oams" / "templates"

COMMENT = re.compile(r"/\*.*?\*/", re.S)

#: 每个模块类型在顶层至少要落进一档宽度；漏一个就会被 f1 式的 100% 兜住，
#: 页面上多出一张通栏的、什么都没装的卡。
WIDE = (
    "table", "columns", "rows", "grid", "card", "tabs",
    "metric_grid", "flow_strip", "divider", "spacer",
)
SMALL = {"metric_input": "320px", "metric_card": "320px", "lookup_box": "480px"}


def _css(path: Path) -> str:
    return COMMENT.sub("", path.read_text(encoding="utf-8"))


def _declarations(css: str, selector: str) -> str:
    """取某个选择器的全部声明块（同一个选择器可能在不同段落各写一条）。"""
    pattern = re.compile(r"(?:^|\n)\s*([^{}\n][^{}]*?)\{([^{}]*)\}", re.S)
    found = [body for selectors, body in pattern.findall(css)
             if selector in [p.strip() for p in selectors.split(",")]]
    assert found, f"样式表里没有 {selector} 这一条"
    return "\n".join(found)


def _media_or_container_blocks(css: str) -> str:
    """把所有 @media / @container 的块体拼起来：这些是窄屏另一套，单独看。"""
    out = []
    for match in re.finditer(r"@(?:media|container)[^{]*\{", css):
        depth, i = 1, match.end()
        while i < len(css) and depth:
            if css[i] == "{":
                depth += 1
            elif css[i] == "}":
                depth -= 1
            i += 1
        out.append(css[match.end(): i - 1])
    return "\n".join(out)


def _top_level_css(css: str) -> str:
    """去掉注释和所有 @media / @container 块：宽屏那一套。"""
    flat = COMMENT.sub("", css)
    for match in reversed(list(re.finditer(r"@(?:media|container)[^{]*\{", css))):
        depth, i = 1, match.end()
        while i < len(css) and depth:
            if css[i] == "{":
                depth += 1
            elif css[i] == "}":
                depth -= 1
            i += 1
        flat = flat[: match.start()] + flat[i:]
    return flat


def test_the_shell_has_three_measures_and_a_hook_for_pages():
    base = BASE_TEMPLATE.read_text(encoding="utf-8")
    assert '{% block main_class %}' in base, "外壳得留一个给页面报版心的钩子"
    top = _top_level_css(base)
    main_rule = _declarations(top, ".app-frame > main")
    assert "var(--measure, none)" in main_rule, (
        "正文的 max-width 必须由页面声明（--measure），没声明的页面保持满宽"
    )
    for cls, value in (("page-fill", "880px"), ("page-detail", "1240px")):
        rule = _declarations(top, f".app-frame > main.{cls}")
        assert f"--measure: {value}" in rule, f"{cls} 应该收在 {value}"
    board = _declarations(top, ".app-frame > main.page-board")
    assert "--measure: none" in board, "看板不给上限：宽屏该看到更多内容"


def test_pages_declare_which_measure_they_are():
    expectations = {
        "department_workbench.html": "page-fill",
        "interface_fill.html": "page-fill",
        "board.html": "page-board",
        "progress.html": "page-board",
        "reviews.html": "page-detail",
        "reports.html": "page-detail",
        "interfaces.html": "page-detail",
    }
    for name, cls in expectations.items():
        text = (TEMPLATES / name).read_text(encoding="utf-8")
        assert f"{{% block main_class %}}{cls}{{% endblock %}}" in text, (
            f"{name} 应该声明 {cls}"
        )


def test_modules_are_elastic_not_fixed():
    css = _css(MODULES_CSS)
    top = _top_level_css(css)
    body = _declarations(top, ".wh-interface-body")
    assert "flex-wrap: wrap" in body, "顶层模块要能换行：放得下就并排，放不下就下一行"
    module = _declarations(top, ".wh-interface-body > .wh-m")
    assert "flex: 1 1 var(--m-pref, 100%)" in module, "宽度从「最想占多宽」起算，再按剩余空间长"
    assert "min-width: var(--m-min, 0)" in module, "还要能缩：最窄多少由模块说"
    assert "max-width: var(--m-max, 100%)" in module, "长到哪个上限为止由模块说"


def test_small_modules_are_capped_and_wide_ones_take_the_whole_row():
    css = _css(MODULES_CSS)
    top = _top_level_css(css)
    for module, cap in SMALL.items():
        rule = _declarations(top, f'.wh-interface-body > .wh-m[data-type="{module}"]')
        assert f"--m-pref: {cap}" in rule, f"{module} 的起算宽度应该是 {cap}"
        assert f"--m-max: {cap}" in rule, (
            f"{module} 要封死上限 {cap}：一个数字/一个单号不该被拉成一张通栏大卡"
        )
    for module in WIDE:
        rule = _declarations(top, f'.wh-interface-body > .wh-m[data-type="{module}"]')
        assert "--m-pref: 100%" in rule and "--m-min: 100%" in rule, (
            f"{module} 的宽度由内容自己撑开，必须独占一行"
        )


def test_every_registered_module_type_has_a_width():
    """注册了却没说多宽的模块，会掉进 100% 兜底——那就是又回到「一个模块一行」。"""
    from oams.modules import MODULE_REGISTRY  # noqa: PLC0415  (只在这一条里用)

    css = _top_level_css(_css(MODULES_CSS))
    declared = set(re.findall(r'\.wh-interface-body > \.wh-m\[data-type="([a-z_]+)"\]', css))
    missing = sorted(set(MODULE_REGISTRY) - declared)
    assert not missing, f"这些模块类型还没说多宽：{missing}"


def test_the_module_measure_survives_a_narrow_screen():
    """窄屏没有「并排」可言：模块要愿意缩到整行，不能因为 min-width 撑出横向滚动。"""
    css = _css(MODULES_CSS)
    narrow = _media_or_container_blocks(css)
    assert "min-width: 0" in narrow or "min-width: 100%" not in narrow, (
        "窄屏那一套里不要让模块的 min-width 变成像素下限"
    )
