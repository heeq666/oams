"""运行时文案回归：真服务 + 真登录，请求主路径页面与子页，扫可见正文里的口语词。

规矩与词表见 docs/design/ui-copy.md、tests/test_ui_copy.py（BANNED 只 import，不抄）。
"""

from __future__ import annotations

import contextlib
import http.cookiejar
import re
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

import pytest

from tests.test_ui_copy import BANNED, TEMPLATES, _visible_text

pytestmark = pytest.mark.db

# 主路径：C经理点名 + 常访页（/apps 从账号菜单进入，是常访授权页）
MAIN_PATHS = [
    "/board",
    "/roster",
    "/reviews",
    "/reviews/settings",
    "/admin/grants",
    "/settings",
    "/collab",
    "/apps",
]

# 正向对照用的干净模板（不在脏工作区里；插入后必须恢复）
MUTATION_TEMPLATE = TEMPLATES / "board.html"
MUTATION_BANNED_WORD = "试试"


def _open(session: dict, path: str):
    """带 cookie 的 GET，跟随 /login 重定向链；返回 (status, final_url, body)。"""
    opener = session["opener"]
    url = session["base"].rstrip("/") + path
    try:
        with opener.open(url, timeout=20) as resp:
            body = resp.read().decode("utf-8", "replace")
            return resp.status, resp.url, body
    except urllib.error.HTTPError as exc:
        body = exc.read().decode("utf-8", "replace")
        return exc.code, exc.url, body


def _banned_hits(body: str) -> list[tuple[str, str]]:
    """在页面可见正文里命中的 BANNED 词 -> (词, 应写)。"""
    text = _visible_text(body)
    hits: list[tuple[str, str]] = []
    for word, expected in BANNED.items():
        if word in text:
            hits.append((word, expected))
    return hits


def _login_as_admin(seeded_oams, site: str) -> dict:
    """用 seeded 管理员签发真会话，经 /login 落 cookie，返回可复用 opener。"""
    from oams.security import issue_session

    token, _ = issue_session(
        str(seeded_oams["admin_member_id"]),
        reason="测试用：运行时扫页面文案",
    )
    opener = urllib.request.build_opener(
        urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()),
        urllib.request.ProxyHandler({}),
    )
    login_url = site.rstrip("/") + "/login?token=" + urllib.parse.quote(token)
    with opener.open(login_url, timeout=20) as resp:
        final = resp.url
        body = resp.read().decode("utf-8", "replace")
    assert final.rstrip("/").endswith("/board"), (final, body[:200])
    return {"base": site, "opener": opener}


def _assert_no_banned(path: str, body: str, status: int, final: str) -> None:
    hits = _banned_hits(body)
    assert status == 200, f"{path} -> {status} ({final})"
    assert not hits, (
        f"{path} 可见正文出现口语词："
        + "；".join(f"「{w}」→ 应写{e}" for w, e in hits)
    )


def _pick_active_interface(database):
    """取一条真实 active 页面。"""
    row = database.one(
        """SELECT i.interface_id::text AS interface_id
             FROM oams.interfaces i
            WHERE i.status = 'active'
            ORDER BY i.updated_at DESC
            LIMIT 1"""
    )
    assert row and row.get("interface_id"), "seeded 库里没有 active 页面"
    return str(row["interface_id"])


def _assert_has_back_link(body: str, path: str) -> None:
    """子页应有返回上一级的可见入口（链接文本/箭头含「返回」）。"""
    text = _visible_text(body)
    assert "返回" in text or "←" in body, f"{path} 缺少返回上一级入口"


def _assert_rail_item_current(body: str, href: str, path: str) -> None:
    """左栏对应项带 aria-current=\"page\" 且指向预期父级/栏目。"""
    # rail 链接形如: <a href="{href}" class="rail-item on" aria-current="page">
    pattern = re.compile(
        r'<a[^>]+href=["\']' + re.escape(href) + r'["\'][^>]*aria-current=["\']page["\']',
        re.S,
    )
    pattern_alt = re.compile(
        r'<a[^>]+aria-current=["\']page["\'][^>]+href=["\']' + re.escape(href) + r'["\']',
        re.S,
    )
    rail_links = re.findall(r'<a[^>]+class="rail-item[^"]*"[^>]*>.*?</a>', body, re.S)
    snippet = " | ".join(re.sub(r"\s+", " ", x)[:220] for x in rail_links[:12])
    assert pattern.search(body) or pattern_alt.search(body), (
        f"{path} 左栏未将 {href} 标为 aria-current=\"page\"；rail={snippet}"
    )


@contextlib.contextmanager
def _mutate_template(path: Path, banned_word: str):
    """在 content 块内临时塞一个可见的禁用词；退出时无条件恢复原文。"""
    original = path.read_text(encoding="utf-8")
    marker = f"\n<!-- runtime-copy-mutation -->\n<p>{banned_word}</p>\n"
    endblock = "{% endblock %}"
    idx = original.rfind(endblock)
    assert idx != -1, f"正向对照：模板缺少 endblock：{path}"
    mutated = original[:idx] + marker + original[idx:]
    path.write_text(mutated, encoding="utf-8")
    # 先证明改坏真的落进文件（grep 命中）
    on_disk = path.read_text(encoding="utf-8")
    assert banned_word in on_disk and marker in on_disk, "正向对照：禁用词未写入模板"
    assert on_disk.find(marker) < on_disk.rfind(endblock), "正向对照：突变未落在 endblock 前"
    try:
        yield path
    finally:
        path.write_text(original, encoding="utf-8")
        restored = path.read_text(encoding="utf-8")
        assert restored == original, "正向对照：模板未完整恢复"


@pytest.fixture()
def admin_session(seeded_oams, site):
    return _login_as_admin(seeded_oams, site)


def test_main_pages_have_no_banned_copy(admin_session):
    """主路径页面：真登录后请求，正文不含 BANNED 词表中的口语词。"""
    for path in MAIN_PATHS:
        status, final, body = _open(admin_session, path)
        _assert_no_banned(path, body, status, final)


def test_review_preview_subpage_is_clean(seeded_oams, admin_session):
    """/reviews/{id}/preview：从列表点开的预览子页（片段），可达且无口语词。"""
    interface_id = _pick_active_interface(seeded_oams["database"])
    path = f"/reviews/{interface_id}/preview"
    status, final, body = _open(admin_session, path)
    _assert_no_banned(path, body, status, final)


def test_interface_fill_subpage_has_back_and_rail_and_clean(seeded_oams, admin_session):
    """/interfaces/{id}：从列表进入的子页，有返回上一级链接且左栏“部门页面”项 aria-current。"""
    interface_id = _pick_active_interface(seeded_oams["database"])
    path = f"/interfaces/{interface_id}"
    status, final, body = _open(admin_session, path)
    _assert_no_banned(path, body, status, final)
    _assert_has_back_link(body, path)
    # 该页属于“部门页面”详情，左栏应高亮“部门页面”（/interfaces）
    _assert_rail_item_current(body, "/interfaces", path)


def test_apps_authorization_page_is_clean(admin_session):
    """/apps：授权/凭证管理页（账号菜单进入），可达且无口语词。"""
    path = "/apps"
    status, final, body = _open(admin_session, path)
    _assert_no_banned(path, body, status, final)
    assert "我的授权" in _visible_text(body), "/apps 未呈现授权管理内容"


def test_banned_word_mutation_is_caught_and_restored(admin_session):
    """正向对照：把 BANNED 词塞进干净模板，请求后检测必须命中，随后恢复。"""
    assert MUTATION_TEMPLATE.exists(), f"正向对照模板不存在：{MUTATION_TEMPLATE}"
    with _mutate_template(MUTATION_TEMPLATE, MUTATION_BANNED_WORD):
        status, final, body = _open(admin_session, "/board")
        assert status == 200, f"/board 突变后应仍可渲染：{status} ({final})"
        hits = _banned_hits(body)
        assert any(w == MUTATION_BANNED_WORD for w, _ in hits), (
            f"正向对照失败：塞入「{MUTATION_BANNED_WORD}」后 /board 正文未命中 BANNED，"
            f"实际命中={hits}"
        )
    restored = MUTATION_TEMPLATE.read_text(encoding="utf-8")
    assert MUTATION_BANNED_WORD not in restored, "正向对照：模板恢复后仍含突变词"
