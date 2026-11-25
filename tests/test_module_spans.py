"""模块宽度：页面铺满，模块自己报占几列。

2026-11-12 老大定：一个模块该多宽，由「它装了什么控件 + 它自己怎么排 + 这一页是
干什么用的」一起定，规则是活的。第一版做法是给页面分三档版心（880/1240/铺满），
结果 1728 的屏上正文 880 居中、两边各空 400，屏幕上大半是空的，被当场否掉。
现在只有一套：

* 正文是一张 12 列的格子（``.wh-interface-body``），页面不再收窄。
* 模块自己报 ``--m-span`` 占几列：小件 3、查件框 4、中件 6、明细表与容器 12。
* 窄屏格子装不下，往下并成整行。

这里钉的是分工：格子是 grid、报了的列数跟分组对得上、不报的确实走兜底整行、
每个注册类型都归了组、没有哪页还在收窄。
"""
from __future__ import annotations

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BASE_TEMPLATE = ROOT / "app" / "oams" / "templates" / "base.html"
MODULES_CSS = ROOT / "app" / "oams" / "static" / "oams-modules.css"
TEMPLATES = ROOT / "app" / "oams" / "templates"

COMMENT = re.compile(r"/\*.*?\*/", re.S)

# 注册表里的类型分两组，一组一档，**没有第三组**：
#
# * ``SPAN_DECLARED``：自己在样式表里报了 ``--m-span``。其中整行件报 12，小件报 3/4/6。
# * ``DEFAULT_WHOLE_ROW``：不报列数，靠 ``.wh-m`` 那条兜底 ``grid-column: span
#   var(--m-span, 12)`` 占满一行。步骤条、嵌入系统、页内导航都是「整块占一行」的东西，
#   窄屏也一样，所以不给它们单独的档——**别为了让列表好看硬编一个 span 进去**。
#
# 两组必须正好等于 ``MODULE_REGISTRY``（见下面「每个注册类型都归了组」那条用例）：
# 新模块注册进来却没归类，那条就红，不会悄悄落进兜底组当成整行件。
#: 报 12 列的整行件：明细表列多、容器拼自己、流程条是一排阶段、分隔线要断开、
#  记录列表与记录详情要整行才放得下。
WHOLE_ROW = ("table", "columns", "rows", "grid", "card", "tabs",
             "metric_grid", "flow_strip", "divider", "spacer",
             "record_list", "record_detail")
#: 报半行 6 列的件：一句话+状态 / 进度行 / 一段话 / 动态 / 排行 / 时间线 / 状态图 / 缩略图。
HALF_ROW = ("blocker_list", "progress_row", "note_block", "activity_feed",
            "rank_list", "timeline", "status_chart", "evidence_gallery", "image_block")
#: 报小列数的件：一行能并排好几个。
SMALL = {"metric_input": "3", "metric_card": "3", "lookup_box": "4"}
#: 不报列数、走兜底整行的件（2026-11-20 补上：它们在注册表里，却不在这张表里，
#  于是「每类都要报列数」那条断言根本管不到它们）。看板是排横列卡片的整块，也走整行；
#  它要是以后自己报了列数，就挪到 WHOLE_ROW 那组去。
DEFAULT_WHOLE_ROW = ("board", "embed_frame", "external_lookup", "notice_rule", "page_nav", "steps", "sub_list")
#: 自己报列数的类型 → 宽屏该报几列。
SPAN_DECLARED = {**{t: "12" for t in WHOLE_ROW},
                 **{t: "6" for t in HALF_ROW},
                 **SMALL}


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


def _declares_span(css: str, data_type: str) -> bool:
    """这个类型在样式表里有没有自己的 --m-span 规则。"""
    return bool(re.search(
        r'\.wh-interface-body\s*>\s*\.wh-m\[data-type="%s"\]' % re.escape(data_type), css
    ))


def test_the_body_is_a_twelve_column_grid() -> None:
    css = _css(MODULES_CSS)
    block = re.search(r"\.wh-interface-body\s*\{([^{}]*)\}", css)
    assert block, "样式表里没有 .wh-interface-body"
    body = block.group(1)
    assert "display: grid" in body, "正文是 12 列格子，不是 flex"
    assert "grid-template-columns: repeat(12, minmax(0, 1fr))" in body, (
        "12 列等宽格子（minmax(0,1fr)）才不会被内容撑破"
    )


def test_every_registered_type_is_classified() -> None:
    """注册表里每个类型都必须归进上面两组之一。

    这条管的是「以后加模块」：新类型进了 ``MODULE_REGISTRY`` 却没归组，这里立刻红，
    不会静悄悄落到兜底组、被当成「本来就不报列数」，页面上多出一张通栏空卡也没人发现。
    2026-11-20 就是靠它发现 ``steps`` / ``embed_frame`` / ``page_nav`` 三个从没被管过。
    """
    from oams.modules import MODULE_REGISTRY

    classified = set(SPAN_DECLARED) | set(DEFAULT_WHOLE_ROW)
    registered = set(MODULE_REGISTRY)
    assert not registered - classified, (
        f"这些模块注册了但没归组（报列数的那组，还是走兜底整行的那组？）："
        f"{sorted(registered - classified)}"
    )
    assert not classified - registered, (
        f"这些类型在用例的组里，注册表里却没有（改名了？还是删了没清表？）："
        f"{sorted(classified - registered)}"
    )


def test_types_without_a_span_take_the_whole_row() -> None:
    """不报列数的类型，靠 ``.wh-m`` 的兜底占满 12 列；别为了对齐数字硬编一个 span。

    判据有两条，缺一条都不算「走了兜底」：样式表里**没有**它自己的 ``--m-span`` 规则
    （报了就该归到上面那组去），且它的模板确实渲染出 ``.wh-m`` + ``data-type``——
    也就是它真在格子里当子元素，兜底才对它生效。
    """
    css = _wide_css(MODULES_CSS)
    for data_type in DEFAULT_WHOLE_ROW:
        assert not _declares_span(css, data_type), (
            f"{data_type} 现在自己报了列数，就该归到 WHOLE_ROW / SMALL 那一组去，别留在兜底组"
        )
        template = TEMPLATES / "modules" / f"{data_type}.html"
        assert template.is_file(), f"没有模板 {template}"
        markup = template.read_text(encoding="utf-8")
        assert 'class="wh-m' in markup, f"{data_type} 的根元素没有 .wh-m，兜底的 12 列管不到它"
        assert f'data-type="{data_type}"' in markup, (
            f"{data_type} 的根元素没有 data-type，样式表按类型写的规则（含兜底）都认不出它"
        )


def test_modules_read_their_span_from_one_variable() -> None:
    css = _css(MODULES_CSS)
    block = re.search(r"\.wh-interface-body\s*>\s*\.wh-m\s*\{([^{}]*)\}", css)
    assert block, "没有 .wh-interface-body > .wh-m 这条兜底"
    body = block.group(1)
    assert "grid-column: span var(--m-span, 12)" in body
    assert "min-width: 0" in body, "格子里不写 min-width: 0，长内容会把格子撑破"


def test_declared_types_report_their_columns() -> None:
    css = _wide_css(MODULES_CSS)
    wrong = {}
    for data_type, want in SPAN_DECLARED.items():
        got = _span_of(css, data_type)  # 没报的话这里直接断言失败，不会漏过去
        if got != want:
            wrong[data_type] = f"{got}≠{want}"
    assert not wrong, f"自己报了列数的类型，列数跟分组对不上：{wrong}"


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
