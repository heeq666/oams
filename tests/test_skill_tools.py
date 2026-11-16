"""说明书（skills/**/SKILL.md）与代码注册表 / 范围常量对账闸门。

- 代码里的每个工具名都必须出现在说明书里（漏了就红，列出漏掉的名字）。
- 说明书里出现的工具名若不在注册表里就红（删了工具忘了删文档）。
- APP_SCOPE_LABELS 的每个 scope 键都必须在说明书里出现一次。
"""

from __future__ import annotations

import re
from pathlib import Path

from oams.api import APP_SCOPE_LABELS
from oams.mcp.server import build_live_registry

ROOT = Path(__file__).resolve().parents[1]
SKILL_FILES = sorted((ROOT / "skills").glob("*/SKILL.md"))
_OAMS_NAME = re.compile(r"\boams_[a-z0-9_]+\b")


def _skill_text() -> str:
    return "\n".join(p.read_text(encoding="utf-8") for p in SKILL_FILES)


def _registered_tool_names() -> set[str]:
    reg = build_live_registry()
    # ToolRegistry 暴露内部映射 _by_name；取其键即全部注册工具名。
    # 只对账 oams_* 前缀的对外工具（沙盒草稿类工具名不带该前缀，说明书不覆盖）。
    return {name for name in reg._by_name.keys() if name.startswith("oams_")}


def _skill_oams_tokens(text: str | None = None) -> set[str]:
    tokens = set(_OAMS_NAME.findall(text if text is not None else _skill_text()))
    registered = _registered_tool_names()
    # 说明书里会演示客户端加前缀后的名字（如 oams_oams_my_work_items = oams_ + 已注册名），
    # 这不是“文档里残留的不存在工具”，排除这种纯前缀叠加形态。
    tokens = {
        t for t in tokens
        if not (t.startswith("oams_oams_") and t[len("oams_"):] in registered)
    }
    return tokens


def test_every_registered_tool_is_documented_in_skills():
    """代码注册的工具名，每一个都要在 skills 说明书里出现过。"""
    text = _skill_text()
    missing = sorted(name for name in _registered_tool_names() if name not in text)
    assert not missing, (
        "以下工具已注册但说明书里找不到（请在 skills/**/SKILL.md 补上）：\n"
        + "\n".join(f"- {n}" for n in missing)
    )


def test_every_skill_oams_name_exists_in_registry():
    """说明书里出现的 oams_* 名字，凡不在注册表里的就红（防删工具忘删文档）。"""
    registered = _registered_tool_names()
    unknown = sorted(_skill_oams_tokens() - registered)
    assert not unknown, (
        "以下名字出现在说明书里但注册表没有（工具已删或名字写错）：\n"
        + "\n".join(f"- {n}" for n in unknown)
    )


def test_every_app_scope_label_key_appears_in_skills():
    """APP_SCOPE_LABELS 的每个 scope 键都要在说明书里出现一次。"""
    text = _skill_text()
    missing = sorted(scope for scope in APP_SCOPE_LABELS if scope not in text)
    assert not missing, (
        "以下范围键在 APP_SCOPE_LABELS 里有定义，但说明书里一次都没出现：\n"
        + "\n".join(f"- {s}" for s in missing)
    )
