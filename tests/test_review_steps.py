"""审核页的步骤条（2026-11-20）。

只钉两件事：四种审核状态各自把哪一步标成「正在进行」，以及状态不明时整块不画
（不猜、不硬编一步）。渲染的是真模板宏，不是拼出来的字符串。
"""
from __future__ import annotations

import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "app"))

import oams.api  # noqa: F401  —— 先装配好路由
from oams import web  # noqa: E402


def render(stage):
    template = web.TEMPLATES.get_template("partials/review_steps.html")
    return str(template.module.review_steps(stage))


def chips(html: str) -> list[tuple[str, str]]:
    """[(名字, 状态 class)]，按页面上的顺序。"""
    found = re.findall(
        r'<li class="wh-step ([^"]*)"[^>]*>.*?<span class="wh-step-name">([^<]+)</span>',
        html,
        re.S,
    )
    return [(label, classes) for classes, label in found]


def test_a_department_review_marks_the_first_review_as_current():
    html = render("department")
    assert chips(html) == [("提交", "is-done"), ("初审", "is-current"), ("发布", "is-todo")]
    assert html.count('aria-current="step"') == 1


def test_a_company_review_marks_publishing_as_current():
    html = render("company")
    assert chips(html) == [("提交", "is-done"), ("初审", "is-done"), ("发布", "is-current")]


def test_a_published_page_has_every_step_done():
    html = render("published")
    assert chips(html) == [("提交", "is-done"), ("初审", "is-done"), ("发布", "is-done")]
    assert 'aria-current="step"' not in html


def test_an_unknown_stage_draws_nothing():
    for stage in ("", "whatever", None):
        html = render(stage)
        assert "wh-steps" not in html, stage
        assert "提交" not in html


def test_the_bar_carries_the_token_scope_for_shell_pages():
    """审核页不在 .wh-interface 里，令牌挂在 .wh-ui 包裹层上。"""
    html = render("department")
    assert 'class="wh-ui review-steps"' in html


def test_the_review_page_uses_the_shared_step_bar():
    source = (Path(__file__).resolve().parents[1]
              / "app/oams/templates/reviews.html").read_text(encoding="utf-8")
    assert '{% from "partials/review_steps.html" import review_steps %}' in source
    assert "{{ review_steps(p.review_stage) }}" in source
    assert "review_steps(preview_stage)" in source
