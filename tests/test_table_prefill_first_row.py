"""明细表只预填第 1 行（`171ced5`）。

表格模块按 `rows` 连画 1–5 行「填新记录」的空行，它们共用同一份 values。改之前每次
打开页面 5 行都带着同一条记录（`#wh-f-title` 到 `#wh-f-title-5` 一字不差），读的人
以为已经存了 5 条，再点提交又多一条。

判据只用渲染出来的 HTML：一行里 `<input>` 的 `value` 属性就是「这格有值」，`<option
… selected>` 就是「这格选中的词」。不跑浏览器——这是服务端渲染的事，DOM 字符串就是
用户拿到的东西。
"""

from __future__ import annotations

import re
from pathlib import Path

import pytest

import oams.api
from test_review_preview import _a_live_page, _fill_entry
from test_review_stages import (  # noqa: F401  (fixture 由 pytest 收集)
    DESIGN_AUTHOR,
    room,
)

pytestmark = pytest.mark.db

DESCRIPTOR = {
    "schema_version": "0.2",
    "interface_id": "table-prefill-sample",
    "name": "明细表预填样张",
    "org_unit_code": "DESIGN",
    "position_codes": ["DESIGN_LEAD"],
    "capabilities": ["entries:write", "entries:read:dept"],
    "modules": [{"key": "layout", "type": "rows",
                 "children": [{"key": "detail", "type": "table",
                               "params": {"rows": 5, "columns": [
                                   {"key": "title", "label": "科目"},
                                   {"key": "state_word", "label": "状态"},
                                   {"key": "voucher", "label": "凭证号"},
                               ]}}]}],
    "fields": [
        {"key": "title", "label": "科目", "type": "text", "required": True,
         "map_to": "title", "aggregatable": True, "example": "差旅报销"},
        {"key": "state_word", "label": "状态", "type": "enum", "required": True,
         "map_to": "status", "aggregatable": True, "example": "进行中",
         "options": ["进行中", "已完成"]},
        {"key": "voucher", "label": "凭证号", "type": "text", "required": True,
         "map_to": "evidence", "aggregatable": True, "example": "FP-20261102-014"},
    ],
    "status_map": {"进行中": "in_progress", "已完成": "done"},
    "rules": {"evidence_required": False},
    "meta": {"author_position_code": "DESIGN_LEAD", "version": 1,
             "visibility": "department", "review": {"status": "draft"}},
}


def _rows(html: str) -> list[str]:
    """把表格模块里的 5 个 <tr> 切出来（表头那一行是 <th>，不算数据行）。"""

    section = re.search(r"<section[^>]*wh-table-controls.*?</section>", html, re.S)
    assert section, html[:600]
    return [row for row in re.findall(r"<tr[^>]*>(.*?)</tr>", section.group(0), re.S)
            if "<td" in row]


def _filled_values(row: str) -> list[str]:
    """这一行的控件里真正带值的有几个（`value` 属性、非空）。"""

    return [m.group(1) for m in
            (re.search(r'value="([^"]*)"', tag) for tag in re.findall(r"<input[^>]*>", row))
            if m and m.group(1)]


def _selected_words(row: str) -> list[str]:
    return re.findall(r'<option value="([^"]*)" selected>', row)


def test_only_the_first_row_carries_the_last_entry(room):
    """记住的只是「上一行」：第 1 行有值，第 2–5 行整格空着（占位符不算值）。"""

    interface_id = _a_live_page(room, descriptor=DESCRIPTOR)
    room["as_"](DESIGN_AUTHOR)
    _fill_entry(room, interface_id, {
        "title": "差旅报销", "state_word": "已完成", "voucher": "FP-20261102-014",
    })

    page = room["client"]().get(f"/interfaces/{interface_id}")
    assert page.status_code == 200, page.text
    rows = _rows(page.text)
    assert len(rows) == 5, len(rows)

    first, rest = rows[0], rows[1:]
    assert "差旅报销" in _filled_values(first)
    assert "FP-20261102-014" in _filled_values(first)
    assert _selected_words(first) == ["已完成"]

    for index, row in enumerate(rest, start=2):
        assert _filled_values(row) == [], f"第 {index} 行还被预填了：{_filled_values(row)}"
        # 下拉也一样：除第 1 行外都停在「请选择」（value="" 的那个默认项）
        assert _selected_words(row) == [], f"第 {index} 行的下拉被选中了：{_selected_words(row)}"
        # 空白对照：占位符在场，但那是 placeholder 不是 value
        assert 'placeholder="FP-20261102-014"' in row

    # 一行钉死整件事：这条记录的值在整页只出现一次（改之前是 5 次，一行一份）
    assert page.text.count('value="差旅报销"') == 1


# --- 版面判据：带控件的表按「自己有多宽」换行，不按窗口宽（2026-11-10） -------------

CSS = Path(__file__).resolve().parents[1] / "app" / "oams" / "static" / "oams-modules.css"
_COMMENT = re.compile(r"/\*.*?\*/", re.S)


def _css() -> str:
    return _COMMENT.sub("", CSS.read_text(encoding="utf-8"))


def test_control_table_is_a_table_with_one_header():
    """宽档：列名只写一遍（表头在），一条记录一行，格子上不再回显列名。

    2026-11-12 老大看图指出：每行都把「事项 / 金额 / 日期 / 状态」重复一遍、
    行间空得能再塞一行，这不像表格。所以宽档回到真表格：`thead` 是表头组，
    `tr` 是表格行，`td::before` 不再吐列名（`content: none`）。
    """

    css = _css()
    assert re.search(r"\.wh-table-controls \.wh-table thead \{\s*display:\s*table-header-group", css), \
        "宽档的表头必须真的当表头画出来"
    assert re.search(r"\.wh-table-controls \.wh-table tr \{\s*display:\s*table-row", css), \
        "宽档的一条记录就是一行表格行"
    assert re.search(r"\.wh-table-controls \.wh-table td::before \{\s*content:\s*none", css), \
        "宽档不许在格子上重复列名（列名由表头给一份）"
    # 表头底下不画分割线：设计规范里线只用在「带 label 的 divider（当标题，也不画线）」
    # 与「裸 divider（真正的断开）」两处，表头加一道线是混用——2026-11-12 老大指出。
    header = re.search(r"\.wh-table-controls \.wh-table th \{([^}]*)\}", css)
    assert header, "找不到宽档表头的样式块"
    assert "border-bottom: 0" in header.group(1), header.group(1)
    assert "1px" not in header.group(1), "表头底下不许再画分割线"


def test_control_table_falls_back_to_blocks_in_narrow_containers():
    """窄档：退回「一格一块」，每格下限 180，列名靠 data-label 回显。

    判据是**容器自己的宽度**（`@container`），不是窗口宽度：同一张表放进
    `columns: 2` 的半宽卡片，窗口再宽也该按卡片排。还原的是 2026-11-10 那个
    真问题：1440 的窗口 + 660 的卡片 + 6 列，按窗口判断永远不触发，字被截成
    「附」「OA-2026」「https://par」。
    """

    css = _css()
    # 断点要挂在容器上，容器得先声明自己是查询对象
    assert re.search(r"\.wh-table-module \{\s*container-type:\s*inline-size", css), \
        "`.wh-table-module` 必须声明 container-type，否则 @container 不生效"
    block = re.search(r"@container[^{]*\{(.*?)\n\}", css, re.S)
    assert block, "样式表里找不到 @container 窄档"
    body = block.group(1)
    assert ".wh-table-controls .wh-table thead { display: none; }" in body, body
    grid = re.search(r"grid-template-columns:\s*repeat\(auto-fit,\s*minmax\((\d+)px", body)
    assert grid, body
    # 132 是「一格放得下一句 8 个汉字」的下限，填报格里还有下拉箭头与日期控件
    assert int(grid.group(1)) >= 132
    assert "content: attr(data-label)" in body, "窄档要靠 data-label 把列名带回格子上"


def test_control_table_layout_is_not_keyed_on_viewport_width():
    """带控件的表不许出现在任何 `@media` 里——窗口宽不是表格宽。"""

    css = _css()
    for match in re.finditer(r"@media[^{]*\{(.*?)\n\}", css, re.S):
        assert ".wh-table-controls" not in match.group(1), match.group(0)[:200]
