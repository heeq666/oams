"""模块层 CSS 令牌锁：把照 Figma 核过的间距/尺寸值钉成断言。

上一轮照着 `docs/design/design-system-v1.md` §6（组件清单 · 模块层规格）
逐个核了 13 处值，但核完只写进了 CSS 注释里：谁手滑把 `.wh-tab` 的 height 从 30
改回 32，全量 pytest 依然是绿的，只有人再看一遍才能发现。这个文件把那些值变成红绿。

做法是**真的把 CSS 解析成 (选择器 → 声明) 再取值**，不是"文件里出现过这串字符"：

- 把属性挪进别的规则、改选择器名、把声明删掉换默认值 → 都会红；
- `.wh-status-row` 的 gap 与 margin-bottom 分开断言，改一个不会连带掩盖另一个；
- `.wh-evidence` / `.wh-meta` 要求确实合写在同一条规则里（它们是同一档次要文本，
  拆开就会漂成两个值），`.wh-note` 单独一条规则，也一并锁 top。

纯静态：不起浏览器、不连数据库、不进 `db` 标记，随时可跑（毫秒级）。
"""
from __future__ import annotations

import re
from pathlib import Path
from typing import NamedTuple

import pytest

CSS_PATH = (
    Path(__file__).resolve().parents[1]
    / "app"
    / "oams"
    / "static"
    / "oams-modules.css"
)
BASE_TEMPLATE = (
    Path(__file__).resolve().parents[1]
    / "app"
    / "oams"
    / "templates"
    / "base.html"
)

_COMMENT = re.compile(r"/\*.*?\*/", re.S)


class Rule(NamedTuple):
    """一条 CSS 规则：所在的 at-rule 上下文（顶层为 None）+ 选择器 + 声明。"""

    at: str | None
    selectors: tuple[str, ...]
    decls: dict[str, str]

    @property
    def where(self) -> str:
        scope = f"{self.at} 里" if self.at else "顶层"
        return f"{scope}的 {', '.join(self.selectors)}"


def _blank_comments(css: str) -> str:
    """把注释换成等长空白（保留换行，行号仍然对得上）。"""
    return _COMMENT.sub(lambda m: re.sub(r"[^\n]", " ", m.group(0)), css)


def _declarations(body: str) -> dict[str, str]:
    decls: dict[str, str] = {}
    for chunk in body.split(";"):
        prop, sep, value = chunk.partition(":")
        if not sep:
            continue
        name = prop.strip().lower()
        if not name:
            continue
        decls[name] = re.sub(r"\s+", " ", value).strip()
    return decls


def _parse(text: str, at: str | None, out: list[Rule]) -> None:
    """把一段 CSS 拆成规则列表；@media 之类递归进去并记下上下文。"""
    index, length, buf = 0, len(text), []
    while index < length:
        char = text[index]
        if char == "{":
            prelude = "".join(buf).strip()
            buf = []
            depth, cursor = 1, index + 1
            while cursor < length and depth:
                if text[cursor] == "{":
                    depth += 1
                elif text[cursor] == "}":
                    depth -= 1
                cursor += 1
            body = text[index + 1 : cursor - 1]
            index = cursor
            if prelude.startswith("@"):
                _parse(body, prelude, out)
            elif prelude:
                selectors = tuple(s.strip() for s in prelude.split(",") if s.strip())
                out.append(Rule(at, selectors, _declarations(body)))
        elif char == "}":
            index += 1
        else:
            buf.append(char)
            index += 1


def _load_rules() -> list[Rule]:
    rules: list[Rule] = []
    _parse(_blank_comments(CSS_PATH.read_text(encoding="utf-8")), None, rules)
    return rules


RULES: list[Rule] = _load_rules()
TOP_LEVEL: list[Rule] = [r for r in RULES if r.at is None]


# --- 取值助手：读的是解析出来的声明，不是文件里的子串 -------------------------


def top_rules(selector: str) -> list[Rule]:
    """顶层所有把 `selector` 原样列进选择器表的规则。"""
    return [r for r in TOP_LEVEL if selector in r.selectors]


def only_rule(selector: str) -> Rule:
    found = top_rules(selector)
    assert len(found) == 1, (
        f"{selector} 在顶层应恰好有一条规则，实际 {len(found)} 条"
        f"（{', '.join(r.where for r in found) or '无'}）"
    )
    return found[0]


def declaration(rule: Rule, prop: str) -> str:
    assert prop in rule.decls, (
        f"{rule.where} 没有声明 {prop}；现有声明：{', '.join(sorted(rule.decls))}"
    )
    return rule.decls[prop]


def px(rule: Rule, prop: str) -> float:
    """取一个长度值。写成别的单位（或算不出的表达式）都算红。"""
    return length(rule, prop, declaration(rule, prop))


def length(rule: Rule, prop: str, raw: str) -> float:
    """CSS 里 `0` 可以不带单位，其余长度必须是 px。"""
    if raw == "0":
        return 0.0
    match = re.fullmatch(r"(-?\d+(?:\.\d+)?)px", raw)
    assert match, f"{rule.where} 的 {prop} 应为 px 长度，实际是 {raw!r}"
    return float(match.group(1))


def edges(rule: Rule, prop: str) -> dict[str, str]:
    """把 margin/padding 简写拆成 top/right/bottom/left 四个原始值。"""
    parts = declaration(rule, prop).split()
    assert 1 <= len(parts) <= 4, f"{rule.where} 的 {prop} 不是合法简写：{parts}"
    if len(parts) == 1:
        top = right = bottom = left = parts[0]
    elif len(parts) == 2:
        top = bottom = parts[0]
        right = left = parts[1]
    elif len(parts) == 3:
        top, right, bottom = parts
        left = right
    else:
        top, right, bottom, left = parts
    return {"top": top, "right": right, "bottom": bottom, "left": left}


def side_px(rule: Rule, prop: str, side: str) -> float:
    """取 margin / padding 的某一边：有简写就拆简写，没有就读单边长写。

    模块层两种写法都有（`.wh-note` 用 `margin: 8px 0 0`，`.wh-link` 用
    `margin-top: 8px`），断言不该因为改写法而误判，但值必须一致。
    """
    if prop in rule.decls:
        raw = edges(rule, prop)[side]
        return length(rule, f"{prop} 的 {side}", raw)
    longhand = f"{prop}-{side}"
    assert longhand in rule.decls, (
        f"{rule.where} 既没有 {prop} 简写也没有 {longhand}；"
        f"现有声明：{', '.join(sorted(rule.decls))}"
    )
    return length(rule, longhand, rule.decls[longhand])


# --- 解析器自检：证明下面那些断言真的读得懂 CSS，不是空过 --------------------


def test_the_css_file_exists_and_is_the_one_we_parse():
    assert CSS_PATH.is_file(), f"找不到模块层样式表：{CSS_PATH}"
    assert CSS_PATH.stat().st_size > 10_000, "样式表小得不像话，先确认没被截断"


def test_parser_reads_rules_and_nested_at_rules():
    """解析结果要覆盖顶层与 @media 内部两层，否则下面的选择器断言会凭空变绿。"""
    assert len(TOP_LEVEL) >= 120, f"只解析出 {len(TOP_LEVEL)} 条顶层规则，解析器可能漏块"
    nested = [r for r in RULES if r.at]
    assert nested, "一条 @media 内的规则都没解析到：递归解析坏了"
    assert any(r.at and r.at.startswith("@media") for r in nested)
    # 具体抽查：@media print 里那条 .wh-container 必须落在嵌套层，不能混进顶层，
    # 否则 .wh-container 会看起来有两条不同的内距。
    print_scope = [
        r for r in nested if r.at and "print" in r.at and ".wh-container" in r.selectors
    ]
    assert print_scope, "@media print 里的 .wh-container 没被识别"
    assert declaration(print_scope[0], "background") == "none"


def test_parser_distinguishes_comments_from_declarations():
    """把值写进注释不算数：解析器只认花括号里的声明。"""
    sample = """
    /* 卡片内距 16（这条注释里的 16 不该被当成声明） */
    .demo {
      /* padding: 99px; 注释里的声明也不算 */
      padding: 16px;
    }
    @media (max-width: 900px) { .demo { padding: 24px; } }
    """
    rules: list[Rule] = []
    _parse(_blank_comments(sample), None, rules)
    top = [r for r in rules if r.at is None]
    assert len(top) == 1
    assert declaration(top[0], "padding") == "16px", "注释里的 padding 被当成了真声明"
    nested = [r for r in rules if r.at]
    assert declaration(nested[0], "padding") == "24px"


def test_every_locked_selector_resolves_to_a_real_rule():
    """13 处令牌涉及的选择器都要能在样式表里找到，改类名不能悄悄绕过断言。"""
    selectors = {
        ".wh-card-title",
        ".wh-tabbar",
        ".wh-tab",
        ".wh-divider-label",
        ".wh-note",
        ".wh-evidence",
        ".wh-meta",
        ".wh-status-row",
        ".wh-rank-rows",
        ".wh-rank-rows > li",
        ".wh-link",
        ".wh-note-text",
        ".wh-container",
    }
    missing = sorted(s for s in selectors if not top_rules(s))
    assert not missing, f"这些选择器在顶层样式表里找不到：{missing}"


# --- 被锁的 13 处令牌 -------------------------------------------------------


def test_card_title_bottom_margin_is_12():
    """模块卡片标题与内容之间 12（设计规范 §6 模块层：块面纵向 gap 12）。"""
    rule = only_rule(".wh-card-title")
    assert side_px(rule, "margin", "bottom") == 12
    assert side_px(rule, "margin", "top") == 0


def test_tab_chip_is_30_high_with_a_two_pixel_side_padding():
    """Tab 芯片对齐控件基准线 30，内距 0·2（下划线贴着字走），13 号字、行高 18。"""
    rule = only_rule(".wh-tab")
    assert px(rule, "height") == 30
    assert side_px(rule, "padding", "left") == 2
    assert side_px(rule, "padding", "right") == 2
    assert side_px(rule, "padding", "top") == 0
    assert side_px(rule, "padding", "bottom") == 0
    assert px(rule, "font-size") == 13
    assert px(rule, "line-height") == 18


def test_tabbar_is_a_full_width_underline_track():
    """切换条改成通栏下划线（2026-11-20 老大选的 B）：一条 1 的浅线、页间距 24、无内距。

    那条浅线用 inset 阴影画、不用 border：这一条要横滚（`overflow-x: auto`），
    内容溢出时 border 会跟着盒子一起被挤、被裁，阴影画在 padding box 里不受影响。
    """
    rule = only_rule(".wh-tabbar")
    assert declaration(rule, "display") == "flex"
    assert declaration(rule, "align-items") == "flex-end"
    assert px(rule, "gap") == 24
    assert px(rule, "padding") == 0
    assert declaration(rule, "background") == "none"
    assert declaration(rule, "border") == "0"
    assert "border-bottom" not in rule.decls, "浅线走 box-shadow，不用 border-bottom"
    assert declaration(rule, "box-shadow") == "inset 0 -1px 0 var(--oams-line)"
    assert px(rule, "border-radius") == 0
    assert declaration(rule, "width") == "100%"


def test_tab_chip_carries_no_frame_of_its_own():
    """芯片不自带边框、底色、圆角：它是目录里的一项，不是一枚按钮。"""
    chip = only_rule(".wh-tab")
    assert declaration(chip, "border") == "0"
    assert declaration(chip, "background") == "none"
    assert px(chip, "border-radius") == 0


def test_the_current_chip_draws_a_two_pixel_line_over_the_track():
    """当前项压在通栏那条浅线上：2 的横条盖住浅线，并排画会变成 3 的粗线。

    2026-11-20 老大指出高亮横条与底栏那枚不一样，改成同一套：2 高、4 圆角、
    `--oams-ink-2`（#525252），不再是通到段边的直角深条。
    """
    on = only_rule(".wh-tab.is-on")
    assert declaration(on, "color") == "var(--oams-ink)"
    assert "box-shadow" not in on.decls, "横条改由 ::after 画，别再留 box-shadow"
    assert "margin-bottom" not in on.decls, "横条不许靠负 margin 伸出内容区（会被裁剪）"

    chip = only_rule(".wh-tab")
    assert declaration(chip, "position") == "relative", "横条要相对芯片定位"

    bar = only_rule(".wh-tab.is-on::after")
    assert declaration(bar, "content") == '""'
    assert declaration(bar, "position") == "absolute"
    # 让出芯片的 padding: 0 2，横条才与文字同宽（2026-11-20 负责人定）
    assert px(bar, "left") == 2
    assert px(bar, "right") == 2
    assert px(bar, "bottom") == 0
    assert px(bar, "height") == 2
    assert declaration(bar, "border-radius") == "var(--oams-radius-micro)"
    assert declaration(bar, "background") == "var(--oams-ink-2)"


def test_the_current_chip_never_uses_a_negative_margin():
    """防回归（2026-11-20）：负 margin 把那 1px 伸到内容区外，`overflow-x: auto`
    会连带把另一个轴变成 auto，把 `::after` 裁得只剩 1px——数字全对、肉眼看不见。
    装饰一律画在 padding box 里，不许伸出芯片底边。
    """
    on = only_rule(".wh-tab.is-on")
    for prop, value in on.decls.items():
        if prop.startswith("margin"):
            assert not value.strip().startswith("-"), f"{prop}: {value} 是负 margin"

    bar = only_rule(".wh-tab.is-on::after")
    assert px(bar, "bottom") == 0, "横条贴芯片底边，不再下移"


def test_the_tab_bar_reuses_the_shell_secondary_ink():
    """模块层补 `--oams-ink-2`（#525252），与外壳 `--ink-2` 同值：两层值相同但各写一份。"""
    hits = [r for r in TOP_LEVEL if "--oams-ink-2" in r.decls]
    assert len(hits) == 1, f"--oams-ink-2 应只在一个作用域里声明一次，实际 {len(hits)} 处"
    assert ".wh-interface" in hits[0].selectors
    assert hits[0].decls["--oams-ink-2"] == "#525252"


def test_tab_panel_carries_no_face_of_its_own():
    """面板不再自带面（2026-11-12 起；2026-11-20 外层也不再带面）。

    改之前面板是「1px 边 + 圆角 9 + 白底 + 内距 12」，装的内容又是 18 的块面，
    一个标签页里三层框、圆角内外颠倒。现在面板只剩与切换条之间的间距——
    按「块与块 16」（2026-11-20 老大看截图后从 12 拉到 16）。
    """
    rule = only_rule(".wh-tabpanel")
    assert side_px(rule, "padding", "top") == 16
    assert side_px(rule, "padding", "right") == 0
    assert side_px(rule, "padding", "bottom") == 0
    assert side_px(rule, "padding", "left") == 0
    assert declaration(rule, "border") == "0"
    assert px(rule, "border-radius") == 0
    assert declaration(rule, "background") == "none"


def test_tabs_container_carries_no_face():
    """多页容器不套 18 的框（2026-11-20）：一条切换条直接落在页面上，跟顶栏那组同形。

    改之前切换条被整块包在 18 的卡里，里面又是子页自己的块面：卡片里再套卡片。
    """
    rule = only_rule(".wh-tabs")
    assert declaration(rule, "background") == "none"
    assert declaration(rule, "border") == "0"
    assert px(rule, "padding") == 0
    assert px(rule, "border-radius") == 0


def test_the_shell_container_radius_does_not_leave_a_frame():
    """外壳给 .wh-container 补的 18 圆角要在这里按回 0：不然量测会把切换条读成一张壳。"""
    rule = only_rule(".wh-interface .wh-container.wh-tabs")
    assert px(rule, "border-radius") == 0


def test_tabbar_scrolls_sideways_without_wrapping():
    """子页多到放不下就横着滚，绝不换行；滚条不露出来（30 高的条会被它顶掉高度）。"""
    rule = only_rule(".wh-tabbar")
    assert declaration(rule, "flex-wrap") == "nowrap"
    assert declaration(rule, "overflow-x") == "auto"
    assert declaration(rule, "scrollbar-width") == "none"


def test_the_shell_does_not_round_the_tab_panel_again():
    """外壳样式表后落、会盖掉模块层：这里要是还写 .wh-tabpanel 的圆角，面板就又活了。"""
    shell = _blank_comments(
        BASE_TEMPLATE.read_text(encoding="utf-8")
    )
    assert ".wh-tabpanel" not in shell, (
        "外壳样式表里又出现了 .wh-tabpanel（外壳后落会盖掉模块层，面板会重新长出圆角）"
    )


def test_divider_label_bottom_margin_is_8():
    rule = only_rule(".wh-divider-label")
    assert side_px(rule, "margin", "bottom") == 8


def test_note_evidence_meta_share_top_margin_8():
    """三条次要文本统一「与上一段 8」：note 自成一条，evidence 与 meta 合写。"""
    note = only_rule(".wh-note")
    assert side_px(note, "margin", "top") == 8
    assert side_px(note, "margin", "right") == 0
    assert side_px(note, "margin", "bottom") == 0

    shared = [r for r in TOP_LEVEL if {".wh-evidence", ".wh-meta"} <= set(r.selectors)]
    assert len(shared) == 1, (
        ".wh-evidence 与 .wh-meta 应合写在同一条规则里（同一档次要文本），"
        f"实际匹配 {len(shared)} 条"
    )
    rule = shared[0]
    assert side_px(rule, "margin", "top") == 8
    assert side_px(rule, "margin", "right") == 0
    assert side_px(rule, "margin", "bottom") == 0


def test_status_row_gap_and_bottom_margin_are_8():
    """状态行两个属性分别锁：行内间距 8，行与行 8，末行不留白。"""
    rule = only_rule(".wh-status-row")
    assert px(rule, "gap") == 8
    assert side_px(rule, "margin", "bottom") == 8

    last = only_rule(".wh-status-row:last-child")
    assert side_px(last, "margin", "bottom") == 0


def test_rank_rows_gap_is_8_both_levels():
    """排行表：行与行 8，行内序号与名称 8。"""
    rows = only_rule(".wh-rank-rows")
    assert px(rows, "gap") == 8
    item = only_rule(".wh-rank-rows > li")
    assert px(item, "gap") == 8


def test_link_top_margin_is_8():
    rule = only_rule(".wh-link")
    assert side_px(rule, "margin", "top") == 8


def test_note_text_line_height_is_20():
    """正文 13/20（Figma note_block 148:6322）。"""
    rule = only_rule(".wh-note-text")
    assert px(rule, "line-height") == 20


def test_container_padding_is_16():
    """模块容器内距 16：合并规则与单独规则都必须是 16，不能有一条漏改。"""
    found = top_rules(".wh-container")
    assert len(found) >= 2, f".wh-container 应有合并与单独两条规则，实际 {len(found)}"
    for rule in found:
        assert side_px(rule, "padding", "top") == 16, f"{rule.where} 内距不对"
        assert side_px(rule, "padding", "right") == 16, f"{rule.where} 内距不对"
        assert side_px(rule, "padding", "bottom") == 16, f"{rule.where} 内距不对"
        assert side_px(rule, "padding", "left") == 16, f"{rule.where} 内距不对"


def test_record_toolbar_is_one_wrapping_row_at_the_control_baseline():
    """清单上方的筛选与搜索（2026-11-20）：一行、控件基准线 30、元素间距 12；

    窄了换行、不横滚。骨架先立在 CSS 里，等后端的 records 四个键与两条 helper
    落地后再接模板——所以这里只锁排版，不锁任何数据。
    """
    bar = only_rule(".wh-record-toolbar")
    assert declaration(bar, "display") == "flex"
    assert declaration(bar, "flex-wrap") == "wrap"
    assert declaration(bar, "align-items") == "flex-end"
    assert px(bar, "gap") == 12
    assert side_px(bar, "margin", "bottom") == 16  # 与下面清单之间按「块与块 16」

    group = only_rule(".wh-record-filter")
    assert declaration(group, "flex-direction") == "column"
    assert px(group, "gap") == 8  # 标签↔控件 8
    assert declaration(group, "flex") == "0 1 auto"

    # 下拉与搜索框都落在 30 的控件基准线上，不各写一套 28/32。
    control = only_rule(".wh-record-toolbar .wh-input")
    assert px(control, "height") == 30

    # 搜索框吃掉剩余宽度，但允许缩到 0：窄屏靠换行，不靠横滚。
    search = only_rule(".wh-record-search")
    assert declaration(search, "flex") == "1 1 auto"
    assert px(search, "min-width") == 0


def test_record_row_actions_sit_at_the_row_end():
    """行内动作（2026-11-20）：贴行尾、垂直居中，与行内容留 12，不挤进字段里。

    每颗按钮一个自己的 POST 表单（整页提交、不带脚本），表单本身不占位。
    """
    acts = only_rule(".wh-record-acts")
    assert declaration(acts, "display") == "flex"
    assert declaration(acts, "align-items") == "center"
    assert declaration(acts, "justify-content") == "flex-end"
    assert px(acts, "gap") == 12
    assert declaration(acts, "margin-left") == "auto"
    assert declaration(acts, "flex") == "none"

    form = only_rule(".wh-record-acts form")
    assert declaration(form, "display") == "inline-flex"
    assert px(form, "margin") == 0

    button = only_rule(".wh-record-acts .wh-btn-sm")
    assert px(button, "height") == 30


def test_record_filter_submit_sits_at_the_right_end():
    """筛选表单的提交按钮：30 高，并靠到这一行的右端（窄屏换行后也靠右）。"""
    button = only_rule(".wh-record-toolbar .wh-btn-sm")
    assert px(button, "height") == 30
    assert declaration(button, "margin-left") == "auto"


@pytest.mark.parametrize(
    "selector",
    [
        ".wh-card-title",
        ".wh-tabbar",
        ".wh-tab",
        ".wh-divider-label",
        ".wh-note",
        ".wh-status-row",
        ".wh-rank-rows",
        ".wh-rank-rows > li",
        ".wh-link",
        ".wh-note-text",
        ".wh-container",
        ".wh-record-toolbar",
        ".wh-record-acts",
        ".wh-drawer",
        ".wh-drawer-head",
        ".wh-drawer-close",
        ".wh-drawer-title",
        ".wh-drawer-body",
        ".wh-drawer::backdrop",
        ".wh-toast.is-live",
        ".wh-btn-line",
        ".wh-embed",
        ".wh-embed-open",
        ".wh-embed-open-float",
        ".wh-embed-body",
        ".wh-embed-skeleton",
        ".wh-embed-fallback",
        ".wh-board-col",
        ".wh-board-card",
        ".wh-board-card-title",
        ".wh-board-empty",
        ".wh-notice-bar",
        ".wh-notice-dot",
        ".wh-notice-text",
        ".wh-notice-more",
        ".wh-notice-item",
        ".wh-upload-row",
        ".wh-step",
        ".wh-step-dot",
        ".wh-step-name",
    ],
)
def test_locked_rules_use_tokens_not_literal_colour_or_radius(selector):
    """顺带守住硬规则：这些模块规则里不许写死颜色，圆角只能走变量。"""
    rules = top_rules(selector)
    assert rules, f"{selector} 没有顶层规则"
    for rule in rules:
        for prop, value in rule.decls.items():
            if prop in {"color", "background", "border", "border-color", "outline"}:
                assert "#" not in value, f"{rule.where} 的 {prop} 写死了颜色：{value}"
                assert "rgb(" not in value, f"{rule.where} 的 {prop} 写死了颜色：{value}"
            if prop.startswith("border-radius"):
                # 0 是「这一处不要圆角」（切换条的通栏下划线、芯片本身），不是自造的
                # 圆角档；其余一律走令牌。
                assert value == "0" or value.startswith("var(--oams-radius"), (
                    f"{rule.where} 的 {prop} 没走圆角令牌：{value}"
                )


# --- 组件层：抽屉与轻提示（2026-11-20） -------------------------------------


def _token_rule() -> Rule:
    """那条声明 --oams-* 的规则（选择器表里含 .wh-interface）。"""
    found = [r for r in TOP_LEVEL if ".wh-interface" in r.selectors]
    assert len(found) == 1, f"令牌块应恰好一条，实际 {len(found)}"
    return found[0]


def test_drawer_and_toast_sizes_are_tokens_not_literals():
    tokens = _token_rule()
    assert declaration(tokens, "--oams-drawer-w") == "480px"
    assert declaration(tokens, "--oams-toast-w") == "480px"
    assert declaration(tokens, "--oams-float-gap") == "16px"
    assert declaration(tokens, "--oams-float-ms") == "200ms"
    assert declaration(tokens, "--oams-toast-life") == "2000ms"
    assert declaration(tokens, "--oams-scrim").startswith("rgba(")


def test_the_drawer_hangs_on_the_right_edge_and_takes_one_width_tier():
    drawer = only_rule(".wh-drawer")
    assert declaration(drawer, "position") == "fixed"
    assert declaration(drawer, "inset") == "0 0 0 auto"
    assert declaration(drawer, "width") == "min(var(--oams-drawer-w), 100%)"
    assert declaration(drawer, "border-radius") == (
        "var(--oams-radius-card) 0 0 var(--oams-radius-card)"
    )


def test_the_modal_is_centered_and_respects_viewport_gutters():
    modal = only_rule(".wh-modal")
    assert declaration(modal, "position") == "fixed"
    assert declaration(modal, "inset") == "50% auto auto 50%"
    assert declaration(modal, "width") == "min(var(--oams-drawer-w), calc(100vw - 32px))"
    assert declaration(modal, "border-radius") == "var(--oams-radius-card)"


def test_the_drawer_body_scrolls_inside_the_panel():
    body = only_rule(".wh-drawer-body")
    assert declaration(body, "overflow-y") == "auto"
    assert side_px(body, "padding", "top") == 16
    assert side_px(body, "padding", "left") == 16


def test_a_closed_drawer_is_hidden_and_an_open_one_slides_in():
    closed = only_rule(".wh-drawer:not([open])")
    assert declaration(closed, "display") == "none"
    opened = only_rule(".wh-drawer[open]")
    assert declaration(opened, "display") == "flex"
    assert declaration(opened, "animation").startswith("wh-drawer-in var(--oams-float-ms)")


def test_an_open_modal_uses_the_centered_entry_animation():
    closed = only_rule(".wh-modal:not([open])")
    assert declaration(closed, "display") == "none"
    opened = only_rule(".wh-modal[open]")
    assert declaration(opened, "display") == "flex"
    assert declaration(opened, "animation").startswith("wh-modal-in var(--oams-float-ms)")


def test_the_scrim_uses_the_token_not_a_hand_written_grey():
    backdrop = only_rule(".wh-drawer::backdrop")
    assert declaration(backdrop, "background") == "var(--oams-scrim)"


def test_the_toast_floats_at_the_bottom_and_leaves_on_its_own():
    live = only_rule(".wh-toast.is-live")
    assert declaration(live, "position") == "fixed"
    assert declaration(live, "bottom") == "var(--oams-float-gap)"
    assert declaration(live, "left") == "50%"
    # 飘着但点得穿：不挡下面的操作。
    assert declaration(live, "pointer-events") == "none"
    assert "var(--oams-toast-life)" in declaration(live, "animation")


def test_a_toast_without_script_is_still_a_sentence():
    plain = only_rule(".wh-toast")
    assert declaration(plain, "display") == "block"
    assert "position" not in plain.decls
    assert "animation" not in plain.decls
    assert declaration(only_rule(".wh-toast.is-bad.is-live"), "background") == "var(--oams-blocked)"

# --- 组件层第二批：文件上传区、空状态、步骤条（2026-11-20） -----------------


def only_rule_in(media: str, selector: str) -> Rule:
    """某条 @media 里、选择器表含 `selector` 的那条规则。"""
    found = [r for r in RULES if r.at and media in r.at and selector in r.selectors]
    assert len(found) == 1, f"{media} 里 {selector} 应恰好一条，实际 {len(found)}"
    return found[0]


def test_the_step_dot_size_is_a_token_not_a_literal():
    tokens = _token_rule()
    assert declaration(tokens, "--oams-step-dot") == "8px"


def test_upload_button_sits_on_the_control_baseline_as_a_pill():
    rule = only_rule(".wh-btn-line")
    assert px(rule, "height") == 30
    assert side_px(rule, "padding", "left") == 12
    assert side_px(rule, "padding", "right") == 12
    assert declaration(rule, "border") == "1px solid var(--oams-line)"
    assert declaration(rule, "border-radius") == "var(--oams-radius-pill)"
    # 30 高里含 1px 描边：不止这一处，凡是写死高度的控件都要 border-box。
    assert declaration(rule, "box-sizing") == "border-box"


def test_uploaded_files_are_nine_high_radius_rows():
    rule = only_rule(".wh-upload-row")
    assert declaration(rule, "border-radius") == "var(--oams-radius-sm)"
    assert px(rule, "min-height") == 30
    assert declaration(rule, "box-sizing") == "border-box"
    assert side_px(rule, "padding", "left") == 12
    # 「移除」也是控件：30 高（这一行因此是 30 + 上下各 1px 描边 = 32）。
    remove = only_rule(".wh-upload-remove")
    assert px(remove, "height") == 30
    # 文件名先让位：长名字省略，不把大小与「移除」挤出这一行。
    name = only_rule(".wh-upload-name")
    assert declaration(name, "min-width") == "0"
    assert declaration(name, "text-overflow") == "ellipsis"


def test_the_real_file_input_hides_behind_the_visible_button():
    rule = only_rule(".wh-file-input")
    assert declaration(rule, "position") == "absolute"
    assert px(rule, "width") == 1 and px(rule, "height") == 1
    assert declaration(rule, "clip") == "rect(0 0 0 0)"
    # 键盘走到隐藏的 input 上，焦点环画在看得见的那颗按钮上。
    focus = only_rule(".wh-upload .wh-btn-line:focus-within")
    assert declaration(focus, "outline") == "2px solid var(--oams-accent)"


def test_empty_state_is_centred_and_keeps_a_restrained_height():
    rule = only_rule(".wh-empty-block")
    assert declaration(rule, "display") == "flex"
    assert declaration(rule, "text-align") == "center"
    assert side_px(rule, "padding", "top") == 24
    assert side_px(rule, "padding", "bottom") == 24
    assert declaration(rule, "gap") == "12px"


def test_steps_are_one_row_with_hairline_connectors():
    rule = only_rule(".wh-steps")
    assert declaration(rule, "display") == "flex"
    assert declaration(rule, "flex-wrap") == "wrap"
    assert declaration(rule, "list-style") == "none"
    line = only_rule(".wh-step::after")
    assert px(line, "height") == 1
    assert declaration(line, "background") == "var(--oams-line)"
    assert only_rule(".wh-step:last-child::after").decls["content"] == "none"


def test_step_dot_reads_the_token_and_its_three_states_differ():
    dot = only_rule(".wh-step-dot")
    assert declaration(dot, "width") == "var(--oams-step-dot)"
    assert declaration(dot, "height") == "var(--oams-step-dot)"
    assert declaration(dot, "border-radius") == "var(--oams-radius-pill)"
    assert declaration(dot, "box-sizing") == "border-box"
    done = only_rule(".wh-step.is-done .wh-step-dot")
    assert declaration(done, "background") == "var(--oams-ink)"
    assert declaration(done, "border-color") == "var(--oams-ink)"
    current = only_rule(".wh-step.is-current .wh-step-dot")
    assert declaration(current, "border") == "2px solid var(--oams-ink)"
    name = only_rule(".wh-step.is-current .wh-step-name")
    assert declaration(name, "font-weight") == "500"


def test_steps_drop_their_connectors_when_a_narrow_screen_folds_them():
    """窄屏只收起连线、允许折行：一行放得下就一行，放不下折两行，不横滚。"""
    connector = only_rule_in("max-width: 760px", ".wh-step::after")
    assert connector.decls["content"] == "none"
    stacked = only_rule_in("max-width: 760px", ".wh-steps")
    assert "row-gap" in stacked.decls


# --- 模块：embed_frame（整页挂进来的第三方系统，2026-11-20） -------------------


def test_the_embed_takes_the_viewport_minus_the_shell_and_never_writes_a_raw_height():
    """高度是「一屏减外壳」：两个 reserve 是令牌，规则里只出现 calc 与令牌。"""
    tokens = _token_rule()
    assert declaration(tokens, "--oams-embed-reserve-top") == "186px"
    assert declaration(tokens, "--oams-embed-reserve-bottom") == "34px"
    assert declaration(tokens, "--oams-embed-h") == (
        "calc(100vh - var(--oams-embed-reserve-top) - var(--oams-embed-reserve-bottom))"
    )
    assert declaration(tokens, "--oams-embed-h-min") == "360px"
    body = only_rule(".wh-embed-body")
    assert declaration(body, "height") == "var(--oams-embed-h)"
    assert declaration(body, "min-height") == "min(var(--oams-embed-h-min), var(--oams-embed-h))"


def test_narrow_screens_get_their_own_top_reserve():
    """页标题折行后顶部更高：768 档实测 178、430 档实测 242。"""
    assert declaration(only_rule_in("max-width: 900px", ".wh-interface"),
                       "--oams-embed-reserve-top") == "178px"
    assert declaration(only_rule_in("max-width: 760px", ".wh-interface"),
                       "--oams-embed-reserve-top") == "242px"


def test_the_embed_block_wears_the_module_surface():
    block = only_rule(".wh-embed")
    assert declaration(block, "padding") == "16px"
    assert declaration(block, "background") == "var(--oams-bg)"
    assert declaration(block, "border") == "1px solid var(--oams-line)"
    assert declaration(block, "border-radius") == "var(--oams-radius)"


def test_the_embed_opens_from_a_floating_button_in_its_corner():
    """页头那行撤掉后「单独打开」浮在右上角：距边 12、30 大豆胶囊一颗。

    层级要卡在中间：高过 iframe 与骨架，低过外壳底栏（30）与开发浮标（60）。
    """
    block = only_rule(".wh-embed")
    assert declaration(block, "position") == "relative"
    floated = only_rule(".wh-embed-open-float")
    assert declaration(floated, "position") == "absolute"
    assert px(floated, "top") == 12
    assert px(floated, "right") == 12
    assert declaration(floated, "z-index") == "20"
    assert px(floated, "height") == 30
    # 2026-11-21：从「文字胶囊」改成图标按钮 —— 30×30 的方框，内距归零，
    # 靠 flex 居中把 16 见方的图标压在正中。宽度也钉死，不能靠内距撑。
    assert px(floated, "width") == 30
    assert declaration(floated, "padding") == "0"
    assert declaration(floated, "justify-content") == "center"
    assert declaration(floated, "box-sizing") == "border-box"
    assert declaration(floated, "border-radius") == "var(--oams-radius-pill)"
    icon = only_rule(".wh-embed-open-float svg")
    assert px(icon, "width") == 16
    assert px(icon, "height") == 16


def test_the_fallback_link_is_the_same_30_pill():
    opened = only_rule(".wh-embed-open")
    assert px(opened, "height") == 30
    # 30 里含 1px 描边，跟上传区那颗线框按钮同一条规矩，否则会多出 2px。
    assert declaration(opened, "box-sizing") == "border-box"
    assert declaration(opened, "border-radius") == "var(--oams-radius-pill)"
    assert declaration(opened, "flex") == "none"


def test_the_embed_body_starts_at_the_block_edge_now_that_the_head_is_gone():
    body = only_rule(".wh-embed-body")
    assert declaration(body, "margin-top") == "0"


def test_the_embed_frame_fills_its_body_without_a_frame_of_its_own():
    frame = only_rule(".wh-embed-frame")
    assert declaration(frame, "width") == "100%"
    assert declaration(frame, "height") == "100%"
    assert declaration(frame, "border") == "0"


def test_the_embed_skeleton_reuses_the_image_shimmer():
    """骨架跟图片块一个观感：同一道白光、同一条动画，不新造名字。"""
    skeleton = only_rule(".wh-embed-skeleton")
    assert declaration(skeleton, "position") == "absolute"
    assert declaration(skeleton, "inset") == "0"
    # 加载态不能是纯白：底色走浅灰 --oams-fill（2026-11-21 老大看的演示站）。
    assert declaration(skeleton, "background") == "var(--oams-fill)"
    sweep = only_rule(".wh-embed-skeleton::after")
    assert "var(--oams-skeleton-shine)" in declaration(sweep, "background")
    assert declaration(sweep, "animation").startswith("wh-image-skeleton-sweep ")
    still = only_rule_in("prefers-reduced-motion: reduce", ".wh-embed-skeleton::after")
    assert still.decls["animation"] == "none"
    assert still.decls["background"] == "none"


def test_the_embed_fallback_centres_one_line_and_one_outline_button():
    fallback = only_rule(".wh-embed-fallback")
    assert declaration(fallback, "position") == "absolute"
    assert declaration(fallback, "inset") == "0"
    assert declaration(fallback, "display") == "flex"
    assert declaration(fallback, "flex-direction") == "column"
    assert declaration(fallback, "align-items") == "center"
    assert declaration(fallback, "justify-content") == "center"
    assert declaration(fallback, "gap") == "var(--oams-gap)"
    assert declaration(fallback, "color") == "var(--oams-muted)"
    # 兜底多半是 <p>：不抹掉段落外边距，绝对定位的 inset:0 会被顶偏。
    assert declaration(fallback, "margin") == "0"


# --- 模块：board（看板，2026-11-20） ----------------------------------------


def test_the_board_column_width_is_a_token():
    assert declaration(_token_rule(), "--oams-board-col-w") == "280px"
    assert declaration(_token_rule(), "--oams-board-col-min") == "220px"


def test_board_columns_are_one_row_of_fixed_width_columns():
    cols = only_rule(".wh-board-cols")
    assert declaration(cols, "display") == "flex"
    assert declaration(cols, "flex-wrap") == "nowrap"
    assert declaration(cols, "gap") == "var(--oams-gap)"
    assert declaration(cols, "align-items") == "flex-start"

    col = only_rule(".wh-board-col")
    assert declaration(col, "flex") == "0 1 var(--oams-board-col-w)"
    assert declaration(col, "min-width") == "var(--oams-board-col-min)"
    assert px(col, "padding") == 12
    assert declaration(col, "border-radius") == "var(--oams-radius)"
    assert declaration(col, "border") == "1px solid var(--oams-line)"


def test_a_board_card_is_one_link_at_the_inner_radius():
    card = only_rule(".wh-board-card")
    assert declaration(card, "border-radius") == "var(--oams-radius-sm)"
    assert px(card, "padding") == 12
    assert declaration(card, "text-decoration") == "none"
    assert declaration(card, "min-width") == "0"
    assert declaration(card, "display") == "flex"

    cards = only_rule(".wh-board-cards")
    assert declaration(cards, "gap") == "8px"


def test_a_long_board_title_shortens_instead_of_widening_the_card():
    title = only_rule(".wh-board-card-title")
    assert declaration(title, "overflow") == "hidden"
    assert declaration(title, "text-overflow") == "ellipsis"
    assert declaration(title, "white-space") == "nowrap"


def test_the_board_scrolls_sideways_instead_of_wrapping_to_a_second_row():
    """任何宽度都不换行：五列在 1440 上放不下时横滚，别让最后一列掉到第二行。
    3 列放得下就不滚；滚条一律不露。"""
    cols = only_rule(".wh-board-cols")
    assert declaration(cols, "flex-wrap") == "nowrap"
    assert declaration(cols, "overflow-x") == "auto"
    assert declaration(cols, "scrollbar-width") == "none"

    # 滚条隐藏那条也得在（Safari/Chrome 走伪元素，不认 scrollbar-width）
    bars = [r for r in TOP_LEVEL if ".wh-board-cols::-webkit-scrollbar" in r.selectors]
    assert len(bars) == 1
    assert declaration(bars[0], "display") == "none"


def test_the_notice_bar_is_one_line_at_the_control_baseline():
    """收起时一行 30：上下各 6 内距 + 18 行高；条自己就是那块面（18 圆角、1px 描边），
    不再套一层卡面。"""
    bar = only_rule(".wh-notice-bar")
    assert declaration(bar, "border-radius") == "var(--oams-radius)"
    assert declaration(bar, "border") == "1px solid var(--oams-line)"
    assert declaration(bar, "background") == "var(--oams-fill)"
    assert declaration(bar, "overflow") == "hidden"

    warn = only_rule(".wh-notice-bar.is-warn")
    assert declaration(warn, "background") == "var(--oams-warning-soft)"
    assert declaration(warn, "border-color") == "var(--oams-warning-line)"
    # 暖底与中性底用的都是已有令牌，没有新造颜色
    assert "#" not in declaration(warn, "background")

    summ = only_rule(".wh-notice-sum")
    assert declaration(summ, "display") == "flex"
    assert declaration(summ, "align-items") == "flex-start"
    assert declaration(summ, "gap") == "var(--oams-gap)"
    assert px(summ, "min-height") == 30
    assert declaration(summ, "padding") == "6px 12px"
    assert declaration(summ, "list-style") == "none"


def test_the_notice_dot_is_a_token_wide_dot_and_the_text_may_wrap():
    dot = only_rule(".wh-notice-dot")
    assert declaration(dot, "flex") == "none"
    assert declaration(dot, "width") == "var(--oams-notice-dot)"
    assert declaration(dot, "height") == "var(--oams-notice-dot)"
    assert declaration(dot, "border-radius") == "var(--oams-radius-pill)"
    assert px(dot, "margin-top") == 5

    text = only_rule(".wh-notice-text")
    assert declaration(text, "flex") == "1 1 auto"
    assert declaration(text, "min-width") == "0"
    # 文案折行：不许被省略号吃掉、也不许横向撑破
    assert "white-space" not in text.decls
    assert "text-overflow" not in text.decls
    assert declaration(text, "overflow-wrap") == "anywhere"

    more = only_rule(".wh-notice-more")
    assert declaration(more, "flex") == "none"
    assert declaration(more, "white-space") == "nowrap"


def test_notice_items_are_inner_radius_rows_inside_the_bar():
    items = only_rule(".wh-notice-items")
    assert declaration(items, "display") == "flex"
    assert declaration(items, "flex-direction") == "column"
    assert declaration(items, "gap") == "8px"
    assert declaration(items, "padding") == "0 12px 12px"

    item = only_rule(".wh-notice-item")
    assert declaration(item, "border-radius") == "var(--oams-radius-sm)"
    assert px(item, "min-height") == 30
    assert declaration(item, "padding") == "0 12px"
    assert declaration(item, "text-decoration") == "none"
    assert declaration(item, "background") == "var(--oams-bg)"
