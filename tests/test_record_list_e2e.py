"""记录列表与详情：在真页面上翻页、只看我提交的、点行看详情、空态、别部门进不来。

这一层钉的是**人看到的那一屏**，不是数据层（数据层在 `test_record_modules.py`）。
一页记录最容易在屏幕上出四种错，四种各有用例：

1. **页数说错**：12 条、每页 10，却说只有 1 页，或者第 1 页就列出 12 行；
   翻到第 2 页要剩 2 行，回到第 1 页要把页码从地址里去掉。
2. **筛选不算数**：「只看我提交的」点下去还是全公司 12 条，或者把我提交的算成别人的。
3. **点开一条看不见那一条**：`?record=` 打开的是别人那条，或者详情里没有上报人。
4. **空页面摆空表格**：一条记录都没有时画一张空表，人以为加载坏了。

第 6 条另算防护：这页归设计部，人事部的人不该打开——而且拒绝要落在路由上，
不是模板里藏一行字。所以这里断的是状态与落点，另配一条正向对照（同一个人打得开
自己部门那页），免得「打不开」只是因为别的原因。

夹具复用 `test_review_stages` 的 `room`：同一套种子世界、同一笔事务（结束回滚）、
同一批真实入口——页面走「建 → 提交 → 初审通过」，记录走填写页自己的表单。
"""

from __future__ import annotations

import re
import uuid

import pytest

from test_record_modules import _descriptor as _module_descriptor, _entry
from test_review_preview import METRIC_DESCRIPTOR, _a_live_page, _fill_entry
from test_review_stages import (  # noqa: F401  (fixture 由 pytest 收集)
    DESIGN_AUTHOR,
    DESIGN_REVIEWER,
    HR_AUTHOR,
    room,
)

pytestmark = pytest.mark.db

#: 每页 10 条：12 条记录正好两页，第 1 页 10 行、第 2 页 2 行。
PAGE_SIZE = 10
TOTAL = 12


def _record_descriptor(*, page_size: int = PAGE_SIZE, title: str = "") -> dict:
    """一页只有「记录列表 + 记录详情」的描述符：字段沿用设计部那份样张。"""

    return {
        "schema_version": "0.2",
        "interface_id": "record-list-sample",
        "name": "记录列表样张",
        "org_unit_code": "DESIGN",
        "position_codes": ["DESIGN_LEAD"],
        "capabilities": ["entries:write", "entries:read:dept"],
        "modules": [
            {"key": "list", "type": "record_list",
             "params": {"fields": [], "page_size": page_size, "title": title}},
            {"key": "detail", "type": "record_detail", "params": {"fields": []}},
        ],
        "fields": [
            {"key": "title", "label": "款号", "type": "text", "required": True,
             "map_to": "title", "aggregatable": True, "example": "AW24-001"},
            {"key": "state_word", "label": "状态", "type": "enum", "required": True,
             "map_to": "status", "aggregatable": True, "example": "进行中",
             "options": ["进行中", "已完成"]},
            {"key": "evidence", "label": "凭据", "type": "text", "required": False,
             "map_to": "evidence", "aggregatable": True, "example": "SY-2410"},
        ],
        "status_map": {"进行中": "in_progress", "已完成": "done"},
        "rules": {"evidence_required": False},
        "meta": {"author_position_code": "DESIGN_LEAD", "version": 1,
                 "visibility": "department", "review": {"status": "draft"}},
    }


def _open(room, interface_id, **query):
    """按当前身份打开这一页（不跟随跳转：拒绝落点是 303，跟过去就看不见了）。"""

    return room["client"]().get(f"/interfaces/{interface_id}", params=query,
                                follow_redirects=False)


def _rows(text: str) -> int:
    """这一屏画了几行记录。"""

    return text.count('class="wh-record-item"')


def _section(text: str, marker: str) -> str:
    """截出某一块模块的 HTML（模板里每块自己一格 <section>）。"""

    start = text.find(marker)
    assert start >= 0, text[:400]
    return text[start:text.find("</section>", start)]


def _titles_on(text: str) -> list[str]:
    """这一屏列表上依次写着哪几条（按屏幕顺序）。"""

    section = _section(text, 'class="wh-m wh-display wh-record-list"')
    return re.findall(r'<span class="wh-record-title">([^<]*)</span>', section)


def _ordered_titles(room, interface_id) -> list[str]:
    """库里按列表该有的顺序（新的在前）排一遍，用来对照屏幕上那一屏。

    顺序写在这里是有意的：列表默认「新的在前」，屏幕上的次序必须跟这条查询一致；
    反过来只数行数，页面按标题字母排也会绿。
    """

    rows = room["conn"].execute(
        """SELECT title FROM oams.interface_entries
            WHERE interface_id = %s AND status_entry = 'active'
            ORDER BY reported_at DESC, entry_id DESC""", (interface_id,)).fetchall()
    return [row["title"] for row in rows]


def _display_name(room, code: str) -> str:
    return room["conn"].execute(
        "SELECT display_name FROM oams.workforce_members WHERE employee_code = %s",
        (code,)).fetchone()["display_name"]


@pytest.fixture()
def records_world(room):
    """一版上线页 + 12 条记录：10 条设计师交的，2 条负责人交的。

    记录直接写成行，不再走填写页的表单：这一页只有记录列表与详情两块（正是「只用来
    查看」的那一页），表单已经不画了，也没有 csrf 可取。这一屏要验的是「列表上认不认
    得出是谁交的」，上报人由插行时写死；「人填进去」的那条链路在别的用例里覆盖。
    上报时刻自己给差（同一笔事务里 now() 是常量），否则谁在前由随机 uuid 决定。
    """

    page = _a_live_page(room, descriptor=_record_descriptor())
    for number in range(1, TOTAL - 1):
        _entry(room, page, title=f"记录{number:02d}", who=DESIGN_AUTHOR,
               word="进行中", evidence=f"凭据{number:02d}",
               seconds_ago=(TOTAL - number) * 60)
    for number in (TOTAL - 1, TOTAL):
        _entry(room, page, title=f"记录{number:02d}", who=DESIGN_REVIEWER,
               word="已完成", evidence=f"凭据{number:02d}",
               seconds_ago=(TOTAL - number) * 60)

    entries = room["conn"].execute(
        """SELECT entry_id, title, reported_by FROM oams.interface_entries
            WHERE interface_id = %s AND status_entry = 'active'
            ORDER BY title""", (page,)).fetchall()
    assert len(entries) == TOTAL, [row["title"] for row in entries]
    return {"page": page, "entries": entries,
            "author_name": _display_name(room, DESIGN_AUTHOR),
            "reviewer_name": _display_name(room, DESIGN_REVIEWER)}


# --------------------------------------------------------------------------- #
# 1 / 2：页数与每页条数
# --------------------------------------------------------------------------- #


def test_the_first_page_lists_ten_of_the_twelve_and_names_the_page_count(records_world, room):
    room["as_"](DESIGN_AUTHOR)
    seen = _open(room, records_world["page"])
    assert seen.status_code == 200, seen.text[:400]
    assert "共 12 条" in seen.text
    assert _rows(seen.text) == 10
    assert "第 1 / 2 页" in seen.text
    # 新的在前、旧的翻到第 2 页：屏幕次序要跟库里那条顺序查询一致。
    ordered = _ordered_titles(room, records_world["page"])
    assert _titles_on(seen.text) == ordered[:10]
    # 第 1 页没有「上一页」可点，只能是一颗灰掉的占位；「下一页」要真能点，且带着页码。
    assert '<span class="wh-btn-sm is-off" aria-disabled="true">上一页</span>' in seen.text
    assert f'href="/interfaces/{records_world["page"]}?page=2"' in seen.text


def test_the_second_page_holds_the_last_two_and_leads_back_to_the_first(records_world, room):
    room["as_"](DESIGN_AUTHOR)
    seen = _open(room, records_world["page"], page=2)
    assert seen.status_code == 200, seen.text[:400]
    assert _rows(seen.text) == 2
    assert "第 2 / 2 页" in seen.text
    # 回第 1 页要把页码从地址里去掉，而不是写着 page=1。
    assert f'href="/interfaces/{records_world["page"]}">上一页' in seen.text
    assert '<span class="wh-btn-sm is-off" aria-disabled="true">下一页</span>' in seen.text
    ordered = _ordered_titles(room, records_world["page"])
    assert _titles_on(seen.text) == ordered[10:]
    # 两页加起来是这 12 条、一条不重不漏（只数行数看不出这个）。
    first = _open(room, records_world["page"])
    assert sorted(_titles_on(first.text) + _titles_on(seen.text)) == sorted(ordered)


# --------------------------------------------------------------------------- #
# 3：只看我提交的
# --------------------------------------------------------------------------- #


def test_show_mine_lists_only_what_this_person_handed_in(records_world, room):
    room["as_"](DESIGN_AUTHOR)
    mine = _open(room, records_world["page"], show_mine=1)
    assert mine.status_code == 200, mine.text[:400]
    assert "共 10 条" in mine.text
    assert _rows(mine.text) == 10
    # 10 行都是我交的：标记一颗不少，别人的名字一个都不许出现。
    assert mine.text.count('class="wh-record-flag"') == 10
    listed = _section(mine.text, 'class="wh-m wh-display wh-record-list"')
    assert records_world["author_name"] in listed
    assert records_world["reviewer_name"] not in listed

    # 换一个人看，同一个地址只剩他自己那 2 条——筛选是按人算的，不是按页写死的。
    room["as_"](DESIGN_REVIEWER)
    theirs = _open(room, records_world["page"], show_mine=1)
    assert theirs.status_code == 200, theirs.text[:400]
    assert "共 2 条" in theirs.text
    assert _rows(theirs.text) == 2
    listed = _section(theirs.text, 'class="wh-m wh-display wh-record-list"')
    assert records_world["reviewer_name"] in listed
    assert records_world["author_name"] not in listed


# --------------------------------------------------------------------------- #
# 4：点一行看详情
# --------------------------------------------------------------------------- #


def test_opening_one_record_shows_that_record_and_who_reported_it(records_world, room):
    wanted = next(row for row in records_world["entries"] if row["title"] == "记录12")
    room["as_"](DESIGN_AUTHOR)
    seen = _open(room, records_world["page"], record=wanted["entry_id"])
    assert seen.status_code == 200, seen.text[:400]
    detail = _section(seen.text, 'class="wh-m wh-display wh-record-detail"')
    assert "记录12" in detail
    assert "凭据12" in detail
    # 上报人得是本人：这一条是负责人交的，不能显示成打开页面的人。
    assert records_world["reviewer_name"] in detail
    assert records_world["author_name"] not in detail

    # 正向对照：换一条（设计师自己交的），详情跟着换人——免得「显示负责人」
    # 只是因为详情里恰好写着那三个字。
    other = next(row for row in records_world["entries"] if row["title"] == "记录01")
    again = _open(room, records_world["page"], record=other["entry_id"])
    detail = _section(again.text, 'class="wh-m wh-display wh-record-detail"')
    assert "记录01" in detail
    assert records_world["author_name"] in detail
    assert records_world["reviewer_name"] not in detail


# --------------------------------------------------------------------------- #
# 5：空页面说人话
# --------------------------------------------------------------------------- #


def test_an_empty_page_says_so_instead_of_drawing_an_empty_table(room):
    empty = _a_live_page(room, descriptor=_record_descriptor())
    room["as_"](DESIGN_AUTHOR)
    seen = _open(room, empty)
    assert seen.status_code == 200, seen.text[:400]
    assert "共 0 条" in seen.text
    assert "这一页还没有记录。" in seen.text
    assert "wh-record-rows" not in seen.text
    assert _rows(seen.text) == 0

    # 正向对照：同一套断言在有记录的页面上不成立，说明上面「没有表格」是真的没有，
    # 不是选择器写错导致看哪儿都没有。
    filled = _a_live_page(room, descriptor=_record_descriptor())
    room["as_"](DESIGN_AUTHOR)
    _entry(room, filled, title="记录01", word="进行中", evidence="凭据01")
    seen = _open(room, filled)
    assert "wh-record-rows" in seen.text
    assert _rows(seen.text) == 1
    assert "这一页还没有记录。" not in seen.text


# --------------------------------------------------------------------------- #
# 5c：真人填写那条路还在
# --------------------------------------------------------------------------- #


def test_a_person_can_still_hand_in_through_the_form(room):
    """铺数据的用例改成直接写行之后，这一条专盯「人自己填」那条路还在。

    记录那几屏的样张现在都不画表单（这是对的：它们只有查看块），所以上面那些用例
    的数据是写进去的。要是哪天填写链路自己断了，上面全绿也发现不了——这一条从页面
    取令牌、按表单字段交一条，再回列表看它在不在、认不认得出是谁交的。
    """

    descriptor = _record_descriptor()
    descriptor["modules"].insert(0, {"key": "item", "type": "progress_row"})
    page = _a_live_page(room, descriptor=descriptor)
    room["as_"](DESIGN_AUTHOR)

    _fill_entry(room, page, {"title": "AW26-777 本人交的", "state_word": "进行中",
                             "evidence": "SY-0777"})

    seen = _open(room, page)
    assert seen.status_code == 200, seen.text[:400]
    assert "共 1 条" in seen.text
    assert _titles_on(seen.text) == ["AW26-777 本人交的"]
    listed = _section(seen.text, 'class="wh-m wh-display wh-record-list"')
    assert 'class="wh-record-flag"' in listed
    assert records_owner_name(room) in listed


def records_owner_name(room) -> str:
    return room["conn"].execute(
        "SELECT display_name FROM oams.workforce_members WHERE member_id = %s",
        (room["people"][DESIGN_AUTHOR],)).fetchone()["display_name"]


# --------------------------------------------------------------------------- #
# 5b：只有查看块的一页不画表单
# --------------------------------------------------------------------------- #


def test_a_view_only_page_draws_no_entry_chrome(room):
    """一页只有记录列表与详情时，省去表单、提交提示和没有指标的汇总卡。

    这一条盯的是「点下去才被拒」的那种死胡同：表单画出来、人点「提交」、页面上
    根本没有那个输入框，只能收到一句「…必填」。
    """

    page = _a_live_page(room, descriptor=_record_descriptor())
    room["as_"](DESIGN_AUTHOR)
    seen = _open(room, page)
    assert seen.status_code == 200, seen.text[:400]
    assert f'action="/interfaces/{page}"' not in seen.text
    assert "提交这次汇报" not in seen.text
    assert "本页只用于查看，没有需要填写的内容。" not in seen.text
    assert "首次填写将作为第一条记录" not in seen.text

    # 正向对照：同一个人打一页带录入块（进度行）的页面，表单与按钮都在——
    # 否则上面那三条可能只是页面坏了、什么都没画。
    filled = _a_live_page(room, descriptor=_module_descriptor(
        {"key": "item", "type": "progress_row"}))
    again = _open(room, filled)
    assert again.status_code == 200, again.text[:400]
    assert f'action="/interfaces/{filled}"' in again.text
    assert "提交这次汇报" in again.text
    assert "该页面尚无提交记录。首次填写将作为第一条记录。" in again.text
    assert "本页只用于查看" not in again.text

    # 部门工作台那一屏走的是另一条渲染路径（另一处 include_unbound），同样不许画表单：
    # 少盯这一处，模板改回去就没人发现——它跟填写页是两个上下文键。
    bench = room["client"]().get(f"/departments/{room['design']}/{page}")
    assert bench.status_code == 200, bench.text[:400]
    assert f'action="/departments/{room["design"]}/{page}"' not in bench.text
    assert "提交汇报" not in bench.text
    assert "本页只用于查看，没有需要填写的内容。" not in bench.text
    assert "本部门计入" not in bench.text
    assert "没有可统计的指标" not in bench.text

    # 已声明指标的只读页仍显示汇总，避免将查询页收敛误伤真实看板。
    metric_page = _a_live_page(room, descriptor=METRIC_DESCRIPTOR)
    metric_bench = room["client"]().get(f"/departments/{room['design']}/{metric_page}")
    assert metric_bench.status_code == 200, metric_bench.text[:400]
    assert "本部门计入" in metric_bench.text
    assert "没有可统计的指标" not in metric_bench.text

    # 正控同一屏：带录入块的那页，工作台上的表单在。
    worked = room["client"]().get(f"/departments/{room['design']}/{filled}")
    assert worked.status_code == 200, worked.text[:400]
    assert f'action="/departments/{room["design"]}/{filled}"' in worked.text
    assert "提交汇报" in worked.text
    assert "本页只用于查看，没有需要填写的内容。" not in worked.text

    # 后台那条 POST 还在（接入方与人手搓的请求走它），只是表单不再画：
    # 没有可通过的入口，不是把路由删了。
    assert _open(room, page).status_code == 200


# --------------------------------------------------------------------------- #
# 6：别的部门打不开这一页
# --------------------------------------------------------------------------- #


def test_someone_from_another_department_cannot_open_this_page(records_world, room):
    page = records_world["page"]
    # 正向对照先来：这一页对本部门的人是打开的，403/跳走不是「页面本来就不存在」。
    room["as_"](DESIGN_AUTHOR)
    assert _open(room, page).status_code == 200

    room["as_"](HR_AUTHOR)
    refused = _open(room, page)
    assert refused.status_code == 303, refused.status_code
    assert refused.headers["location"] != f"/interfaces/{page}"
    # 跳过去的那一屏不该有这一页的记录：拒绝不是「给个 200 但里面空着」。
    landed = room["client"]().get(refused.headers["location"])
    assert landed.status_code == 200
    assert "共 12 条" not in landed.text

    # 表单也进不来：POST 会停在原地说清为什么（GET 是绕去能看的屏，POST 不能假装成功）。
    # 这一页已经没有表单可取 csrf，令牌从本部门另一页（带录入块）拿——令牌是会话级的，
    # 跟具体页面无关，这样拒绝的原因只可能是部门范围，不会是「没带令牌子」。
    room["as_"](DESIGN_AUTHOR)
    settling = _a_live_page(room, descriptor=_module_descriptor(
        {"key": "item", "type": "progress_row"}))
    form = _open(room, settling)
    token = re.search(r'name="csrf" value="([^"]+)"', form.text)
    assert token, form.text[:400]
    room["as_"](HR_AUTHOR)
    posted = room["client"]().post(
        f"/interfaces/{page}",
        data={"csrf": token.group(1), "title": "硬塞一条", "state_word": "进行中"},
        follow_redirects=False)
    assert posted.status_code == 403, posted.status_code
    assert "不在该部门范围内" in posted.text
    with room["conn"].cursor() as cursor:
        cursor.execute(
            "SELECT count(*) AS n FROM oams.interface_entries WHERE interface_id = %s",
            (page,))
        assert cursor.fetchone()["n"] == TOTAL


# --------------------------------------------------------------------------- #
# 别让「地址里塞个不存在的记录号」把整页搞崩
# --------------------------------------------------------------------------- #


def test_an_unknown_record_id_leaves_the_page_standing(records_world, room):
    room["as_"](DESIGN_AUTHOR)
    seen = _open(room, records_world["page"], record=str(uuid.uuid4()))
    assert seen.status_code == 200, seen.text[:400]
    detail = _section(seen.text, 'class="wh-m wh-display wh-record-detail"')
    assert "从列表点一条记录，它的内容显示在这里。" in detail
    assert _rows(seen.text) == 10
