"""人自己往一条记录上挂凭证：拍张照片传上去，页面上立刻看得见、点得开。

这个缺口以前是靠「把文件传到别处、再把链接贴进来」绕过去的，绕的那一步谁都不爱做，
于是凭证栏经常空着。这里验的就是最短的那条路：人在记录上按「传凭证」→ 选文件 →
记录下面出现缩略图 → 点开是原文件，且审计里写清是谁传的。
"""

from __future__ import annotations

import re

import pytest

import oams.files

from test_review_preview import (  # noqa: F401  (fixture 由 pytest 收集)
    METRIC_DESCRIPTOR,
    _a_live_page,
    _fill_entry,
)
from test_review_stages import DESIGN_REVIEWER, room  # noqa: F401

pytestmark = pytest.mark.db

#: 一张真的 1×1 PNG：类型是按文件头字节判的，随便造一串文本过不了那一关。
TINY_PNG = bytes.fromhex(
    "89504e470d0a1a0a0000000d494844520000000100000001080600000"
    "01f15c4890000000a49444154789c6360000002000154a24f6d00000"
    "00049454e44ae426082")

#: 上传表单的令牌只能从页面上取：取错了就说明模板发错了令牌。
_FILE_TOKEN = re.compile(
    r'action="/departments/[^"]+/entries/[0-9a-f-]+/files"[^>]*>.*?'
    r'name="csrf" value="([0-9a-f]+)"', re.S)


def _dept_html(room, interface_id) -> str:
    page = room["client"]().get(f"/departments/{room['design']}/{interface_id}")
    assert page.status_code == 200, page.text
    return page.text


def _a_record(room) -> tuple:
    """造一版上线页 + 一条记录，返回 (interface_id, entry_id)。"""
    interface_id = _a_live_page(room, descriptor=METRIC_DESCRIPTOR)
    _fill_entry(room, interface_id, {"title": "王小明 事假",
                                     "state_word": "进行中",
                                     "done_count": "1",
                                     "evidence": "OA-2026-1112-07"})
    entry = room["conn"].execute(
        """SELECT entry_id FROM oams.interface_entries
            WHERE interface_id = %s ORDER BY reported_at DESC LIMIT 1""",
        (interface_id,)).fetchone()
    return interface_id, entry["entry_id"]


def _upload(room, interface_id, entry_id, *, filename, data, content_type, token=None):
    html = _dept_html(room, interface_id)
    found = _FILE_TOKEN.search(html)
    assert found, "页面上没有传凭证的表单：" + html[:600]
    return room["client"]().post(
        f"/departments/{room['design']}/{interface_id}/entries/{entry_id}/files",
        data={"csrf": token or found.group(1)},
        files={"file": (filename, data, content_type)},
        follow_redirects=False)


def test_a_person_uploads_a_photo_and_it_shows_on_the_record(room, monkeypatch, tmp_path):
    monkeypatch.setenv("OAMS_UPLOAD_DIR", str(tmp_path / "uploads"))
    interface_id, entry_id = _a_record(room)

    assert "传凭证" in _dept_html(room, interface_id), "记录上没有「传凭证」这个入口"

    sent = _upload(room, interface_id, entry_id, filename="假条.png",
                   data=TINY_PNG, content_type="image/png")
    assert sent.status_code == 303, sent.text
    assert sent.headers["location"].endswith("?saved=evidence"), sent.headers["location"]

    row = room["conn"].execute(
        """SELECT file_id, filename, content_type, byte_size, uploaded_via, status_entry
             FROM oams.entry_files WHERE entry_id = %s""",
        (entry_id,)).fetchone()
    assert row is not None, "库里没有记下这份凭证"
    assert row["uploaded_via"] == "human", "人自己传的，不能记成 AI 传的"
    assert row["content_type"] == "image/png"
    assert row["byte_size"] == len(TINY_PNG)
    assert row["status_entry"] == "active"

    # 页面上真的出现了缩略图，文件名点得开。
    html = _dept_html(room, interface_id)
    assert "file-thumb" in html, "记录下面没出现缩略图"
    assert f"/files/{row['file_id']}" in html
    assert "假条.png" in html

    # 点开是原文件，字节一模一样；普通浏览器会话就能打开。
    opened = room["client"]().get(f"/files/{row['file_id']}")
    assert opened.status_code == 200, opened.text
    assert opened.headers["content-type"] == "image/png"
    assert opened.content == TINY_PNG

    # 审计里能看出是人传的，并且写了文件名。
    audit = room["conn"].execute(
        """SELECT reason FROM oams.workforce_audit_events
            WHERE event_type = 'interface_entry.file_attached' AND subject_id = %s""",
        (entry_id,)).fetchall()
    assert audit, "挂凭证没有留下审计"
    assert any("假条.png" in (item["reason"] or "") for item in audit), audit


def test_something_that_is_not_a_picture_or_pdf_is_refused(room, monkeypatch, tmp_path):
    monkeypatch.setenv("OAMS_UPLOAD_DIR", str(tmp_path / "uploads"))
    interface_id, entry_id = _a_record(room)

    sent = _upload(room, interface_id, entry_id, filename="说明.txt",
                   data="这不是图片".encode(), content_type="text/plain")
    assert sent.status_code == 303, sent.text
    location = sent.headers["location"]
    assert "?error=" in location, location
    from urllib.parse import unquote_plus
    assert "认不出来" in unquote_plus(location), location

    count = room["conn"].execute(
        "SELECT count(*) AS n FROM oams.entry_files WHERE entry_id = %s",
        (entry_id,)).fetchone()["n"]
    assert count == 0, "被拒的文件不该在库里留行"


def test_the_type_is_judged_by_bytes_not_by_the_name(tmp_path, monkeypatch):
    """改个后缀骗不过去：一份文本写成 .png，仍然按「认不出来」拒掉。"""
    monkeypatch.setenv("OAMS_UPLOAD_DIR", str(tmp_path / "uploads"))
    with pytest.raises(oams.files.FileRefused):
        oams.files.check("这不是图片".encode())
    assert oams.files.check(TINY_PNG) == "image/png"


#: 记录下面那张缩略图：属性里带不带弹窗标记，就看它。
_THUMB = re.compile(r'<a class="file-thumb"[^>]*>')


def test_the_file_opens_in_a_dialog_not_a_new_tab(room, monkeypatch, tmp_path):
    """点缩略图要当场弹出来看，不能把人甩到新标签页去。

    页面这边认两样东西：链接带 data-wh-preview（脚本靠它认得出该弹谁的），
    基础模板里备着那个 <dialog>。少一样，点下去就退回成「新开一页」。
    """
    monkeypatch.setenv("OAMS_UPLOAD_DIR", str(tmp_path / "uploads"))
    interface_id, entry_id = _a_record(room)
    sent = _upload(room, interface_id, entry_id, filename="假条.png",
                   data=TINY_PNG, content_type="image/png")
    assert sent.status_code == 303, sent.text

    html = _dept_html(room, interface_id)
    thumb = _THUMB.search(html)
    assert thumb, "记录下面没出现缩略图"
    tag = thumb.group(0)
    assert "data-wh-preview" in tag, "缩略图没挂弹窗标记：" + tag
    assert 'data-kind="image"' in tag, tag
    assert 'target="_blank"' not in tag, "点缩略图不该再开新标签页：" + tag
    assert '<dialog id="wh-file-preview"' in html, "页面上没有预览弹窗"
    # 弹窗里得能放大：舞台缺了，看票据上的小字就没辙。
    assert "wh-preview-stage" in html, "弹窗里没有放图的舞台"
    # 缩放只留滚轮：加减按钮和「适应屏幕」都撤了，多一颗按钮就多一处要学。
    assert "wh-zoom-in" not in html and "wh-zoom-out" not in html, "弹窗里还留着缩放的加减按钮"
    assert "wh-zoom-fit" not in html, "弹窗里还留着「适应屏幕」按钮"
    assert "wh-preview-pct" in html, "弹窗里没有倍数显示"
    # 鼠标按下去就是拖：拖动的入口不能挂在「已经放大」这个条件上，否则没放大时按下去没反应。
    assert 'img.classList.contains("zoomed")' not in html, "拖动还要求先放大，鼠标按下去不是马上能拖"
    # 拖的是图自己的位移：拖多远都行、能拖到框外面，不能退回成「改舞台的滚动位置」——
    # 那样又变成「图完整在框里时就拖不动」。
    assert "translate(-50%, -50%) translate(" in html, "图没有跟着手走的位移"
    assert "stage.scrollLeft" not in html, "拖动又挂在舞台的滚动位置上"
