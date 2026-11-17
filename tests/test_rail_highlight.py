"""左栏高亮：停在某一页的详情上时，得亮出它属于哪一项。

`/interfaces/<编号>` 是「部门页面」那一项里的某一页（点进去看详情、看预览），
不是「汇报汇总」；但 `/interfaces/board` 这个名字长得像编号，必须还给「汇报汇总」。
这两条边界一旦弄反，用户看到的是「我明明从部门页面点进来，左栏却没亮」。
"""

from __future__ import annotations

import oams.api


def _rail(path: str, *, departments: bool = True) -> dict[str, dict]:
    items = oams.api._shell_rail(path, {"departments": departments}, [], None, {})
    return {item["label"]: item for item in items}


def test_a_page_detail_lights_up_department_pages_not_the_board() -> None:
    rail = _rail("/interfaces/6f2a1c1e-0d5b-4a6e-9f3c-2b1d0e4a5b6c")
    assert rail["部门页面"]["on"] is True
    assert rail["汇报汇总"]["on"] is False


def test_a_sub_path_of_a_page_detail_keeps_the_same_highlight() -> None:
    rail = _rail("/interfaces/6f2a1c1e-0d5b-4a6e-9f3c-2b1d0e4a5b6c/preview")
    assert rail["部门页面"]["on"] is True
    assert rail["汇报汇总"]["on"] is False


def test_the_board_keeps_its_own_highlight() -> None:
    """`board` 看着像编号，但它是一个独立的屏，不能被详情那条规则抢走。"""
    rail = _rail("/interfaces/board")
    assert rail["汇报汇总"]["on"] is True
    assert rail["部门页面"]["on"] is False


def test_the_two_index_pages_still_light_up_department_pages() -> None:
    for path in ("/interfaces", "/setup/interfaces"):
        rail = _rail(path)
        assert rail["部门页面"]["on"] is True, path
        assert rail["汇报汇总"]["on"] is False, path


def test_the_old_board_screen_keeps_both_items_off() -> None:
    """/board 这一屏的归属还没定，先保持原样：两项都不亮。"""
    rail = _rail("/board")
    assert rail["汇报汇总"]["on"] is False
    assert rail["部门页面"]["on"] is False


def test_without_the_department_page_right_the_item_is_not_offered() -> None:
    rail = _rail("/interfaces/6f2a1c1e-0d5b-4a6e-9f3c-2b1d0e4a5b6c", departments=False)
    assert "部门页面" not in rail
