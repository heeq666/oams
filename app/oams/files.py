"""凭证文件：存盘、认类型、读回来给人看。

为什么自己存、不丢进公开图床：这一页的凭证是部门内部的东西——病假条、发票、
合同照片。给他们一个「谁拿到链接都能打开」的地址，等于把凭证发到外面去了。
所以文件落在本机目录（`OAMS_UPLOAD_DIR`，默认 `.local-uploads/`），库里只记
一行元数据；下载一律走 `/files/{id}`，那道门按「你能不能读这一页的条目」判。

判类型不认客户端报的 Content-Type（那是请求里的一句字符串，随手就能写）：只认
头几个字节。认不出来就是「不是图片也不是 PDF」，让人换一份，而不是存进去以后
发现打不开。

盘上的名字用 `file_id`（uuid），原名只留在库里：既躲开路径穿越（`../`），也
不用管中文、空格、重名。存盘走「先写临时文件再改名」，半截文件不会被当成凭证。
"""

from __future__ import annotations

import hashlib
import os
import re
import tempfile
import uuid
from pathlib import Path
from typing import Any

MAX_BYTES = 8 * 1024 * 1024  # 8 MB：一张手机拍的发票足够，再大就是发错了

#: 认得出来的四种类型，以及给人看的一句话。
TYPE_LABELS = {
    "image/png": "图片（PNG）",
    "image/jpeg": "图片（JPG）",
    "image/webp": "图片（WebP）",
    "application/pdf": "PDF",
}
ALLOWED_TYPES = tuple(TYPE_LABELS)

#: 图片块只收这三种：PDF 是凭证，不是一张能画的图。
IMAGE_TYPES = ("image/png", "image/jpeg", "image/webp")

#: 扩展名只用来给人看（下载时带上原名），不参与判类型。
_SAFE_NAME = re.compile(r"[^\w.\-（）()【】\u4e00-\u9fff ]+", re.UNICODE)


class FileRefused(Exception):
    """这份文件不能收，消息就是给人看的那句话。"""


def upload_dir() -> Path:
    """文件放哪儿：`OAMS_UPLOAD_DIR`，默认工作目录下的 `.local-uploads/`。"""

    raw = os.environ.get("OAMS_UPLOAD_DIR") or ".local-uploads"
    directory = Path(raw).expanduser()
    directory.mkdir(parents=True, exist_ok=True)
    return directory


def sniff_type(data: bytes) -> str | None:
    """看头几个字节认类型；认不出来返回 None（不看文件名、不看 Content-Type）。"""

    if data.startswith(b"\x89PNG\r\n\x1a\n"):
        return "image/png"
    if data.startswith(b"\xff\xd8\xff"):
        return "image/jpeg"
    if data[:4] == b"RIFF" and data[8:12] == b"WEBP":
        return "image/webp"
    if data.startswith(b"%PDF-"):
        return "application/pdf"
    return None


def clean_name(raw: Any, content_type: str) -> str:
    """文件名只用来显示：去掉路径、控制字符，空的话给一个通用名。"""

    name = str(raw or "").strip().replace("\\", "/").rsplit("/", 1)[-1]
    name = _SAFE_NAME.sub("", name).strip(" .")
    if not name:
        name = "凭证.pdf" if content_type == "application/pdf" else "凭证"
    return name[:120]


def check(data: bytes) -> str:
    """收之前把这份文件过一遍，返回认出来的类型；不收就抛 FileRefused。"""

    if not data:
        raise FileRefused("这份文件是空的，换一份。")
    if len(data) > MAX_BYTES:
        raise FileRefused(
            f"这份文件 {len(data) / 1024 / 1024:.1f} MB，超过 8 MB 上限；"
            "手机照片先压一下，或者只截要的那一页。")
    content_type = sniff_type(data)
    if content_type is None:
        raise FileRefused("只收图片（PNG/JPG/WebP）和 PDF：这份文件的格式认不出来。")
    return content_type


MAX_COLLAB_IMAGE_BYTES = 5 * 1024 * 1024


def check_collab_image(data: bytes) -> str:
    """Collaboration attachments are limited to one 5 MB PNG/JPG/WebP image."""

    if not data:
        raise FileRefused("图片是空的，请换一张。")
    if len(data) > MAX_COLLAB_IMAGE_BYTES:
        raise FileRefused("协作室图片不能超过 5 MB。")
    content_type = sniff_type(data)
    if content_type not in IMAGE_TYPES:
        raise FileRefused("协作室只收 PNG、JPG 或 WebP 图片。")
    return content_type


def save_collab(conn, *, message_id, filename, data: bytes) -> dict[str, Any]:
    """Persist one image attachment for an already inserted collaboration message."""

    content_type = check_collab_image(data)
    name = clean_name(filename, content_type)
    file_id = uuid.uuid4()
    target = path_for(file_id)
    target.parent.mkdir(parents=True, exist_ok=True)
    handle, temp_name = tempfile.mkstemp(dir=target.parent, prefix=".incoming-")
    try:
        with os.fdopen(handle, "wb") as stream:
            stream.write(data)
        os.replace(temp_name, target)
        row = conn.execute(
            """INSERT INTO oams.collab_message_files
                   (file_id, message_id, thread_id, filename, content_type, byte_size, sha256)
               VALUES (%s, %s, %s, %s, %s, %s, %s)
               RETURNING file_id, message_id, filename, content_type, byte_size, sha256,
                         uploaded_at""",
            (file_id, message_id,
             conn.execute("SELECT thread_id FROM oams.collab_messages WHERE message_id = %s",
                          (message_id,)).fetchone()["thread_id"],
             name, content_type, len(data), hashlib.sha256(data).hexdigest())).fetchone()
    except BaseException:
        Path(temp_name).unlink(missing_ok=True)
        target.unlink(missing_ok=True)
        raise
    return dict(row, file_id=str(row["file_id"]), message_id=str(row["message_id"]),
                byte_size=int(row["byte_size"]), url=f"/collab/images/{row['file_id']}")


def check_image(data: bytes) -> str:
    """Picture-only check: by header, PNG/JPG/WebP only; returns the sniffed type.

    与 check() 只差一条：PDF 在凭证那边合法，在图片块这边画不出来——收进来只会让
    传的人以为「传成功了」，页面上仍旧是个占位，所以在这里就说清该怎么传。
    """

    content_type = check(data)
    if content_type not in IMAGE_TYPES:
        raise FileRefused("这张图要用 PNG、JPG 或 WebP；PDF 请挂到凭证区，这里画不出来。")
    return content_type


def image_url(file_id: uuid.UUID | str) -> str:
    """图片块该用的地址：本站的取图口，不是盘上的那份路径。

    `/images/<id>` 与 `/files/<id>` 一样在打开时问「你能不能读这一页的条目」，所以它可以
    直接写进记录、被 <img> 去取；存盘的目录与文件名永远不出站点，也就没有「知道路径
    就能绕过权限」这条路。
    """

    return f"/images/{file_id}"


def path_for(file_id: uuid.UUID | str) -> Path:
    return upload_dir() / str(file_id)


def save(conn, *, entry_id, interface_id, org_unit_id, member_id, filename, data: bytes,
         uploaded_via: str = "human") -> dict[str, Any]:
    """把一份文件挂到一条记录上，返回新那一行的元数据。

    顺序：先认类型 → 写盘（临时文件改名）→ 记库。记账失败就把盘上那份删掉：
    留着的是谁也查不到的孤儿文件，久了只会在目录里堆垃圾。
    """

    content_type = check(data)
    name = clean_name(filename, content_type)
    file_id = uuid.uuid4()
    target = path_for(file_id)
    directory = target.parent
    handle, temp_name = tempfile.mkstemp(dir=directory, prefix=".incoming-")
    try:
        with os.fdopen(handle, "wb") as stream:
            stream.write(data)
        os.replace(temp_name, target)
    except BaseException:
        Path(temp_name).unlink(missing_ok=True)
        raise
    try:
        row = conn.execute(
            """INSERT INTO oams.entry_files
                   (file_id, entry_id, interface_id, org_unit_id, filename, content_type,
                    byte_size, sha256, uploaded_by, uploaded_via)
               VALUES (%s, %s, %s, %s, %s, %s, %s, %s, %s, %s)
               RETURNING file_id, filename, content_type, byte_size, sha256, uploaded_at""",
            (file_id, entry_id, interface_id, org_unit_id, name, content_type, len(data),
             hashlib.sha256(data).hexdigest(), member_id,
             "agent" if uploaded_via == "agent" else "human")).fetchone()
    except BaseException:
        target.unlink(missing_ok=True)
        raise
    return dict(row, byte_size=int(row["byte_size"]))


def for_entries(conn, entry_ids) -> dict[str, list[dict[str, Any]]]:
    """一次把这批记录挂的文件都取出来，按记录分组——列表页别一条记录查一次。"""

    ids = [str(entry_id) for entry_id in entry_ids if entry_id]
    if not ids:
        return {}
    rows = conn.execute(
        """SELECT file_id, entry_id, filename, content_type, byte_size, uploaded_at
             FROM oams.entry_files
            WHERE entry_id = ANY(%s::uuid[]) AND status_entry = 'active'
            ORDER BY uploaded_at, file_id""", (ids,)).fetchall()
    grouped: dict[str, list[dict[str, Any]]] = {}
    for row in rows:
        item = dict(row)
        item["file_id"] = str(item["file_id"])
        item["entry_id"] = str(item["entry_id"])
        item["byte_size"] = int(item["byte_size"])
        item["url"] = f"/files/{item['file_id']}"
        grouped.setdefault(item["entry_id"], []).append(item)
    return grouped


def one(conn, file_id) -> dict[str, Any] | None:
    """a file row, with the page it hangs on — 下载那道门要按页判范围。"""

    row = conn.execute(
        """SELECT f.file_id, f.entry_id, f.interface_id, f.org_unit_id, f.filename,
                  f.content_type, f.byte_size, f.sha256,
                  i.slug, i.status AS interface_status, i.descriptor
             FROM oams.entry_files f
             JOIN oams.interfaces i ON i.interface_id = f.interface_id
            WHERE f.file_id = %s AND f.status_entry = 'active'""", (file_id,)).fetchone()
    if row is None:
        return None
    return dict(row)
