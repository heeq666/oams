"""模块宽度：页面铺满，模块自己报占几列。

2026-11-12 老大定：一个模块该多宽，由「它装了什么控件 + 它自己怎么排 + 这一页是
干什么用的」一起定，规则是活的。第一版做法是给页面分三档版心（880/1240/铺满），
结果 1728 的屏上正文 880 居中、两边各空 400，屏幕上大半是空的，被当场否掉。
现在只有一套：

* 正文是一张 12 列的格子（``.wh-interface-body``），页面不再收窄。
* 模块自己报 ``--m-span`` 占几列：小件 3、查件框 4、中件 6、明细表与容器 12。
* 窄屏格子装不下，往下并成整行。

这里钉的是分工：格子是 grid、每个类型都报了列数、该独占的独占、没有哪页还在收窄。
"""
from __future__ import annotations

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BASE_TEMPLATE = ROOT / "app" / "oams" / "templates" / "base.html"
MODULES_CSS = ROOT / "app" / "oams" / "static" / "oams-modules.css"
TEMPLATES = ROOT / "app" / "oams" / "templates"

COMMENT = re.compile(r"/\*.*?\*/", re.S)

#: 每个模块类型都要报列数；漏一个就落进兜底的 span 12，页面上多出一张通栏空卡。
ALL_TYPES = (
    "activity_feed", "blocker_list", "card", "columns", "divider", "evidence_gallery",
    "flow_strip", "grid", "image_block", "lookup_box", "metric_card", "metric_grid",
    "metric_input", "note_block", "progress_row", "rank_list", "record_detail",
    "record_list", "rows", "spacer", "status_chart", "table", "tabs", "timeline",
)
#: 自带列数的容器与整行件：明细表列多、容器拼自己、流程条是一排阶段、分隔线要断开。
WHOLE_ROW = ("table", "columns", "rows", "grid", "card", "tabs",
             "metric_grid", "flow_strip", "divider", "spacer")


def _css(path: Path) -> str:
    return COMMENT.sub("", path.read_text(encoding="utf-8"))


def _wide_css(path: Path) -> str:
    """去掉 @media / @container 之后的宽屏那一套：窄屏另一套单独看。"""
    css = _css(path)
    out, i = [], 0
    while True:
        at = re.search(r"@(?:media|container)[^{]*\{", css[i:])
        if not at:
            out.append(css[i:])
            break
        start = i + at.start()
        out.append(css[i:start])
        depth, j = 1, i + at.end()
        while j < len(css) and depth:
            depth += {"{": 1, "}": -1}.get(css[j], 0)
            j += 1
        i = j
    return "\n".join(out)


def _span_of(css: str, data_type: str) -> str:
    """取某个模块类型声明的 --m-span（最后一条算数）。"""
    found = re.findall(
        r'\.wh-interface-body\s*>\s*\.wh-m\[data-type="%s"\][^{}]*\{([^{}]*)\}' % data_type, css
    )
    spans = [m.group(1) for body in found for m in [re.search(r"--m-span:\s*([0-9]+)", body)] if m]
    assert spans, f"{data_type} 没有报 --m-span"
    return spans[-1]


def test_the_body_is_a_twelve_column_grid() -> None:
    css = _css(MODULES_CSS)
    block = re.search(r"\.wh-interface-body\s*\{([^{}]*)\}", css)
    assert block, "样式表里没有 .wh-interface-body"
    body = block.group(1)
    assert "display: grid" in body, "正文是 12 列格子，不是 flex"
    assert "grid-template-columns: repeat(12, minmax(0, 1fr))" in body, (
        "12 列等宽格子（minmax(0,1fr)）才不会被内容撑破"
    )


def test_every_module_type_declares_how_many_columns_it_takes() -> None:
    css = _css(MODULES_CSS)
    missing = [t for t in ALL_TYPES if not re.search(
        r'\.wh-interface-body\s*>\s*\.wh-m\[data-type="%s"\]' % t, css)]
    assert not missing, f"这些类型没报占几列，会落成通栏：{missing}"


def test_modules_read_their_span_from_one_variable() -> None:
    css = _css(MODULES_CSS)
    block = re.search(r"\.wh-interface-body\s*>\s*\.wh-m\s*\{([^{}]*)\}", css)
    assert block, "没有 .wh-interface-body > .wh-m 这条兜底"
    body = block.group(1)
    assert "grid-column: span var(--m-span, 12)" in body
    assert "min-width: 0" in body, "格子里不写 min-width: 0，长内容会把格子撑破"


def test_tables_and_containers_take_the_whole_row() -> None:
    css = _wide_css(MODULES_CSS)
    wrong = {t: _span_of(css, t) for t in WHOLE_ROW if _span_of(css, t) != "12"}
    assert not wrong, f"这些必须独占一行：{wrong}"


def test_small_modules_stay_small() -> None:
    css = _wide_css(MODULES_CSS)
    assert _span_of(css, "metric_input") == "3"
    assert _span_of(css, "metric_card") == "3"
    assert _span_of(css, "lookup_box") == "4"
    assert _span_of(css, "blocker_list") == "6"
    assert _span_of(css, "note_block") == "6"


def test_narrow_screens_collapse_to_one_row() -> None:
    css = _css(MODULES_CSS)
    tail = css[css.index("@media (max-width: 760px)") :]
    assert re.search(r"\.wh-interface-body\s*>\s*\.wh-m\s*\{\s*--m-span:\s*12", tail), (
        "760 以下每格只剩几十像素，所有模块都得独占一行"
    )


def test_no_page_narrows_the_body_again() -> None:
    base = BASE_TEMPLATE.read_text(encoding="utf-8")
    assert "max-width: var(--measure" not in base, "正文收窄居中的做法已被否掉"
    assert "page-fill" not in base and "page-detail" not in base and "page-board" not in base
    assert "main_class" not in base, "<main> 不再让人挂版心 class"
    for path in sorted(TEMPLATES.glob("*.html")):
        text = path.read_text(encoding="utf-8")
        assert "main_class" not in text, f"{path.name} 还在挂版心 class"
