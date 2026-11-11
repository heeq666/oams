"""一份提交里好几行：谁归哪一行、空行怎么办（2026-11-11）。

表格的每一行现在各存一条记录。这里只钉住「拆行」这一层——它不碰数据库，
所以能飞快地跑；真的插库与撤回由页面上的实测覆盖（8137 实例 + ego）。
"""

from app.oams.web import _entry_rows, _row_has_content, _read_one_record


class FakeForm:
    """最小的 form 替身：Starlette 的 form 只需 multi_items()。"""

    def __init__(self, pairs):
        self._pairs = list(pairs)

    def multi_items(self):
        return list(self._pairs)


FIELDS = [
    {"key": "title", "label": "款号", "map_to": "title", "required": True},
    {"key": "day_count", "label": "共几天"},
]


def test_two_rows_stay_two_records():
    form = FakeForm([("csrf", "t"), ("title@0", "A-1"), ("day_count@0", "1"),
                     ("title@1", "A-2"), ("day_count@1", "2")])
    rows = _entry_rows(form, {"title", "day_count"})
    assert sorted(rows) == [0, 1]
    assert rows[0]["title"] == ["A-1"] and rows[1]["day_count"] == ["2"]


def test_csrf_is_not_a_row():
    # csrf 不带行号，进了分组就会多出一条「只填了 csrf」的假记录。
    rows = _entry_rows(FakeForm([("csrf", "t")]), {"title"})
    assert rows == {}


def test_fields_without_a_row_number_stay_one_record():
    # 老页面、或者摆在表格外的单值控件，照旧只落一条。
    rows = _entry_rows(FakeForm([("title", "A-1")]), {"title"})
    assert list(rows) == [None]


def test_a_blank_row_is_skipped_not_required():
    blank = {"title": [""], "day_count": ["  "]}
    solid = {"title": ["A-2"], "day_count": [""]}
    assert not _row_has_content(blank)
    assert _row_has_content(solid)


def test_each_row_is_read_on_its_own():
    standard, extra, problem = _read_one_record(FIELDS, {}, {"title": ["A-1"], "day_count": ["1"]})
    assert problem is None
    assert standard == {"title": "A-1"}
    assert extra == {"day_count": "1"}

    _, _, problem = _read_one_record(FIELDS, {}, {"title": [""], "day_count": ["2"]})
    assert problem == "「款号」必填"  # 空行在提交前就该被跳过，读到这里是真没填
