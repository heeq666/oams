"""多页容器（`tabs`）：一页装几个子页，地址记着当前在第几页。

老的 `tabs` 一次把每一页都渲出来、靠 CSS 藏起别的页：刷新回第 1 页、地址没法分享
到「填单」那一页，而且外壳拿到的「这一页有没有录入块」是整页口径——作者把清单和
登记分到两个子页，切到清单时页顶还挂着一张录入表单。

现在切换是整页 GET：`?tab=<key>`（没写 `keys` 就是序号 1、2…），只画当前那一页；
没写或写错都回第 1 页。切子页的地址只带 `?tab=`，记录列表的翻页/详情地址反过来要
把 `tab` 带上——否则从第 2 个子页翻一页就退回第 1 个。
"""

from __future__ import annotations

import types

import pytest

import oams.api  # noqa: F401  (先导 api：web 与 api 互相 import，单独 import web 会成环)
from oams import descriptor as descriptor_mod, render

from test_render_modules import AGGREGATES, LEAF, VALUES, page
from test_review_stages import DESIGN_AUTHOR, room  # noqa: F401  (fixture：真库里的部门与人)

RECORD = {"key": "list", "type": "record_list", "params": {"fields": []}}
ENTRY = {"key": "item", "type": "progress_row"}
PAGES = {"key": "pages"}


def _note(key: str, text: str) -> dict:
    return {"key": key, "type": "note_block", "params": {"text": text}}


def _two_pages(**params) -> dict:
    params.setdefault("labels", ["清单", "登记"])
    return {"key": "pages", "type": "tabs", "params": params,
            "children": [_note("note-a", "清单里的字"), _note("note-b", "登记里的字")]}


def _request(path: str = "/interfaces/b2f3a1c0", **query) -> types.SimpleNamespace:
    return types.SimpleNamespace(url=types.SimpleNamespace(path=path),
                                 query_params={key: str(value) for key, value in query.items()})


def _state(request=None, **extra):
    state = render._RenderState(
        descriptor={}, values={}, aggregates={}, mode="edit", fields_by_key={},
        key_by_standard={}, status_words=(), seen_fields={}, request=request, **extra)
    return render._STATE.set(state)


# --------------------------------------------------------------------------- #
# 只画当前那一页
# --------------------------------------------------------------------------- #

def test_only_the_page_in_the_address_draws():
    rendered = render.render_interface(page(_two_pages()), VALUES, AGGREGATES)

    assert "清单里的字" in rendered
    assert "登记里的字" not in rendered       # 没被切到的那一页不出现


def test_a_key_in_the_address_picks_that_page():
    tabs = _two_pages(keys=["list", "fill"])
    rendered = render.render_interface(page(tabs), VALUES, AGGREGATES,
                                       request=_request(tab="fill"))

    assert "登记里的字" in rendered
    assert "清单里的字" not in rendered


def test_a_number_also_picks_the_page():
    """没写 keys 的时候，地址里就是序号（1 起）：旧描述符一行都不用改。"""
    rendered = render.render_interface(page(_two_pages()), VALUES, AGGREGATES,
                                       request=_request(tab="2"))

    assert "登记里的字" in rendered
    assert "清单里的字" not in rendered


@pytest.mark.parametrize("wanted", ["nope", "9", "", "  "])
def test_an_unknown_page_falls_back_to_the_first(wanted):
    rendered = render.render_interface(page(_two_pages(keys=["list", "fill"])),
                                       VALUES, AGGREGATES, request=_request(tab=wanted))

    assert "清单里的字" in rendered
    assert "登记里的字" not in rendered


# --------------------------------------------------------------------------- #
# 切换条的数据（helper，模板上下文仍是五键）
# --------------------------------------------------------------------------- #

def test_every_tab_is_listed_with_its_own_address():
    tabs = _two_pages(keys=["list", "fill"])
    token = _state(_request(tab="fill"))
    try:
        state = render.tabs_state(tabs)
    finally:
        render._STATE.reset(token)

    assert state["current"] == "fill"
    assert [tab["title"] for tab in state["tabs"]] == ["清单", "登记"]
    assert [tab["key"] for tab in state["tabs"]] == ["list", "fill"]
    assert [tab["href"] for tab in state["tabs"]] == [
        "/interfaces/b2f3a1c0", "/interfaces/b2f3a1c0?tab=fill"]
    assert [tab["active"] for tab in state["tabs"]] == [False, True]


def test_the_switch_link_carries_only_the_tab():
    """换子页回到那一页的干净开头：页码、筛选、详情都不带过去。"""
    token = _state(_request(tab="list", page="2", sort="title_asc", record="abc"))
    try:
        state = render.tabs_state(_two_pages(keys=["list", "fill"]))
    finally:
        render._STATE.reset(token)

    assert state["tabs"][1]["href"] == "/interfaces/b2f3a1c0?tab=fill"
    # 第 1 页是裸地址：默认值不写进地址，跟记录列表翻页同一条口径。
    assert state["tabs"][0]["href"] == "/interfaces/b2f3a1c0"


def test_without_a_page_request_there_are_no_links():
    """预览、只读视角没有整页请求：不给地址，模板画成纯文字。"""
    token = _state(None)
    try:
        state = render.tabs_state(_two_pages())
    finally:
        render._STATE.reset(token)

    assert [tab["href"] for tab in state["tabs"]] == ["", ""]


def test_the_helper_is_a_jinja_global_and_knows_the_group_being_drawn():
    assert render._ENV.globals["tabs_state"] is render.tabs_state
    # 没有正在画的子页容器：给空，不是抛错。
    assert render.tabs_state() == {"tabs": [], "current": ""}
    # 渲染器画到某一组时把它记在栈上，模板不用把 module 传进来。
    tabs = _two_pages(keys=["list", "fill"])
    token = _state(_request(tab="list"))
    stack = render._TABS_STACK.set((tabs,))
    try:
        assert render.tabs_state()["current"] == "list"
    finally:
        render._TABS_STACK.reset(stack)
        render._STATE.reset(token)


# --------------------------------------------------------------------------- #
# 当前子页决定「这一页收不收数据」
# --------------------------------------------------------------------------- #

def _split_descriptor() -> dict:
    """一份真能过校验、也真能建页的定义：清单在子页 1，录入块在子页 2。"""
    from test_record_modules import _descriptor as valid_descriptor

    return valid_descriptor({"key": "pages", "type": "tabs",
                             "params": {"labels": ["清单", "登记"], "keys": ["list", "fill"]},
                             "children": [RECORD, ENTRY]})


def test_the_current_page_decides_whether_the_page_collects_entries():
    descriptor = _split_descriptor()

    assert render.has_entry_modules(descriptor, "list") is False
    assert render.has_entry_modules(descriptor, "fill") is True
    # 没有多页容器的页面行为不变：整页都算。
    assert render.has_entry_modules(page(ENTRY)) is True
    assert render.has_entry_modules(page(RECORD)) is False


def test_the_list_page_gets_no_inputs_while_the_entry_page_does():
    """切到清单子页时页顶不该有表单，也不该补输入框；切到登记就都回来。"""
    # 渲染层这条用一份「字段多、录入块只画其中几个」的定义：正好有没被画到的字段。
    descriptor = page({"key": "pages", "type": "tabs",
                       "params": {"labels": ["清单", "登记"], "keys": ["list", "fill"]},
                       "children": [RECORD, ENTRY]})

    on_list = render.render_interface(descriptor, {}, {}, include_unbound=True,
                                      request=_request(tab="list"))
    on_fill = render.render_interface(descriptor, {}, {}, include_unbound=True,
                                      request=_request(tab="fill"))

    assert "wh-unshown-fields" not in on_list
    assert "wh-unshown-fields" in on_fill
    assert 'name="f_title"' not in on_list
    assert 'name="f_title"' in on_fill


# --------------------------------------------------------------------------- #
# 记录列表的地址要记住在第几个子页
# --------------------------------------------------------------------------- #

def test_records_links_keep_the_current_page():
    records = {"page": 2, "sort": "reported_at_desc", "show_mine": False}
    token = _state(_request(tab="fill"), records=records)
    try:
        assert render.records_page_href(3) == "/interfaces/b2f3a1c0?tab=fill&page=3"
        assert render.record_href("abc") == "/interfaces/b2f3a1c0?tab=fill&page=2&record=abc"
        assert render.records_mine_href() == "/interfaces/b2f3a1c0?tab=fill&show_mine=1"
    finally:
        render._STATE.reset(token)


# --------------------------------------------------------------------------- #
# `keys` 写错了当场报：它只用来记地址，错了页面只会莫名跳回第 1 页
# --------------------------------------------------------------------------- #

def _problems(tree: dict) -> list[str]:
    """在一份真能过校验的页面定义上换掉模块树，只看这次改动报了什么。"""
    from test_record_modules import _descriptor as valid_descriptor

    return descriptor_mod.validate_descriptor(valid_descriptor(tree))


def test_keys_must_line_up_with_labels():
    problems = _problems(_two_pages(keys=["only-one"]))

    assert problems, "keys 比 labels 少，应当报"
    assert any("keys" in problem for problem in problems), problems


def test_a_duplicate_key_is_refused():
    problems = _problems(_two_pages(keys=["list", "list"]))

    assert problems
    assert any("重名" in problem for problem in problems), problems


def test_keys_are_optional():
    assert _problems(_two_pages()) == []


def test_a_page_full_of_columns_and_cards_fits_inside_a_tab():
    """子页里要能直接放完整布局：tabs > columns > card > 叶子 合法。"""
    tree = {"key": "pages", "type": "tabs", "params": {"labels": ["清单", "登记"]},
            "children": [
                {"key": "list", "type": "columns", "params": {"columns": 2}, "children": [
                    {"key": "left", "type": "card", "params": {"title": "本周打样"},
                     "children": [_note("a", "左边")]},
                    {"key": "right", "type": "card", "params": {"title": "下周计划"},
                     "children": [_note("b", "右边")]},
                ]},
                _note("c", "登记页"),
            ]}

    assert _problems(tree) == []


def test_tabs_must_sit_at_the_top_of_the_page():
    """嵌在卡片里不行：?tab= 与外壳都只认顶层那一个，一嵌就对不上。"""
    tree = {"key": "board", "type": "card", "params": {"title": "本周"}, "children": [
        {"key": "pages", "type": "tabs", "params": {"labels": ["清单", "登记"]},
         "children": [_note("a", "清单"), _note("b", "登记")]},
    ]}

    problems = _problems(tree)
    assert any("只能放在页面最外层" in problem for problem in problems), problems
    assert _problems({"key": "pages", "type": "tabs",
                      "params": {"labels": ["清单", "登记"]},
                      "children": [_note("a", "清单"), _note("b", "登记")]}) == []


def test_tabs_do_not_loosen_the_depth_gate():
    """壳不占层，别的容器照旧：三列套三列仍然报 LAYOUT_TOO_DEEP。"""
    tree = {"key": "pages", "type": "tabs", "params": {"labels": ["一"]},
            "children": [
                {"key": "c1", "type": "columns", "children": [
                    {"key": "c2", "type": "columns", "children": [
                        {"key": "c3", "type": "columns", "children": [_note("d", "最里")]},
                    ]},
                ]},
            ]}

    problems = _problems(tree)
    assert any(problem.startswith("[LAYOUT_TOO_DEEP]") for problem in problems), problems


def test_every_label_needs_a_page_of_its_own():
    """标签比子页多 = 有个标签点进去是空的：保存时就报，不画成灰片。"""
    problems = _problems({"key": "pages", "type": "tabs",
                          "params": {"labels": ["清单", "登记", "没有内容"]},
                          "children": [_note("a", "清单里的字")]})

    assert problems
    assert any("一一对应" in problem for problem in problems), problems


@pytest.mark.db
def test_switching_pages_decides_whether_the_form_is_drawn(room):
    """真入口看一眼：清单子页没有表单与提交，登记子页两样都在。

    表单在模板里（`{% if can_fill and has_entry_modules %}`），所以这条只能从页面
    看——渲染层的判定上面已经钉住，这里钉的是它真的接上了外壳。
    """
    from test_review_preview import _a_live_page

    descriptor = _split_descriptor()
    interface_id = _a_live_page(room, descriptor=descriptor)
    room["as_"](DESIGN_AUTHOR)
    path = f"/departments/{room['design']}/{interface_id}"

    on_list = room["client"]().get(f"{path}?tab=list")
    on_fill = room["client"]().get(f"{path}?tab=fill")

    assert on_list.status_code == 200, on_list.text[:400]
    assert on_fill.status_code == 200, on_fill.text[:400]
    assert "提交汇报" not in on_list.text
    assert "本页只用于查看" not in on_list.text
    assert "没有可统计的指标" not in on_list.text
    assert "该页面尚无提交记录" not in on_list.text
    assert "提交汇报" in on_fill.text
    assert f'<form method="post" action="{path}">' in on_fill.text
