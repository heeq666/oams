"""文本域不许被拖出卡片（2026-11-12 老大踩到）。

`textarea` 的默认 `resize` 是 `both`：拖右下角会把新宽度写成 inline `width`，
绕过 `width: 100%`，于是框能横着拉出卡片（截图里 1728 窗口拉出 200 多像素）。
往下的拉法没问题——高度在正常流里，卡片会跟着长；横着拉才会破坏版面。

所以全局 textarea 只许 `resize: vertical`，再加 `max-width: 100%` 兜底，
并且哪个样式表都不许再写回 `resize: both/horizontal`。纯静态，不起浏览器。
"""
from __future__ import annotations

import re
from pathlib import Path

import pytest

REPO_ROOT = Path(__file__).resolve().parents[1]
BASE_TEMPLATE = REPO_ROOT / "app" / "oams" / "templates" / "base.html"
STATIC_DIR = REPO_ROOT / "app" / "oams" / "static"

_COMMENT = re.compile(r"/\*.*?\*/", re.S)


def _blank_comments(css: str) -> str:
    """把注释换成等长空白：注释里写着 `resize: both` 不算数。"""
    return _COMMENT.sub(lambda m: re.sub(r"[^\n]", " ", m.group(0)), css)


def _rules_for(css: str, selector: str) -> list[dict[str, str]]:
    """选择器「整条等于 selector」的规则体解析成声明字典（顶层写法）。"""
    found: list[dict[str, str]] = []
    pattern = re.compile(r"(?<![-\w.#])" + re.escape(selector) + r"\s*\{([^{}]*)\}")
    for match in pattern.finditer(css):
        decls: dict[str, str] = {}
        for chunk in match.group(1).split(";"):
            prop, sep, value = chunk.partition(":")
            if sep and prop.strip():
                decls[prop.strip().lower()] = value.strip()
        found.append(decls)
    return found


def test_the_global_textarea_only_stretches_downwards():
    css = _blank_comments(BASE_TEMPLATE.read_text(encoding="utf-8"))
    bodies = _rules_for(css, "textarea")
    assert bodies, "base.html 里找不到全局 textarea 规则"

    stretching = [decls for decls in bodies if decls.get("resize") == "vertical"]
    assert stretching, (
        "全局 textarea 必须是 resize: vertical；"
        f"现在的写法是 {bodies}（缺省 both 会让框被横着拉出卡片）"
    )
    assert stretching[0].get("max-width") == "100%", (
        "全局 textarea 还要 max-width: 100% 兜底，"
        f"否则别的路径写死宽度仍会越界；现在是 {stretching[0]}"
    )


def test_nothing_opts_back_into_sideways_resize():
    sheets = [BASE_TEMPLATE, *sorted(STATIC_DIR.glob("*.css"))]
    offenders: list[str] = []
    for path in sheets:
        css = _blank_comments(path.read_text(encoding="utf-8"))
        for match in re.finditer(r"resize\s*:\s*(both|horizontal)\b", css):
            line = css.count("\n", 0, match.start()) + 1
            offenders.append(f"{path.name}:{line} {match.group(0)}")
    assert not offenders, (
        "没有任何地方该允许横向缩放（那会绕过 width:100%、把控件拉出卡片）："
        + "; ".join(offenders)
    )


def test_collab_mention_popup_honors_hidden_attribute():
    css = _blank_comments((STATIC_DIR / "oams-collab.css").read_text(encoding="utf-8"))
    hidden_rules = _rules_for(css, ".collab-mention-pop[hidden]")
    visible_rules = _rules_for(css, ".collab-mention-pop")
    assert hidden_rules and hidden_rules[-1].get("display") == "none"
    assert visible_rules and visible_rules[-1].get("display") == "flex"

    template = (REPO_ROOT / "app" / "oams" / "templates" / "collab" / "composer.html").read_text(encoding="utf-8")
    assert 'id="collab-mention-pop"' in template
    assert 'aria-label="选择要提醒的人" hidden' in template
    assert "host.hidden = false" in template


def test_the_shell_still_keeps_the_collab_composer_lock():
    """协作室那条 `resize: none` 是另一处有意为之（一句话输入框），别被上面的规则冲掉。"""
    css = _blank_comments((STATIC_DIR / "oams-collab.css").read_text(encoding="utf-8"))
    assert re.search(r"\.collab-composer\s+textarea\s*\{[^{}]*resize\s*:\s*none", css), (
        "协作室输入框的 resize: none 不见了"
    )
