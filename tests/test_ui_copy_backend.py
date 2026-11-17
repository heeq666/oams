"""后端写给用户看的那几句，同样按 docs/design/ui-copy.md 的正式说法（老大 2026-11-17 定）。

模板由 `tests/test_ui_copy.py` 盯住；这一份盯后端：`detail=`、`_json_error(...)`、
`_denied(request, ...)`、`_export_refusal(...)`、`quote(...)`、`HTTPException(...)`、
`CollabError(...)` 这些位置上的字符串会原样显示在页面的提示条里（flash / error），
还有换票页勾选清单里的权限项名字（`APP_SCOPE_LABELS` / `COLLAB_SCOPE_LABELS`）。

只扫这些位置：docstring、注释、日志、审计 reason 是给改代码的人和审计员看的，
不在界面口径内（审计 reason 另有 `tests/test_audit_reason_chinese.py` 管）。
`mcp/live.py` 也不在内：那些字是写给调用工具的外部 AI 看的说明书，不是页面文案。
"""

from __future__ import annotations

import re
from pathlib import Path

BACKEND = Path(__file__).resolve().parents[1] / "app" / "oams"
SOURCES = ("web.py", "api.py", "collab.py", "security.py")

#: 界面行话：口语与内部叫法。与 `tests/test_ui_copy.py` 的模板表同源，另加后端常见的几种。
BANNED = {
    "你": "不对着用户说话（用「本人」「请求方」或直接写约束）",
    "咱们": "去掉",
    "票": "「授权」",
    "这一票": "「这一版」",
    "这个": "「该」",
    "那一": "「该」",
    "一下": "去掉",
    "别替": "去掉",
    "让他": "「由…」",
    "试试": "去掉",
    "干嘛": "去掉",
}

#: 放行：键是「文件:行号」，值是理由。空着是常态，别拿它当消音器。
ALLOW: dict[str, str] = {}

#: 这些标记所在的行里出现的字符串，页面上看得见。
MARKERS = (
    "detail=",
    "detail:",
    "_json_error(",
    "_denied(request, ",
    "_export_refusal(",
    "_preview_problem(",
    "quote(",
    "HTTPException(",
    "CollabError(",
    "refuse(",
    "JSONResponse(",
)

#: 权限项名字的字典：它们渲染成换票页的勾选清单。
LABEL_BLOCKS = ("APP_SCOPE_LABELS = {", "COLLAB_SCOPE_LABELS = {", "COLLAB_PLACEHOLDER = {")

LITERAL = re.compile(r'"([^"\\]*(?:\\.[^"\\]*)*)"')


def _visible_strings() -> list[tuple[str, int, str]]:
    found: list[tuple[str, int, str]] = []
    for name in SOURCES:
        path = BACKEND / name
        in_labels = False
        for lineno, line in enumerate(path.read_text().splitlines(), 1):
            code = line.split("  # ")[0]
            if any(code.lstrip().startswith(block) for block in LABEL_BLOCKS):
                in_labels = True
            elif in_labels and code.strip().startswith("}"):
                in_labels = False
            marked = in_labels or any(marker in code for marker in MARKERS)
            if not marked:
                continue
            for text in LITERAL.findall(code):
                if text:
                    found.append((name, lineno, text))
    return found


def test_backend_prompts_use_formal_wording():
    """后端的 flash / error 与权限项名字里，不许出现口语与行话。"""

    problems: list[str] = []
    for name, lineno, text in _visible_strings():
        if f"{name}:{lineno}" in ALLOW:
            continue
        for word, expected in BANNED.items():
            if word in text:
                problems.append(f"{name}:{lineno} 出现「{word}」→ {expected}：{text}")
    assert not problems, "\n".join(problems)


def test_the_scan_really_reads_something():
    """正向对照：扫不到字说明提取逻辑坏了，那这条用例就是瞎的。"""

    texts = {text for _name, _lineno, text in _visible_strings()}
    assert len(texts) > 50, len(texts)
    assert any("不存在" in text or "已停用" in text for text in texts), sorted(texts)[:20]
