"""图片块：一张图配一句说明，地址只认 http/https，或者本站的取图口。

这个模块存在的理由是一句大白话：选品会上要看见样衣照，而照片放在上游系统里，
不在我们这边。所以图片块的地址只有两个来源——作者写死的外链，或这一页某条记录
里那张图（`image_url`）。两样都不由框架去取、不代理、不缓存。

三道闸在这份文件里各证一遍：

1. 地址不合法的（`javascript:`、`data:`、指着别人家的 `//host/x`）**不出图**，
   页面上只剩一句占位——把危险地址换成一张碎图也算「画出来了」，那不算数；
2. 图真取不到（断网、上游挂了）也退成同一句占位，不印地址、不解释原因；
3. 从我们这儿传上来的图，地址是 `/images/<id>`——本站的取图口，打开时还要
   再判一次「你能不能读这一页」，不是盘上的路径。
"""

from __future__ import annotations

import pathlib
import re

import pytest

import oams.render as render
import test_render_modules as cases
from test_descriptor_v02 import base as valid_descriptor
from test_review_preview import (  # noqa: F401  (fixture 由 pytest 收集)
    METRIC_DESCRIPTOR,
    _a_live_page,
    _fill_entry,
)
from test_review_stages import room  # noqa: F401

PICTURE = "https://cdn.example.com/style-aw26-001.jpg"


def picture(*, src: str = "", caption: str = "", fit: str | None = None,
            values: dict | None = None, mode: str = "edit") -> str:
    """画一块图片，返回 HTML。mode 就是渲染器的三个视角。"""
    node: dict = {"type": "image_block", "params": {"src": src, "caption": caption}}
    if fit is not None:
        node["params"]["fit"] = fit
    descriptor = cases.page(node)
    data = dict(cases.VALUES, **(values or {}))
    if mode == "readonly":
        return render.render_read_only(descriptor, data, cases.AGGREGATES)
    if mode == "preview":
        return render.render_preview(descriptor)
    return render.render_interface(descriptor, data, cases.AGGREGATES)


# --------------------------------------------------------------------------- #
# 一、画得出来的那张
# --------------------------------------------------------------------------- #


def test_an_external_picture_is_drawn_with_its_caption():
    html = picture(src=PICTURE, caption="样衣照 · AW26-001")
    assert f'src="{PICTURE}"' in html
    assert "样衣照 · AW26-001" in html
    assert 'data-type="image_block"' in html


def test_the_two_fit_modes_are_classes_not_inline_style():
    """fit 只有 cover / contain 两档，且都落在样式表里——模块层不许写行内样式。"""
    cover = picture(src=PICTURE)
    contain = picture(src=PICTURE, fit="contain")
    assert "wh-fit-cover" in cover
    assert "wh-fit-contain" in contain
    assert "style=" not in cover
    assert "style=" not in contain


def test_the_picture_can_come_from_the_record_itself():
    """选品会走这条：地址来自记录里映射到 image_url 的那一格，不是写死的。"""
    html = picture(values={"f_image": "https://upstream.example.com/a.jpg"})
    assert 'src="https://upstream.example.com/a.jpg"' in html


def test_the_authors_address_wins_over_the_records():
    """作者写死了就按作者写的画；记录里那张留着不动（填报视角的输入格里看得见），
    方便想换回来时不必再找一遍。"""
    html = picture(src=PICTURE, values={"f_image": "https://upstream.example.com/a.jpg"})
    assert f'src="{PICTURE}"' in html
    assert html.count("<img") == 1


# --------------------------------------------------------------------------- #
# 二、画不出来的那些：不出图、说一句、不印地址
# --------------------------------------------------------------------------- #

HOSTILE = [
    "javascript:alert(1)",
    "data:image/png;base64,iVBORw0KGgo=",
    "mailto:designer@example.com",
    "//cdn.example.com/a.jpg",
    "ftp://files.example.com/a.jpg",
]


@pytest.mark.parametrize("address", HOSTILE)
def test_a_dangerous_or_foreign_address_is_never_drawn(address):
    html = picture(src=address)
    assert "<img" not in html, address
    assert "图片暂时取不到。" in html
    assert address not in html, "地址不该被印在页面上"


@pytest.mark.parametrize("address", HOSTILE)
def test_the_same_addresses_are_dropped_when_they_come_from_the_record(address):
    """只读视角里，记录里那个画不出来的地址也不能被印出来。"""
    html = picture(values={"f_image": address}, mode="readonly")
    assert "<img" not in html, address
    assert "图片暂时取不到。" in html
    assert address not in html


def test_an_empty_block_says_there_is_no_picture_yet():
    html = picture()
    assert "<img" not in html
    assert "还没有图片。" in html


def test_the_three_states_are_distinguished_by_the_renderer():
    """有图 / 没图 / 取不到，是三件事；模板不该自己拼判断。"""
    module = {"type": "image_block", "params": {"src": PICTURE}}
    assert render.safe_image_url(PICTURE) == PICTURE
    assert render.safe_image_url("javascript:alert(1)") == ""
    assert render.safe_image_url("//cdn.example.com/a.jpg") == ""
    # 本站取图口是相对地址，但只有单斜杠开头的才算「本站」。
    assert render.safe_image_url("/images/abc") == "/images/abc"
    assert render.safe_image_url("/files/abc") == "/files/abc"
    assert render.safe_image_url("images/abc") == ""


def test_a_picture_has_three_states_and_never_waits_forever():
    """加载中／成功／取不到：三态都写在模板里，且静默拦住时有 8 秒兜底。

    「地址画不出来」和「域名被拦住」在浏览器里表现不同（后者往往既不报错也不加载完），
    所以除了 onerror 还要一个超时；只靠 onerror 会一直转骨架或留一块空白。
    """
    template = (render.MODULE_TEMPLATE_DIR / "image_block.html").read_text(encoding="utf-8")
    assert "wh-image-block-skeleton" in template       # 加载中：骨架
    assert "wh-image-block-broken" in template         # 取不到：占位图（图标 + 一句）
    assert "wh-image-block-ready" in template          # 成功：onload 之后才显形
    assert "onload" in template
    assert "onerror" in template
    assert "8000" in template                          # 静默拦住时的兜底秒数
    assert "图片暂时取不到。" in template


def test_the_skeleton_is_a_shimmer_and_stands_still_for_reduced_motion():
    """骨架是一道来回扫的高光；减少动态效果时扫光停掉，只剩静态灰块。"""
    css = pathlib.Path(render.__file__).parent.joinpath("static/oams-modules.css").read_text(
        encoding="utf-8")
    assert "wh-image-skeleton-sweep" in css
    assert "--oams-skeleton-shine" in css
    assert "prefers-reduced-motion: reduce" in css
    # 扫光那一段不能写死颜色：颜色只认令牌。
    sweep = css.split("@keyframes wh-image-skeleton-sweep", 1)[0].rsplit(".wh-image-block-skeleton::after", 1)[1]
    assert "var(--oams-skeleton-shine)" in sweep


# --------------------------------------------------------------------------- #
# 三、描述符这一层：别等渲染时才悄悄变样
# --------------------------------------------------------------------------- #


def _with_image_block(**params) -> dict:
    descriptor = valid_descriptor()
    descriptor["modules"].append({"key": "picture", "type": "image_block", "params": params})
    return descriptor


def test_a_valid_https_address_passes_the_descriptor_gate():
    from oams.descriptor import validate_descriptor

    assert validate_descriptor(_with_image_block(src=PICTURE)) == []
    assert validate_descriptor(_with_image_block(src="", fit="contain")) == []


def test_a_dangerous_address_is_refused_with_a_readable_sentence():
    from oams.descriptor import validate_descriptor

    problems = validate_descriptor(_with_image_block(src="javascript:alert(1)"))
    assert problems, "javascript: 地址不该过校验"
    joined = "\n".join(problems)
    assert "DATA_RULE_VIOLATION" in joined
    assert "http/https" in joined, joined
    assert "javascript:alert(1)" in joined, "要说清写的是什么"


def test_fit_has_exactly_two_values():
    from oams.descriptor import validate_descriptor

    assert validate_descriptor(_with_image_block(src=PICTURE, fit="fill")), \
        "fit 只有 cover / contain，第三档要拒"
    joined = "\n".join(validate_descriptor(_with_image_block(src=PICTURE, fit="fill")))
    assert "cover" in joined and "contain" in joined, joined


# --------------------------------------------------------------------------- #
# 四、只读视角：图照旧看得见，但一个控件都没有
# --------------------------------------------------------------------------- #


def test_the_readonly_view_keeps_the_picture():
    """看别人部门那一页时，图正是「这页到底做了什么」的证据，藏掉等于说没图。"""
    html = picture(src=PICTURE, caption="样衣照", mode="readonly")
    assert f'src="{PICTURE}"' in html
    assert "<input" not in html and "<select" not in html and "<textarea" not in html


# --------------------------------------------------------------------------- #
# 五、上传与取图：地址是本站的取图口，不是盘上的路径
# --------------------------------------------------------------------------- #

pytestmark_db = pytest.mark.db

TINY_PNG = bytes.fromhex(
    "89504e470d0a1a0a0000000d494844520000000100000001080600000"
    "01f15c4890000000a49444154789c6360000002000154a24f6d00000"
    "00049454e44ae426082")
TINY_PDF = b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\ntrailer\n<<>>\n%%EOF\n"

_TOKEN = re.compile(
    r'action="/departments/[^"]+/entries/[0-9a-f-]+/files"[^>]*>.*?'
    r'name="csrf" value="([0-9a-f]+)"', re.S)


def _a_record(room) -> tuple:
    interface_id = _a_live_page(room, descriptor=METRIC_DESCRIPTOR)
    _fill_entry(room, interface_id, {"title": "AW26-001 样衣", "state_word": "进行中",
                                     "done_count": "1", "evidence": "OA-2026-1119-01"})
    entry = room["conn"].execute(
        """SELECT entry_id FROM oams.interface_entries
            WHERE interface_id = %s ORDER BY reported_at DESC LIMIT 1""",
        (interface_id,)).fetchone()
    return interface_id, entry["entry_id"]


def _token(room, interface_id) -> str:
    html = room["client"]().get(f"/departments/{room['design']}/{interface_id}").text
    found = _TOKEN.search(html)
    assert found, "页面上没有上传表单的令牌"
    return found.group(1)


def _upload(room, interface_id, entry_id, *, filename, data, content_type, path="image",
            headers=None):
    return room["client"]().post(
        f"/departments/{room['design']}/{interface_id}/entries/{entry_id}/{path}",
        data={"csrf": _token(room, interface_id)},
        files={"file": (filename, data, content_type)},
        headers=headers or {}, follow_redirects=False)


@pytest.mark.db
def test_a_person_uploads_a_picture_and_it_opens_by_permission(room, monkeypatch, tmp_path):
    monkeypatch.setenv("OAMS_UPLOAD_DIR", str(tmp_path / "uploads"))
    interface_id, entry_id = _a_record(room)

    sent = _upload(room, interface_id, entry_id, filename="样衣.png",
                   data=TINY_PNG, content_type="image/png")
    assert sent.status_code == 303, sent.text
    assert sent.headers["location"].endswith("?saved=image"), sent.headers["location"]

    row = room["conn"].execute(
        """SELECT file_id, content_type, byte_size, uploaded_via
             FROM oams.entry_files WHERE entry_id = %s""", (entry_id,)).fetchone()
    assert row is not None, "库里没有记下这张图"
    assert row["uploaded_via"] == "human"
    assert row["content_type"] == "image/png"
    assert row["byte_size"] == len(TINY_PNG)

    # 地址是本站的取图口，不是盘上的路径。
    import oams.files as files

    assert files.image_url(row["file_id"]) == f"/images/{row['file_id']}"
    assert "upload" not in files.image_url(row["file_id"])

    opened = room["client"]().get(f"/images/{row['file_id']}")
    assert opened.status_code == 200, opened.text
    assert opened.headers["content-type"] == "image/png"
    assert opened.content == TINY_PNG
    assert opened.headers["x-content-type-options"] == "nosniff"
    assert "no-store" in opened.headers["cache-control"]

    audit = room["conn"].execute(
        """SELECT reason FROM oams.workforce_audit_events
            WHERE event_type = 'interface_entry.image_added' AND subject_id = %s""",
        (entry_id,)).fetchall()
    assert audit, "传图没有留下审计"
    assert any("样衣.png" in (item["reason"] or "") for item in audit), audit


@pytest.mark.db
def test_a_pdf_is_not_a_picture(room, monkeypatch, tmp_path):
    monkeypatch.setenv("OAMS_UPLOAD_DIR", str(tmp_path / "uploads"))
    interface_id, entry_id = _a_record(room)

    sent = _upload(room, interface_id, entry_id, filename="合同.pdf",
                   data=TINY_PDF, content_type="application/pdf")
    assert sent.status_code == 303, sent.text
    from urllib.parse import unquote_plus

    location = sent.headers["location"]
    assert "?error=" in location, location
    assert "PNG、JPG 或 WebP" in unquote_plus(location), location
    count = room["conn"].execute(
        "SELECT count(*) AS n FROM oams.entry_files WHERE entry_id = %s",
        (entry_id,)).fetchone()["n"]
    assert count == 0, "被拒的文件不该在库里留行"


@pytest.mark.db
def test_a_pdf_id_cannot_be_opened_through_the_picture_door(room, monkeypatch, tmp_path):
    """PDF 走 /files 是合法的；同一个 id 拼到 /images 上必须 404。"""
    monkeypatch.setenv("OAMS_UPLOAD_DIR", str(tmp_path / "uploads"))
    interface_id, entry_id = _a_record(room)
    sent = _upload(room, interface_id, entry_id, filename="合同.pdf",
                   data=TINY_PDF, content_type="application/pdf", path="files")
    assert sent.status_code == 303, sent.text
    row = room["conn"].execute(
        "SELECT file_id FROM oams.entry_files WHERE entry_id = %s", (entry_id,)).fetchone()
    assert row is not None

    assert room["client"]().get(f"/files/{row['file_id']}").status_code == 200
    assert room["client"]().get(f"/images/{row['file_id']}").status_code == 404


@pytest.mark.db
def test_someone_outside_the_department_cannot_open_the_picture(room, monkeypatch, tmp_path):
    monkeypatch.setenv("OAMS_UPLOAD_DIR", str(tmp_path / "uploads"))
    interface_id, entry_id = _a_record(room)
    sent = _upload(room, interface_id, entry_id, filename="样衣.png",
                   data=TINY_PNG, content_type="image/png")
    assert sent.status_code == 303, sent.text
    row = room["conn"].execute(
        "SELECT file_id FROM oams.entry_files WHERE entry_id = %s", (entry_id,)).fetchone()
    client = room["client"]()
    assert client.get(f"/images/{row['file_id']}").status_code == 200

    # 换成一个别的部门的人：地址还在，门关了。
    room["as_"]("MVP1001")
    denied = client.get(f"/images/{row['file_id']}")
    assert denied.status_code == 403, denied.text

# --------------------------------------------------------------------------- #
# 四、上传：选完就传，传完就地回显
# --------------------------------------------------------------------------- #


@pytest.mark.db
def test_the_page_offers_a_picture_upload_next_to_the_evidence_one(room):
    """每条记录下面有一张「传图」表：地址就是图片那条口，只收三种图。"""
    interface_id, entry_id = _a_record(room)
    page = room["client"]().get(f"/departments/{room['design']}/{interface_id}")
    assert page.status_code == 200, page.text
    body = page.text
    assert "data-wh-image-upload" in body
    assert f"/departments/{room['design']}/{interface_id}/entries/{entry_id}/image" in body
    assert 'accept="image/png,image/jpeg,image/webp"' in body
    # 凭证那张表还在，别把「传凭证」换掉。
    assert 'name="file"' in body
    assert "传凭证" in body and "传图" in body


@pytest.mark.db
def test_an_upload_answers_with_the_address_so_the_page_can_show_it_at_once(room, monkeypatch, tmp_path):
    """页面用脚本传图：同一条地址，要 JSON 就回地址，不再 303 把人带走。"""
    monkeypatch.setenv("OAMS_UPLOAD_DIR", str(tmp_path / "uploads"))
    interface_id, entry_id = _a_record(room)

    said = _upload(room, interface_id, entry_id, filename="样衣.png", data=TINY_PNG,
                   content_type="image/png", headers={"Accept": "application/json"})
    assert said.status_code == 200, said.text
    body = said.json()
    assert body["url"].startswith("/images/"), body
    assert "upload" not in body["url"]
    assert body["filename"] == "样衣.png"
    assert body["content_type"] == "image/png"
    # 地址指的那张图真能打开，且是同一份字节。
    opened = room["client"]().get(body["url"])
    assert opened.status_code == 200
    assert opened.content == TINY_PNG


@pytest.mark.db
def test_a_refused_upload_says_why_in_the_same_answer(room, monkeypatch, tmp_path):
    """传错了（PDF、太大）也回 JSON，页面就地显示这句中文，不用整页跳走。"""
    monkeypatch.setenv("OAMS_UPLOAD_DIR", str(tmp_path / "uploads"))
    interface_id, entry_id = _a_record(room)
    said = _upload(room, interface_id, entry_id, filename="合同.pdf", data=TINY_PDF,
                   content_type="application/pdf", headers={"Accept": "application/json"})
    assert said.status_code == 400, said.text
    assert "PNG、JPG 或 WebP" in said.json()["error"]
    count = room["conn"].execute(
        "SELECT count(*) AS n FROM oams.entry_files WHERE entry_id = %s",
        (entry_id,)).fetchone()["n"]
    assert count == 0

def test_the_gate_accepts_this_site_s_pictures_and_refuses_the_lookalikes():
    """`/images/<id>` 是本站取图口（打开时还判一次权限），描述符这一层也要认；
    `//host/x.jpg` 看着像本站、其实是别人的域名，必须拒。"""
    from oams.descriptor import validate_descriptor

    assert validate_descriptor(_with_image_block(src="/images/abc")) == []
    assert validate_descriptor(_with_image_block(src="/files/abc")) == []
    problems = validate_descriptor(_with_image_block(src="//cdn.example.com/a.jpg"))
    assert any(".params.src" in p for p in problems)
    problems = validate_descriptor(_with_image_block(src="javascript:alert(1)"))
    assert any(".params.src" in p for p in problems)
