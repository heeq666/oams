"""嵌入系统（`embed_frame`）：把部门已经有的第三方系统整块挂进这一页。

外壳照旧（顶栏、左栏、底栏都在），内容区让给对方；这一页只摆这一块时是「铺满页」
（`render.bare_page`：外壳不垫白卡、不留白），右上角一颗浮动的「单独打开」。它是 display 层、`aggregatable` 默认的 `None`：不进录入块（它不产生任何字段
值）、不进公司汇总。

这个模块的价值一半在安全面，用例一半也在那儿：

- 地址只收 https 完整网址：`javascript:` / `data:` / `//host` / `http://` 发布期就拒；
- 本站自己的页面不许这样嵌（同源 iframe + allow-same-origin + allow-scripts 能爬到外层
  页面改 DOM、读会话），渲染期判同源、判中不画 iframe；
- 反过来我们也不许被外面嵌：所有响应带 `X-Frame-Options: SAMEORIGIN`。

不做域名白名单（老大定的）：地址随页面走审核，谁审这页谁看得到地址，改地址就是新版本、
要重审。
"""

from __future__ import annotations

import json

import pytest
from starlette.datastructures import URL
from starlette.testclient import TestClient

from oams import api as api_mod, descriptor as descriptor_mod, modules, render, web

from test_render_modules import AGGREGATES, VALUES, page
from test_review_preview import METRIC_DESCRIPTOR
from test_review_stages import DESIGN_AUTHOR, room  # noqa: F401  (fixture)


def _embed(url: str = "https://example.com/itsm", **params) -> dict:
    declared = {"url": url}
    declared.update(params)
    return {"key": "embed_frame", "type": "embed_frame", "params": declared}


def _valid(*modules_in_page: dict) -> dict:
    """一份能过发布期校验的完整 descriptor，只把 modules 换掉（理由见 steps 用例）。"""
    descriptor = json.loads(json.dumps(METRIC_DESCRIPTOR))
    descriptor["modules"] = list(modules_in_page)
    return descriptor


def _problems(*modules_in_page: dict) -> list[str]:
    return descriptor_mod.validate_descriptor(_valid(*modules_in_page))


def _request(url: str = "https://oams.example.com/departments/x"):
    """只带 `url` 的假请求：渲染层只读它的 scheme/hostname/port。"""
    class _Req:
        pass
    req = _Req()
    req.url = URL(url)
    return req


# --------------------------------------------------------------------------- #
# 发布期：地址与标题
# --------------------------------------------------------------------------- #

@pytest.mark.parametrize("bad", [
    "http://example.com/itsm",           # https 页面里是混合内容，只会一片空白
    "javascript:alert(1)",               # 脚本注入
    "data:text/html,<b>x</b>",           # 内联文档
    "//example.com/itsm",                # 协议相对：跟着外层页面的 scheme 走
    "example.com/itsm",                  # 没写协议
    "https://",                          # 没有主机
    "https://example.com/a b",           # 地址里有空格
])
def test_an_address_that_is_not_a_full_https_url_is_refused(bad):
    problems = _problems(_embed(bad))
    assert any("嵌入地址" in p for p in problems), problems


def test_a_full_https_address_is_accepted():
    assert [p for p in _problems(_embed("https://example.com/itsm")) if "嵌入" in p] == []


def test_a_title_longer_than_forty_characters_is_refused():
    problems = _problems(_embed(title="长" * 41))
    assert any("标题最多 40 字" in p for p in problems), problems
    assert [p for p in _problems(_embed(title="长" * 40)) if "标题" in p] == []


# --------------------------------------------------------------------------- #
# 画出来的样子
# --------------------------------------------------------------------------- #

def test_the_float_open_button_and_the_iframe_carry_what_the_author_wrote():
    html = render.render_interface(
        page(_embed("https://example.com/itsm", title="工单系统")), VALUES, AGGREGATES)

    # 页头那行已经去掉：名字只在 iframe 的 title 与浮动按钮的 title 里，不占一行。
    assert "wh-embed-head" not in html and "wh-embed-title" not in html
    assert 'class="wh-embed-open-float"' in html
    assert 'href="https://example.com/itsm"' in html
    assert 'target="_blank"' in html and 'rel="noopener noreferrer"' in html
    assert '<iframe class="wh-embed-frame" src="https://example.com/itsm"' in html
    assert 'title="工单系统"' in html
    # 「单独打开」不再上屏：按钮是一枚图标（方框 + 右上箭头），名字给读屏与 hover。
    assert "wh-embed-open-float" in html and "<svg" in html
    assert 'title="在新标签页打开"' in html and 'aria-label="在新标签页打开"' in html
    assert "单独打开" in html  # 只剩 8 秒兜底那句里的「可以单独打开查看」


def test_the_frame_cannot_navigate_the_page_or_lock_the_pointer():
    html = render.render_interface(_page_for(_embed()), VALUES, AGGREGATES)
    assert 'sandbox="allow-scripts allow-forms allow-same-origin allow-popups allow-downloads"' in html
    for forbidden in ("allow-top-navigation", "allow-modals", "allow-pointer-lock"):
        assert forbidden not in html
    assert 'referrerpolicy="no-referrer"' in html


def test_the_skeleton_and_the_eight_second_fallback_are_drawn():
    html = render.render_interface(_page_for(_embed()), VALUES, AGGREGATES)
    assert 'class="wh-embed-skeleton"' in html
    assert "这个地址没能加载，可以单独打开查看" in html
    assert "8000" in html
    # 文案不许写「加载失败」：跨域拿不到真实原因，只能说「没能加载」。
    assert "加载失败" not in html


def test_a_height_below_the_minimum_is_clamped_and_a_bigger_one_is_kept():
    small = render.render_interface(_page_for(_embed(height=100)), VALUES, AGGREGATES)
    assert 'data-height="320"' in small
    big = render.render_interface(_page_for(_embed(height=640)), VALUES, AGGREGATES)
    assert 'data-height="640"' in big
    auto = render.render_interface(_page_for(_embed()), VALUES, AGGREGATES)
    assert 'data-height="' not in auto   # 不写就交给 CSS 撑满内容区


def _page_for(*modules_in_page: dict) -> dict:
    """`test_render_modules.page()` 的别名：这组用例里「一页里就一块」出现太多次。"""
    return page(*modules_in_page)


# --------------------------------------------------------------------------- #
# 同源：本站页面不许这样嵌
# --------------------------------------------------------------------------- #

def test_a_page_of_ours_is_not_embedded():
    html = render.render_interface(
        _page_for(_embed("https://oams.example.com/departments/x")), VALUES, AGGREGATES,
        request=_request("https://oams.example.com/departments/y"))

    assert "<iframe" not in html
    assert "本站页面不能这样嵌入，请直接打开" in html
    # 「单独打开」仍留着：人自己在新标签里打开是安全的（rel=noopener）。
    assert 'href="https://oams.example.com/departments/x"' in html


def test_another_sites_page_is_still_embedded():
    html = render.render_interface(
        _page_for(_embed("https://example.com/itsm")), VALUES, AGGREGATES,
        request=_request("https://oams.example.com/departments/y"))
    assert "<iframe" in html


def test_the_same_split_by_port_or_scheme_is_not_our_own_page():
    html = render.render_interface(
        _page_for(_embed("https://example.com:8443/itsm")), VALUES, AGGREGATES,
        request=_request("https://example.com/departments/y"))
    assert "<iframe" in html


def test_the_preview_view_gets_the_same_guard():
    # 预览也要判同源：审的人看到的那个 iframe 同样是「我们自己的页面」。
    html = render.render_preview(_valid(_embed("https://oams.example.com/departments/x")),
                                 request=_request("https://oams.example.com/interfaces/x/preview"))
    assert "<iframe" not in html
    assert "本站页面不能这样嵌入，请直接打开" in html


def test_every_response_refuses_to_be_framed_elsewhere():
    # 反过来的那半条：404 也带得上（风险与状态码无关）。
    client = TestClient(api_mod.app)
    response = client.get("/no-such-page")
    assert response.headers.get("x-frame-options") == "SAMEORIGIN"


# --------------------------------------------------------------------------- #
# 注册表口径
# --------------------------------------------------------------------------- #

def test_embed_is_a_display_block_that_carries_no_field_values():
    spec = modules.MODULE_REGISTRY["embed_frame"]
    assert spec.name == "嵌入系统"
    assert spec.layer == "display"
    assert spec.aggregatable is None
    assert spec.consumes == () and spec.produces == ()

    descriptor = page(_embed())
    assert render.has_entry_modules(descriptor) is False
    assert [m for m in render.entry_modules(descriptor) if m.get("type") == "embed_frame"] == []


def test_the_read_only_view_still_draws_the_frame():
    html = render.render_read_only(_page_for(_embed("https://example.com/itsm")),
                                   VALUES, AGGREGATES)
    assert '<section class="wh-m wh-display wh-embed"' in html
    assert "<input" not in html and "<select" not in html


# --------------------------------------------------------------------------- #
# 铺满页：只摆一块嵌入系统时，外壳不垫白卡、不留白
# --------------------------------------------------------------------------- #

def test_a_page_with_only_one_embed_frame_is_bare():
    assert render.bare_page(page(_embed())) is True


def test_another_display_block_makes_it_a_normal_page():
    modules = list(page(_embed())["modules"]) + [
        {"key": "note", "type": "note_block", "params": {"text": "这一页怎么用"}}]
    descriptor = dict(page(), modules=modules)
    assert render.bare_page(descriptor) is False


def test_an_input_block_makes_it_a_normal_page():
    descriptor = dict(page(), modules=list(page(_embed())["modules"]) + [
        {"key": "form", "type": "metric_input", "params": {
            "field": "f_progress", "label": "进度"}}])
    assert render.bare_page(descriptor) is False


def test_only_the_current_tab_counts():
    tabs = [{"key": "tabs", "type": "tabs", "params": {"labels": ["外部系统", "说明"]},
             "children": [
                 {"key": "one", "type": "card", "params": {"title": "外部系统"},
                  "children": list(page(_embed())["modules"])},
                 {"key": "two", "type": "card", "params": {"title": "说明"},
                  "children": [{"key": "note", "type": "note_block",
                                "params": {"text": "这一页怎么用"}}]},
             ]}]
    descriptor = dict(page(), modules=tabs)
    # 两个子页都是「卡片里装东西」：顶层只有 tabs 一块，不是嵌入页。
    assert render.bare_page(descriptor, "one") is False


def test_the_workbench_context_carries_bare_page():
    """外壳拿到的变量由 serve 那一条路给：这里只钉「判定函数只有一处」。"""
    import inspect

    source = inspect.getsource(web._workbench_page)
    assert "bare_page(page[\"descriptor\"]" in source
    assert "\"bare_page\":" in source

# --------------------------------------------------------------------------- #
# 探活：服务端先问一次地址活不活，打不开就别画一块空白
# --------------------------------------------------------------------------- #

PROBE_URL = "https://example.com/itsm"


def _rendered(reached, *, url: str = PROBE_URL, **params):
    return render.render_interface(_page_for(_embed(url, **params)), VALUES, AGGREGATES,
                                   embeds=reached)


def test_an_address_that_does_not_answer_gets_a_sentence_instead_of_a_blank():
    html = _rendered({PROBE_URL: False})

    assert "这个地址打不开，可以单独打开查看" in html
    assert "<iframe" not in html
    # 也不画骨架：骨架是「正在连」，这里已经知道连不上。
    assert "wh-embed-skeleton" not in html
    # 那颗图标按钮还要在：人自己在新标签里打开仍然是出路。
    assert 'class="wh-embed-open-float"' in html
    assert 'href="https://example.com/itsm"' in html


def test_an_address_that_answers_keeps_its_frame():
    html = _rendered({PROBE_URL: True})
    assert '<iframe class="wh-embed-frame" src="https://example.com/itsm"' in html
    assert "这个地址打不开" not in html


def test_without_a_probe_result_the_frame_is_drawn_as_before():
    # 预览与编辑视角不探活（没有人真在等那一页），照旧画 iframe。
    for reached in (None, {}):
        html = render.render_interface(_page_for(_embed()), VALUES, AGGREGATES, embeds=reached)
        assert "<iframe" in html


def test_only_addresses_worth_probing_are_collected():
    descriptor = dict(page(), modules=[
        _embed("https://example.com/a"),
        _embed("https://example.com/a"),          # 同一个地址：整页只探一次
        _embed("https://example.com/b", probe=False),   # 作者说别探
        _embed("http://example.com/c"),           # 地址本身就不合规，探了白等
    ])
    assert render.embed_targets(descriptor) == ["https://example.com/a"]


def test_our_own_page_is_not_probed():
    descriptor = page(_embed("https://oams.example.com/departments/x"))
    request = _request("https://oams.example.com/departments/y")
    assert render.embed_targets(descriptor, request=request) == []


def test_the_probe_gives_up_when_the_timeout_is_reached():
    import socket
    import time

    listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    listener.bind(("127.0.0.1", 0))
    listener.listen(1)              # 只排队不应答：握手永远等不到回应
    port = listener.getsockname()[1]
    started = time.monotonic()
    try:
        assert web._probe_url(f"https://127.0.0.1:{port}/", timeout=0.3) is False
    finally:
        listener.close()
    assert time.monotonic() - started < 2.0


def test_many_blocks_are_probed_at_once_and_each_url_once():
    import time

    calls: list[str] = []

    def fake(url: str, *, timeout: float) -> bool:
        calls.append(url)
        time.sleep(0.3)
        return True

    started = time.monotonic()
    reached = web._embed_reachability(
        ["https://example.com/a", "https://example.com/b", "https://example.com/a"],
        probe=fake)
    elapsed = time.monotonic() - started

    assert reached == {"https://example.com/a": True, "https://example.com/b": True}
    assert sorted(calls) == ["https://example.com/a", "https://example.com/b"]
    assert elapsed < 0.55          # 串着探要 0.6 秒以上


@pytest.mark.db
def test_a_real_page_asks_the_network_once_and_never_paints_an_empty_frame(room, monkeypatch):
    """整条路：真页请求 → web 探活（这里换成假的）→ 渲染层不画 iframe。"""
    from test_review_preview import _a_live_page

    descriptor = json.loads(json.dumps(METRIC_DESCRIPTOR))
    descriptor["modules"] = [_embed("https://example.invalid/nope")]
    interface_id = _a_live_page(room, descriptor=descriptor)
    asked: list[str] = []

    def dead(url: str, *, timeout: float = 3.0) -> bool:
        asked.append(url)
        return False

    monkeypatch.setattr(web, "_probe_url", dead)
    room["as_"](DESIGN_AUTHOR)
    html = room["client"]().get(
        f"/departments/{room['design']}/{interface_id}").text

    assert asked == ["https://example.invalid/nope"]
    assert "这个地址打不开，可以单独打开查看" in html
    # 只断嵌入块自己的 iframe：外壳里另有一枚凭证预览的 iframe（界面的东西），与这页无关。
    assert '<iframe class="wh-embed-frame"' not in html
    assert 'src="https://example.invalid/nope"' not in html


# --------------------------------------------------------------------------- #
# 底色：顶栏与内容区涂成同一个色（作者声明一次）
# --------------------------------------------------------------------------- #

def _tinted(tint: str, *others: dict) -> dict:
    return dict(page(), modules=[_embed(tint=tint), *others])


@pytest.mark.parametrize("tint,colour,ink", [
    ("light", "#ffffff", "#0a0a0a"),
    ("subtle", "#f5f5f5", "#0a0a0a"),
    ("dark", "#0a0a0a", "#ffffff"),
])
def test_the_three_keywords_resolve_to_the_shell_colours(tint, colour, ink):
    descriptor = _tinted(tint)
    assert render.page_tint(descriptor) == colour
    assert render.page_tint_ink(descriptor) == ink


def test_the_default_is_white_with_dark_text():
    descriptor = page(_embed())
    assert render.page_tint(descriptor) == "#ffffff"
    assert render.page_tint_ink(descriptor) == "#0a0a0a"


def test_a_custom_six_digit_colour_is_taken_and_its_text_colour_follows():
    dark = _tinted("#1f2933")
    assert render.page_tint(dark) == "#1f2933"
    assert render.page_tint_ink(dark) == "#ffffff"
    pale = _tinted("#F0F0F0")
    assert render.page_tint(pale) == "#f0f0f0"      # 统一小写，别在两条路径上写成两种
    assert render.page_tint_ink(pale) == "#0a0a0a"


def test_a_page_with_more_than_the_embed_keeps_the_default_colour():
    descriptor = dict(page(), modules=[
        _embed(tint="dark"),
        {"key": "note", "type": "note_block", "params": {"text": "这一页怎么用"}}])
    assert render.page_tint(descriptor) == "#ffffff"
    assert render.page_tint_ink(descriptor) == "#0a0a0a"


@pytest.mark.parametrize("bad", [
    "rgb(0,0,0)",            # 函数写法：不接
    "var(--oams-fill)",      # 变量：不接
    "#fff",                  # 三位：不接
    "#1f29338f",             # 八位（带透明度）：不接
    "1f2933",                # 没有 #
    "#1f2933;}",             # 注入形状：这是要写进 CSS 的值
    "white",                 # 颜色名：三档关键字之外不接
])
def test_a_colour_that_is_not_a_six_digit_hex_is_refused(bad):
    problems = _problems(_embed(tint=bad))
    assert any("底色只能写" in p for p in problems), problems


def test_a_valid_custom_colour_passes_publish_time_validation():
    assert [p for p in _problems(_embed(tint="#1f2933")) if "底色" in p] == []
    assert [p for p in _problems(_embed(tint="subtle")) if "底色" in p] == []


def test_the_workbench_context_carries_the_tint_pair():
    import inspect

    source = inspect.getsource(web._workbench_page)
    assert '"page_tint":' in source and '"page_tint_ink":' in source
