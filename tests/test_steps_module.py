"""步骤条（`steps`）：把「这一页的流程」写成一行字，2–6 步。

作者写 JSON 时用不了 Jinja 宏——`partials/components.html` 里那条 `steps` 只有写模板
的人能 import。所以流程必须注册成模块，页面作者才拿得到这块积木。

第一版是纯声明：不读记录数据、不跟状态自动走。渲染只认参数（`steps` 与 `current`），
`current` 越界时夹到范围内（真正的写错在发布期被校验器拦下，不会走到渲染）。它是
display 层、`aggregatable` 默认的 `None`：不进公司汇总，也不被只读视角整块剔除。
"""

from __future__ import annotations

import json

from oams import descriptor as descriptor_mod, render

from test_render_modules import AGGREGATES, VALUES, page
from test_review_preview import METRIC_DESCRIPTOR


def _steps(*labels: str, current: int | None = None, **params) -> dict:
    declared = {"steps": list(labels)}
    if current is not None:
        declared["current"] = current
    declared.update(params)
    return {"key": "steps", "type": "steps", "params": declared}


def _valid(*modules: dict) -> dict:
    """一份能过发布期校验的完整 descriptor，只把 modules 换掉。

    `test_render_modules.page()` 是给渲染用的最小文档（没有 `position_codes`
    这些必填顶层键），拿它去 `validate_descriptor` 会先被别的规则拦住，测不到
    这一步要测的东西。
    """
    descriptor = json.loads(json.dumps(METRIC_DESCRIPTOR))
    descriptor["modules"] = list(modules)
    return descriptor


def _problems(*modules: dict) -> list[str]:
    return descriptor_mod.validate_descriptor(_valid(*modules))


# --------------------------------------------------------------------------- #
# 画出来的样子：几步、走到哪一步
# --------------------------------------------------------------------------- #

def test_the_bar_draws_the_declared_steps_and_marks_where_you_are():
    html = render.render_interface(
        page(_steps("接单", "分派", "处理", "验收", "归档", current=3)), VALUES, AGGREGATES)

    assert html.count('class="wh-step ') == 5                     # 五个圆点，一步一个
    assert html.count("is-done") == 2                             # 前两步已过
    assert html.count("is-current") == 1                          # 只有一个「现在」
    assert html.count("is-todo") == 2                             # 后两步未到
    assert html.count('aria-current="step"') == 1
    labels = [label for label in ("接单", "分派", "处理", "验收", "归档") if label in html]
    assert labels == ["接单", "分派", "处理", "验收", "归档"]      # 顺序照写的来
    assert html.index("接单") < html.index("处理") < html.index("归档")
    # 标记落在第 3 步：它前面是实心点，后面是浅色。
    assert 'class="wh-step is-current"' in html


def test_a_current_out_of_range_is_clamped_not_fatal():
    """写 0 或 99 不该让整页渲染失败：夹到第一步 / 最后一步。"""
    first = render.render_interface(page(_steps("提交", "初审", "发布", current=0)),
                                    VALUES, AGGREGATES)
    assert first.count("is-done") == 0
    assert first.count("is-current") == 1
    # 夹到第 1 步：那枚「现在」标记出现在第 2 步的名字之前。
    assert first.index("is-current") < first.index("初审")

    last = render.render_interface(page(_steps("提交", "初审", "发布", current=99)),
                                   VALUES, AGGREGATES)
    assert last.count("is-done") == 2
    assert last.count("is-current") == 1
    # 最后一步是「现在」：它后面没有别的步骤了。
    assert last.index('class="wh-step is-current"') > last.index("初审")


def test_no_current_means_the_first_step():
    html = render.render_interface(page(_steps("提交", "初审", "发布")), VALUES, AGGREGATES)
    assert html.count("is-done") == 0
    assert html.count("is-current") == 1


# --------------------------------------------------------------------------- #
# 发布期校验：步数与写法
# --------------------------------------------------------------------------- #

def test_fewer_than_two_or_more_than_six_steps_is_refused_in_chinese():
    one = _problems(_steps("只有一步"))
    assert any("步骤条要有 2–6 步" in problem and "params.steps" in problem for problem in one)

    seven = _problems(_steps("一", "二", "三", "四", "五", "六", "七"))
    assert any("步骤条要有 2–6 步" in problem for problem in seven)

    assert _problems(_steps("一", "二")) == []
    assert _problems(_steps("一", "二", "三", "四", "五", "六")) == []


def test_steps_is_required_and_current_must_be_a_whole_number():
    missing = _problems({"key": "steps", "type": "steps"})
    assert any("步骤条的 steps 是必填的" in problem for problem in missing)

    not_whole = _problems(_steps("提交", "初审", current="2"))  # type: ignore[arg-type]
    assert any("步骤条的 current 要写整数" in problem for problem in not_whole)

    fractional = _problems(_steps("提交", "初审", current=1.5))  # type: ignore[arg-type]
    assert any("步骤条的 current 要写整数" in problem for problem in fractional)


def test_a_step_without_a_name_is_refused():
    problems = _problems(_steps("提交", "   "))
    assert any("每一步都要有个名字" in problem and "params.steps[1]" in problem
               for problem in problems)


# --------------------------------------------------------------------------- #
# 它不参与录入、不参与汇总
# --------------------------------------------------------------------------- #

def test_steps_is_a_display_block_that_is_not_an_entry_module():
    descriptor = page(_steps("提交", "初审", "发布", current=2))

    assert render.has_entry_modules(descriptor) is False
    assert [module for module in render.entry_modules(descriptor)
            if module.get("type") == "steps"] == []
    spec = render.resolve_spec("steps")
    assert spec is not None and spec.layer == "display"
    assert spec.consumes == () and spec.produces == ()
    assert descriptor_mod.MODULE_REGISTRY["steps"].aggregatable is None


def test_the_bar_still_shows_in_the_read_only_view_and_takes_no_typing():
    descriptor = page(_steps("提交", "初审", "发布", current=2))
    html = render.render_read_only(descriptor, VALUES, AGGREGATES)

    assert "初审" in html
    assert 'class="wh-step is-current"' in html
    assert "<input" not in html and "<select" not in html
