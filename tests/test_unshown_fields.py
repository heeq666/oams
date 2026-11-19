"""没被任何模块画到的字段：填报态补成输入框，能填、能落库；空值不占位。

模块只画自己点到的字段。于是「作者声明了 6 个字段、录入块只画 3 列」时，另外 3 个
字段页面上一个输入框都没有——人看不出「这里该填个日期」，只能靠脚本 POST。这种人
为的缺口不能靠作者把每个字段都塞进 columns 来补（记录模块的 columns 是列表的列，
跟录入无关），所以补位块按当前视角决定：

* 填报态（本页真有录入型模块）：没被画到的字段补成能填的控件，空值也画——否则人
  仍然看不出该填什么；
* 查看态 / 只读态：只补**有值**的那些，空值不占位（空行会把一页字撑散）；
* 预览态：一根都不补，审的是定义，不是某一版的真实数据；
* 一页只有查看块（记录列表/详情）：不补输入框——它本来就不收数据。

这四条各一条用例；落库那条走真入口 POST，不是把值拼进 SQL 再断言 SQL 能用。
"""

from __future__ import annotations

import json

import pytest

import oams.api  # noqa: F401  (先导 api：web 与 api 互相 import，单独 import web 会成环)
from oams import render
from test_review_preview import METRIC_DESCRIPTOR, _a_live_page, _fill_entry
from test_review_stages import DESIGN_AUTHOR, room  # noqa: F401

pytestmark = pytest.mark.db

#: 录入块（进度行）画 title / status / progress_value / evidence / note 这五个，
#: `due_at` 一个模块都没点到——它就是「页面上根本没有输入框」的那个字段。
DUE_AT = {"key": "due_at", "label": "计划完成", "type": "date", "required": False,
          "map_to": "due_at", "aggregatable": False, "example": "2026-12-01"}


def _descriptor(*modules) -> dict:
    wanted = json.loads(json.dumps(METRIC_DESCRIPTOR))
    wanted["fields"] = list(wanted["fields"]) + [dict(DUE_AT)]
    wanted["modules"] = list(modules) or [{"key": "item", "type": "progress_row"}]
    return wanted


def _view_only_descriptor() -> dict:
    return _descriptor({"key": "list", "type": "record_list", "params": {"fields": []}},
                       {"key": "detail", "type": "record_detail", "params": {"fields": []}})


def test_a_field_no_module_draws_gets_an_input_on_the_fill_page():
    rendered = render.render_interface(_descriptor(), values={}, include_unbound=True)

    assert 'name="due_at"' in rendered
    # 标签用作者写的那句话：人看着「计划完成」才知道该填什么，不是看着字段 key。
    assert "计划完成" in rendered
    # 正控：录入块自己的控件照常在，补位块不是把整页替换掉了。
    assert 'name="title"' in rendered
    assert 'name="state_word"' in rendered


def test_a_page_with_only_view_blocks_gets_no_such_inputs():
    """只有记录列表的页面上，补位块不许冒出输入框：这页不收数据。"""

    rendered = render.render_interface(_view_only_descriptor(), values={},
                                       include_unbound=True)

    assert "wh-unshown-fields" not in rendered
    assert 'name="due_at"' not in rendered
    assert 'name="title"' not in rendered


def test_an_empty_unshown_field_takes_no_row_in_the_read_only_view():
    descriptor = _descriptor()

    empty = render._render(descriptor, {}, {}, mode="readonly", include_unbound=True)
    filled = render._render(descriptor, {"due_at": "2026-12-01"}, {},
                            mode="readonly", include_unbound=True)

    assert "计划完成" not in empty
    assert "计划完成" in filled
    assert "2026-12-01" in filled
    # 只读视角一个控件都不许有。
    assert 'name="due_at"' not in filled


def test_the_preview_view_never_adds_unshown_rows():
    rendered = render._render(_descriptor(), {}, {}, mode="preview", include_unbound=True)

    assert "wh-unshown-fields" not in rendered
    assert "计划完成" not in rendered


def test_what_the_person_types_there_lands_in_the_entry(room):
    """填进去能落库：走真入口 POST，再回库里看那一格。"""

    descriptor = _descriptor()
    page = _a_live_page(room, descriptor=descriptor)
    room["as_"](DESIGN_AUTHOR)

    _fill_entry(room, page, {"title": "AW26-001", "state_word": "进行中",
                             "due_at": "2026-12-01"})

    row = room["conn"].execute(
        """SELECT title, extra FROM oams.interface_entries
            WHERE interface_id = %s AND status_entry = 'active'
            ORDER BY reported_at DESC, entry_id DESC LIMIT 1""", (page,)).fetchone()
    assert row["title"] == "AW26-001"
    assert row["extra"]["due_at"] == "2026-12-01"
