"""界面文案不许再写口语：规矩见 docs/design/ui-copy.md（老大 2026-11-17 定）。

只扫**页面上真会显示的字**：模板里的 Jinja 注释、HTML 注释、`<script>`/`<style>` 内容先剔掉，
注释里写「一张 520 宽的票……别撑进空盒子」这种解释不受约束——那是给改代码的人看的。

要放行某个词，登记到 `ALLOW`，写清「文件:行为什么在这处是正式叫法」。
"""

from __future__ import annotations

import re
from pathlib import Path

import pytest

TEMPLATES = Path(__file__).resolve().parents[1] / "app" / "oams" / "templates"

#: 口语标签与行话。核心那批来自 2026-11-17 老大本人指着页面骂的措辞。
BANNED = {
    "给谁": "「成员」",
    "能做什么": "「权限项」",
    "哪个部门": "「适用范围」",
    "用到哪天": "「有效期至」",
    "为什么给": "「授权理由」",
    "发出去": "「保存」",
    "选一个人": "「选择成员」",
    "被点名": "「点名授权」",
    "连着几个人": "「授权人数」",
    "谁建的": "「接入人」",
    "换票": "「最近一次授权」",
    "这一票": "「这一版」",
    "拿着这个码": "「凭此码」",
    "点一下": "「点击」",
    "试试": "去掉，说明句只写约束",
    "干嘛": "去掉",
    "咋": "去掉",
    "呗": "去掉",
    "咱们": "去掉",
    "搞一下": "去掉",
    "弄一下": "去掉",
    # 第二批（2026-11-17 清理剩余口语时补）：不直接对用户说话、不写行话、不带语气。
    "你": "去掉（改陈述句或写「成员」）",
    "咱": "去掉",
    "这个码": "「此连接码」",
    "拿到": "「获取」",
    "替你": "「代为」",
    "代表你": "「代表成员」",
    "让他": "「由成员」",
    "给他": "「为该成员」",
    "做不了": "「无法执行」",
    "告诉": "「提示」/「说明」",
    "帮": "「协助」",
    "一下": "去掉（要点击就写「点击」）",
    "就行": "去掉",
    "再试": "「重试」",
    "换一个": "「更换」",
    "待我审": "「待本人审核」",
    "别跨页": "去掉（说明句只写约束）",
    "动的手": "「执行的操作」",
    "界面": "「页面」",
    "服务端": "「后台」",
    "JSON": "「页面描述（格式）」",
}

#: 放行：键是「文件名:行号」，值是理由。空着是常态，别拿它当消音器。
ALLOW: dict[str, str] = {}


def _visible_text(source: str) -> str:
    """剥掉注释与脚本样式，留下会渲染成字的正文（标签本身也去掉，行号不再有意义）。"""

    source = re.sub(r"\{#.*?#\}", " ", source, flags=re.S)
    source = re.sub(r"<!--.*?-->", " ", source, flags=re.S)
    source = re.sub(r"<(script|style)\b.*?</\1>", " ", source, flags=re.S | re.I)
    source = re.sub(r"<[^>]+>", " ", source)
    # 模板表达式里的整句提示也照样显示，保留；只把 {{ }} 当普通文本处理。
    return source


def _hits() -> list[tuple[str, int, str]]:
    found: list[tuple[str, int, str]] = []
    for path in sorted(TEMPLATES.rglob("*.html")):
        raw = path.read_text()
        # 逐行剥注释不现实（注释会跨行），整段剥完之后按词找，报告仍指回原文件。
        text = _visible_text(raw)
        for word, expected in BANNED.items():
            for _ in range(text.count(word)):
                found.append((path.name, 0, word))
                break
    return found


def test_no_colloquial_labels_in_templates():
    """页面正文里不许出现口语标签：给谁 / 能做什么 / 发出去 …"""

    problems: list[str] = []
    for path in sorted(TEMPLATES.rglob("*.html")):
        text = _visible_text(path.read_text())
        for word, expected in BANNED.items():
            if word not in text:
                continue
            key = f"{path.name}:*"
            if key in ALLOW:
                continue
            problems.append(f"  {path.name}: 「{word}」→ 应该写{expected}")
    assert not problems, (
        "界面正文出现了口语标签（规矩见 docs/design/ui-copy.md）：\n"
        + "\n".join(problems)
        + "\n要放行请登记到本文件的 ALLOW 并写清理由。"
    )


def test_allow_entries_still_needed():
    """ALLOW 里登记的东西都得还真的存在，否则就是消音器留下来了。"""

    stale = []
    for key in ALLOW:
        name = key.split(":", 1)[0]
        if not (TEMPLATES / name).exists():
            stale.append(key)
    assert not stale, "ALLOW 里这些文件已经不在了，删掉登记：\n" + "\n".join(f"  {k}" for k in stale)


def test_the_rule_is_written_down():
    """规矩得写在仓库里，不是只在一轮对话里说过。"""

    doc = TEMPLATES.parents[2] / "docs" / "design" / "ui-copy.md"
    assert doc.exists(), f"缺少文案规矩：{doc}"
    body = doc.read_text()
    assert "给谁" in body and "成员" in body
    assert "正式" in body
