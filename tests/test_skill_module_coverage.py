"""说明书要覆盖注册表里的每一个模块（按「模块清单」的表格行核，不按字面 grep）。

`skills/oams-department-interface/SKILL.md` 是外部 AI 拿到的唯一入口：它照着这份说明书
拼版面。注册表里注册了一个模块、说明书里却一个字没提，那个模块对写页面的人来说就等于
不存在——他会用别的块去凑，或者干脆做不出想要的样子。

判据故意只看**模块清单那几节表格的首列 `type` 值**，跟 `MODULE_REGISTRY` 的 key 集合比
相等。为什么不按词边界 grep：说明书里有 JSON 示例 `{"key": "board", "type": "columns"}`，
示例里的 key 是作者的取名字、不是模块类型；按字面 grep 会让一个没进表格的模块假绿。
2026-11-20 就是这条假绿被指出来，改成按表格行核。

只查模块类型（`MODULE_REGISTRY` 的 key）。`app/oams/templates/partials/components.html`
里那些是模板宏（卡片头、按钮之类），不是模块类型，不算漏。
"""
from __future__ import annotations

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SKILL = ROOT / "skills" / "oams-department-interface" / "SKILL.md"
SECTION = "## 模块清单"
ROW_TYPE = re.compile(r"^`([a-z][a-z0-9_]*)`$")


def _registry_keys() -> set[str]:
    from oams.modules import MODULE_REGISTRY

    return set(MODULE_REGISTRY)


def _module_section(text: str) -> str:
    """「模块清单」那几节：从那个二级标题到下一个二级标题。"""
    start = text.find(SECTION)
    assert start >= 0, f"说明书里找不到 `{SECTION}`"
    rest = text[start + len(SECTION):]
    end = rest.find("\n## ")
    return rest if end < 0 else rest[:end]


def _handbook_types(text: str) -> set[str]:
    """模块清单表格里首列的 `type` 值。表格外的正文与 JSON 示例一律不算。"""
    types: set[str] = set()
    for line in _module_section(text).splitlines():
        stripped = line.strip()
        if not stripped.startswith("|"):
            continue
        cells = [cell.strip() for cell in stripped.strip("|").split("|")]
        if not cells:
            continue
        match = ROW_TYPE.match(cells[0])
        if match and match.group(1) != "type":
            types.add(match.group(1))
    return types


def _story(types: set[str], keys: set[str]) -> str:
    missing = sorted(keys - types)
    extra = sorted(types - keys)
    return f"注册了但清单里没这一行：{missing}；清单里写了但没注册：{extra}"


def test_the_handbook_has_a_module_list() -> None:
    section = _module_section(SKILL.read_text(encoding="utf-8"))
    for heading in ("### 容器", "### 录入块", "### 展示块"):
        assert heading in section, f"模块清单里少了「{heading}」这一节"
    assert len(_handbook_types(SKILL.read_text(encoding="utf-8"))) >= 20, "清单解析出来太空"


def test_every_registered_module_has_a_table_row() -> None:
    types = _handbook_types(SKILL.read_text(encoding="utf-8"))
    keys = _registry_keys()
    assert types == keys, (
        "模块清单的表格行跟注册表对不上——" + _story(types, keys) +
        "。补 `skills/oams-department-interface/SKILL.md`「模块清单」那张表（别改测试、也别删注册）"
    )


def test_a_key_that_only_appears_as_an_example_does_not_count() -> None:
    """正向对照：JSON 示例里的 `{"key": "board"}` 不算「写进说明书了」。"""
    sample = f"""\
{SECTION}

### 展示块

| `type` | 界面上叫什么 |
|---|---|
| `record_list` | 记录列表 |

```json
{{"key": "board", "type": "columns", "order": 1}}
```
"""
    assert _handbook_types(sample) == {"record_list"}, "表格外的示例被算成文档了"


def test_the_gate_would_catch_a_deleted_row() -> None:
    """正向对照：删掉表格里任意一行，同一条判据必须把它报成缺。"""
    text = SKILL.read_text(encoding="utf-8")
    types = _handbook_types(text)
    victim = "record_list" if "record_list" in types else sorted(types)[0]
    prefix = f"| `{victim}` |"
    lines = text.splitlines()
    kept = [line for line in lines if not line.strip().startswith(prefix)]
    assert len(kept) == len(lines) - 1, f"`{victim}` 那一行没被删掉（删掉 {len(lines) - len(kept)} 行）"

    after = _handbook_types("\n".join(kept))
    missing = sorted(_registry_keys() - after)
    assert victim in missing, f"删了 `{victim}` 那一行，判据没报缺（缺的是 {missing}）"
