"""Server-rendered board and minimal admin pages.

Why server rendering and not a single-page app: the target machine is a Windows
box with Python and PostgreSQL on it and nothing else. A Node build step would be
one more thing to break at deploy time, for four users and one board. The pages
are thin; replacing them later costs nothing downstream.

Two rules this file has to obey:

1. Authentication and authorisation are the same objects the JSON API uses. The
   cookie carries an ordinary session token, resolved by the same session table
   and checked against the same grants as a bearer token. Nothing here is a
   second way in -- if the UI did its own "is this person allowed" check, the
   pages would become a hole straight through require_permission.

2. The board renders from api.build_board, the same function behind
   /v1/board/org-units/{id}. What the page shows cannot drift from what the API
   returns, because it is literally the same data.

Deliberately absent: any form for a member to file their own progress. The first
version exists to test whether an AI can make reporting cheap; a convenient web
form would make people type it by hand and the measurement would be worthless.
Progress arrives through MCP.
"""
import csv
import hashlib
import hmac
import html as html_text
import io
import json
import logging
import os
import re
import ssl
import urllib.error
import urllib.parse
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from datetime import date, datetime, timedelta, timezone
from functools import lru_cache
from pathlib import Path
from typing import Any
from uuid import UUID
from zoneinfo import ZoneInfo

from fastapi import APIRouter, File, Form, HTTPException, Query, Request, UploadFile
from fastapi.concurrency import run_in_threadpool
from fastapi.responses import (FileResponse, HTMLResponse, JSONResponse, PlainTextResponse,
                               RedirectResponse)
from fastapi.templating import Jinja2Templates
from psycopg.errors import CheckViolation, ForeignKeyViolation, UniqueViolation
from psycopg.types.json import Jsonb
from pydantic import ValidationError

from oams import (admin_labels, api, collab, files as evidence_files, metrics, review as review_rules,
                  security, sensitive_fields)
from oams import external_sources
from oams.config import settings
from oams.db import connection
from oams.descriptor import (STANDARD_STATUSES, action_applies, action_for, declared_operations,
                             action_target_status, entry_actions,
                             recorded_approval_gaps, validate_descriptor)
from oams.render import (EMBED_PROBE_TIMEOUT, RenderError, bare_page, display_text,
                         display_time, embed_targets,
                         has_entry_modules, has_record_modules, page_tint, page_tint_ink,
                         params_of,
                         render_interface,
                         render_preview,
                         render_read_only, STATUS_TEXT as render_status_text)
from oams.schemas import (AppStatusUpdate, AssignmentCreate, GrantCreate, MemberCreate,
                            OrgUnitCreate, PositionCreate,
                            ReportCreate, WorkItemCreate)
from oams.security import (DEV_WORKER_COOKIE, ROLE_DEPARTMENT, ROLE_STAFF, ROLE_SYSTEM,
                              accessible_org_unit_ids, active_org_unit_ids, admin_level,
                              administered_org_unit_ids,
                              can_access_org_unit,
                              dev_autologin_target, dev_identities, dev_principal, has_company_scope,
                              has_permission, issue_session, principal_from_request,
                              principal_for_token, readable_org_unit_ids, require_org_unit_access, revoke_session)

TEMPLATES = Jinja2Templates(directory=str(Path(__file__).resolve().parent / "templates"))
router = APIRouter()

DISPLAY_TZ = ZoneInfo("Asia/Shanghai")


def _display_time(value: datetime | None, fmt: str = "%m-%d %H:%M") -> str:
    # 排版与时区只有一份（render.display_time）：模块列表里那一行「上报时间」和
    # 工作台里同一行不能因为两处各写一遍而差一个小时。
    return display_time(value, fmt)


def _badge_count(value: Any) -> str:
    """未读徽章上的字数：到 99 为止都写真实数字，再往上写 99+。

    徽章固定 16 高、宽度靠 HUG 撑，三位数会撑到 28 宽，一串长数字还会把
    左侧的会话名挤窄；真实条数另有去处（aria-label 与面板头「共 N 条未读」），
    徽章只负责「有多少没看」这一眼。
    """
    try:
        count = int(value or 0)
    except (TypeError, ValueError):
        return ""
    if count <= 0:
        return ""
    return str(count) if count < 100 else "99+"


TEMPLATES.env.filters["dt"] = _display_time
TEMPLATES.env.filters["badge"] = _badge_count
# The global stays for anything that still wants the raw predicate; the page itself
# renders board.visible_cards, which api already filtered with the same function.
TEMPLATES.env.globals["in_layer"] = api.layer_matches
# The badge in the shell reads this per render, so a test can flip the setting
# without reloading the module. It takes the request because the shortcut is
# refused for callers from another machine: a badge that said "免登录" on a page
# that actually showed the login form would be lying about the one thing it exists
# to report.
TEMPLATES.env.globals["dev_mode"] = lambda request=None: dev_autologin_target(request) is not None
# Who the badge may switch to, and the cookie it remembers the choice in. Both are
# empty/no-op while the shortcut is off, so the login screen never leaks a roster.
TEMPLATES.env.globals["dev_identities"] = dev_identities
TEMPLATES.env.globals["dev_cookie_name"] = DEV_WORKER_COOKIE

# 静态资源的版本串。
#
# 没有它的时候，浏览器会按自己的心情缓存 css：改完版的人刷新一次可能还是旧样式，
# 而「改完了吗」这种问题不该靠按 Ctrl+Shift+R 才能回答。版本串取文件内容的哈希，
# 不是手写的常量——常量一定会忘，哈希不会：改一个字节换一个 URL，浏览器自然回源。
#
# 静态目录也在这里定下来，api.py 挂载与这里查哈希必须看同一个目录，
# 否则 URL 上的版本串算的是另一份文件。
STATIC_DIR = Path(__file__).resolve().parent / "static"


@lru_cache(maxsize=512)
def _static_digest(path: str, mtime_ns: int, size: int) -> str:
    """按「绝对路径 + mtime + 大小」缓存的内容哈希。

    三个都进 key：文件被替换而大小不变时 mtime 会变，反过来 mtime 被 touch
    而内容不变只是多算一次，不影响正确性。
    """
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()[:8]


def static_version(relative: str) -> str:
    """这个静态文件当前的版本串；文件不在就返回空串。

    空串的意思是「说不出版本」，调用方据此退化成不缓存，而不是编一个假的。
    """
    relative = relative.lstrip("/")
    path = STATIC_DIR / relative
    try:
        stat = path.stat()
    except OSError:
        return ""
    return _static_digest(str(path), stat.st_mtime_ns, stat.st_size)


def static_url(relative: str) -> str:
    """模板里用：`{{ static_url('oams-modules.css') }}`。"""
    relative = relative.lstrip("/")
    version = static_version(relative)
    return f"/static/{relative}?v={version}" if version else f"/static/{relative}"

TEMPLATES.env.globals["static_url"] = static_url


# 显示名只有一份，在 render.STATUS_TEXT 里；这里取同一个对象，免得两处各写一套。
STATUS_LABELS = dict(render_status_text)
KIND_LABELS = {"project": "项目", "routine": "常规", "adhoc": "临时"}
CHANNEL_LABELS = {"human": "人工", "agent": "AI 代笔"}

# The states the concept doc requires to be visible on every entry (ch.6). The SQL
# that decides them lives in api.DEPARTMENT_ROLLUP_STATE_SQL (department page) and
# api.ROLLUP_STATE_SQL (company number), so the badge, the board panel and the JSON
# endpoint cannot disagree about which entries counted.
#
# Two of these say almost the same thing on purpose. `counted` counts on this page
# and would also reach the company; `counted_unlinked` counts on this page but has
# no work item yet, so it is not in the company number. Saying "未关联，不算数" for
# the second one was the old wording and it was wrong: the department's own number
# did count it.
ROLLUP_STATE_LABELS = {
    "counted": "已计入本部门，也进公司汇总",
    "counted_unlinked": "已计入本部门，未进公司汇总",
    "rolled": "已进汇总",
    "unlinked": "未关联，不进汇总",
    "draft": "草稿，不进汇总",
    "retracted": "已撤回",
}
# Badge classes that already exist in base.html; no new stylesheet rule needed.
ROLLUP_STATE_BADGES = {"counted": "human", "counted_unlinked": "vacant",
                       "rolled": "human", "unlinked": "vacant", "draft": "decision",
                       "retracted": ""}
ENTRY_LINK_PURPOSE = "oams:entry-link:v1"
# 撤回一条已存的记录：部门管理员才能做，动之前先记审计（谁、哪条、什么状态）。
ENTRY_RETRACT_PURPOSE = "oams:entry-retract:v1"
ENTRY_EDIT_PURPOSE = "oams:entry-edit:v1"

# 汇总那几行给填表人看，不是给开发者看：口径写「计数/求和」，字段写页面上的
# 中文名，状态写本部门自己的词。英文键名（count / stage / planned）一律不出现在
# 界面上（见 AGENTS.md「界面语言」）。
AGG_WORDS = {"count": "计数", "count_distinct": "去重计数", "sum": "求和",
             "avg": "平均", "max": "最大", "min": "最小"}


def _readable_rollup(rollup, descriptor):
    """把汇总里的机器口径换成中文，缺什么就退回原值，不猜。"""
    if not isinstance(rollup, dict):
        return rollup
    labels = {str(f.get("key")): (f.get("label") or str(f.get("key")))
              for f in descriptor.get("fields") or [] if isinstance(f, dict)}
    words = {}
    for department_word, standard in (descriptor.get("status_map") or {}).items():
        words.setdefault(str(standard), str(department_word))
    metrics = []
    for metric in rollup.get("metrics") or []:
        item = dict(metric)
        item["agg_label"] = AGG_WORDS.get(str(metric.get("agg")), str(metric.get("agg") or ""))
        field_key = metric.get("from_field")
        item["field_label"] = labels.get(str(field_key), str(field_key or "")) if field_key else ""
        status = metric.get("where_status")
        item["where_word"] = words.get(str(status), str(status or "")) if status else ""
        metrics.append(item)
    return dict(rollup, metrics=metrics)
#: 一条记录上的动作（通过 / 驳回）用这张令牌：与「关联工作项」「填写」各一张，
#: 一张令牌只能做它对应的那件事。
ENTRY_ACTION_PURPOSE = "oams:entry-action:v1"
#: 人自己往一条记录上挂凭证（照片/PDF）用这张令牌：与「动作」「填写」「关联」各一张。
ENTRY_FILE_PURPOSE = "oams:entry-file:v1"


def _with_rollup_labels(rows, descriptor=None):
    """Give each entry the short Chinese label and badge class its state deserves.

    传了 ``descriptor`` 就同时给出这条记录在**这一页**上的状态名
    （``status_word``）：部门用自己的话（「待批」），不是标准态的名字（「未开始」）。
    不传就只算进不进公司数。两处口径分开算、别在一屏上用两个名字叫同一条记录。
    """
    rows = list(rows or [])
    marked = []
    for row in rows:
        item = dict(row)
        state = item.get("rollup_state") or "counted_unlinked"
        item["rollup_state"] = state
        item["rollup_label"] = ROLLUP_STATE_LABELS.get(state, state)
        item["rollup_badge"] = ROLLUP_STATE_BADGES.get(state, "")
        item["rollup_blocker"] = _rollup_gap(state)
        if descriptor is not None:
            item["status_word"] = _entry_status_word(descriptor, item)
        marked.append(item)
    return marked


def _rollup_gap(state):
    """"Why is this one not in the company number", in the department's words.

    The concept doc asks the UI to name the missing condition instead of only
    marking the entry, so a counted-but-unlinked entry says what would change its
    mind without pretending the department does not count it.
    """
    return {
        "counted_unlinked": "本部门算数；关联工作项后才会进公司汇总",
        "unlinked": "还没关联工作项：关联后这条才会进公司汇总",
        "draft": "试填数据：本部门的数也不计它；正式提交后才算",
        "retracted": "这条已撤回，不再参与汇总",
    }.get(state)


def _jsonable(value):
    """UUIDs and datetimes as JSON-safe strings; the endpoint is read by scripts."""
    if isinstance(value, dict):
        return {str(key): _jsonable(item) for key, item in value.items()}
    if isinstance(value, (list, tuple)):
        return [_jsonable(item) for item in value]
    if isinstance(value, UUID):
        return str(value)
    if isinstance(value, datetime):
        return value.isoformat()
    return value


def _entry_link_targets(conn, org_unit_id, company_scope, can_manage):
    """Everything the link form needs: open work items, positions to create one in."""
    items = api.list_open_work_items(conn, org_unit_id=org_unit_id, company_scope=company_scope)
    positions = []
    if can_manage:
        positions = conn.execute(
            """SELECT p.position_id, p.position_code, p.title
               FROM oams.positions p
               WHERE p.status = 'active' AND p.org_unit_id = %s
               ORDER BY p.position_code""", (org_unit_id,)).fetchall()
    return items, positions


def _safe_next(next_url: str | None) -> str:
    # Only same-site paths: an attacker-supplied absolute URL would turn the login
    # redirect into an open redirect.
    if not next_url or not next_url.startswith("/") or next_url.startswith("//"):
        return "/board"
    return next_url


def _login(request: Request, error: str | None = None, next_url: str = "/board"):
    return TEMPLATES.TemplateResponse(request, "login.html",
                                      {"error": error, "next": next_url}, status_code=200)


def _landing_url(request: Request) -> str:
    """The first screen this person can actually read.

    Same order the brand link uses, so a detour never lands on a second 403. The
    navigation dictionary is the server's own answer about what this session may
    open -- asking it here means the detour cannot drift from the menu.
    """
    caps = getattr(request.state, "nav", None) or {}
    for flag, href in (("progress", "/progress"), ("review", "/reviews"),
                       ("admin", "/settings"), ("departments", "/departments")):
        if caps.get(flag):
            return href
    return "/board"


def _denied(request: Request, message: str):
    """Refuse -- by taking the person somewhere they can go, not to a dead end.

    A screen somebody may not open used to answer 403 with a page whose only exit
    was "回看板". That page is a door closing in their face: the menu never shows
    these links, so the only way here is a stale bookmark or a typed URL, and the
    useful answer is the first screen they *can* read.

    The detour says nothing. A line explaining "you are an administrator" or
    "only your departments" is noise on a page whose rows already answer it.

    Form submissions keep the page: a POST that silently redirects would look
    like the click did nothing, and the flash is the only way to say which grant
    is missing.
    """
    if request.method == "GET":
        return RedirectResponse(url=_landing_url(request), status_code=303)
    return TEMPLATES.TemplateResponse(request, "denied.html",
                                      {"message": message, "member": _member(request)}, status_code=403)


_RENDER_LOG = logging.getLogger("oams.render")


def _render_failed(request: Request, *, page: dict[str, Any], exc: RenderError,
                   org_name: str | None, back_href: str, back_label: str):
    """Report a page that cannot be drawn, as a broken page rather than a refusal.

    These used to leave through ``_denied``, which on a GET redirects to the landing
    page and says nothing. So a descriptor the renderer rejects looked exactly like
    a missing permission: the person went asking for a grant that would not have
    helped, and whoever was told "管理员也打不开" had no reason to suspect the
    descriptor. Show the error, the schema version and the owner, and put the same
    facts in the server log, so the failure can be found without reproducing it.

    The status is 500: the page is ours and it is broken -- nothing here was the
    visitor's to fix.
    """
    schema_version = page.get("schema_version") or "0.1"
    _RENDER_LOG.error("render failed: interface=%s slug=%s schema=%s org=%s error=%s",
                      page.get("interface_id"), page.get("slug"), schema_version,
                      org_name, exc)
    return TEMPLATES.TemplateResponse(request, "render_failed.html", {
        "page": page, "org_name": org_name, "schema_version": schema_version,
        "message": str(exc), "back_href": back_href, "back_label": back_label,
        "member": _member(request)}, status_code=500)


def _member(request: Request) -> dict[str, Any] | None:
    return getattr(request.state, "member", None)


def _attach_cookie(response: RedirectResponse, token: str) -> RedirectResponse:
    response.set_cookie(
        key=settings.web_session_cookie,
        value=token,
        httponly=True,      # no script access to the session token
        samesite="lax",
        max_age=settings.session_ttl_hours * 3600,
        path="/",
        # No 'secure': this runs on plain http inside the LAN, where a Secure
        # cookie would never be sent back and login would appear silently broken.
    )
    return response


def _require(request: Request, resource: str, action: str) -> dict[str, Any]:
    """Resolve the browser session and check it against the shared grants."""
    principal = request.state.member
    if principal is None:
        raise _NotSignedIn()
    with connection() as conn:
        if not has_permission(conn, principal["member_id"], resource, action):
            raise _NotPermitted()
    return principal


def _form_token(request: Request, purpose: str = "oams:form:v1") -> str:
    """Bind each POST form to the signed-in session, so a stale or forged token fails."""
    token = request.cookies.get(settings.web_session_cookie, "")
    return hmac.new(token.encode(), purpose.encode(), hashlib.sha256).hexdigest()


def _report_csrf(request: Request) -> str:
    return _form_token(request, "oams:report-form:v1")


def _check_form_token(request: Request, supplied: str, purpose: str) -> None:
    # 比字节不比 str：compare_digest 对含非 ASCII 的 str 会抛 TypeError（于是 500 而不是 403，
    # 等于把「令牌错」和「服务端崩」区分开），两边 encode 后走字节分支，恒定时间性质不变。
    submitted = (supplied or "").encode("utf-8")
    expected = _form_token(request, purpose).encode("utf-8")
    if not hmac.compare_digest(submitted, expected):
        raise HTTPException(status_code=403, detail="invalid form token")


class _NotSignedIn(Exception):
    pass


class _NotPermitted(Exception):
    pass




@router.get("/", response_class=HTMLResponse)
def home(request: Request):
    # 首页落地的是「这个人第一眼该看的屏」——进度中心优先，看板不是首页。
    return RedirectResponse(url=_landing_url(request), status_code=302)


@router.get("/login", response_class=HTMLResponse)
def login_page(request: Request, token: str | None = None, next: str = "/board"):
    # The link form: /login?token=... signs the browser in and immediately
    # redirects to a clean URL, so the token does not sit in the address bar or
    # in browser history where it would be readable over somebody's shoulder.
    if token:
        return sign_in(request, token, next)
    next_url = _safe_next(next)
    # Design stage: a shortcut sign-in would land back on the page immediately, so
    # skip the detour. An unknown employee_code is reported here instead of
    # looping, because a login screen that silently refuses is the worst outcome.
    if dev_principal(request) is not None:
        return RedirectResponse(url=next_url, status_code=302)
    target = dev_autologin_target(request)
    if target is not None:
        return _login(request, error=f"免登录账号「{target}」不存在或已离职，请改 OAMS_DEV_AUTOLOGIN 或去掉它。", next_url=next_url)
    return _login(request, next_url=next_url)


@router.post("/login", response_class=HTMLResponse)
def sign_in(request: Request, token: str = Form(...), next: str = Form("/board")):
    next_url = _safe_next(next)
    principal = principal_for_token(token)
    if principal is None:
        return _login(request, error="令牌无效、已过期或已被吊销。", next_url=next_url)
    response = RedirectResponse(url=next_url, status_code=302)
    return _attach_cookie(response, token)


@router.post("/logout")
def logout(request: Request):
    principal = request.state.member
    # The shortcut principal has no session row (session_id is NULL), so there is
    # nothing to revoke; revoking blindly would write a NULL subject into the audit
    # trail and make the log unreadable.
    if principal is not None and principal.get("session_id") is not None:
        with connection() as conn:
            revoke_session(conn, principal["session_id"], principal["member_id"])
    if dev_autologin_target(request) is not None:
        # Signing out cannot stick while the shortcut is on, so say so instead of
        # bouncing the browser through /login and back into the same page.
        return _login(request, error="开发阶段免登录已开启（OAMS_DEV_AUTOLOGIN）：退出后会立刻自动登录回来。", next_url="/board")
    response = RedirectResponse(url="/login", status_code=302)
    response.delete_cookie(settings.web_session_cookie, path="/")
    return response


@router.post("/dev/identity")
def dev_switch_identity(request: Request, code: str = Form(default=""), next: str = Form(default="/board")):
    """Design-stage identity switch: the badge writes the chosen person to a cookie.

    Only reachable while OAMS_DEV_AUTOLOGIN is on -- otherwise it 404s, so this
    adds nothing to a deployment that forgot to turn the shortcut off. No form
    token on purpose: the shortcut already signs in anybody who can reach the
    port, so a CSRF guard here would only teach people to work around the switch.
    The chosen code is re-checked against the roster, so a hand-edited cookie can
    name nobody but an active member.
    """
    if dev_autologin_target(request) is None:
        raise HTTPException(status_code=404, detail="Not found")
    target = _safe_next(next)
    response = RedirectResponse(url=target, status_code=303)
    wanted = code.strip()
    if not wanted:
        # Clearing the cookie falls back to whatever OAMS_DEV_AUTOLOGIN says.
        response.delete_cookie(DEV_WORKER_COOKIE, path="/")
        return response
    with connection() as conn:
        row = conn.execute(
            "SELECT employee_code FROM oams.workforce_members "
            "WHERE employee_code = %s AND employment_status = 'active'",
            (wanted,)).fetchone()
    if row is None:
        return response
    response.set_cookie(DEV_WORKER_COOKIE, row["employee_code"], max_age=12 * 3600,
                        path="/", httponly=True, samesite="lax")
    return response


def _interface_values(fields, entry):
    """Map a saved entry back onto descriptor field keys for redisplay."""
    values = {}
    if entry is None:
        return values
    for field in fields:
        key = field.get("key")
        if not key:
            continue
        map_to = field.get("map_to")
        if map_to == "display_only":
            values[key] = (entry["extra"] or {}).get(key)
        elif map_to == "status":
            # 状态下拉框里的选项是本部门自己的词（「待取」），而 `status` 列存的是映射
            # 后的标准态（planned）——直接回填标准态永远选不中，任何已存条目的下拉都
            # 空着。写入时把部门词原样留一份在 extra[key]，这里优先取它；没留（本次
            # 改动之前记的条目）就退回标准态，跟以前一样回不出词，但不猜：一个标准态
            # 可能对上多个部门词，反推会把「待取」显示成「已取」。
            word = (entry["extra"] or {}).get(key)
            values[key] = word if word else entry["status"]
        elif map_to in ("title", "blocked_reason", "progress_value", "note", "evidence"):
            values[key] = entry[map_to]
        else:
            # 有标准含义、但表里没有对应列的字段（工单号、承诺完成日、照片链接…）写库时
            # 一律落在 `extra[字段key]`（见 _read_entry_form 最后一段）。这里以前只认标准列，
            # 于是这些字段在页面上永远是空的：填了「工单号 IT-2026-1102-01」，整页一次都不
            # 出现，只有查件框能从 extra 查回来。值在哪儿取，写入与回填必须是同一套。
            values[key] = (entry["extra"] or {}).get(key)
    return values


def _fill_values_from_form(fields, form) -> dict[str, Any]:
    """What the person just typed, keyed by descriptor field, for redisplay.

    A refused submission has to come back filled in: the server cannot rely on the
    browser's ``required`` (a hand-made POST skips it), and sending the person back
    to an empty form loses the text they may have spent minutes on.
    """
    values: dict[str, Any] = {}
    for field in fields:
        key = field.get("key")
        if not key:
            continue
        typed = form.get(key) if key in form else None
        if not typed:
            # 表格那一行交上来的键带行号（`item_name@0`）。回填只填一份草稿，
            # 取第一行有字的那个值：退回来时至少不会让整张表看着像没填过。
            for name, value in form.multi_items():
                base, at, index = name.rpartition("@")
                if base == key and at and index.isdigit() and str(value).strip():
                    typed = value
                    break
        if typed:
            values[key] = typed
    return values


def _sub_list_specs(modules) -> dict[str, dict]:
    specs: dict[str, dict] = {}
    queue = list(modules) if isinstance(modules, list) else []
    while queue:
        node = queue.pop(0)
        if not isinstance(node, dict):
            continue
        if node.get("type") == "sub_list":
            params = node.get("params") if isinstance(node.get("params"), dict) else {}
            key = params.get("store_key")
            if isinstance(key, str) and key:
                specs[key] = params
        children = node.get("children")
        if isinstance(children, list):
            queue.extend(children)
    return specs


def _entry_rows(form, field_keys, sub_lists=None):
    """把提交上来的格子按行拆开：name 形如 `key@3` 的归到第 3 行。

    表格的每一行现在各存一条记录（2026-11-11）。带行号的键按行归组，不带的
    （老页面、非表格控件）归到 None 那一组，照旧只落一条。csrf 之类的键不是
    格子，先丢掉——否则每个表单都会多出一行「只填了 csrf」的假记录。
    """
    rows: dict[int | None, dict[str, list[str]]] = {}
    for key, value in form.multi_items():
        base, at, index = key.rpartition("@")
        has_parent_slot = bool(at and index.isdigit() and base)
        name = base if has_parent_slot else key
        slot = int(index) if has_parent_slot else None
        if sub_lists:
            marker, dot, tail = name.partition(".")
            child_index, separator, column = tail.partition(".")
            if (dot and separator and marker in sub_lists and child_index.isdigit()
                    and column):
                # 子表名为 store_key.<子行>.<列>@<主行>；单条填写页可省略 @ 主行。
                rows.setdefault(slot, {}).setdefault(marker, []).append(
                    (int(child_index), column, value))
                continue
        if name not in field_keys:
            continue
        rows.setdefault(slot, {}).setdefault(name, []).append(value)
    return rows


def _row_has_content(values) -> bool:
    """这一行是不是一个字都没填（空行不存，也不报必填）。"""
    return any((item[2] if isinstance(item, tuple) else item).strip()
               for group in values.values() for item in group)


def _records_from_rows(fields, status_map, rows, *, conn=None, interface_id=None,
                       org_unit_id=None, issued=None, sub_lists=None):
    """按行把提交上来的格子读成一条条记录：同一条路，工作台与填写页都走它。

    返回 `(行号, 标准列, 部门自己的列, 给人看的那句话)`；空行直接跳过——空行不
    落库，也不该因为另一行没填就把整次提交拦回来。

    不带行号的键（`taken_on`、`ticket_no` 这类在表格外画出来的输入框）是**这一页
    共用的字段**，不是单独的一条记录：表格有内容行时并进每一行，别让它自成一条
    ——自成一条的那个记录缺表格列（必填），人填完成功的表格行，却被一句「物品名称
    必填」拦回来，而页面上根本没有那个输入框。
    """
    shared = rows.get(None) or {}
    numbered = [(index, values) for index, values in rows.items() if index is not None]
    solid = [(index, values) for index, values in numbered if _row_has_content(values)]
    if solid:
        solid = [(index, {**shared, **values}) for index, values in solid]
    elif not numbered and _row_has_content(shared):
        # 单条页面：整页就一组不带行号的格子，照旧落一条。
        solid = [(None, shared)]
    # 一次提交里可能有好几行：自动编号要连着排，不能每行都从库里同一个最大值
    # 起算（那几行这时都还没写进库）。`issued` 记这一批已经发出去的号。
    issued = {} if issued is None else issued
    out = []
    for index, values in solid:
        ordinary = {key: value for key, value in values.items() if key not in (sub_lists or {})}
        standard, extra, problem = _read_one_record(
            fields, status_map, ordinary, conn=conn, interface_id=interface_id,
            org_unit_id=org_unit_id, issued=issued)
        if problem is None:
            for store_key, params in (sub_lists or {}).items():
                raw_cells = values.get(store_key, [])
                columns = params.get("fields") if isinstance(params.get("fields"), list) else []
                by_key = {column.get("key"): column for column in columns
                          if isinstance(column, dict) and column.get("key")}
                child_rows: dict[int, dict[str, str]] = {}
                for cell in raw_cells:
                    if not isinstance(cell, (tuple, list)) or len(cell) != 3:
                        continue
                    child_index, child_key, raw = cell
                    if child_key in by_key:
                        child_rows.setdefault(int(child_index), {})[child_key] = str(raw).strip()
                max_rows = params.get("max_rows", 20)
                if len(child_rows) > max_rows:
                    problem = f"子表最多填写 {max_rows} 行"
                    break
                saved_rows = []
                for child_index in sorted(child_rows):
                    child = child_rows[child_index]
                    if not any(value for value in child.values()):
                        continue
                    for child_key, column in by_key.items():
                        raw = child.get(child_key, "")
                        label = column.get("label") or child_key
                        if not raw:
                            problem = f"「{label}」必填"
                            break
                        if column.get("type") in ("number", "money"):
                            try:
                                float(raw)
                            except ValueError:
                                problem = f"「{label}」要写成数字"
                                break
                        if column.get("type") == "enum" and raw not in column.get("options", []):
                            problem = f"「{label}」要从给出的选项中选择"
                            break
                    if problem:
                        break
                    saved_rows.append({key: str(child[key]) for key in by_key})
                if problem is None:
                    extra[store_key] = saved_rows
        out.append((index, standard, extra if problem is None else {}, problem))
    return out


#: 金额：非负、最多两位小数（不做四舍五入，写多了直接让人改）。
MONEY_TEXT = re.compile(r"^(?:0|[1-9][0-9]*)(?:\.[0-9]{1,2})?$")
#: 邮箱：一个 @、域名里至少一个点，不追求 RFC 全量。
EMAIL_TEXT = re.compile(r"^[^@\s]+@[^@\s]+\.[^@\s]+$")
#: 电话：可选 +、数字开头，允许空格/横线/括号，总长 6–20。
PHONE_TEXT = re.compile(r"^\+?[0-9][0-9\s()\-]{5,19}$")


def _type_problem(field, raw, conn, org_unit_id=None):
    """某一类字段在提交期的检查；返回一句给人看的中文，没问题返回 None。

    发布期只查了「这类字段能不能这么声明」（选项里别有逗号、币种三位代码），
    值对不对要到人交上来的这一刻才知道：成员在不在名单里、多选的每一项在不在
    选项里、金额能不能解析——都是得查库或解析才知道的事。
    """
    kind = field.get("type")
    label = str(field.get("label") or field.get("key") or "")
    if kind == "relation":
        target = str((field.get("params") or {}).get("target") or "")
        try:
            entry_id = UUID(raw)
        except (ValueError, AttributeError):
            return "「" + label + "」要选一条记录：这个编号不是一条记录"
        if conn is not None:
            row = conn.execute(
                """SELECT 1 FROM oams.interface_entries e
                   JOIN oams.interfaces i ON i.interface_id = e.interface_id
                   WHERE e.entry_id = %s AND i.slug = %s AND i.status = 'active'
                     AND e.status_entry = 'active'
                     AND (%s::uuid IS NULL OR i.org_unit_id = %s::uuid)""",
                (entry_id, target, org_unit_id, org_unit_id)).fetchone()
            if row is None:
                return "「" + label + "」要选本部门关联页上现存的记录：这条已经找不到了"
        return None
    if kind == "member":
        try:
            member_id = UUID(raw)
        except (ValueError, AttributeError):
            return "「" + label + "」要选一位在岗成员：这个编号不在成员名单里"
        if conn is not None:
            row = conn.execute(
                "SELECT 1 FROM oams.workforce_members WHERE member_id = %s"
                " AND employment_status = 'active'", (member_id,)).fetchone()
            if row is None:
                return "「" + label + "」要选一位在岗成员：名单里没有这个编号"
        return None
    if kind == "multi_enum":
        allowed = [str(option) for option in (field.get("options") or [])]
        picked = [part.strip() for part in raw.split(",") if part.strip()]
        wrong = [part for part in picked if part not in allowed]
        if wrong:
            return "「" + label + "」里有不在选项里的值：" + "、".join(wrong)
        return None
    if kind == "money":
        if not MONEY_TEXT.match(raw):
            return "「" + label + "」要写成金额：不能是负数，最多两位小数"
        return None
    if kind == "bool":
        if raw not in ("true", "false"):
            return "「" + label + "」只能填是或否"
        return None
    if kind == "email":
        if not EMAIL_TEXT.match(raw):
            return "「" + label + "」要写成邮箱地址，例如 name@example.com"
        return None
    if kind == "phone":
        if not PHONE_TEXT.match(raw):
            return "「" + label + "」要写成电话号码：数字、空格、+、- 或括号"
        return None
    return None


def _member_choices(conn, descriptor) -> dict:
    """`member` 字段的下拉选项：在岗成员，显示「名字（编号）」。

    渲染层不认识数据库，名单只能由这边查好递进去；没有这段话，字段只能退回一个
    文本框，人得手抄一串 UUID 才交得上。
    """
    keys = [str(field.get("key")) for field in (descriptor.get("fields") or [])
            if isinstance(field, dict) and field.get("key") and field.get("type") == "member"]
    if not keys or conn is None:
        return {}
    rows = conn.execute(
        "SELECT member_id, display_name, employee_code FROM oams.workforce_members"
        " WHERE employment_status = 'active' ORDER BY display_name, employee_code").fetchall()
    options = [{"value": str(row["member_id"]),
                # 下拉里带上编号方便挑人；只读展示只用 name，不把编号念出来。
                "label": f'{row["display_name"]}（{row["employee_code"] or "无编号"}）',
                "name": str(row["display_name"])}
               for row in rows]
    return {key: options for key in keys}


def _relation_choices(conn, descriptor, org_unit_id) -> dict:
    """`relation` 字段的下拉：目标页当前记录，按上报时间倒序最多 200 条。

    与 `member` 一样，渲染层不查库，名单/候选由这边查好递进去；目标页只认本部门
    已经上线的那一页（发布期也校验过，这里再收一次，免得旧数据把页面打空）。
    """
    wanted = [field for field in (descriptor.get("fields") or [])
              if isinstance(field, dict) and field.get("key")
              and field.get("type") == "relation"]
    if not wanted or conn is None or org_unit_id is None:
        return {}
    out: dict[str, list[dict]] = {}
    for field in wanted:
        target = str((field.get("params") or {}).get("target") or "")
        rows = conn.execute(
            """SELECT e.entry_id, e.title FROM oams.interface_entries e
               JOIN oams.interfaces i ON i.interface_id = e.interface_id
               WHERE i.org_unit_id = %s AND i.slug = %s AND i.status = 'active'
                 AND e.status_entry = 'active' AND e.entry_mode = 'live'
               ORDER BY e.reported_at DESC, e.entry_id DESC LIMIT 200""",
            (org_unit_id, target)).fetchall()
        out[str(field["key"])] = [
            {"value": str(row["entry_id"]),
             "label": str(row["title"] or "（无标题）"),
             "name": str(row["title"] or "")} for row in rows]
    return out


def _field_choices(conn, descriptor, org_unit_id=None) -> dict:
    """所有「选项得从库里查」的字段：成员名单 + 关联记录候选。"""
    return {**_member_choices(conn, descriptor),
            **_relation_choices(conn, descriptor, org_unit_id)}


def _active_slugs(conn, org_unit_id) -> set[str]:
    """本部门已经上线的页面 slug：`relation` 的目标发布期就按它校验。"""
    if org_unit_id is None:
        return set()
    return {row["slug"] for row in conn.execute(
        "SELECT slug FROM oams.interfaces WHERE org_unit_id = %s AND status = 'active'",
        (org_unit_id,)).fetchall()}


def _next_auto_no(conn, interface_id, field: dict, issued=None) -> str:
    """本页同前缀的下一个编号：前缀 + 递增序号（宽度按 `seq_width`）。

    `issued` 是同一次提交里已经发出去的号：那几行还没写进库，只看库里的最大值会
    让同一次交的多行都拿到同一个号。没有库连接（预览、离线校验）时给空串：生成
    编号是写库那一侧的事。
    """
    params = field.get("params") if isinstance(field.get("params"), dict) else {}
    prefix = str(params.get("prefix") or "")
    width = params.get("seq_width", 4)
    if not prefix or conn is None or interface_id is None:
        return ""
    key = str(field.get("key") or "")
    rows = conn.execute(
        """SELECT extra->>%s AS value FROM oams.interface_entries
           WHERE interface_id = %s AND extra->>%s LIKE %s""",
        (key, interface_id, key,
         prefix.replace("%", "\\%").replace("_", "\\_") + "%")).fetchall()
    top = 0
    for row in rows:
        tail = str(row["value"] or "")[len(prefix):]
        if tail.isdigit():
            top = max(top, int(tail))
    while True:
        top += 1
        candidate = f"{prefix}{top:0{width}d}"
        if issued and candidate in issued:
            continue
        # 没有唯一约束，所以自己先看一眼：并发下同号只可能连号，不会静默覆盖。
        taken = conn.execute(
            """SELECT 1 FROM oams.interface_entries
               WHERE interface_id = %s AND extra->>%s = %s LIMIT 1""",
            (interface_id, key, candidate)).fetchone()
        if taken is None:
            return candidate


def _read_entry_form(fields, status_map, form, *, conn=None, interface_id=None,
                     org_unit_id=None):
    """JSON 接口那一份提交 → 标准列 + 部门自己的列（HTML 表单不走这里）。

    网页表单一次能交多条（表格每行一条），取值统一走 `_entry_rows` +
    `_records_from_rows`；这里只服务 `POST /v1/interfaces/{id}/entries`，那边
    一个请求就是一条记录。
    """
    values: dict[str, list[str]] = {}
    for key, value in form.multi_items():
        values.setdefault(key, []).append(value)
    return _read_one_record(fields, status_map, values, conn=conn,
                            interface_id=interface_id, org_unit_id=org_unit_id)


def _read_one_record(fields, status_map, values, *, conn=None, interface_id=None,
                     org_unit_id=None, issued=None):
    """一行格子 → 标准列 + 部门自己的列；出错时第三项是给人看的一句话。"""
    standard = {}
    extra = {}
    for field in fields:
        key = field.get("key")
        if not key:
            continue
        posted: list[str] = []
        raw = ""
        if field.get("type") == "auto_no":
            # 自动编号：人填什么都不算，值由服务端按本页序号生成。生成完照常走
            # 下面的 map_to，作者可以把它映射成「依据」这类标准列。
            raw = _next_auto_no(conn, interface_id, field,
                               issued=(issued or {}).get(str(key)))
            if not raw:
                continue
            if issued is not None:
                issued.setdefault(str(key), set()).add(raw)
        else:
            posted = [value.strip() for value in values.get(key, [])]
            raw = next((value for value in posted if value), "")
        if field.get("type") == "bool" and posted:
            # 开关：未勾选时浏览器一个键都不发，所以渲染层先摆一个隐藏的 false；
            # 整组里只要都是 true/false，出现过 true 就是「是」。手搓一个别的值
            # 不在这里替人猜，交给下面的类型校验去拒。
            odd = [value for value in posted if value not in ("true", "false")]
            if not odd:
                raw = "true" if "true" in posted else "false"
        map_to = field.get("map_to")
        # 一个填报页会给同一个字段渲染好几个控件（每块模块各一行）。空行视为
        # 「没填」：取第一个非空值，而不是第一个控件。必填也只在主记录字段
        # （款号 / 事项）上强制——模块内的必填项若在服务端一并卡住，只填一行
        # 的人永远交不上（端到端试用 R2 / R3）。
        if field.get("required") and not raw and map_to == "title":
            return {}, {}, "「" + str(field.get("label") or key) + "」必填"
        if not raw:
            continue
        problem = _type_problem(field, raw, conn, org_unit_id)
        if problem:
            return {}, {}, problem
        if map_to == "display_only":
            extra[key] = raw
            continue
        if map_to == "status":
            mapped = status_map.get(raw)
            if mapped is None:
                return {}, {}, "状态「" + raw + "」未映射，请联系本部门页面维护者补充映射"
            standard["status"] = mapped
            # 部门词原样也留一份：`status` 列存标准态（汇总与四态靠它），而回填下拉框
            # 需要的是「待取」这种本部门自己的词，标准态对不上任何选项。见
            # _interface_values 里同一段说明。键用字段 key，与 display_only 的存法一致。
            extra[key] = raw
            continue
        if map_to == "progress_value":
            try:
                value = int(raw)
            except ValueError:
                return {}, {}, "完成进度必须是数字"
            if not 0 <= value <= 100:
                return {}, {}, "完成进度必须在 0 到 100 之间"
            standard["progress_value"] = value
            continue
        if map_to in ("title", "blocked_reason", "note", "evidence"):
            standard[map_to] = raw
            continue
        # 剩下的都是「有标准含义、但表里没有对应列」的字段（金额、完成日期、计划
        # 日期、款号…）。它们曾经在这里被悄悄丢掉——填了也不存，页面上看得见填
        # 过、库里查不到，指标自然永远算不出来。落进 extra 就不会丢；能不能参与
        # 汇总由 api.ROLLUP_COLUMNS / EXTRA_AGGREGATE_COLUMNS 决定，不在这里判。
        extra[key] = raw
    if standard.get("status") == "blocked" and not (standard.get("blocked_reason") or "").strip():
        return {}, {}, "标记为阻塞时必须写明卡在哪、在等谁"
    return standard, extra, None


def _visible_departments(conn, member_id):
    """左侧栏能进的部门：自己的，加上**有页面开给我的**那些部门。

    第二类是为了「页面设置里勾了给行政部查看，行政部的左栏就该出现这个部门」：
    页面授权是按部门的，所以被开的那个部门里的人应当能在导航里看见它、点进去看到
    开给自己的那几页。这类部门只给看那些页，不给建页、不给签审——那一层仍由
    `can_access_org_unit` 判（`_resolve_department`）。
    """
    if has_company_scope(conn, member_id):
        return conn.execute(
            """SELECT org_unit_id, org_code, name FROM oams.org_units
               WHERE status = 'active' AND unit_type <> 'company' ORDER BY name""").fetchall()
    scoped = set(accessible_org_unit_ids(conn, member_id))
    scoped |= security.shared_org_unit_ids(conn, member_id)
    if not scoped:
        return []
    return conn.execute(
        """SELECT org_unit_id, org_code, name FROM oams.org_units
           WHERE status = 'active' AND org_unit_id = ANY(%s) ORDER BY name""",
        (list(scoped),)).fetchall()


def _pages_for_reader(conn, principal, org_unit_id):
    """这一屏该列哪些页：本部门列全部（含草稿），被共享进来的只列开给我的那几页。"""
    if _resolve_department(conn, principal, org_unit_id) is not None:
        return _department_pages(conn, org_unit_id)
    member_id = principal["member_id"]
    return [row for row in _department_pages(conn, org_unit_id)
            if row["status"] == "active"
            and security.can_view_interface(conn, member_id, org_unit_id, row["slug"])]


def rail_three(conn, principal, path: str) -> list[dict[str, Any]]:
    """底栏那一排三级页：当前二级项底下、这个人能打开的那几页。

    这一版只做部门这一支：人停在 `/departments/<id>`、`/departments/<id>/<uuid>`
    或 `/pages/<部门代码>/<slug>` 上时，列出该部门下的页面；其余二级项（设置、
    页面管理、汇报汇总…）一律空列表，底栏就不出项。

    「与部门页自己列的是同一批、同一顺序」不是巧合，是同一个函数：
    `_pages_for_reader` 决定那一屏列哪些页（本部门成员列全部含草稿，被共享进来
    的只列开给他的那几页；顺序是 active 在前、再按页面名）。这里另写一份判据，
    迟早会出现「部门页有、底栏没有」或者反过来——那正是底栏最容易骗人的地方。

    部门那一支后面还跟一项「活动」：本部门有活动、或本人能在这里建活动时才出，
    两种情况都没有就不出——空链接比缺一项更坏。它不在「部门页面」那一批里，
    所以排在末尾而不是混进页面的顺序。

    取不到范围的地址返回空列表，不猜：底栏给一个点进去被拒的链接，比不给还坏。
    """
    parts = [part for part in path.split("/") if part]
    if parts and parts[0] == "activities":
        # 活动三屏自己就是三级页：底栏只有这一项，不给别人配一堆点不动的页。
        return [{"label": "活动", "href": "/activities", "on": True}]
    if len(parts) < 2:
        return []
    unit = None
    current_slug = None
    if parts[0] == "departments":
        try:
            org_unit_id = UUID(parts[1])
        except (ValueError, TypeError):
            return []
        unit = conn.execute(
            """SELECT org_unit_id, org_code FROM oams.org_units
               WHERE org_unit_id = %s AND status = 'active'""", (org_unit_id,)).fetchone()
        if unit is None:
            return []
        if len(parts) >= 3:
            try:
                interface_id = UUID(parts[2])
            except (ValueError, TypeError):
                return []
            row = conn.execute(
                """SELECT slug FROM oams.interfaces
                    WHERE interface_id = %s AND org_unit_id = %s""",
                (interface_id, org_unit_id)).fetchone()
            current_slug = row["slug"] if row is not None else None
    elif parts[0] == "pages" and len(parts) == 3:
        unit = conn.execute(
            """SELECT org_unit_id, org_code FROM oams.org_units
               WHERE org_code = %s AND status = 'active'""",
            (urllib.parse.unquote(parts[1]),)).fetchone()
        if unit is None:
            return []
        current_slug = urllib.parse.unquote(parts[2])
    else:
        return []
    pages = _pages_for_reader(conn, principal, unit["org_unit_id"])
    items = [
        {"label": row["name"],
         "href": f"/pages/{unit['org_code']}/{row['slug']}",
         "on": current_slug is not None and row["slug"] == current_slug}
        for row in pages
    ]
    if _activity_entry_visible(conn, principal, unit["org_unit_id"]):
        items.append({"label": "活动",
                      "href": f"/activities?org={unit['org_code']}",
                      "on": False})
    return items


def _activity_entry_visible(conn, principal, org_unit_id) -> bool:
    """底栏给不给「活动」这一项：能在这里建，或者这里已经有他看得见的活动。

    判据用的是列表页同一条路（`activity.list_activities` + `security.can_administer_org_unit`），
    不在导航里另写一套「他算不算参与人」——导航给了一个点进去空空的链接，
    跟不给一样坏。
    """
    if security.can_administer_org_unit(conn, principal["member_id"], org_unit_id):
        return True
    return bool(_activity_module().list_activities(conn, principal["member_id"], org_unit_id))


def _department_pages(conn, org_unit_id):
    """Every page of a department, drafts included: a department must see what it is building.

    ``slug`` rides along because a page is addressed by ``(org_code, slug)``, not by
    its version row (contract 6.4): anything that links to a page from here must be
    able to build ``/pages/{org_code}/{slug}`` instead of a link that rots at the
    next publish.
    """
    return conn.execute(
        """SELECT i.interface_id, i.slug, i.name, i.status, i.version_no, i.visibility,
                  (SELECT count(*) FROM oams.interface_entries e
                    WHERE e.interface_id = i.interface_id AND e.status_entry = 'active') AS entry_count
           FROM oams.interfaces i
           WHERE i.org_unit_id = %s AND i.status <> 'archived'
           ORDER BY (i.status = 'active') DESC, i.name""", (org_unit_id,)).fetchall()


def _resolve_department(conn, principal, org_unit_id):
    """Return the department row, or None when this member has no business there.

    范围只有一个判据：`security.can_access_org_unit`（岗位所在的部门 ∪ 被授权管的
    那几个部门；全公司范围等于全部）。建页与看页都走这里，别在路由里另写一套。
    """
    if not can_access_org_unit(conn, principal["member_id"], org_unit_id):
        return None
    return conn.execute(
        """SELECT org_unit_id, org_code, name FROM oams.org_units
           WHERE org_unit_id = %s AND status = 'active'""", (org_unit_id,)).fetchone()


def _department_row(conn, org_unit_id):
    """A department row for display only — no range check.

    Used when somebody opens a page another department shared with them: they have
    no business *in* that department (they cannot build pages there), but the page
    itself is open to them, and the header still has to say whose page it is.
    """
    return conn.execute(
        """SELECT org_unit_id, org_code, name FROM oams.org_units
           WHERE org_unit_id = %s AND status = 'active'""", (org_unit_id,)).fetchone()


def _page_access(conn, principal, page) -> tuple[bool, bool]:
    """(能不能看, 能不能填) for one page version and one person.

    Inside the department this is always (True, True) without touching the table:
    `_resolve_department` already answered, and the department's own people keep
    exactly the rights they have today. Outside it, the page's own audience table
    decides (`oams.interface_access`, written by the 页面设置 权限弹窗) — no row,
    no access. The new table therefore only ever **widens** what somebody sees;
    it can never take today's access away.
    """
    if _resolve_department(conn, principal, page["org_unit_id"]) is not None:
        return True, True
    member_id = principal["member_id"]
    return (security.can_view_interface(conn, member_id, page["org_unit_id"], page["slug"]),
            security.can_fill_interface(conn, member_id, page["org_unit_id"], page["slug"]))


def _access_note(conn, principal, page) -> str | None:
    """别人共享给我的页：谁开的、开到什么程度，一句话说清；本部门的人不看这句。

    句子在服务端拼，模板只按纯文本输出。判据用的是 `security.interface_access_via`
    ——它读的就是 `_page_access` 判可见性的那张表、同一条岗位链，这里不另写 SQL，
    也不另判一次「能不能看」（那件事只由 `_page_access` 回答）。

    口径来自负责人 2026-11-04：说部门不说人（权限是发给部门的）；只给查看就说
    「查看」，也给了编辑就说「查看和编辑」；公司根那行说「全公司可见」；点名部门与
    公司根同时命中时只提更具体的那个部门。
    """
    row = security.interface_access_via(conn, principal["member_id"],
                                        page["org_unit_id"], page["slug"])
    if row is None:
        return None
    owner = _department_row(conn, page["org_unit_id"])
    owner_name = (owner["name"] if owner else "别的部门")
    if row["unit_type"] == "company":
        return f"这是{owner_name}的页面：全公司可见。你能看到它，但不是这一页的主人。"
    name = row["name"] or row["org_code"]
    grant = f"{name}可查看、可编辑" if row["can_write"] else f"{name}可查看"
    return f"这是{owner_name}的页面：{grant}。你能到这里来，是因为这一页开给了{name}。"


def _access_editor(powers, org_unit_id) -> tuple[bool, str | None]:
    """能不能改这一页的权限，以及不能改的那句人话。

    改权限是**运营动作**，不是签字动作：系统管理员随时能改任何部门；部门管理员
    只改自己范围里的页。这跟 `_review_refusal`（审核）刻意分开——一页可能已经上线
    （不需要再审），但它的可见范围天天要调。
    """
    if powers["system_admin"]:
        return True, None
    if powers["department"] and org_unit_id in set(powers["units"]):
        return True, None
    return False, "改页面权限要系统管理员，或这一页所属部门的部门管理员。"


def _audience_text(audience) -> str:
    """这一页能被谁打开（「谁能查看」那一列）。列头已经说明含义，值里不再叠「只读」这种词。

    只数 `can_read` 的行：加了「可作参考」之后，一行可以只有参考权、看不到内容，
    那种行放进「谁能查看」就是在说假话。
    """
    readers = [row for row in audience if row["can_read"]]
    if not readers:
        return "只有本部门"
    parts = ["全公司" if row["unit_type"] == "company" else row["name"] for row in readers]
    return "本部门 + " + "、".join(parts)


def _audience_payload(audience) -> list[dict[str, Any]]:
    """审计里记的形态：按部门码写清能看/能改/能参考，别记 id（人看审计认不出 id）。"""
    return [{"org_code": row["org_code"], "can_read": row["can_read"],
             "can_write": row["can_write"],
             "can_base": bool(row.get("can_base"))} for row in audience]


def _fill_text(audience) -> str:
    """这一页能被谁编辑（「谁能编辑」那一列）：只列真有编辑权的部门。"""
    writers = [row for row in audience if row["can_write"]]
    if not writers:
        return "只有本部门"
    names = ["全公司" if row["unit_type"] == "company" else row["name"] for row in writers]
    return "本部门 + " + "、".join(names)


def _access_summary(row) -> str:
    """弹窗「说明」列：这一行现在是什么状态，用一句话说清。

    三格独立，所以不能说成「可查看、可编辑、可参考」——只勾了参考的人看不到数据，
    那句话会让人以为他能打开。按实际勾选拼，顺序固定：查看 > 编辑 > 参考。
    """
    if row.get("is_owner"):
        return "这一页属于它，天然可查看、可编辑、可参考"
    if row.get("closed_reason"):
        kept = row.get("can_read") or row.get("can_write") or row.get("can_base")
        return row["closed_reason"] + ("；已有授权会原样保留" if kept else "")
    granted = []
    if row.get("can_read"):
        granted.append("可查看")
    if row.get("can_write"):
        granted.append("可编辑")
    if row.get("can_base"):
        granted.append("可作参考")
    if not granted:
        return "—"
    if granted == ["可作参考"]:
        # 与列表那句（`_granted_text`）用同一句话：同一个意思两个说法，读的人还得
        # 停下来比较它们是不是一回事。短的那句也更好排——768 下那一格很窄。
        return "只可作参考，看不到数据"
    return "、".join(granted)


def _granted_text(rights) -> str:
    """别部门开给我这一页时，我到底拿到了哪一档——列表里那一句，别让人自己猜。

    三格独立，所以只列真拿到的那几个；只有参考权时还必须说清「看不到里面的数据」，
    否则读者会以为点得开。口径与弹窗「说明」列（`_access_summary`）同一套词。
    """
    granted = []
    if rights["can_read"]:
        granted.append("可查看")
    if rights["can_write"]:
        granted.append("可编辑")
    if rights["can_base"]:
        granted.append("可作参考")
    if not granted:
        return "—"
    if not rights["can_read"]:
        return "只可作参考，看不到数据"
    # 不加「开给你的：」前缀：这一行的页面名旁边已经有「别的部门开给你的」那枚胶囊，
    # 同一句再说一遍是重复；而 768 下这一格只有 78px（约 6 个汉字），多一个字就多一行。
    return "、".join(granted)


def _base_text(audience) -> str:
    """这一页能被谁当模板参考（「谁能参考」那一列）：只列真拿到参考权的部门。"""
    bases = [row for row in audience if row.get("can_base")]
    if not bases:
        return "只有本部门"
    names = ["全公司" if row["unit_type"] == "company" else row["name"] for row in bases]
    return "本部门 + " + "、".join(names)


def _entry_mode_for(status):
    """A page under review collects trial data; only an approved page feeds the company."""
    return "live" if status == "active" else "draft"


def _entry_mode_label(mode: str) -> str:
    """审计里给人看的说法：草稿版还在攒试用数据，现行版才是公司看到的那一份。"""
    return "现行版" if mode == "live" else "草稿版"


# --------------------------------------------------------------------------- #
# 查件框（lookup_box）：只查正在看的这一版自己的条目
#
# 形态见 docs/design/lookup-box.md，路由规则见契约 §1 与那一节的清单第 7 条。
# 三条边界写在这里，免得后面有人顺手放宽：
#   * 只查 `interface_id = 这一版`，不按 slug 跨版本、不 join 别页、不读汇总表；
#   * 查哪个字段由这一版的 descriptor 决定（`lookup_box.params.key_field`），
#     请求里带什么都忽略——否则换个查询串就能翻别人的字段；
#   * 空输入一条 SQL 都不发：没有单号就没有查询，回那句空态就够。
# --------------------------------------------------------------------------- #

# 有自己列的字段：值直接落在 interface_entries 的列上，其余（金额、单号、日期…）
# 落在 extra 里，键就是 descriptor 字段的 key。查件框要在两种存储上都查得到。
_ENTRY_COLUMNS = ("title", "status", "blocked_reason", "progress_value", "note", "evidence")

LOOKUP_EMPTY_PROMPT = '<p class="wh-empty">输入单号后在这里看结果。</p>'
LOOKUP_ARCHIVED_PROMPT = ('<p class="wh-empty">这一版已归档，查不到它的条目了；'
                          '刷新页面会回到这个页面现在的版本。</p>')


def _find_lookup_box(modules):
    """The first lookup_box in this descriptor's module tree, or None."""
    for module in modules or []:
        if not isinstance(module, dict):
            continue
        if module.get("type") == "lookup_box":
            return module
        found = _find_lookup_box(module.get("children"))
        if found is not None:
            return found
    return None


def _entry_field_value(entry, field):
    """Standard field value of a saved entry, from its column or from extra."""
    map_to = field.get("map_to")
    if map_to in _ENTRY_COLUMNS:
        return entry[map_to]
    return (entry.get("extra") or {}).get(field.get("key"))


# --------------------------------------------------------------------------- #
# 只读列表与详情：record_list / record_detail 的数据
# --------------------------------------------------------------------------- #

#: 列表能选的排序。值直接拼进 SQL，所以只从这张表里取——契约里的三个名字之外
#: 一律回落到默认，作者写错排序不会变成一句 SQL 报错。
RECORD_SORTS = {
    "reported_at_desc": "e.reported_at DESC, e.entry_id DESC",
    "reported_at_asc": "e.reported_at ASC, e.entry_id ASC",
    "title_asc": "e.title ASC NULLS LAST, e.entry_id DESC",
}
RECORD_PAGE_SIZE = 10
# 记录列表/详情只取回填要用的列：整行取出来万一哪天有人加了内部列，dict_row 一序列化就出站。
# 人员表那边只取显示名，所以这条查询也要在 tests/test_sensitive_fields.py 里留一条理由。
RECORD_COLUMNS = ("e.entry_id, e.reported_by, e.reported_at, e.title, e.status, "
                  "e.blocked_reason, e.progress_value, e.note, e.evidence, e.extra")
#: 筛选与搜索能取值的列：名字写死在这张表里，绝不把请求里的字段名拼进 SQL 文本。
RECORD_VALUE_COLUMNS = {"title": "title", "status": "status", "blocked_reason": "blocked_reason",
                        "progress_value": "progress_value", "note": "note", "evidence": "evidence"}
#: 筛选下拉最多给这么多选项：别的值照样筛得到（地址里带上就行），只是不铺满一屏。
RECORD_FILTER_LIMIT = 20
RECORD_SEARCH_MAX = 200


def _record_value_sql(field: dict[str, Any]) -> tuple[str, list[Any]]:
    """这个字段的值在 SQL 里怎么取，与 `_interface_values` 的回填同一套口径。

    返回「表达式 + 它自己的参数」：列名只从 RECORD_VALUE_COLUMNS 取，字段 key 走
    参数传给 `extra->>`——请求里来的东西一个字符都不进 SQL 文本。
    """
    key = str(field.get("key") or "")
    map_to = str(field.get("map_to") or "")
    if map_to == "status":
        # 部门词优先（状态列存标准态，extra 里留着人填的原词），跟回填同一条优先级。
        return "COALESCE(NULLIF(e.extra->>%s, ''), e.status)", [key]
    column = RECORD_VALUE_COLUMNS.get(map_to)
    if column is not None:
        return f"e.{column}", []
    return "e.extra->>%s", [key]


def _like_escape(text: str) -> str:
    """搜索词里的通配符当普通字符：搜「100%」不该变成「匹配一切」。"""
    return text.replace("\\", "\\\\").replace("%", "\\%").replace("_", "\\_")


def _record_nodes(descriptor: dict) -> dict[str, dict | None]:
    """这一页上第一个记录列表与第一个记录详情（放在容器里的也算）。"""
    found: dict[str, dict | None] = {"record_list": None, "record_detail": None, "board": None}
    pending = list(descriptor.get("modules") or [])
    while pending:
        node = pending.pop(0)
        if not isinstance(node, dict):
            continue
        kind = node.get("type")
        if kind in found and found[kind] is None:
            found[kind] = node
        children = node.get("children")
        if isinstance(children, list):
            pending.extend(children)
    return found


def _record_fields(fields: list[dict], listed: Any) -> list[dict]:
    """要列出来的字段：没写就按这一页的字段顺序全列，写了就按写的顺序。"""
    by_key = {field["key"]: field for field in fields}
    if not isinstance(listed, list) or not listed:
        return list(fields)
    return [by_key[key] for key in listed if isinstance(key, str) and key in by_key]


def _records_args(request: Request) -> dict[str, Any]:
    """整页的列表参数：?page= / ?sort= / ?show_mine= / ?record=。"""
    query = request.query_params
    try:
        page_no = int(query.get("page") or 1)
    except (TypeError, ValueError):
        page_no = 1
    # 三态同 show_mine：网址没提（None）时用模块参数里作者写的 sort，提了就听网址。
    # 没照办时作者写 sort: "title_asc" 完全不生效、也不报错（2026-11-19 验收撞出）。
    sort = str(query.get("sort") or "").strip() or None
    # 三态：网址没提（None）时由模块参数决定首屏口径，网址提了就听网址——
    # 否则「这页默认只看本人」这种写法会被网址的默认值悄悄吃掉，作者写的参数成死参数。
    wanted = str(query.get("show_mine") or "").strip().lower()
    return {
        "page": max(1, page_no),
        "sort": sort,
        "show_mine": None if not wanted else wanted in ("1", "true", "on", "yes"),
        "record": (query.get("record") or "").strip() or None,
        # 搜索词只对标题生效（见 _records_context），这里只负责收干净、限长。
        "q": (str(query.get("q") or "").strip()[:RECORD_SEARCH_MAX] or None),
    }


def _records_filters(request: Request, allowed: list[str]) -> dict[str, str]:
    """`?f_<字段 key>=<值>`：只收这一页声明过、且模块 filter 里点名的字段。

    名字不认识的参数当没写——页面照常出来，也不会把它拼进 SQL（白名单取列名）。
    """
    picked: dict[str, str] = {}
    for name in allowed:
        value = str(request.query_params.get("f_" + name) or "").strip()
        if value:
            picked[name] = value
    return picked


def _row_actions(descriptor: dict | None, entry: dict, declared: list[dict]) -> list[dict[str, Any]]:
    """这一条记录现在能按哪几个动作：按它自己的状态词判，与按钮那条判据同一份。"""
    if not declared or not isinstance(descriptor, dict):
        return []
    word = _entry_status_word(descriptor, entry)
    return [{"key": str(action["key"]), "label": str(action.get("label") or action["key"])}
            for action in declared if action_applies(action, word)]


def _record_row(entry: dict, fields: list[dict], member_id: Any, *,
                descriptor: dict | None = None,
                actions: list[dict] | None = None,
                choices: dict | None = None) -> dict[str, Any]:
    """一条记录压成模板要的形状：值一律是给人看的字符串，空值给空串。

    清单与详情只读，所以这里给的是**展示串**（成员出名字、金额带符号、开关是／否），
    不是用来编辑的原值——原值那一路走 `_interface_values` 回填表单。两处共用
    `render.display_text`，页面上不会对同一个字段给出两种念法。
    """
    values = _interface_values(fields, entry)
    by_key = {str(field.get("key")): field for field in fields if field.get("key")}
    shown = {}
    for key, value in values.items():
        field = by_key.get(str(key))
        if field is None:
            shown[key] = "" if value is None else str(value)
            continue
        text = display_text(field, value, choices)
        # 成员留着一串编号、名单里又查不到这个人：画 — 也不能把编号印出去。
        if not text and field.get("type") in ("member", "relation") and value:
            text = "—"
        shown[key] = text
    return {
        "entry_id": str(entry["entry_id"]),
        "mine": str(entry["reported_by"]) == str(member_id),
        "reported_at": entry["reported_at"],
        "reporter": entry.get("reporter_name") or "",
        "values": shown,
        # 行上的动作：只列按这条记录现在的状态真能执行的（页面没开 action 时是空列表）。
        "actions": _row_actions(descriptor, entry, actions or []),
    }


def _record_columns(fields: list[dict]) -> list[dict[str, str]]:
    """列头：模板拿不到字段表，所以标签跟着数据一起给。"""
    return [{"key": field["key"], "label": str(field.get("label") or field["key"])}
            for field in fields]


def _record_filter_fields(conn, active_id: Any, fields: list[dict],
                          declared: list[str], picked: dict[str, str]) -> list[dict[str, Any]]:
    """筛选条要画哪几栏、每栏有哪些值：值取库里这个字段真出现过的，最多 20 个、按值排序。

    选项与当前值一起给：模板拿不到库，也认不出字段 key 对应的列在哪。
    """
    by_key = {field["key"]: field for field in fields}
    out: list[dict[str, Any]] = []
    for name in declared:
        field = by_key[name]
        expression, expression_params = _record_value_sql(field)
        # 值只在子查询里算一次：同一个表达式出现四遍时参数也要配四遍，
        # 少一遍就是运行时的占位符错配（这条查询真踩过）。
        found = conn.execute(
            "SELECT DISTINCT v FROM (SELECT " + expression + " AS v "
            "FROM oams.interface_entries e "
            "WHERE e.interface_id = %s AND e.status_entry = 'active' AND e.entry_mode = 'live'"
            ") t WHERE t.v IS NOT NULL AND btrim(t.v) <> '' "
            "ORDER BY v LIMIT " + str(RECORD_FILTER_LIMIT),
            expression_params + [str(active_id)]).fetchall()
        current = picked.get(name, "")
        out.append({
            "key": name,
            "label": str(field.get("label") or name),
            "value": current,
            "options": [{"value": str(row["v"]), "label": str(row["v"]),
                         "selected": str(row["v"]) == current} for row in found],
        })
    return out


def _record_action_token(request: Any) -> str:
    """行上动作那张表单的令牌：只有整页请求上才有，预览/只读的假请求给空串。

    模块模板拿不到外壳的 `action_csrf`，而 transition 那边一定要令牌；令牌绑在会话
    上、模板自己造不出来，所以按 `action_base` 同一路，随记录数据一起给。
    """
    if getattr(request, "cookies", None) is None:
        return ""
    return _form_token(request, ENTRY_ACTION_PURPOSE)


def _record_where(*, active_id: Any, fields: dict[str, dict], member_id: Any,
                  show_mine: bool, q: str | None,
                  filters: dict[str, str]) -> tuple[list[str], list[Any]]:
    """列表与看板共用的一处取数口径：本页 active 版、active 条目、live 模式。

    `record_list` 与 `board` 都从这里拿 where——两处各写一套的话，同一条记录会在
    清单里看得到、在看板上消失（或者反过来），读的人只会以为系统坏了。
    """
    where = ["e.interface_id = %s", "e.status_entry = 'active'", "e.entry_mode = 'live'"]
    params: list[Any] = [str(active_id)]
    if show_mine and member_id is not None:
        where.append("e.reported_by = %s")
        params.append(member_id)
    if q:
        where.append("e.title ILIKE %s")
        params.append("%" + _like_escape(q) + "%")
    for name, value in filters.items():
        expression, expression_params = _record_value_sql(fields[name])
        where.append(f"{expression} = %s")
        params.extend(expression_params)
        params.append(value)
    return where, params


def _record_count(conn, *, active_id: Any, fields: dict[str, dict], member_id: Any,
                  show_mine: bool = False, q: str | None = None,
                  filters: dict[str, str] | None = None) -> int:
    where, params = _record_where(active_id=active_id, fields=fields, member_id=member_id,
                                  show_mine=show_mine, q=q, filters=filters or {})
    return int(conn.execute(
        "SELECT count(*) AS n FROM oams.interface_entries e WHERE " + " AND ".join(where),
        params).fetchone()["n"])


def _record_entries(conn, *, active_id: Any, fields: dict[str, dict], member_id: Any,
                    show_mine: bool = False, q: str | None = None,
                    filters: dict[str, str] | None = None,
                    sort: str = "reported_at_desc",
                    limit: int = RECORD_PAGE_SIZE, offset: int = 0) -> list[dict]:
    """按整页口径取一段记录（列表的一页、或看板最近 200 条），同一条 SQL。"""
    where, params = _record_where(active_id=active_id, fields=fields, member_id=member_id,
                                  show_mine=show_mine, q=q, filters=filters or {})
    order = RECORD_SORTS.get(sort) or RECORD_SORTS["reported_at_desc"]
    return conn.execute(
        "SELECT " + RECORD_COLUMNS + ", m.display_name AS reporter_name "
        "FROM oams.interface_entries e "
        "LEFT JOIN oams.workforce_members m ON m.member_id = e.reported_by "
        "WHERE " + " AND ".join(where)
        + " ORDER BY " + order
        + " LIMIT %s OFFSET %s", params + [limit, offset]).fetchall()


#: 看板最多排这么多条：再多一屏也看不完，页尾说明「只排了最近的这些」。
BOARD_LIMIT = 200
#: 记录的值不在声明的列里 / 根本没填：各落一列，有记录才出。
BOARD_OTHER = "其他"
BOARD_BLANK = "未填写"


def _board_plan(descriptor: dict, field: dict) -> tuple[str, list[tuple[str, str]]]:
    """看板有哪些列、什么顺序：状态按字段 `options` 的顺序，枚举按 `options`。

    为什么状态列也以 `options` 为准而不是 `status_map`：descriptor 落库是 JSONB，
    **对象键的顺序不保留**（读回来是按内部规则重排的），所以「声明顺序」只能来自
    数组——作者写状态字段时列出的 `options` 就是他要的列序。没写 `options` 的老页面
    退回 `status_map` 的键（顺序不稳定但列齐），这也是契约要求状态字段写 options 的
    原因之一。
    """
    if str(field.get("map_to") or "") == "status":
        mapped = [str(word) for word in (descriptor.get("status_map") or {})]
        words = [str(option) for option in (field.get("options") or [])
                 if str(option).strip()]
        ordered = words + [word for word in mapped if word not in words]
        return "status", [(word, word) for word in ordered]
    return "enum", [(str(option), str(option)) for option in (field.get("options") or [])]


def _board_column(descriptor: dict, entry: dict, field: dict, kind: str,
                  text: str, keys: list[str]) -> str:
    """这条记录进哪一列：先按部门词/选项值对，再按标准态反查，最后是「其他 / 未填写」。

    状态字段的一个坑：条目里没留部门词时，`_interface_values` 回填的是标准态代码
    （`in_progress`）——那就拿它去 `status_map` 反查作者写的那一列，跟列表上念出来的
    状态对得上。反查不到的（这个状态这页还没配词）和作者写错词的都落「其他」；
    只有真的没值（选项字段没填）才落「未填写」。
    """
    if text in keys:
        return text
    if kind == "status":
        if text and text not in STANDARD_STATUSES:
            # 作者写了词、但这页的列里没有它（多半是抄错）：不猜，进「其他」。
            return BOARD_OTHER
        standard = text or str(entry.get("status") or "")
        for word, state in (descriptor.get("status_map") or {}).items():
            if str(state) == standard and str(word) in keys:
                return str(word)
        return BOARD_BLANK if not text else BOARD_OTHER
    return BOARD_BLANK if not text else BOARD_OTHER


def _board_context(conn, *, descriptor: dict, fields: list[dict], member_id: Any,
                   choices: dict | None, node: dict, active_id: Any) -> dict[str, Any]:
    """看板：`group_by` 指的字段把记录分列，列顺序照声明，没记录的列也出。

    取数与 `record_list` 是同一处（`_record_where`/`_record_entries`），权限也同一套
    ——能走到这里说明路由已经判过这页能不能看。最多取 `BOARD_LIMIT + 1` 条：多出来
    的那一条只用来判断「还有更多」，不进页面。
    """
    params = params_of(node)
    query_key = str(params.get("query_key") or "").strip()
    query = (descriptor.get("queries") or {}).get(query_key, {}) if query_key else {}
    if isinstance(query, dict):
        params = {**params, **query}
    group_by = str(params.get("group_by") or "")
    fields_by_key = {field["key"]: field for field in fields if field.get("key")}
    if group_by not in fields_by_key:
        # 保存时校验器已经拦过（「看板要指定按哪个字段分列」）；这里只是不让旧数据把
        # 页面打成 500——没有分列依据就画一块空看板。
        return {"columns": [], "fields": [], "shown": 0, "total": 0,
                "limit": BOARD_LIMIT, "truncated": False}
    field = fields_by_key[group_by]
    kind, plan = _board_plan(descriptor, field)
    keys = [key for key, _label in plan]
    wanted = [str(key) for key in (params.get("fields") or []) if isinstance(key, str)]
    shown_fields = [fields_by_key[key] for key in wanted if key in fields_by_key]
    entries = _record_entries(conn, active_id=active_id, fields=fields_by_key,
                              member_id=member_id, sort="reported_at_desc",
                              limit=BOARD_LIMIT + 1)
    truncated = len(entries) > BOARD_LIMIT
    entries = entries[:BOARD_LIMIT]
    columns = {key: {"key": key, "label": label, "count": 0, "cards": []}
               for key, label in plan}
    for key in (BOARD_BLANK, BOARD_OTHER):
        # 这两个桶有记录才出：空页面上多两列「未填写 / 其他」只是噪声。
        columns[key] = {"key": key, "label": key, "count": 0, "cards": []}
    for entry in entries:
        values = _interface_values(fields, entry)
        raw = values.get(group_by)
        text = "" if raw is None else str(raw).strip()
        name = _board_column(descriptor, entry, field, kind, text, keys)
        row = _record_row(entry, shown_fields, member_id, descriptor=descriptor,
                          choices=choices)
        card = {
            "entry_id": row["entry_id"],
            "title": str(entry.get("title") or ""),
            "reported_at": display_time(entry.get("reported_at")),
            "values": row["values"],
        }
        columns[name]["cards"].append(card)
        columns[name]["count"] += 1
    ordered = list(columns.values())
    listed = [column for column in ordered if column["key"] not in (BOARD_BLANK, BOARD_OTHER)]
    extra = [column for column in ordered
             if column["key"] in (BOARD_BLANK, BOARD_OTHER) and column["count"]]
    total = len(entries)
    if truncated:
        # 页尾那句「共 N 条，只列最近这些」要一个真数：只在截断时才多跑一条 count。
        total = _record_count(conn, active_id=active_id, fields=fields_by_key,
                              member_id=member_id)
    return {
        "columns": listed + extra,
        # 卡片上要显示的字段顺序与中文标签：模板拿不到字段表。
        "fields": _record_columns(shown_fields),
        "shown": len(entries),
        "total": total,
        "limit": BOARD_LIMIT,
        "truncated": truncated,
    }


def _probe_url(url: str, *, timeout: float = EMBED_PROBE_TIMEOUT) -> bool:
    """对一个 https 地址发一次轻量请求：HEAD，服务器不认就退 GET。返回能不能打开。

    「能打开」只认「服务器有回应且不是 5xx」：DNS 失败、连不上、握手失败、超时一律
    当打不开；4xx 算打得开（那台机器在应答，页面可能是要登录或 404，交给浏览器自己
    说）。请求不带 cookie、不带 referer，也不读响应体——这里只探活，不是抓取。
    """
    context = ssl.create_default_context()
    for method in ("HEAD", "GET"):
        request = urllib.request.Request(
            url, method=method, headers={"User-Agent": "OAMS-probe/1.0"})
        try:
            with urllib.request.urlopen(request, timeout=timeout,
                                        context=context) as response:
                return int(getattr(response, "status", 200) or 200) < 500
        except urllib.error.HTTPError as exc:
            if method == "HEAD" and exc.code in (405, 501):
                continue  # 服务器不认 HEAD：换 GET 再来一次
            return int(exc.code) < 500
        except (urllib.error.URLError, TimeoutError, OSError, ValueError):
            return False
    return False


def _embed_reachability(urls: list[str], *, timeout: float = EMBED_PROBE_TIMEOUT,
                        probe=None) -> dict[str, bool]:
    """并行探活，同一个地址只探一次（一页三块串着等要九秒）。

    结果在这一次渲染里复用：`render.embed_state` 拿这张表决定画 iframe 还是写
    「这个地址打不开」——同一个地址不会被第二块再问一遍。
    """
    wanted = list(dict.fromkeys(url for url in urls if url))
    if not wanted:
        return {}
    probe = probe or _probe_url
    workers = min(8, len(wanted))
    with ThreadPoolExecutor(max_workers=workers) as pool:
        results = list(pool.map(lambda url: probe(url, timeout=timeout), wanted))
    return dict(zip(wanted, results))


def _records_context(conn, *, request: Request, page: dict, descriptor: dict,
                     member_id: Any) -> dict[str, Any] | None:
    """只读列表与详情的整页数据；这一页没有这两种模块时是 None。

    数据源是本页的 **active 版**：正在改的草稿版没有公司现在看得到的记录，
    列表要列的是上线那一版的条目（与工作台「这几个数从哪来」同一口径）。
    权限不在这里另造——能走到这个函数，说明这条路由已经判过这一页能不能看了。
    """
    nodes = _record_nodes(descriptor)
    list_node, detail_node = nodes["record_list"], nodes["record_detail"]
    board_node = nodes["board"]
    notice_nodes = _notice_nodes(descriptor)
    if list_node is None and detail_node is None and board_node is None and not notice_nodes:
        return None
    fields = [field for field in descriptor.get("fields") or []
              if isinstance(field, dict) and field.get("key")]
    if page.get("status") == "active":
        active_id = page["interface_id"]
    else:
        live = conn.execute(
            """SELECT interface_id FROM oams.interfaces
               WHERE org_unit_id = %s AND slug = %s AND status = 'active'""",
            (page["org_unit_id"], page["slug"])).fetchone()
        active_id = live["interface_id"] if live is not None else None
    if active_id is None:
        return None
    args = _records_args(request)
    # 成员字段的行值要念成名字：名单只有这边查得到（渲染层不认识数据库）。
    choices = _field_choices(conn, descriptor, page.get("org_unit_id"))
    list_params = params_of(list_node) if list_node is not None else {}
    detail_params = params_of(detail_node) if detail_node is not None else {}
    query_key = str(list_params.get("query_key") or "").strip()
    query = (descriptor.get("queries") or {}).get(query_key, {}) if query_key else {}
    if not isinstance(query, dict):
        query = {}
    effective = {**list_params, **query}
    # 首屏口径：作者在模块参数里写了只看本人时就按他写的，网址显式给了就听网址。
    declared_mine = bool(effective.get("show_mine"))
    show_mine = declared_mine if args["show_mine"] is None else bool(args["show_mine"])
    # 排序同理：作者写 sort: "title_asc" 就是首屏按标题排；网址显式给了 sort 就听网址。
    # 模块参数写错名字在 descriptor 校验阶段就报（sort 声明带 choices），这里只兜网址。
    declared_sort = str(effective.get("sort") or "reported_at_desc")
    if declared_sort not in RECORD_SORTS:
        # 校验阶段就该挡住（sort 的声明带 choices），这里只是不让旧数据把页面打 500。
        declared_sort = "reported_at_desc"
    sort = declared_sort if args["sort"] is None else args["sort"]
    if sort not in RECORD_SORTS:
        # 网址给的名字不认识：回这一页自己的默认排序，不是硬编码的那一个。
        sort = declared_sort

    # 搜索与筛选：字段 key 只认这一页声明过、且模块 filter 里点名的（白名单取列名，
    # 不拼串）。名字不认识的参数当没写——页面照常出来，不因为它报 500。
    fields_by_key = {field["key"]: field for field in fields}
    declared_filters = [str(key) for key in (effective.get("filter") or [])
                        if isinstance(key, str) and key in fields_by_key]
    wanted_filters = _records_filters(request, declared_filters)
    q = args["q"] if effective.get("search") else None
    declared_actions = entry_actions(descriptor) if list_params.get("action") else []

    rows: list[dict[str, Any]] = []
    total = 0
    pages = 1
    page_no = 1
    size = RECORD_PAGE_SIZE
    list_fields = _record_fields(fields, effective.get("fields"))
    if list_node is not None:
        try:
            size = min(50, max(5, int(effective.get("page_size") or RECORD_PAGE_SIZE)))
        except (TypeError, ValueError):
            size = RECORD_PAGE_SIZE
        total = _record_count(conn, active_id=active_id, fields=fields_by_key,
                              member_id=member_id, show_mine=show_mine, q=q,
                              filters=wanted_filters)
        pages = max(1, (total + size - 1) // size)
        page_no = min(args["page"], pages)
        found = _record_entries(conn, active_id=active_id, fields=fields_by_key,
                                member_id=member_id, show_mine=show_mine, q=q,
                                filters=wanted_filters, sort=sort, limit=size,
                                offset=(page_no - 1) * size)
        rows = [_record_row(entry, list_fields, member_id,
                            descriptor=descriptor, actions=declared_actions,
                            choices=choices)
                for entry in found]

    detail = None
    detail_fields = _record_fields(fields, detail_params.get("fields"))
    if detail_node is not None and args["record"]:
        try:
            wanted = UUID(args["record"])
        except ValueError:
            wanted = None
        if wanted is not None:
            entry = conn.execute(
                "SELECT " + RECORD_COLUMNS + ", m.display_name AS reporter_name "
                "FROM oams.interface_entries e "
                "LEFT JOIN oams.workforce_members m ON m.member_id = e.reported_by "
                "WHERE e.entry_id = %s AND e.interface_id = %s AND e.status_entry = 'active'",
                (wanted, str(active_id))).fetchone()
            if entry is not None:
                detail = _record_row(entry, detail_fields, member_id, choices=choices)

    return {
        "rows": rows,
        "total": total,
        "page": page_no,
        "pages": pages,
        "page_size": size,
        "sort": sort,
        "show_mine": show_mine,
        # 声明口径也交出去：模板拼「看全部 / 只看我提交的」时要知道省掉参数等于什么。
        "show_mine_default": declared_mine,
        # 排序同一条道理：省掉 sort 时回到作者写的那个，链接要不要带 sort 由它比。
        "sort_default": declared_sort,
        "detail": detail,
        # 模板拿不到字段表：列头（字段 key + 标签）与两块的小标题跟数据一起给。
        "columns": _record_columns(list_fields if list_node is not None else detail_fields),
        "detail_columns": _record_columns(detail_fields),
        "titles": {"list": str(list_params.get("title") or ""),
                   "detail": str(detail_params.get("title") or "")},
        # 搜索词与当前生效的筛选（{字段 key: 值}）；模板拿它们回填搜索框与下拉。
        "q": q or "",
        "filters": wanted_filters,
        "filter_fields": _record_filter_fields(conn, active_id, fields, declared_filters,
                                               wanted_filters),
        # 行上动作用的地址前缀（transition 那一跳要它，模板自己拼不出来）。
        "action_base": f"/departments/{page['org_unit_id']}/{active_id}",
        # 动作表单的令牌：绑在会话上，模块模板自己造不出来，所以随数据给。
        "action_csrf": _record_action_token(request),
        # 看板：这一页没有 board 模块时是 None。取数与列表同一处（_record_entries）。
        "board": (_board_context(conn, descriptor=descriptor, fields=fields,
                                 member_id=member_id, choices=choices,
                                 node=board_node, active_id=active_id)
                  if board_node is not None else None),
        # 条件提醒：取数与列表同一处、同一个「只看本人」口径；count 为 0 的那条不返回。
        "notices": _notice_context(conn, descriptor=descriptor, fields=fields,
                                   member_id=member_id, nodes=notice_nodes,
                                   active_id=active_id, show_mine=show_mine),
    }


#: 条件提醒最多按最近这么多条记录判断：它是「一进页面就该看见」的那一条，不是报表。
#: 超过这个数时提醒可能偏少而不是偏多——宁可少说一条，也不要为了算准它把整页拖慢。
NOTICE_SCAN = 500


def _notice_nodes(descriptor: dict) -> list[dict]:
    """这一页所有的条件提醒（放在容器里的也算），按出现顺序。"""
    found: list[dict] = []
    pending = list(descriptor.get("modules") or [])
    while pending:
        node = pending.pop(0)
        if not isinstance(node, dict):
            continue
        if node.get("type") == "notice_rule":
            found.append(node)
        children = node.get("children")
        if isinstance(children, list):
            pending.extend(children)
    return found


def _notice_number(raw: Any) -> float | None:
    """字段值当数字看；读不出来（空、文字）就是 None——不是 0。"""
    if raw is None or isinstance(raw, bool):
        return None
    try:
        return float(str(raw).replace(",", "").replace("¥", "").strip())
    except (TypeError, ValueError):
        return None


def _notice_days(raw: Any) -> float | None:
    """日期字段距今多少天（今天 0、过去为负、未来为正）。读不出来就是 None。

    `value` 写的是「天数」：`op: lt, value: 0` 就是「日期已经过了」，`lt: 7` 是
    「七天内到期（含已过期）」。用同一把尺子比，作者不用换算成时间戳。
    """
    day: date | None = None
    if isinstance(raw, datetime):
        day = raw.astimezone(DISPLAY_TZ).date() if raw.tzinfo else raw.date()
    elif isinstance(raw, date):
        day = raw
    else:
        text = str(raw or "").strip()
        if text:
            try:
                day = date.fromisoformat(text[:10])
            except ValueError:
                day = None
    if day is None:
        return None
    return float((day - datetime.now(DISPLAY_TZ).date()).days)


def _notice_compare(left: float, op: str, right: float) -> bool:
    if op == "gt":
        return left > right
    if op == "lt":
        return left < right
    if op == "eq":
        return left == right
    if op == "ne":
        return left != right
    return False


def _notice_matches(descriptor: dict, entry: dict, *, field: dict | None,
                    op: str = "", value: float = 0.0, age_hours: int = 0,
                    status_in: list[str] | None = None) -> bool:
    """这一条算不算进提醒：状态词在范围内，且（按字段比 / 按小时算）成立。

    比较不出值的记录一律不算：空日期、空数字不是「满足条件」，否则页面上会出现
    「3 条超时」而点开是三条什么都没填的单子。
    """
    if status_in:
        word = _entry_status_word(descriptor, entry)
        if word not in status_in and str(entry.get("status") or "") not in status_in:
            return False
    if age_hours > 0:
        reported = entry.get("reported_at")
        if not isinstance(reported, datetime):
            return False
        stamped = reported if reported.tzinfo else reported.replace(tzinfo=timezone.utc)
        hours = (datetime.now(timezone.utc) - stamped).total_seconds() / 3600
        return hours > age_hours
    if field is None:
        return False
    raw = _entry_field_value(entry, field)
    if str(field.get("type") or "") == "date":
        left = _notice_days(raw)
    else:
        left = _notice_number(raw)
    if left is None:
        return False
    return _notice_compare(left, op, float(value))


def _notice_context(conn, *, descriptor: dict, fields: list[dict], member_id: Any,
                    nodes: list[dict], active_id: Any, show_mine: bool = False) -> list[dict]:
    """条件提醒的数据：每个 `notice_rule` 一条 `{key, count, text, items}`。

    取数与 `record_list` 是同一处（`_record_entries`，同一套行级策略、同一个当前
    子页、同一个「只看本人」），不另写查询——两处各查一次就会出现「提示说有 3 条、
    点进去只看到 1 条」。`count == 0` 的那条不出现在返回值里（模板整块不画）。
    """
    if not nodes or active_id is None:
        return []
    fields_by_key = {field["key"]: field for field in fields if field.get("key")}
    entries = _record_entries(conn, active_id=active_id, fields=fields_by_key,
                              member_id=member_id, show_mine=show_mine,
                              sort="reported_at_desc", limit=NOTICE_SCAN)
    notices: list[dict] = []
    for node in nodes:
        params = params_of(node)
        field_key = str(params.get("field") or "").strip()
        raw_age = params.get("age_hours")
        age_hours = raw_age if isinstance(raw_age, int) and not isinstance(raw_age, bool) else 0
        raw_value = params.get("value")
        value = raw_value if isinstance(raw_value, (int, float)) and not isinstance(raw_value, bool) else 0
        op = str(params.get("op") or "").strip()
        listed = [str(word) for word in (params.get("status_in") or [])
                  if isinstance(word, str) and word.strip()]
        try:
            limit = min(10, max(1, int(params.get("limit") or 3)))
        except (TypeError, ValueError):
            limit = 3
        field = fields_by_key.get(field_key) if field_key else None
        matched = [entry for entry in entries
                   if _notice_matches(descriptor, entry, field=field, op=op,
                                      value=float(value), age_hours=age_hours,
                                      status_in=listed)]
        if not matched:
            continue
        text = str(params.get("text") or "").replace("{count}", str(len(matched)))
        notices.append({
            "key": node.get("key"),
            "count": len(matched),
            "text": text,
            # 只给名单前几条：提醒条是「一进页面就该看见」的那一条，不是清单。
            "items": [{"title": entry.get("title") or "", "entry_id": entry.get("entry_id")}
                      for entry in matched[:limit]],
            "limit": limit,
        })
    return notices


def _lookup_fields(descriptor, key_field):
    """Descriptor fields that carry the standard field the box looks up."""
    return [field for field in descriptor.get("fields") or []
            if isinstance(field, dict) and field.get("key") and field.get("map_to") == key_field]


def _lookup_row(conn, interface_id, mode, descriptor, key_field, query):
    """The newest entry of this page whose key field equals the query.

    整页口径（`api.PAGE_ENTRY_SCOPE_SQL`，与列表、数字、状态统计同一个范围）：记在更早
    那一版的条目仍然是这一页的条目。否则会出现自相矛盾的画面——表格里列着这一行，
    上方的查件框却说「本页没有这个单号」，读的人只会判断查询坏了，而不是版本不同。

    仍然只查本页本部门（页面身份是 (org_unit_id, slug)，由那个常量解析），不跨页不跨
    部门；字段映射仍按**当前这一版**的 descriptor 取，老条目新加的字段没值就空着。
    """
    fields = _lookup_fields(descriptor, key_field)
    if not fields:
        return None, 0
    params: list[Any] = [interface_id, mode]
    if key_field in _ENTRY_COLUMNS:
        condition = f"e.{key_field} = %s"
        params.append(query)
    else:
        condition = "(" + " OR ".join("e.extra ->> %s = %s" for _ in fields) + ")"
        for field in fields:
            params.extend([field["key"], query])
    row = conn.execute(
        f"""SELECT e.*, count(*) OVER () AS same_number
              FROM oams.interface_entries e
             WHERE {api.PAGE_ENTRY_SCOPE_SQL}
               AND e.status_entry = 'active' AND e.entry_mode = %s
               AND {condition}
             ORDER BY e.reported_at DESC, e.entry_id DESC
             LIMIT 1""", params).fetchone()
    if row is None:
        return None, 0
    return row, int(row.get("same_number") or 1) - 1


def _entry_status_word(descriptor, row):
    """这一页给某条记录显示的状态名：部门自己的词优先，取不到才退回标准态的显示名。

    与表格那一列同一个口径、同一条优先级（`_interface_values` 里同一段说明）：条目里
    留着部门词（`extra[<字段 key>]`）就用它，否则用 `STATUS_LABELS`。两处各写一套的话，
    同一条记录会在同一屏上被叫两个名字——「待取」与「未开始」，读的人以为状态被改了。
    """
    for field in descriptor.get("fields") or []:
        if not isinstance(field, dict) or field.get("map_to") != "status" or not field.get("key"):
            continue
        word = (row.get("extra") or {}).get(field["key"])
        if word:
            return word
    raw = row.get("status") or ""
    return STATUS_LABELS.get(raw, raw)


def _lookup_hit(descriptor, row, key_field, query, current_interface_id=None):
    """Shape one entry for lookup_result.html: the page's own labels and words.

    卡片上每一行的标签都来自本页 descriptor 的 `label`，值走 `_entry_field_value`
    （标准列取列、其余取 `extra[字段key]`）。以前这里写死的是快递代收那套词
    ——「预计到件」「取件点」，`place` 还借 note 当取件点；换一个部门用查件框，
    卡片就在用别人的话说自己的记录。空值不进卡片：老条目没有的字段就是没有。
    """
    key_field_value = ""
    for field in _lookup_fields(descriptor, key_field):
        key_field_value = _entry_field_value(row, field) or ""
        if key_field_value:
            break
    rows: list[dict[str, str]] = []
    for field in descriptor.get("fields") or []:
        if not isinstance(field, dict) or not field.get("key"):
            continue
        if field.get("map_to") == "status":
            value = _entry_status_word(descriptor, row)
        else:
            value = _entry_field_value(row, field)
        value = "" if value is None else str(value).strip()
        if not value:
            continue
        row_value = {"label": str(field.get("label") or field["key"]), "value": value}
        href = _safe_link(value) if field.get("map_to") == "evidence_url" else ""
        if href:
            row_value["href"] = href
        rows.append(row_value)
    # 命中可能落在更早的那一版上（整页口径）：字段值按当前这一版映射，老条目里没有的
    # 字段就是空的。这件事要在卡片上说出来——不说，读到空字段的人会以为数据丢了。
    older = False
    if current_interface_id is not None and row.get("interface_id") is not None:
        older = str(row["interface_id"]) != str(current_interface_id)
    return {"number": key_field_value or query,
            "status": _entry_status_word(descriptor, row),
            "rows": rows,
            "older": older}


def _safe_link(value: str) -> str:
    """只放行 http/https 链接：底稿里的地址是部门自己写的，`javascript:` 一律当文本。"""
    parts = urllib.parse.urlsplit(value)
    if parts.scheme.lower() not in ("http", "https"):
        return ""
    return value


def _lookup_result_html(query, hit, more):
    """The one fragment both the partial response and the full page show."""
    return TEMPLATES.get_template("lookup_result.html").render(
        query=query, hit=hit, more=more)


def _lookup_fragment(conn, interface_id, mode, descriptor, query):
    """The result block for one query: hit card, miss line, or the empty prompt.

    Returns an empty string when this page has no lookup box at all -- the caller
    turns that into a 404, because a query against a page that cannot query is a
    wrong address, not an empty answer.
    """
    box = _find_lookup_box(descriptor.get("modules"))
    if box is None:
        return ""
    params = box.get("params") or {}
    key_field = params.get("key_field") if isinstance(params, dict) else None
    key_field = key_field.strip() if isinstance(key_field, str) and key_field.strip() else "order_no"
    if not _lookup_fields(descriptor, key_field):
        return ""
    text = (query or "").strip()
    if not text:
        return LOOKUP_EMPTY_PROMPT
    row, more = _lookup_row(conn, interface_id, mode, descriptor, key_field, text)
    hit = (_lookup_hit(descriptor, row, key_field, text, current_interface_id=interface_id)
           if row is not None else None)
    return _lookup_result_html(text, hit, more)


@router.get("/departments", response_class=HTMLResponse)
def departments_root(request: Request):
    try:
        principal = _require(request, "workforce.reports", "read")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/departments", status_code=302)
    except _NotPermitted:
        return _denied(request, "查看部门页面需要 workforce.reports/read 权限。")
    with connection() as conn:
        found = _visible_departments(conn, principal["member_id"])
    if not found:
        return _denied(request, "当前没有可进入的部门。")
    return RedirectResponse(url="/departments/" + str(found[0]["org_unit_id"]), status_code=302)


@router.get("/departments/{org_unit_id}", response_class=HTMLResponse)
def department_workbench(request: Request, org_unit_id: UUID, saved: str | None = None,
                         error: str | None = None):
    try:
        principal = _require(request, "workforce.reports", "read")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/departments", status_code=302)
    except _NotPermitted:
        return _denied(request, "查看部门页面需要 workforce.reports/read 权限。")
    with connection() as conn:
        unit = _resolve_department(conn, principal, org_unit_id)
        if unit is None:
            # 不是这个部门的人，但那里有页面开给了自己：让他进来，只看开给的那几页。
            shared = _pages_for_reader(conn, principal, org_unit_id)
            if not shared:
                return _denied(request, "不在该部门范围内。")
            unit = _department_row(conn, org_unit_id)
            if unit is None:
                return _denied(request, "不在该部门范围内。")
            return RedirectResponse(
                url=f"/pages/{unit['org_code']}/{shared[0]['slug']}", status_code=302)
        pages = _department_pages(conn, org_unit_id)
        found = _visible_departments(conn, principal["member_id"])
        counts = {row["org_unit_id"]: _pages_for_reader(conn, principal, row["org_unit_id"])
                  for row in found}
    departments = [dict(unit=row, pages=counts.get(row["org_unit_id"], [])) for row in found]
    live = next((p for p in pages if p["status"] == "active"), pages[0] if pages else None)
    if live is not None:
        return RedirectResponse(url=f"/departments/{org_unit_id}/{live['interface_id']}", status_code=302)
    return TEMPLATES.TemplateResponse(request, "department_workbench.html", {
        "unit": unit, "departments": departments, "pages": pages,
        "can_build": True, "can_fill": True,
        "current": None, "page": None, "preview": False,
        "member": _member(request), "saved": saved, "error": error,
        "csrf": _form_token(request, "oams:interface-form:v1")})


@router.get("/departments/{org_unit_id}/new", response_class=HTMLResponse)
def department_new_page(request: Request, org_unit_id: UUID, saved: str | None = None,
                        error: str | None = None, based_on: str = ""):
    """Where a department pastes the page its AI just wrote and sees it immediately."""
    try:
        principal = _require(request, "workforce.reports", "read")
        _require(request, "workforce.reports", "submit")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/departments", status_code=302)
    except _NotPermitted:
        return _denied(request, "制作部门页面需要 workforce.reports 读写权限。")
    with connection() as conn:
        unit = _resolve_department(conn, principal, org_unit_id)
        if unit is None:
            return _denied(request, "不在该部门范围内。")
        positions = conn.execute(
            """SELECT position_id, position_code, title FROM oams.positions
               WHERE org_unit_id = %s AND status = 'active' ORDER BY position_code""",
            (org_unit_id,)).fetchall()
        pages = _department_pages(conn, org_unit_id)
        found = _visible_departments(conn, principal["member_id"])
        counts = {row["org_unit_id"]: _pages_for_reader(conn, principal, row["org_unit_id"])
                  for row in found}
        bases = _basis_pages(conn, principal["member_id"], org_unit_id)
    # 从「部门页面」里那一行「照着做一版」点过来时，把基础页预选好，别让人再找一次。
    # 只认列表里真给他选的那些（`bases`），传了个不在其中的 id 就当没传。
    preselected = based_on.strip() if any(str(b["interface_id"]) == based_on.strip() for b in bases) else ""
    departments = [dict(unit=row, pages=counts.get(row["org_unit_id"], [])) for row in found]
    return TEMPLATES.TemplateResponse(request, "department_new_page.html", {
        "unit": unit, "departments": departments, "pages": pages,
        "current": None, "page": None, "positions": positions, "bases": bases,
        "preselected_basis": preselected,
        "member": _member(request), "saved": saved, "error": error,
        "csrf": _form_token(request, "oams:page-form:v1")})


@router.post("/departments/{org_unit_id}/new")
def department_create_page(request: Request, org_unit_id: UUID, csrf: str = Form(...),
                           slug: str = Form(...), name: str = Form(...),
                           position_id: str = Form(default=""), descriptor_text: str = Form(...),
                           based_on: str = Form(default="")):
    try:
        principal = _require(request, "workforce.reports", "read")
        _require(request, "workforce.reports", "submit")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/departments", status_code=302)
    except _NotPermitted:
        return _denied(request, "制作部门页面需要 workforce.reports 读写权限。")
    api.require_app_scope(principal, "interfaces:draft")
    _check_form_token(request, csrf, "oams:page-form:v1")
    back = f"/departments/{org_unit_id}/new"
    try:
        descriptor = json.loads(descriptor_text)
    except ValueError:
        return RedirectResponse(url=back + "?error=" + urllib.parse.quote("不是合法的 JSON"), status_code=303)
    if not isinstance(descriptor, dict):
        return RedirectResponse(url=back + "?error=" + urllib.parse.quote("描述必须是一个 JSON 对象"), status_code=303)
    with connection() as conn:
        unit = _resolve_department(conn, principal, org_unit_id)
        if unit is None:
            return _denied(request, "不在该部门范围内。")
        codes = {row["org_code"] for row in conn.execute(
            "SELECT org_code FROM oams.org_units WHERE status = 'active'").fetchall()}
        known_positions = {row["position_code"] for row in conn.execute(
            "SELECT position_code FROM oams.positions WHERE status = 'active'").fetchall()}
        problems = validate_descriptor(descriptor, known_org_unit_codes=codes,
                                       known_position_codes=known_positions,
                                       # 关联记录只能指向本部门已经上线的页面。
                                       known_page_slugs=_active_slugs(conn, org_unit_id))
        if problems:
            return RedirectResponse(url=back + "?error=" + urllib.parse.quote("；".join(problems)[:600]),
                                    status_code=303)
        position = UUID(position_id) if position_id.strip() else None
        # One open proposal at a time per slug. Two drafts of the same page give
        # the reviewer two diffs against one live version and no way to tell which
        # one the department means to ship.
        open_version = conn.execute(
            """SELECT interface_id FROM oams.interfaces
               WHERE org_unit_id = %s AND slug = %s AND status IN ('draft', 'pending')
               ORDER BY version_no DESC LIMIT 1""", (org_unit_id, slug.strip())).fetchone()
        if open_version is not None:
            return RedirectResponse(
                url=f"/departments/{org_unit_id}/{open_version['interface_id']}?error="
                    + urllib.parse.quote("该页面已有一版在修改或待审核：请先处理该版本。"),
                status_code=303)
        # The live version keeps serving while the next one is written and
        # reviewed. Archiving it here would blank the department's page for as
        # long as review takes -- and if the draft were then abandoned, forever.
        live = conn.execute(
            """SELECT interface_id, version_no FROM oams.interfaces
               WHERE org_unit_id = %s AND slug = %s AND status = 'active'""",
            (org_unit_id, slug.strip())).fetchone()
        # A page may also be built on another department's live screen ("roll out
        # what sales already runs"). That is a heavier claim than copying your own
        # last version -- it speaks for somebody else's page -- so the reference is
        # recorded and the review goes up one level (review.needs_company_review).
        basis = live["interface_id"] if live is not None else None
        wanted = based_on.strip()
        if wanted:
            try:
                source_id = UUID(wanted)
            except ValueError:
                return RedirectResponse(url=back + "?error=" + urllib.parse.quote("来源页面编号不对"),
                                        status_code=303)
            source = conn.execute(
                """SELECT interface_id, org_unit_id, slug, status, visibility
                     FROM oams.interfaces WHERE interface_id = %s""", (source_id,)).fetchone()
            openable = source is not None and source["status"] == "active" and (
                source["visibility"] == "public"
                or source["org_unit_id"] in active_org_unit_ids(conn, principal["member_id"])
                # 页面主人把「参考」开给了这个人的部门（`can_base`）：能拿它当模板，
                # 但这份权利不让他打开那一页，所以这里单独问一次，不走 can_view。
                or security.can_base_interface(conn, principal["member_id"],
                                               source["org_unit_id"], source["slug"]))
            if not openable:
                # "不存在" and "不开放给你" are one sentence on purpose: telling them
                # apart would confirm that a page you may not see exists.
                return RedirectResponse(
                    url=back + "?error=" + urllib.parse.quote("来源页面不存在，或未获授权访问"),
                    status_code=303)
            if source["org_unit_id"] == org_unit_id:
                return RedirectResponse(
                    url=back + "?error=" + urllib.parse.quote(
                        "本部门上一版会自动作为基础，不用指定来源"),
                    status_code=303)
            basis = source["interface_id"]
        version = conn.execute(
            """SELECT COALESCE(max(version_no), 0) + 1 FROM oams.interfaces
               WHERE org_unit_id = %s AND slug = %s""", (org_unit_id, slug.strip())).fetchone()["?column?"]
        # A page a department just wrote starts unapproved: it must be seen and
        # filled inside the department before it can claim to speak for the company.
        row = conn.execute(
            """INSERT INTO oams.interfaces
                   (org_unit_id, slug, name, status, visibility, schema_version, descriptor,
                    position_id, version_no, based_on, created_by, updated_by)
               VALUES (%s, %s, %s, 'draft', 'department', %s, %s, %s, %s, %s, %s, %s)
               RETURNING interface_id""",
            (org_unit_id, slug.strip(), name.strip(), descriptor.get("schema_version", "0.1"),
             Jsonb(descriptor), position, version, basis,
             principal["member_id"], principal["member_id"])).fetchone()
        api.audit(conn, principal["member_id"], "interface.created", "interface", row["interface_id"],
                  f"在部门工作台新建了页面草稿「{name.strip()}」",
                  {"slug": slug.strip(), "version_no": version,
                   "based_on": str(basis) if basis else None})
    return RedirectResponse(url=f"/departments/{org_unit_id}/{row['interface_id']}?saved=1", status_code=303)


# ---------------------------------------------------------------------------
# 页面身份：`(org_unit_id, slug)` 是页面，`interface_id` 只是它某一版
#
# 契约 6.4。读旧版本要落到这一页现在的版本上——旧版本记的条目在新版本的数字里
# 照旧算数；但往旧版本里写必须拒，否则一个开着没关的旧标签页会往一个没人再看的
# 版本上追加条目，人却以为写进了页面。
# ---------------------------------------------------------------------------

ARCHIVED_WRITE_REFUSAL = ("该版本已归档，不可继续填写。刷新后将回到该页面当前版本；"
                          "旧版本上记的条目在新的版本里照旧算数。")


def _current_version_id(conn, org_unit_id, slug):
    """The version a page currently publishes, or None when it has none."""
    row = conn.execute(
        "SELECT interface_id FROM oams.interfaces WHERE org_unit_id = %s AND slug = %s "
        "AND status = 'active'", (org_unit_id, slug)).fetchone()
    return row["interface_id"] if row else None


def _page_version(conn, org_unit_id, interface_id):
    """Any version of this page, archived included (the default lookups skip it)."""
    return conn.execute(
        "SELECT * FROM oams.interfaces WHERE interface_id = %s AND org_unit_id = %s",
        (interface_id, org_unit_id)).fetchone()


def _is_page_author(page, principal) -> bool:
    """这一页是不是本人建的。

    送审是「我写完了」的声明，替别人说这句话，审核人就分不清该找谁问；
    真要说的是别人，让作者自己点，或者走审核人的「退回」。
    老数据没有 created_by（种子/迁移留下的）时不当成别人的页。
    """
    author = page["created_by"]
    if author is None:
        return True
    return str(author) == str(principal.get("member_id"))


def _archived_reader_response(request: Request, conn, org_unit_id, row):
    """Send a reader of an archived version to the page's current one.

    The redirect carries ``?archived=1`` so the workbench can say why the page is
    not the one the link pointed at. Without it an old bookmark would silently show
    a different version than the reader asked for -- the numbers would be right and
    the surprise still theirs.
    """
    current = _current_version_id(conn, org_unit_id, row["slug"])
    if current is None:
        return _denied(request, "该版本已归档，该页面目前无启用版本。")
    response = RedirectResponse(url=f"/departments/{org_unit_id}/{current}?archived=1",
                               status_code=303)
    return response


def _archived_writer_response(org_unit_id, row, conn):
    """Refuse a write aimed at an archived version, and say where to go instead."""
    current = _current_version_id(conn, org_unit_id, row["slug"])
    if current is None:
        return PlainTextResponse(ARCHIVED_WRITE_REFUSAL, status_code=409)
    body = (ARCHIVED_WRITE_REFUSAL + "\n\n现在的版本：/departments/" + str(org_unit_id)
            + "/" + str(current) + "\n")
    return PlainTextResponse(body, status_code=409)


@router.get("/pages/{org_code}/{slug}", response_class=HTMLResponse)
def page_by_slug(request: Request, org_code: str, slug: str):
    """The page's address that does not change when it is re-published.

    A page is identified by `(org_code, slug)`; the version id changes at every
    publish, so a link built from it rots the moment somebody edits the page. This
    route resolves which version is worth opening now and hands off to the
    workbench, which is the one place the page is actually drawn.

    "Worth opening" is not only the published one: a department has to be able to
    open its own page while it is still a draft or waiting for review, otherwise
    the stable address would refuse exactly the people who are working on it (the
    two partial unique indexes allow at most one published and one open version,
    so the order is well defined). Callers outside the department never get this
    far -- the workbench re-checks the scope.
    """
    try:
        principal = _require(request, "workforce.reports", "read")
        _require(request, "workforce.reports", "submit")
    except _NotSignedIn:
        return RedirectResponse(url=f"/login?next=/pages/{org_code}/{slug}", status_code=302)
    except _NotPermitted:
        return _denied(request, "填写部门页面需要 workforce.reports/read 与 submit 权限。")
    with connection() as conn:
        row = conn.execute(
            """SELECT i.interface_id, i.org_unit_id
                 FROM oams.interfaces i
                 JOIN oams.org_units o ON o.org_unit_id = i.org_unit_id
                WHERE o.org_code = %s AND i.slug = %s AND i.status <> 'archived'
                ORDER BY (i.status = 'active') DESC, i.version_no DESC
                LIMIT 1""",
            (org_code, slug)).fetchone()
        if row is None:
            return _denied(request, "该页面不存在，或尚无可用版本。")
        can_view, _ = _page_access(conn, principal,
                                   {"org_unit_id": row["org_unit_id"], "slug": slug})
        if not can_view:
            return _denied(request, "不在该部门范围内。")
    return RedirectResponse(url=f"/departments/{row['org_unit_id']}/{row['interface_id']}",
                            status_code=303)


@router.get("/departments/{org_unit_id}/{interface_id}", response_class=HTMLResponse)
def department_page(request: Request, org_unit_id: UUID, interface_id: UUID,
                    saved: str | None = None, error: str | None = None,
                    archived: str | None = None, lookup: str | None = None):
    try:
        principal = _require(request, "workforce.reports", "read")
        _require(request, "workforce.reports", "submit")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/departments", status_code=302)
    except _NotPermitted:
        return _denied(request, "填写部门页面需要 workforce.reports/read 与 submit 权限。")
    return _workbench_page(request, principal, org_unit_id, interface_id,
                           saved=saved, error=error, archived=archived,
                           lookup_query=lookup)


@router.get("/departments/{org_unit_id}/{interface_id}/lookup", response_class=HTMLResponse)
def department_lookup(request: Request, org_unit_id: UUID, interface_id: UUID,
                      q: str | None = None, lookup: str | None = None):
    """查件框的局部请求入口：只查正在看的这一版，只回结果那一块。

    两条地址差异是故意的：带 ``HX-Request`` 的 htmx 请求回片段（结果区自己换），
    直接点开这个地址的人回整页（带上 ``?lookup=``），因为裸片段没有外壳、没有
    页签、也没有「这页是哪一页」。``q`` 是契约里写的参数名，``lookup`` 是模板
    输入框的 name，两个都收，免得两边对一个字母。
    """
    try:
        principal = _require(request, "workforce.reports", "read")
        _require(request, "workforce.reports", "submit")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/departments", status_code=302)
    except _NotPermitted:
        return _denied(request, "填写部门页面需要 workforce.reports/read 与 submit 权限。")
    text = (q if q is not None else lookup) or ""
    if not request.headers.get("HX-Request"):
        target = f"/departments/{org_unit_id}/{interface_id}"
        if text.strip():
            target += "?lookup=" + urllib.parse.quote(text.strip())
        return RedirectResponse(url=target, status_code=303)
    with connection() as conn:
        page = _page_version(conn, org_unit_id, interface_id)
        if page is None:
            return HTMLResponse('<p class="wh-empty">这个页面不存在或不属于该部门。</p>',
                                status_code=404, headers={"Cache-Control": "no-store"})
        can_view, _ = _page_access(conn, principal, page)
        if not can_view:
            return HTMLResponse('<p class="wh-empty">你不在这个部门的范围内。</p>',
                                status_code=403, headers={"Cache-Control": "no-store"})
        if page is None:
            return HTMLResponse('<p class="wh-empty">这个页面不存在或不属于该部门。</p>',
                                status_code=404, headers={"Cache-Control": "no-store"})
        if page["status"] == "archived":
            # 片段里不能塞一个 303：XHR 会自己跟过去，把整页 HTML 换进结果区。
            return HTMLResponse(LOOKUP_ARCHIVED_PROMPT, status_code=200,
                                headers={"Cache-Control": "no-store"})
        body = _lookup_fragment(conn, interface_id, _entry_mode_for(page["status"]),
                                page["descriptor"], text)
    if not body:
        return HTMLResponse('<p class="wh-empty">这一页没有查件框。</p>', status_code=404,
                            headers={"Cache-Control": "no-store"})
    return HTMLResponse(body, status_code=200, headers={"Cache-Control": "no-store"})


def _external_queries(request, descriptor, page, unit, unit_owned):
    """只在通用工作台读取当前启用页的登记来源。"""
    output = {}
    selected = request.query_params.get("source_block")
    query = request.query_params.get("source_q", "")

    def walk(nodes):
        for node in nodes:
            if node.get("type") != "external_lookup":
                yield from walk(node.get("children") or [])
            else:
                yield node

    for node in walk(descriptor.get("modules") or []):
        params = params_of(node)
        source = settings.external_sources.get(params.get("source"))
        key = node.get("key")
        sections = params.get("sections") or []
        address = f"{unit['org_code']}/{page['slug']}"
        if (page["status"] != "active" or not unit_owned or not source or address not in source.pages
                or not sections or any(section not in source.sections for section in sections)):
            output[key] = {"state": "disabled", "query": ""}
        elif selected == key:
            output[key] = {**external_sources.search(source, query, sections), "query": query[:100]}
        else:
            output[key] = {"state": "idle", "query": ""}
    return output


def _workbench_page(request: Request, principal: dict[str, Any], org_unit_id: UUID,
                    interface_id: UUID, *, saved: str | None = None, error: str | None = None,
                    archived: str | None = None,
                    values: dict[str, Any] | None = None, status_code: int = 200,
                    lookup_query: str | None = None):
    """Draw the department workbench for one page.

    ``values`` overrides what the fields show. A submission the server refused comes
    back through here with what the person typed -- re-rendering the last *saved*
    entry instead would quietly throw their words away.

    ``archived`` is the query flag set by :func:`_archived_reader_response` when the
    version in the link was archived; the template turns it into one line saying the
    reader was moved to the current version. It only carries a notice -- the page
    itself is the current version either way.
    """
    with connection() as conn:
        unit = _resolve_department(conn, principal, org_unit_id)
        page = _page_version(conn, org_unit_id, interface_id)
        if page is None:
            return _denied(request, "该页面不存在或不属于该部门。")
        # 部门内恒为能看能填；部门外只看页面自己的可见范围（页面设置里授权的那些部门）。
        can_view, can_fill = _page_access(conn, principal, page)
        if not can_view:
            return _denied(request, "不在该部门范围内。")
        unit_owned = unit is not None
        if unit is None:
            # 别人共享给我的页：我没有这个部门的业务，只为页头显示「这是谁的页」。
            unit = _department_row(conn, org_unit_id)
            if unit is None:
                return _denied(request, "该页面不存在或不属于该部门。")
            # 页头那句「谁开的」：只有靠授权跨部门进来的人才有，本部门的人（主人）没有。
            access_note = _access_note(conn, principal, page)
        else:
            access_note = None
        if page["status"] == "archived":
            # Contract 6.4: the page is addressed by (org_unit_id, slug); this row
            # is only one version of it, and the entries recorded here still count
            # on the current one. Send the reader there instead of a dead end.
            return _archived_reader_response(request, conn, org_unit_id, page)
        mode = _entry_mode_for(page["status"])
        descriptor = page["descriptor"]
        if lookup_query is not None and request.headers.get("HX-Request"):
            # 查件框的 htmx 请求打在页面地址上（模板里 hx-get="?"），所以整页路由
            # 也要能回那一块：一条查询只有一份实现，别在两条路由里各写一遍。
            body = _lookup_fragment(conn, interface_id, mode, descriptor, lookup_query)
            if not body:
                return HTMLResponse('<p class="wh-empty">这一页没有查件框。</p>', status_code=404,
                                    headers={"Cache-Control": "no-store"})
            return HTMLResponse(body, status_code=200, headers={"Cache-Control": "no-store"})
        # 直接点开 /lookup?q=… 的人回到整页，且页面上那一块已经是他要的结果：
        # 两条路径同一份片段、同一句话，别让「整页」和「片段」各说一套。
        lookup_html = (_lookup_fragment(conn, interface_id, mode, descriptor, lookup_query)
                       if lookup_query is not None else "")
        # The rollup view of the same page: every entry with the state that says
        # whether it feeds the company, from api.ROLLUP_STATE_SQL -- the one place
        # the three conditions are written, so the badge cannot disagree with the
        # number the board shows.
        recent = _with_rollup_labels(api.page_entries(conn, interface_id),
                                     descriptor=descriptor)[:12]
        # 每条记录带上「现在能点哪几个动作」：动作是页面自己声明的（通过／驳回），
        # 起止词都是部门自己的话；能点什么由记录当前的状态词决定，不由按钮决定。
        for item in recent:
            # 判据与记录模块那一套同一个函数：同一条记录在「外壳这几个按钮」和清单里
            # 不能给出不同的答案——两边都按记录自己的状态词判，部门词优先。
            word = _entry_status_word(descriptor, item)
            item["actions"] = [action for action in entry_actions(descriptor)
                               if action_applies(action, word)]
        # 每条记录挂着的凭证（图片/PDF）：一次查完，模板在「依据」下面画成一排小签。
        files_by_entry = evidence_files.for_entries(
            conn, [item.get("entry_id") for item in recent])
        for item in recent:
            item["files"] = files_by_entry.get(str(item.get("entry_id")), [])
        rollup = api.build_department_aggregates(conn, org_unit_id, descriptor=descriptor,
                                                interface_id=interface_id)
        # The link form: the work items an entry may be attached to, and the
        # positions a manager may open one in. Without this a department can never
        # set work_item_id, and its honest work stays out of the company number.
        company_scope = has_company_scope(conn, principal["member_id"])
        can_manage_work_items = has_permission(
            conn, principal["member_id"], "workforce.work_items", "manage")
        link_items, link_positions = _entry_link_targets(
            conn, org_unit_id, company_scope, can_manage_work_items)
        # 撤回已存记录只有本部门管理员能点。这句必须在 with 里面算：连接一关，
        # 上下文里的任何查询都会炸成 500。
        can_retract = page["org_unit_id"] in security.administered_org_unit_ids(
            conn, principal["member_id"])
        # 导出的那颗按钮画不画，判据与导出路由的第 3 道门同一条（能看见一页 ≠ 能把
        # 整页带走）：部门管理员管自己那几个部门，公司级管全部。放在 with 里面算，
        # 连接一关就查不了了；也别在模板里另算一遍，两处各算迟早两种答案。
        export_powers = _review_powers(conn, principal)
        can_export = bool(
            export_powers["system_admin"]
            or export_powers["company"]
            or (export_powers["department"] and page["org_unit_id"] in export_powers["units"]))
        pages = _pages_for_reader(conn, principal, org_unit_id)
        found = _visible_departments(conn, principal["member_id"])
        counts = {row["org_unit_id"]: _pages_for_reader(conn, principal, row["org_unit_id"])
                  for row in found}
        latest = conn.execute(
            """SELECT * FROM oams.interface_entries
               WHERE interface_id = %s AND status_entry = 'active' AND entry_mode = %s
               ORDER BY reported_at DESC, entry_id DESC LIMIT 1""", (interface_id, mode)).fetchone()
        # A draft, or a page under review, does not replace the live one: name the
        # version still serving the company, or the department will believe the
        # screen it is editing is the screen the company sees.
        live_version = None
        if page["status"] != "active":
            live_version = conn.execute(
                """SELECT interface_id, version_no, updated_at FROM oams.interfaces
                   WHERE org_unit_id = %s AND slug = %s AND status = 'active'""",
                (org_unit_id, page["slug"])).fetchone()
        # 只读列表/详情的数据也在 with 里算好：连接一关，渲染时的任何查询都会炸成 500。
        records = _records_context(conn, request=request, page=page,
                                   descriptor=page["descriptor"],
                                   member_id=principal["member_id"])
        # 成员名单与关联记录候选都要在 with 里查好：连接一关，渲染时的任何查询都会炸成 500。
        field_choices = _field_choices(conn, descriptor, page["org_unit_id"])
    descriptor = page["descriptor"]
    external = _external_queries(request, descriptor, page, unit, unit_owned)
    if external:
        records = {**(records or {}), "external": external}
    fields = [f for f in descriptor.get("fields", []) if isinstance(f, dict) and f.get("key")]
    if values is None:
        values = _interface_values(fields, latest)
    # 嵌入地址先并行探一次（3 秒硬超时、同址只探一次）：打不开就别画 iframe 等浏览器
    # 转圈，直接说打不开。探活要发网络请求，所以放在数据库连接关掉之后。
    embeds = _embed_reachability(embed_targets(
        descriptor, str(request.query_params.get("tab") or ""), request))
    try:
        # `rollup` above already holds the numbers this page declared (`dept.*`);
        # without handing them to the renderer every display module shows "—",
        # because a metric_card cannot compute anything by itself.
        render_args = dict(values=values, aggregates=rollup.get("aggregates") or {},
                           lookup=lookup_html, records=records, request=request,
                           choices=field_choices, embeds=embeds,
                           title_note=access_note or "")
        rendered = render_interface(descriptor, include_unbound=True, **render_args)
        rendered_input = render_interface(descriptor, include_unbound=True,
                                          module_filter="input", **render_args)
        rendered_display = render_interface(descriptor, include_unbound=False,
                                            module_filter="display", **render_args)
    except RenderError as exc:
        return _render_failed(request, page=page, exc=exc, org_name=unit["name"],
                              back_href=f"/departments/{org_unit_id}", back_label="返回部门")
    departments = [dict(unit=row, pages=counts.get(row["org_unit_id"], [])) for row in found]
    return TEMPLATES.TemplateResponse(request, "department_workbench.html", {
        "unit": unit, "departments": departments, "pages": pages,
        # 只读共享：能看这一页、但填写由所属部门负责（模板据此收起表单，只留一行说明）。
        "can_fill": can_fill,
        # 这一页有没有录入型模块：只有查看块（记录列表/详情）时没有可填的东西，
        # 模板据此不画提交表单——画出来点下去只会被必填拦回来。
        "has_entry_modules": has_entry_modules(page["descriptor"],
                                               str(request.query_params.get("tab") or "")),
        # 这一页自己画了记录清单时，外壳不再列一遍（否则同一屏两套动作按钮）。
        "has_record_modules": has_record_modules(page["descriptor"],
                                                 str(request.query_params.get("tab") or "")),
        # 这一页只摆了一块嵌入系统：内容区整块让给对方，外壳不垫白卡、不留白。
        "bare_page": bare_page(page["descriptor"],
                               str(request.query_params.get("tab") or "")),
        # 这一页声明的底色（缺省 light）：铺满页时外壳把它涂到顶栏上，与内容区连成
        # 一整块。非铺满页永远是缺省——别的页面不该跟着某个块变色。
        "page_tint": page_tint(page["descriptor"],
                               str(request.query_params.get("tab") or "")),
        "page_tint_ink": page_tint_ink(page["descriptor"],
                                       str(request.query_params.get("tab") or "")),
        # 外壳那套动作按钮也带上「回原地」：与记录模块同一条规则，别只给模块做。
        "action_next": urllib.parse.quote(
            str(request.url.path) + (f"?{request.url.query}" if request.url.query else ""),
            safe=""),
        # 被共享进来的部门：能看开给的那几页，但不给建页入口（那边建页仍要
        # `can_access_org_unit`）。模板据这一个开关决定画不画「＋ 新页面」。
        "can_build": unit_owned,
        # 靠授权跨部门进来时的一句话「谁开的」；本部门与系统管理员看自己的页时是 None。
        "access_note": access_note,
        "current": page, "page": page, "rendered": rendered,
        "rendered_input": rendered_input, "rendered_display": rendered_display,
        "recent": recent,
        "preview": page["status"] != "active", "draft_mode": page["status"] != "active",
        "page_status_label": {"draft": "待提交审核", "pending": "审核中"}.get(page["status"], page["status"]),
        "live_version": live_version,
        "review_code_label": (review_rules.rejection_label(page.get("review_code"))
                              if page.get("review_code") else None),
        "member": _member(request), "saved": saved, "error": error,
        # Set only when a link pointed at an archived version and we sent the reader
        # to the current one; the template shows one line explaining the swap.
        "archived_notice": bool(archived),
        "status_labels": STATUS_LABELS,
        # Rollup: the department's own numbers, why they are what they are, and the
        # link form that moves an entry from "unlinked" into "rolled".
        "rollup": _readable_rollup(rollup, descriptor),
        "rollup_counts": rollup.get("counts") or {},
        "link_items": link_items,
        "link_positions": link_positions,
        "link_purpose": ENTRY_LINK_PURPOSE,
        "link_csrf": _form_token(request, ENTRY_LINK_PURPOSE),
        # 撤回已存的记录：只有本部门管理员能点（公司级管理员当然也算），
        # 共享进来只读的人、普通填表人都看不到这颗按钮。
        "can_retract": can_retract,
        # 这一页能不能导成 CSV：部门管理员（自己部门）或公司级为真。按钮由模板画，
        # 这里只给判据的结果——两处各算一遍会给出两种答案。
        "can_export": can_export,
        "retract_csrf": _form_token(request, ENTRY_RETRACT_PURPOSE),
        "action_csrf": _form_token(request, ENTRY_ACTION_PURPOSE),
        # 人自己传凭证的那张表单也带令牌：挂上去的东西是病假条、发票，不能让人代传别人页面上的。
        "file_csrf": _form_token(request, ENTRY_FILE_PURPOSE),
        "work_item_csrf": _form_token(request, "oams:work-item-form:v1"),
        "can_manage_work_items": can_manage_work_items,
        "page_operations": declared_operations(descriptor),
        # The page holds two different forms (fill it in, submit it for review),
        # so it carries a token for each; a token minted for one must not pass the other.
        "csrf": _form_token(request, "oams:interface-form:v1"),
        "review_csrf": _form_token(request, "oams:page-form:v1")}, status_code=status_code,
        headers={"Cache-Control": "private, no-store", "Referrer-Policy": "no-referrer"} if external else None)


@router.post("/departments/{org_unit_id}/{interface_id}")
async def department_page_submit(request: Request, org_unit_id: UUID, interface_id: UUID,
                                 csrf: str = Form(...)):
    try:
        principal = _require(request, "workforce.reports", "read")
        _require(request, "workforce.reports", "submit")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/departments", status_code=302)
    except _NotPermitted:
        return _denied(request, "填写部门页面需要 workforce.reports/read 与 submit 权限。")
    api.require_app_scope(principal, "entries:write")
    _check_form_token(request, csrf, "oams:interface-form:v1")
    base = f"/departments/{org_unit_id}/{interface_id}"
    with connection() as conn:
        page = _page_version(conn, org_unit_id, interface_id)
        if page is None:
            return _denied(request, "该页面不存在或不属于该部门。")
        # 能看≠能填：别的部门可以只读共享这一页，那时候表单一颗字都不该收。
        can_view, can_fill = _page_access(conn, principal, page)
        if not can_view:
            return _denied(request, "不在该部门范围内。")
        if not can_fill:
            owner = _department_row(conn, page["org_unit_id"])
            return _denied(request, f"该页面仅可查看，不可编辑：内容由「{owner['name'] if owner else '所属部门'}」负责。")
        if page["status"] == "archived":
            return _archived_writer_response(org_unit_id, page, conn)
        descriptor = page["descriptor"]
        fields = [f for f in descriptor.get("fields", []) if isinstance(f, dict) and f.get("key")]
        form = await request.form()
        # 每一行各存一条：带行号的键按行分组，空行跳过（空行不报必填，也不落库）。
        sub_lists = _sub_list_specs(descriptor.get("modules"))
        rows = _entry_rows(form, {f["key"] for f in fields}, sub_lists)
        solid = _records_from_rows(fields, descriptor.get("status_map", {}), rows, conn=conn,
                                   interface_id=page["interface_id"],
                                   org_unit_id=page["org_unit_id"], sub_lists=sub_lists)
        mode = _entry_mode_for(page["status"])
        # 先判完再写：一行有问题就整次不落库（以前边写边判，前面几行已经落库、
        # 后面一行报 400，页面说没交上，库里却多了一条）。
        planned = []
        for index, standard, extra, problem in solid:
            if problem is not None:
                return _workbench_page(request, principal, org_unit_id, interface_id,
                                       error=problem, status_code=400)
            planned.append((standard, extra))
        created = []
        for standard, extra in planned:
            columns = dict(standard)
            columns["extra"] = Jsonb(extra)
            columns["reported_by"] = principal["member_id"]
            columns["entry_mode"] = mode
            keys = ", ".join(columns)
            placeholders = ", ".join(["%s"] * len(columns))
            created.append(conn.execute(
                "INSERT INTO oams.interface_entries (interface_id, " + keys + ") VALUES (%s, " + placeholders + ")"
                + " RETURNING entry_id, title, status, note, evidence, reported_at",
                (interface_id, *columns.values())).fetchone())
        if not created:
            return _workbench_page(request, principal, org_unit_id, interface_id,
                                   error="一格都没填：填一条再提交。", status_code=400)
        for entry in created:
            api.audit(conn, principal["member_id"], "interface_entry.created", "interface_entry",
                      entry["entry_id"],
                      f"在部门页面填了一条「{entry['title']}」（{_entry_mode_label(mode)}）", entry)
    return RedirectResponse(url=base + ("?saved=%d" % len(created) if len(created) > 1 else "?saved=1"),
                            status_code=303)


@router.post("/departments/{org_unit_id}/{interface_id}/entries/{entry_id}/link")
def entry_link(request: Request, org_unit_id: UUID, interface_id: UUID, entry_id: UUID,
               csrf: str = Form(...), work_item_id: str = Form("")):
    """Attach one entry to a work item -- the only way an entry enters a company number.

    The three rollup conditions are enforced in SQL (api.ROLLUP_PREDICATE), so
    nothing here re-decides them: this writes the work_item_id that the third
    condition reads, and nothing else. Empty work_item_id unlinks again, which is
    a legitimate correction, not a way to hide a number.
    """
    try:
        principal = _require(request, "workforce.reports", "read")
        _require(request, "workforce.reports", "submit")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/departments", status_code=302)
    except _NotPermitted:
        return _denied(request, "关联工作项需要 workforce.reports/read 与 submit 权限。")
    api.require_app_scope(principal, "entries:write")
    _check_form_token(request, csrf, ENTRY_LINK_PURPOSE)
    base = f"/departments/{org_unit_id}/{interface_id}"
    try:
        target = UUID(work_item_id) if work_item_id.strip() else None
    except ValueError:
        return RedirectResponse(url=base + "?error=work-item-invalid", status_code=303)
    try:
        with connection() as conn:
            unit = _resolve_department(conn, principal, org_unit_id)
            if unit is None:
                return _denied(request, "不在该部门范围内。")
            page = _page_version(conn, org_unit_id, interface_id)
            if page is None:
                return _denied(request, "该页面不存在或不属于该部门。")
            can_view, can_fill = _page_access(conn, principal, page)
            if not can_view:
                return _denied(request, "不在该部门范围内。")
            if not can_fill:
                return _denied(request, "该页面仅可查看，不可编辑条目：内容由所属部门负责。")
            if page["status"] == "archived":
                # The entry itself is still the page's entry (contract 6.4), but a
                # write aimed at an archived version is refused like the other three
                # entry paths: a form left open in an old tab must not edit a version
                # nobody is looking at. Linking from the current version works.
                return _archived_writer_response(org_unit_id, page, conn)
            entry = conn.execute(
                """SELECT e.entry_id, e.interface_id, e.title FROM oams.interface_entries e
                   WHERE e.entry_id = %s AND e.interface_id IN (
                       SELECT v.interface_id FROM oams.interfaces v
                        WHERE v.org_unit_id = %s AND v.slug = %s)""",
                (entry_id, org_unit_id, page["slug"])).fetchone()
            if entry is None:
                return _denied(request, "找不到这条汇报记录。")
            if target is not None:
                # The work item must exist and sit inside a department this member
                # may report on; otherwise the form would link across departments.
                item = conn.execute(
                    """SELECT w.work_item_id, w.org_unit_id FROM oams.work_items w
                       JOIN oams.positions p USING (position_id)
                       WHERE w.work_item_id = %s AND p.org_unit_id = %s""",
                    (target, org_unit_id)).fetchone()
                if item is None:
                    return RedirectResponse(url=base + "?error=work-item-invalid", status_code=303)
            conn.execute(
                "UPDATE oams.interface_entries SET work_item_id = %s WHERE entry_id = %s",
                (target, entry_id))
            api.audit(conn, principal["member_id"],
                      "interface_entry.unlinked" if target is None else "interface_entry.linked",
                      "interface_entry", entry_id,
                      (f"把条目「{entry['title']}」挂到了工作项 {target}" if target is not None
                       else f"把条目「{entry['title']}」从工作项上摘了下来"), entry)
    except ForeignKeyViolation:
        return RedirectResponse(url=base + "?error=work-item-invalid", status_code=303)
    return RedirectResponse(url=base + "?saved=linked", status_code=303)


@router.post("/departments/{org_unit_id}/{interface_id}/entries/{entry_id}/retract")
def entry_retract(request: Request, org_unit_id: UUID, interface_id: UUID, entry_id: UUID,
                  csrf: str = Form(...), reason: str = Form("")):
    """撤回一条已存的记录：不真删，标成「已撤回」并记一条审计。

    为什么不是 DELETE：填过的数一旦真删，谁在什么时候把哪条抹掉就没人知道了，
    而部门数字全靠这些记录算。撤回把它移出汇总（status_entry 不再是 active），
    记录本身留在表里，审计里有一条「谁、哪条、原来什么状态、为什么」。
    权限只给本部门管理员——普通填表人能加不能改别人的数。
    """
    try:
        principal = _require(request, "workforce.reports", "read")
        _require(request, "workforce.reports", "submit")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/departments", status_code=302)
    except _NotPermitted:
        return _denied(request, "撤回记录需要 workforce.reports/read 与 submit 权限。")
    api.require_app_scope(principal, "entries:write")
    _check_form_token(request, csrf, ENTRY_RETRACT_PURPOSE)
    base = f"/departments/{org_unit_id}/{interface_id}"
    with connection() as conn:
        unit = _resolve_department(conn, principal, org_unit_id)
        if unit is None:
            return _denied(request, "不在该部门范围内。")
        page = _page_version(conn, org_unit_id, interface_id)
        if page is None:
            return _denied(request, "该页面不存在或不属于该部门。")
        can_view, _can_fill = _page_access(conn, principal, page)
        if not can_view:
            return _denied(request, "不在该部门范围内。")
        # 管理员判定用的是「这个部门归不归你管」，不是「你能不能填这一页」：
        # 共享进来能填的人也不该能撤回别人的记录。
        if page["org_unit_id"] not in security.administered_org_unit_ids(conn, principal["member_id"]):
            return _denied(request, "撤回记录要部门管理员来做。")
        entry = conn.execute(
            """SELECT e.entry_id, e.title, e.status_entry, e.reported_at
               FROM oams.interface_entries e
               WHERE e.entry_id = %s AND e.interface_id IN (
                   SELECT v.interface_id FROM oams.interfaces v
                    WHERE v.org_unit_id = %s AND v.slug = %s)""",
            (entry_id, org_unit_id, page["slug"])).fetchone()
        if entry is None:
            return _denied(request, "找不到这条记录。")
        if entry["status_entry"] != "active":
            return RedirectResponse(url=base + "?saved=retracted", status_code=303)
        conn.execute(
            """UPDATE oams.interface_entries
                  SET status_entry = 'retracted', retracted_by = %s, retracted_at = now()
                WHERE entry_id = %s AND status_entry = 'active'""",
            (principal["member_id"], entry_id))
        api.audit(conn, principal["member_id"], "interface_entry.retracted",
                  "interface_entry", entry_id,
                  reason.strip() or f"撤回了「{entry['title']}」这条记录",
                  # 审计里的 before/after：before 是撤回前、after 是撤回后，
                  # 顺序别写反——事后查「这条原来什么状态」全靠它。
                  {"status_entry": "retracted", "retracted_by": str(principal["member_id"]),
                   "reason": reason.strip()},
                  {"status_entry": "active"})
    return RedirectResponse(url=base + "?saved=retracted", status_code=303)


class _EntryActionRefused(Exception):
    """这个动作对这条记录做不了，消息就是给人看的那句话。"""


class _EntryEditRefused(Exception):
    def __init__(self, message: str, status_code: int = 422):
        super().__init__(message)
        self.status_code = status_code


def _entry_edit_fields(descriptor: dict[str, Any]) -> list[dict[str, Any]]:
    keys = set((descriptor.get("entry_edit") or {}).get("fields") or [])
    fields = []
    for field in descriptor.get("fields") or []:
        if not isinstance(field, dict) or field.get("key") not in keys:
            continue
        # extra 是声明字段的局部更新容器；display_only 只负责承载子表，不能把
        # 容器本身当成普通业务字段开放编辑。
        if field.get("map_to") == "display_only":
            continue
        fields.append(field)
    return fields


def _entry_edit_allowed(conn, principal, page, entry) -> bool:
    member_id = str(principal["member_id"])
    if str(entry.get("reported_by")) == member_id:
        return True
    if page["org_unit_id"] in security.administered_org_unit_ids(conn, principal["member_id"]):
        return True
    # 页面填报者是页面访问权限的一部分，不看这条记录由人还是 AI 写入；
    # 接入方是否能走到编辑路由另由 entries:write 票范围收窄。
    return security.can_fill_interface(conn, principal["member_id"],
                                       page["org_unit_id"], page["slug"])


def _entry_edit_storage(field: dict[str, Any]) -> str | None:
    """Return the physical column, or ``extra`` for a declared custom field."""
    map_to = str(field.get("map_to") or "")
    if map_to in {"title", "blocked_reason", "needs_decision", "progress_value",
                  "note", "evidence"}:
        return map_to
    # Status words and all page-specific fields are stored by their descriptor key.
    # `extra` is a JSON object, not a nested field named ``extra``.
    return "extra"


def _entry_edit_snapshot(entry, fields: list[dict[str, Any]]) -> dict[str, Any]:
    result = {}
    extra = entry.get("extra") or {}
    for field in fields:
        key = str(field["key"])
        storage = _entry_edit_storage(field)
        result[key] = extra.get(key) if storage == "extra" else entry.get(storage)
    return result


def _sensitive_edit_keys(fields: list[dict[str, Any]]) -> set[str]:
    sensitive = sensitive_fields.sensitive_keys()
    return {str(field["key"]) for field in fields
            if str(field.get("key") or "").lower() in sensitive
            or str(field.get("map_to") or "").lower() in sensitive}


def _edit_entry(conn, principal, page, entry_id, payload: dict[str, Any]) -> dict[str, Any]:
    """Shared HTML/API edit path: authorize, validate, compare revision, update, audit."""
    if page["status"] != "active" or _current_version_id(conn, page["org_unit_id"], page["slug"]) != page["interface_id"]:
        raise _EntryEditRefused("只能修改当前启用版本的记录。", 409)
    descriptor = page.get("descriptor") or {}
    fields = _entry_edit_fields(descriptor)
    if not fields:
        raise _EntryEditRefused("此页面未开放记录修改。", 403)
    entry = conn.execute(
        """SELECT e.* FROM oams.interface_entries e
            WHERE e.entry_id = %s AND e.interface_id = %s
              AND e.status_entry = 'active' FOR UPDATE""",
        (entry_id, page["interface_id"])).fetchone()
    if entry is None:
        raise _EntryEditRefused("这条记录不存在或已撤回。", 404)
    if not _entry_edit_allowed(conn, principal, page, entry):
        raise _EntryEditRefused("你没有修改这条记录的权限。", 403)
    expected_revision = payload.get("revision")
    if isinstance(expected_revision, bool) or not isinstance(expected_revision, int):
        raise _EntryEditRefused("revision 必须是当前记录版本号。")
    if expected_revision != entry["revision"]:
        raise _EntryEditRefused("记录已被其他人修改，请刷新后重试。", 409)
    reason = str(payload.get("reason") or "").strip()
    if not reason:
        raise _EntryEditRefused("请填写修改原因。")
    allowed_keys = {str(field["key"]) for field in fields}
    supplied = payload.get("values")
    if not isinstance(supplied, dict):
        raise _EntryEditRefused("values 必须是对象。")
    unknown = set(supplied) - allowed_keys
    if unknown:
        raise _EntryEditRefused(f"不能修改未声明的字段：{sorted(unknown)}")
    before_values = _entry_edit_snapshot(entry, fields)
    after_values = dict(before_values)
    after_values.update(supplied)
    standard = {}
    extra = dict(entry.get("extra") or {})
    extra_changed = False
    for field in fields:
        key = str(field["key"])
        if key not in supplied:
            continue
        raw = supplied[key]
        storage = _entry_edit_storage(field)
        map_to = str(field.get("map_to") or "")
        if storage == "extra":
            if raw is None:
                extra.pop(key, None)
            elif isinstance(raw, (dict, list)):
                extra[key] = raw
            else:
                extra[key] = str(raw)
            extra_changed = True
            continue
        if map_to in ("title", "evidence", "note", "blocked_reason"):
            value = str(raw or "").strip() or None
            if map_to == "title" and not value:
                raise _EntryEditRefused("标题不能为空。")
            if map_to == "evidence" and not value:
                raise _EntryEditRefused("依据不能为空。")
            if map_to == "blocked_reason" and value is None and entry.get("status") == "blocked":
                raise _EntryEditRefused("记录处于阻塞状态，修改原因不能为空。")
        elif map_to == "needs_decision":
            if isinstance(raw, bool):
                value = raw
            elif str(raw).lower() in ("true", "false"):
                value = str(raw).lower() == "true"
            else:
                raise _EntryEditRefused(f"「{field.get('label') or key}」要写 true 或 false。")
        elif map_to == "progress_value":
            try:
                value = int(raw)
            except (TypeError, ValueError):
                raise _EntryEditRefused(f"「{field.get('label') or key}」要写整数。")
            if not 0 <= value <= 100:
                raise _EntryEditRefused(f"「{field.get('label') or key}」要在 0 到 100 之间。")
        standard[map_to] = value
    changed = {key for key in allowed_keys if before_values.get(key) != after_values.get(key)}
    if not changed:
        raise _EntryEditRefused("没有需要保存的修改。")
    sensitive = _sensitive_edit_keys(fields)
    before_audit = {key: ("已变更" if key in sensitive else before_values.get(key))
                    for key in changed}
    after_audit = {key: ("已变更" if key in sensitive else after_values.get(key))
                   for key in changed}
    assignments = [f"{column} = %s" for column in standard]
    params = list(standard.values())
    if extra_changed:
        assignments.append("extra = %s")
        params.append(Jsonb(extra))
    assignments.append("revision = revision + 1")
    params.extend([entry_id, page["interface_id"], expected_revision])
    updated = conn.execute(
        "UPDATE oams.interface_entries SET " + ", ".join(assignments)
        + " WHERE entry_id = %s AND interface_id = %s AND revision = %s AND status_entry = 'active'"
        + " RETURNING revision, title, status, blocked_reason, needs_decision, progress_value, note, evidence, extra",
        params).fetchone()
    if updated is None:
        raise _EntryEditRefused("记录已被其他人修改，请刷新后重试。", 409)
    api.audit(conn, principal["member_id"], "interface_entry.edited", "interface_entry", entry_id,
              reason, after_audit, before=before_audit,
              metadata={"revision": updated["revision"], "changed_fields": sorted(changed)})
    return {**dict(updated), "entry_id": str(entry_id)}


@router.post("/departments/{org_unit_id}/{interface_id}/entries/{entry_id}/edit")
def entry_edit(request: Request, org_unit_id: UUID, interface_id: UUID, entry_id: UUID,
               csrf: str = Form(...), revision: int = Form(...),
               reason: str = Form(...), values: str = Form("{}"),
               next: str = ""):
    """网页与 API 共用的主记录编辑入口。"""
    try:
        principal = _require(request, "workforce.reports", "read")
        _require(request, "workforce.reports", "submit")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/departments", status_code=302)
    except _NotPermitted:
        return _denied(request, "修改记录需要 workforce.reports/read 与 submit 权限。")
    api.require_app_scope(principal, "entries:write")
    _check_form_token(request, csrf, ENTRY_EDIT_PURPOSE)
    base = f"/departments/{org_unit_id}/{interface_id}"
    target = _return_to(next, base)
    try:
        parsed_values = json.loads(values)
    except (TypeError, ValueError):
        return RedirectResponse(url=_with_query(target, error="修改内容格式不正确。"), status_code=303)
    payload = {"revision": revision, "reason": reason, "values": parsed_values}
    with connection() as conn:
        unit = _resolve_department(conn, principal, org_unit_id)
        page = _page_version(conn, org_unit_id, interface_id)
        if unit is None or page is None:
            return _denied(request, "该页面不存在或不属于该部门。")
        can_view, _ = _page_access(conn, principal, page)
        if not can_view:
            return _denied(request, "不在该部门范围内。")
        try:
            _edit_entry(conn, principal, page, entry_id, payload)
        except _EntryEditRefused as refused:
            return RedirectResponse(url=_with_query(target, error=str(refused)), status_code=303)
    return RedirectResponse(url=_with_query(target, saved="edited"), status_code=303)


def _apply_entry_action(conn, principal, page, entry, action: str, note: str) -> dict[str, Any]:
    """把页面自己声明的动作落到一条记录上——网页那颗按钮和 `/v1` 那个出口共用这一份。

    为什么抽出来：动作有哪些、哪几个对**这条记录现在的状态**成立、落成哪个标准态，
    是 `descriptor.action_for / action_applies / action_target_status` 三条规则定的。
    网页和 JSON 出口各写一遍，迟早会出现「按钮能点、接口说不行」或者更糟的反过来。
    做完就地写审计，调用方只负责把结果包成自己的出口（跳转或 JSON）。
    """
    descriptor = page["descriptor"] or {}
    declared = action_for(descriptor, action)
    if declared is None:
        raise _EntryActionRefused("该页面没有此动作。")
    word = _entry_status_word(descriptor, entry)
    if not action_applies(declared, word):
        # 请求里带的动作不算数：能不能做由这条记录现在是什么状态决定。
        raise _EntryActionRefused("该记录当前状态不可执行此动作。")
    target_word = str(declared.get("to") or "")
    target_status = action_target_status(descriptor, declared)
    if target_status is None:
        raise _EntryActionRefused("该页面没有此动作。")
    reason = (note or "").strip()
    if declared.get("note") and not reason:
        raise _EntryActionRefused("驳回须填写原因：便于查看者了解需修改之处。")
    status_field = next(
        (str(f.get("key")) for f in (descriptor.get("fields") or [])
         if isinstance(f, dict) and f.get("map_to") == "status" and f.get("key")),
        None)
    # 「阻塞」这个状态在库里必须带一句原因（schema 的 check 约束就是这么写的），
    # 而驳回的那句原因正好就是它——同一句话不让人在第二个框里再打一遍。
    # 反过来，从阻塞移到别的状态时把旧原因清掉：留着会让人以为它还在被卡着。
    blocked_reason = reason if target_status == "blocked" else None
    clear_blocked = target_status != "blocked" and entry["status"] == "blocked"
    changed_fields = ["status"] + ([status_field] if status_field else [])
    if status_field:
        conn.execute(
            """UPDATE oams.interface_entries
                  SET status = %s,
                      extra = jsonb_set(COALESCE(extra, '{}'::jsonb),
                                        %s::text[], to_jsonb(%s::text), true),
                      blocked_reason = COALESCE(%s, CASE WHEN %s THEN NULL
                                                         ELSE blocked_reason END)
                WHERE entry_id = %s AND interface_id = %s AND status_entry = 'active'""",
            (target_status, [status_field], target_word, blocked_reason, clear_blocked,
             entry["entry_id"], entry["interface_id"]))
    else:
        conn.execute(
            """UPDATE oams.interface_entries
                  SET status = %s,
                      blocked_reason = COALESCE(%s, CASE WHEN %s THEN NULL
                                                         ELSE blocked_reason END)
                WHERE entry_id = %s AND interface_id = %s AND status_entry = 'active'""",
            (target_status, blocked_reason, clear_blocked, entry["entry_id"], entry["interface_id"]))
    event_type = "interface_entry.transitioned"
    api.audit(conn, principal["member_id"], event_type, "interface_entry",
              entry["entry_id"],
              f"把「{entry['title']}」从「{word}」改成「{target_word}」"
              + (f"｜{reason}" if reason else ""),
              {"from": word, "to": target_word, "action": action,
               "changed_fields": changed_fields},
              metadata={"interface_id": str(entry["interface_id"]),
                        "changed_fields": changed_fields})
    result = {"kind": "transitioned", "action": action, "from_word": word,
              "to_word": target_word, "status": target_status,
              "changed_fields": changed_fields}
    return {"entry_id": str(entry["entry_id"]), "action": action, "from_word": word,
            "to_word": target_word, "status": target_status, "note": reason or None,
            "changed": True, "result": result,
            "audit": {"event_type": event_type, "subject_type": "interface_entry",
                      "subject_id": str(entry["entry_id"])}}


def _return_to(raw: Any, fallback: str) -> str:
    """动作做完回哪：`?next=` 只收本站 `/departments/` 开头的相对地址，别的一律回这一页。

    页面上那颗按钮会带上「我原来停在哪」（子页、页码、搜索词），成功与失败都回原地；
    但回来的地址是请求给的，只接受本站这一段的相对路径——不能拿它当跳板。
    """
    text = str(raw or "").strip()
    if not text.startswith("/departments/"):
        return fallback
    if text.startswith("//") or "://" in text or "\\" in text or any(
            ch in text for ch in ("\n", "\r", "\t")):
        return fallback
    return text


def _with_query(url: str, **values: Any) -> str:
    """在一条相对地址上补上几个参数，其余照旧（子页、页码、搜索词都留着）。"""
    parts = urllib.parse.urlsplit(url)
    query = dict(urllib.parse.parse_qsl(parts.query, keep_blank_values=True))
    query.update({key: str(value) for key, value in values.items()})
    return urllib.parse.urlunsplit(("", "", parts.path, urllib.parse.urlencode(query), ""))


@router.post("/departments/{org_unit_id}/{interface_id}/entries/{entry_id}/transition")
def entry_transition(request: Request, org_unit_id: UUID, interface_id: UUID, entry_id: UUID,
                     csrf: str = Form(...), action: str = Form(...), note: str = Form("")):
    """Move one record to another status with the action the page itself declared.

    This is the layer a leave request needs and a weekly report does not: the
    department says「通过」「驳回」on the record, and the record changes. The page
    declares the moves (`actions`), so the same framework serves 请假 and 报销
    without either one being hard-coded here.

    What this does NOT do: it does not decide who may approve. Anyone who can edit
    this page's entries can press the button, and the audit line names them --
    a separate「审批人」permission would be a different feature with a different
    design (per-position routing), not a hidden default here.
    """
    try:
        principal = _require(request, "workforce.reports", "read")
        _require(request, "workforce.reports", "submit")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/departments", status_code=302)
    except _NotPermitted:
        return _denied(request, "改记录状态需要 workforce.reports/read 与 submit 权限。")
    api.require_app_scope(principal, "entries:write")
    _check_form_token(request, csrf, ENTRY_ACTION_PURPOSE)
    base = f"/departments/{org_unit_id}/{interface_id}"
    # 从记录列表的行上按下来时会带 ?next=（当前地址，含子页/页码/搜索词）：
    # 成功与失败都回原地，不把人甩回列表第一页。
    target = _return_to(request.query_params.get("next"), base)
    with connection() as conn:
        unit = _resolve_department(conn, principal, org_unit_id)
        if unit is None:
            return _denied(request, "不在该部门范围内。")
        page = _page_version(conn, org_unit_id, interface_id)
        if page is None:
            return _denied(request, "该页面不存在或不属于该部门。")
        can_view, can_fill = _page_access(conn, principal, page)
        if not can_view:
            return _denied(request, "不在该部门范围内。")
        if not can_fill:
            return _denied(request, "该页面仅可查看，不可修改记录：归所属部门管理。")
        if page["status"] == "archived":
            return _archived_writer_response(org_unit_id, page, conn)
        descriptor = page["descriptor"]
        entry = conn.execute(
            """SELECT e.entry_id, e.title, e.status, e.extra, e.interface_id
                 FROM oams.interface_entries e
                WHERE e.entry_id = %s AND e.interface_id IN (
                    SELECT v.interface_id FROM oams.interfaces v
                     WHERE v.org_unit_id = %s AND v.slug = %s)""",
            (entry_id, org_unit_id, page["slug"])).fetchone()
        if entry is None:
            return _denied(request, "找不到这条记录。")
        try:
            _apply_entry_action(conn, principal, page, entry, action, note)
        except _EntryActionRefused as refused:
            return RedirectResponse(url=_with_query(target, error=str(refused)),
                                    status_code=303)
    return RedirectResponse(url=_with_query(target, saved="transitioned"), status_code=303)


@router.post("/departments/{org_unit_id}/{interface_id}/entries/{entry_id}/files")
async def entry_attach_file(request: Request, org_unit_id: UUID, interface_id: UUID,
                            entry_id: UUID, csrf: str = Form(...),
                            file: UploadFile = File(...)):
    """人自己把照片/PDF 传上去：请假条、发票、单据。

    和 AI 走 /v1 的那道门落在同一处（同一张表、同一套大小与类型判定），区别只在
    `uploaded_via` 记成 human、身份是浏览器会话而不是连接器的票——所以「谁传的」在审计里
    分得清，不用靠猜。人贴链接那条老路照旧能用：链接是「去哪儿看」，文件是「原件在这」。
    """
    try:
        principal = _require(request, "workforce.reports", "read")
        _require(request, "workforce.reports", "submit")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/departments", status_code=302)
    except _NotPermitted:
        return _denied(request, "挂凭证需要 workforce.reports/read 与 submit 权限。")
    api.require_app_scope(principal, "entries:write")
    _check_form_token(request, csrf, ENTRY_FILE_PURPOSE)
    base = f"/departments/{org_unit_id}/{interface_id}"
    try:
        data = await file.read()
    except Exception:  # noqa: BLE001 - 读上传流出错只可能来自客户端断线
        return RedirectResponse(url=base + "?error=" + urllib.parse.quote(
            "这份文件没读上来，再传一次。"), status_code=303)
    with connection() as conn:
        unit = _resolve_department(conn, principal, org_unit_id)
        if unit is None:
            return _denied(request, "不在该部门范围内。")
        page = _page_version(conn, org_unit_id, interface_id)
        if page is None:
            return _denied(request, "该页面不存在或不属于该部门。")
        can_view, can_fill = _page_access(conn, principal, page)
        if not can_view:
            return _denied(request, "不在该部门范围内。")
        if not can_fill:
            return _denied(request, "该页面仅可查看，不可上传凭证：归所属部门管理。")
        if page["status"] == "archived":
            return _archived_writer_response(org_unit_id, page, conn)
        entry = conn.execute(
            """SELECT e.entry_id, e.title FROM oams.interface_entries e
                WHERE e.entry_id = %s AND e.interface_id IN (
                    SELECT v.interface_id FROM oams.interfaces v
                     WHERE v.org_unit_id = %s AND v.slug = %s)""",
            (entry_id, org_unit_id, page["slug"])).fetchone()
        if entry is None:
            return _denied(request, "找不到这条记录。")
        try:
            stored = evidence_files.save(
                conn, entry_id=entry_id, interface_id=interface_id,
                org_unit_id=page["org_unit_id"], member_id=principal["member_id"],
                filename=file.filename or "", data=data, uploaded_via="human")
        except evidence_files.FileRefused as refused:
            return RedirectResponse(url=base + "?error=" + urllib.parse.quote(str(refused)),
                                    status_code=303)
        api.audit(conn, principal["member_id"], "interface_entry.file_attached", "interface_entry",
                  entry_id,
                  f"给「{entry['title']}」挂了一份凭证「{stored['filename']}」",
                  dict(stored, via="human"))
    return RedirectResponse(url=base + "?saved=evidence", status_code=303)


@router.get("/departments/{org_unit_id}/{interface_id}/entries.json")
def entry_trace(request: Request, org_unit_id: UUID, interface_id: UUID,
               metric_key: str | None = None):
    """Which entries produced a number: the traceability the concept doc asks for.

    A company figure that cannot be opened is a figure nobody trusts. This returns
    the same rows api used to aggregate, so a manager can click a number and read
    the entries behind it -- including the ones that are NOT in it, with the
    reason, because "why is this smaller than what we did" is the real question.
    """
    try:
        principal = _require(request, "workforce.reports", "read")
    except _NotSignedIn:
        return JSONResponse(status_code=401, content={"available": False, "reason": "not signed in"})
    except _NotPermitted:
        return JSONResponse(status_code=403, content={"available": False, "reason": "no permission"})
    with connection() as conn:
        page = _page_version(conn, org_unit_id, interface_id)
        can_view = page is not None and _page_access(conn, principal, page)[0]
        if not can_view:
            return JSONResponse(status_code=403, content={"available": False, "reason": "not in this department"})
        api.require_app_scope(principal, "entries:read:dept")
        # 这条链接挂在部门页上，页上的数字是部门口径（aggregate_entries），
        # 所以条目也必须按部门口径取——否则同一屏会出现「待批 1 条」与点进去
        # 的「0 条」并存，读的人只会判断查询坏了。
        data = api.rollup_entries(conn, interface_id, metric_key, company=False)
    return JSONResponse(content=_jsonable(data))


# ---------------------------------------------------------------------------
# 导出：部门把自己那一页的条目导成 CSV（descriptor capability `export:dept`）
# ---------------------------------------------------------------------------

#: 导出表尾那几列。它们不是 descriptor 的字段，但离开它们这份表就核对不上：
#: 谁在什么时候报的、是人填的还是 AI 代笔、点回系统时是哪一条。
_EXPORT_TAIL_COLUMNS: tuple[tuple[str, str], ...] = (
    ("reported_at", "上报时间"),
    ("submitted_via", "填报方式"),
    ("entry_id", "记录编号"),
)


def _department_by_ref(conn, org: str):
    """按 org_code 或 org_unit_id 认一个部门——导出地址里两种写法都收。

    页面的稳定地址用 `org_code`（`/pages/{org_code}/{slug}`），工作台用 uuid；导出
    是从页面那一屏点下来的，所以两个都得认，免得同一个动作在两种地址下只有一个能跑。
    """
    ref = (org or "").strip()
    if not ref:
        return None
    try:
        wanted = UUID(ref)
    except ValueError:
        wanted = None
    if wanted is not None:
        return conn.execute(
            """SELECT org_unit_id, org_code, name FROM oams.org_units
                WHERE org_unit_id = %s AND status = 'active'""", (wanted,)).fetchone()
    return conn.execute(
        """SELECT org_unit_id, org_code, name FROM oams.org_units
            WHERE org_code = %s AND status = 'active'""", (ref,)).fetchone()


def _page_for_export(conn, org_unit_id, slug):
    """导出读哪一版：在用的那一版优先，没有就取最新的一版；归档版不导。

    与 `/pages/{org_code}/{slug}` 同一个挑法（那一屏是入口，这里是对应的文件），
    两处各写一套的话，同一个链接点「打开」与点「导出」会拿到不同的版本。
    """
    return conn.execute(
        """SELECT interface_id, org_unit_id, slug, name, status, version_no, descriptor
             FROM oams.interfaces
            WHERE org_unit_id = %s AND slug = %s AND status <> 'archived'
            ORDER BY (status = 'active') DESC, version_no DESC
            LIMIT 1""", (org_unit_id, slug)).fetchone()


def _sensitive_export_fields(conn, columns) -> list[str]:
    """这一页导出的列里有没有登记表上的敏感字段；有就点名，整张表拒掉。

    判据读 `oams.sensitive_field_registry`，不读 `SENSITIVE_FIELDS` 那份常量：管理员
    能改 label，也能把某一条的 `requires_explicit_grant` 置 false（这家公司不把绩效
    当敏感）。拿常量判，改过库的公司在导出这一步还会被拦，而拦的理由是出厂的设置。
    """
    registry = sensitive_fields.registry_rows(conn)
    guarded = [(key, str(meta.get("label") or "")) for key, meta in registry.items()
               if meta.get("requires_explicit_grant")]
    hits: list[str] = []
    for key, label in columns:
        probe = {str(key).lower(), label}
        for name, sensitive_label in guarded:
            if probe & {name, sensitive_label} or str(key).lower().startswith(name + "_"):
                if label not in hits:
                    hits.append(label)
                break
    return hits


def _export_cell(value) -> str:
    """一格的值写成文本：时间按本地时区，空就是空（不写「None」）。"""
    if value is None:
        return ""
    if isinstance(value, bool):
        return "是" if value else "否"
    if hasattr(value, "strftime"):
        try:
            return value.astimezone(DISPLAY_TZ).strftime("%Y-%m-%d %H:%M")
        except (ValueError, OSError):
            return value.strftime("%Y-%m-%d %H:%M")
    if isinstance(value, (dict, list)):
        return json.dumps(value, ensure_ascii=False, default=str)
    return str(value)


def _export_line(fields, entry) -> list[str]:
    """一条记录变成一行：列的顺序就是页面上填的顺序，状态用这一页自己的词。"""
    line: list[str] = []
    for field in fields:
        if field.get("map_to") == "status":
            line.append(_entry_status_word({"fields": fields}, entry))
        else:
            line.append(_export_cell(_entry_field_value(entry, field)))
    line.append(_export_cell(entry.get("reported_at")))
    line.append(CHANNEL_LABELS.get(entry.get("submitted_via"),
                                   entry.get("submitted_via") or ""))
    line.append(str(entry.get("entry_id")))
    return line


def _csv_download(filename: str, lines: list[list[str]]) -> PlainTextResponse:
    """一份带附件头的 CSV：UTF-8 BOM（Excel 双击才不乱码）+ 实名与 ASCII 名各一份。"""
    buffer = io.StringIO()
    csv.writer(buffer, lineterminator="\r\n").writerows(lines)
    body = "\ufeff" + buffer.getvalue()
    ascii_name = "oams-export.csv"
    return PlainTextResponse(
        body, media_type="text/csv; charset=utf-8",
        headers={"Content-Disposition":
                 f'attachment; filename="{ascii_name}"; '
                 f"filename*=UTF-8''{urllib.parse.quote(filename)}"})


def _export_refusal(message: str, status_code: int = 403) -> PlainTextResponse:
    """导出的拒绝一律回 403/404 文本，不跳落地页。

    页面那一套 `_denied` 对 GET 是 303 带走：读的人被领去一个能看的地方，比停在
    403 强。导出不是一屏，是一次**下载**——点了导出被悄悄领走，看起来像文件下载完
    了却找不到，比一句「为什么不能导」更糟。
    """
    return PlainTextResponse("导出被拒：" + message + "\n", status_code=status_code)


@router.get("/departments/{org}/pages/{slug}/export")
def department_export(request: Request, org: str, slug: str):
    """把本部门一页的条目导成 CSV（capability `export:dept`）。

    三道门，次序就是下面三句：

    1. **读得着填报条目**（`workforce.reports/read`）——与页面本身同一道门；
    2. **范围**：`readable_org_unit_ids`，与 `/v1/members`、`/v1/audit-events` 是同一个
       判据：公司级读者返回 `None`（不收窄），部门读者只有自己那几个部门。越权一律
       403，**不静默少给行**——静默少给，读的人会拿一份缺行的表当全量，错的是判断；
    3. **授权**：部门管理员（自己部门）或公司级。看得见一页不等于能把整页带走：部门
       里谁都能读自己部门的条目，能一次性导出的是主管。

    敏感字段：登记表上有就不导，**不脱敏成 `***`**。导出的表会离开系统，一列 `***`
    还留着「这里本来有值」的位置，读的人分不清是没填还是被藏了；真要这些数的场景
    （薪资核算）走人事自己的授权，不该从部门页面借道。

    只导在册条目（`status_entry = 'active'`）：撤回的那几条在页面上是灰的，导出去会
    变成一份谁也核对不上的台账。写库只有一条审计（`interface.entries_exported`），
    读这件事不标已读、也不动别的表。
    """
    try:
        principal = _require(request, "workforce.reports", "read")
    except _NotSignedIn:
        return RedirectResponse(
            url="/login?next=/departments/" + urllib.parse.quote(org) + "/pages/"
                + urllib.parse.quote(slug) + "/export", status_code=302)
    except _NotPermitted:
        return _export_refusal("导出要 workforce.reports/read 权限。")
    api.require_app_scope(principal, "entries:read:dept")
    with connection() as conn:
        unit = _department_by_ref(conn, org)
        if unit is None:
            return _export_refusal("部门不存在，或已停用。", status_code=404)
        org_unit_id = unit["org_unit_id"]
        units = readable_org_unit_ids(conn, principal["member_id"], "workforce.reports", "read")
        if units is not None and org_unit_id not in units:
            return _export_refusal("该部门不在授权范围内：仅可导出本部门页面。")
        powers = _review_powers(conn, principal)
        if not (powers["system_admin"] or powers["company"]
                or (powers["department"] and org_unit_id in powers["units"])):
            return _export_refusal("导出须具备部门管理员或公司级权限：可见某一页面，不代表可导出整页。")
        page = _page_for_export(conn, org_unit_id, slug)
        if page is None:
            return _export_refusal("该页面不存在，或尚无可用版本。", status_code=404)
        descriptor = page["descriptor"] or {}
        fields = [field for field in descriptor.get("fields") or []
                  if isinstance(field, dict) and field.get("key")]
        columns = [(str(field["key"]), str(field.get("label") or field["key"]))
                   for field in fields]
        refuse = _sensitive_export_fields(conn, columns)
        if refuse:
            return _export_refusal(
                "这一页有敏感字段（" + "、".join(refuse) + "），不能导出。"
                "这些数据要出去，走人事自己的授权，别从部门页面借道。")
        entries = [row for row in api.page_entries(conn, page["interface_id"])
                   if row.get("status_entry") == "active"]
        header = [label for _key, label in columns] + [label for _key, label in
                                                       _EXPORT_TAIL_COLUMNS]
        lines = [header] + [_export_line(fields, entry) for entry in entries]
        api.audit(conn, principal["member_id"], "interface.entries_exported", "interface",
                  page["interface_id"],
                  f"导出「{page['name']}」的条目 {len(entries)} 行",
                  {"page": page["name"], "slug": slug, "org_code": unit["org_code"],
                   "rows": len(entries), "columns": header})
    filename = f"{page['name']}-{datetime.now(DISPLAY_TZ):%Y%m%d}.csv"
    return _csv_download(filename, lines)


@router.post("/departments/{org_unit_id}/{interface_id}/submit-review")
def department_submit_review(request: Request, org_unit_id: UUID, interface_id: UUID,
                             review_csrf: str = Form(...)):
    """A department declares a page finished and asks the company to look at it."""
    try:
        principal = _require(request, "workforce.reports", "read")
        _require(request, "workforce.reports", "submit")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/departments", status_code=302)
    except _NotPermitted:
        return _denied(request, "提交审核需要 workforce.reports 读写权限。")
    api.require_app_scope(principal, "interfaces:draft")
    _check_form_token(request, review_csrf, "oams:page-form:v1")
    base = f"/departments/{org_unit_id}/{interface_id}"
    with connection() as conn:
        unit = _resolve_department(conn, principal, org_unit_id)
        if unit is None:
            return _denied(request, "不在该部门范围内。")
        prior = _page_version(conn, org_unit_id, interface_id)
        if prior is None:
            return _denied(request, "该页面不存在或不属于该部门。")
        if prior["status"] == "archived":
            return _archived_writer_response(org_unit_id, prior, conn)
        if prior["status"] == "pending":
            return RedirectResponse(url=base + "?error=" + urllib.parse.quote("该页面已提交，正在等待审核"),
                                    status_code=303)
        if prior["status"] == "active":
            return RedirectResponse(url=base + "?error=" + urllib.parse.quote("该页面已启用，无须再次提交"),
                                    status_code=303)
        if not _is_page_author(prior, principal):
            return RedirectResponse(
                url=base + "?error=" + urllib.parse.quote("该页面非本人创建，不可代为提交审核：须由作者提交。"),
                status_code=303)
        conn.execute(
            """UPDATE oams.interfaces
                  SET status = 'pending', review_stage = 'department', review_note = NULL, updated_at = now()
               WHERE interface_id = %s""", (interface_id,))
        app_name = _app_name_for(conn, principal)
        api.audit(conn, principal["member_id"], "interface.review_requested", "interface", interface_id,
                  (f"通过 {app_name} 代表 {principal.get('display_name') or '该成员'} 提交了页面送审，等公司审"
                   if app_name else "提交了页面送审，等待公司审核"),
                  {"from": prior["status"], "to": "pending"})
    return RedirectResponse(url=base + "?saved=review", status_code=303)


@router.post("/departments/{org_unit_id}/{interface_id}/withdraw-review")
def department_withdraw_review(request: Request, org_unit_id: UUID, interface_id: UUID,
                               review_csrf: str = Form(...)):
    """Take back a review request that has not been decided yet.

    Only a page still waiting may be withdrawn: once a reviewer has approved or
    returned it, the decision is on record and reversing it would rewrite history
    instead of correcting a mistake.
    """
    try:
        principal = _require(request, "workforce.reports", "read")
        _require(request, "workforce.reports", "submit")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/departments", status_code=302)
    except _NotPermitted:
        return _denied(request, "撤回审核需要 workforce.reports 读写权限。")
    _check_form_token(request, review_csrf, "oams:page-form:v1")
    base = f"/departments/{org_unit_id}/{interface_id}"
    with connection() as conn:
        unit = _resolve_department(conn, principal, org_unit_id)
        if unit is None:
            return _denied(request, "不在该部门范围内。")
        prior = conn.execute(
            """SELECT * FROM oams.interfaces
               WHERE interface_id = %s AND org_unit_id = %s FOR UPDATE""",
            (interface_id, org_unit_id)).fetchone()
        if prior is None:
            return _denied(request, "该页面不存在或不属于该部门。")
        if prior["status"] == "archived":
            return _archived_writer_response(org_unit_id, prior, conn)
        if prior["status"] != "pending":
            return RedirectResponse(
                url=base + "?error=" + urllib.parse.quote("只有正在等审核的页面可以撤回"), status_code=303)
        if prior["reviewed_at"] is not None:
            return RedirectResponse(
                url=base + "?error=" + urllib.parse.quote("审核已给出意见，不能撤回；请按意见修改后再提交"),
                status_code=303)
        conn.execute(
            """UPDATE oams.interfaces SET status = 'draft', review_stage = 'department', updated_at = now()
               WHERE interface_id = %s""", (interface_id,))
        api.audit(conn, principal["member_id"], "interface.review_withdrawn", "interface", interface_id,
                  "撤回了送审，页面回到草稿", {"from": "pending", "to": "draft"})
    return RedirectResponse(url=base + "?saved=withdrawn", status_code=303)

def _review_bundle(conn, row):
    """The diff a reviewer reads: this version against the one it was written on.

    based_on is what the department started from, so it is the honest reference
    even if someone else's version went live in the meantime. Falling back to
    "whatever is live now" keeps old rows readable; a page with neither is a
    first version, and review_rules says so instead of pretending nothing changed.
    """
    reference = None
    if row.get("based_on"):
        reference = conn.execute(
            "SELECT descriptor, version_no FROM oams.interfaces WHERE interface_id = %s",
            (row["based_on"],)).fetchone()
    if reference is None:
        reference = conn.execute(
            """SELECT descriptor, version_no FROM oams.interfaces
               WHERE org_unit_id = %s AND slug = %s AND status = 'active'""",
            (row["org_unit_id"], row["slug"])).fetchone()
    old_descriptor = reference["descriptor"] if reference is not None else None
    bundle = review_rules.review_bundle(old_descriptor, row.get("descriptor"))
    bundle["reference_version"] = reference["version_no"] if reference is not None else None
    return bundle



#: What a member may sign off, and where -- resolved once, read everywhere.
def _review_powers(conn, principal: dict[str, Any]) -> dict[str, Any]:
    """Who this click may sign for -- resolved once, read everywhere.

    三种人，三条规矩（2026-11-04 老大定的模型）：

    * **系统管理员**（`workforce.grants/manage`）不受审核限制：任何部门、任何
      阶段，包括自己建的、自己提交的页。他点不动自己那一页，是把「作者回避」
      当成了审核规矩，而那是旧模型。
    * **部门管理员**（`workforce.interfaces/review`）只签自己所在部门的页，但
      **可以签自己提交的**：现实里主管就是那个签字人。
    * **普通人**没有审核权。

    审核是**人**的动作：一张接入方的票（`connected-app:`）只有在人被允许时勾了
    `interfaces:review`、并且这个人自己本来就有审核权时才放行——应用永远不能比
    它代表的那个人签得更多。
    """
    member_id = principal["member_id"]
    app_id = api.app_id_of(principal)
    app_review = False
    if app_id is not None:
        authorization = api.live_app_authorization(principal)
        app_review = authorization is not None and "interfaces:review" in (
            authorization["scopes"] or ())
    return {
        "member_id": member_id,
        "system_admin": has_company_scope(conn, member_id),
        "department": has_permission(conn, member_id, "workforce.interfaces", "review"),
        "company": has_permission(conn, member_id, "workforce.interfaces", "review_company"),
        "units": accessible_org_unit_ids(conn, member_id),
        # 「管得到」与「坐在这」是两件事：前者含被授权代管的部门，后者只看岗位任职。
        # 归属（department / company_proxy）只认后者——公司级账号替一个没有 eigene
        # 主管的部门按下去了，记录里必须写「代签」，不能写成那个部门自己签的。
        "seat_units": active_org_unit_ids(conn, member_id),
        "app_id": app_id,
        "app_review": app_review,
    }


def _review_refusal(powers: dict[str, Any], page: Any) -> str | None:
    """Why this member may not decide this page, or None when they may.

    The queue asks it to draw buttons and both POST routes ask it before
    writing: one rule, so a page can never show "approve" and then refuse the
    click.

    2026-11-04 换了模型：拒签的理由不再是「作者回避」——部门主管签自己部门的
    页、系统管理员签任何页。现在唯一被挡的是**接入方替人签**：它得既能签这个
    范围（允许时勾了「替你签页面审核」），它代表的那个人又真的够权限。
    """
    if page["status"] != "pending":
        return "该页面不在待审核状态"
    if powers["app_id"] is not None:
        if not powers["app_review"]:
            return ("接入方不可代为审核：仅成员本人可操作，当前应用未获授权"
                    "「代为签署页面审核」")
        if not (powers["system_admin"] or powers["department"] or powers["company"]):
            return "接入方不可代为审核：本人无审核权限"
    if powers["system_admin"]:
        return None
    if page["review_stage"] == "company":
        return None if powers["company"] else "公司终审需要 workforce.interfaces/review_company 权限"
    if powers["department"] and page["org_unit_id"] in powers["units"]:
        return None
    if powers["department"]:
        return "该页面不在所属部门范围内"
    return "初审需要 workforce.interfaces/review 权限"


def _cross_department(conn, page: Any) -> bool:
    """Whether this version was written on top of another department's page.

    The descriptor does not carry the owner of the version it started from, so the
    honest answer comes from the row `based_on` points at; a page with no
    reference is its own department's work and no escalation on that account.
    """
    if not page["based_on"]:
        return False
    reference = conn.execute(
        "SELECT org_unit_id FROM oams.interfaces WHERE interface_id = %s",
        (page["based_on"],)).fetchone()
    return reference is not None and reference["org_unit_id"] != page["org_unit_id"]


def _acting_stage(powers: dict[str, Any], page: Any) -> str:
    """Which signature this click actually is -- written into the audit record.

    `department` and `company` are the two normal ones. `company_proxy` is the
    system administrator taking a department's first level without sitting in
    that department: the record has to say so, because that department never
    signed the version and a later reader must not be told otherwise.
    """
    if page["review_stage"] == "company":
        return "company"
    if powers["department"] and page["org_unit_id"] in powers["seat_units"]:
        return "department"
    return "company_proxy"



def _basis_pages(conn, member_id, org_unit_id: UUID) -> list[Any]:
    """Other departments' live pages this person may start a new page from.

    Three ways a page qualifies, and only these three: it is a public template,
    it belongs to a department this person can already enter, or its owner gave
    this person's department the **参考** right (`can_base`). A picker that lists
    pages it would then refuse invites people to click a dead option, and a list
    that names hidden pages leaks exactly the fact a 404 is there to withhold.

    The 参考 right is checked per page through `security.can_base_interface` rather
    than in SQL: that function owns the ancestor-chain rule, and repeating it here
    is how the two answers drift apart.
    """
    mine = list(active_org_unit_ids(conn, member_id))
    rows = conn.execute(
        """SELECT i.interface_id, i.slug, i.name, i.visibility, i.org_unit_id,
                  o.name AS org_name
             FROM oams.interfaces i JOIN oams.org_units o USING (org_unit_id)
            WHERE i.status = 'active' AND i.org_unit_id <> %s
            ORDER BY o.name, i.name""", (org_unit_id,)).fetchall()
    return [row for row in rows
            if row["visibility"] == "public"
            or row["org_unit_id"] in mine
            or security.can_base_interface(conn, member_id, row["org_unit_id"], row["slug"])]


def _employee_code_of(conn, principal: dict[str, Any]) -> str | None:
    """The employee code behind whoever is clicking.

    A browser or bearer session carries the member id but not the code, and the
    signature has to name somebody the record can be read against later -- so the
    code is looked up in the roster instead of being guessed from the id.
    """
    code = principal.get("employee_code")
    if isinstance(code, str) and code:
        return code
    row = conn.execute(
        "SELECT employee_code FROM oams.workforce_members WHERE member_id = %s",
        (principal["member_id"],)).fetchone()
    return row["employee_code"] if row else None


def _member_id_for_code(conn, employee_code: str) -> UUID | None:
    """The member behind an employee code, or None when nobody answers to it."""
    row = conn.execute(
        """SELECT member_id FROM oams.workforce_members
            WHERE employee_code = %s AND employment_status = 'active'""",
        (employee_code,)).fetchone()
    return row["member_id"] if row else None


def _active_employee_codes(conn) -> set[str]:
    """Every employee code that currently works here.

    The approval gate needs this to tell a real signature from a name the author
    typed: `recorded_approval_gaps` compares `reviewed_by` against this list, so
    a hand-written stamp naming nobody (or naming somebody who left) is refused
    at the same door that refuses a missing stamp.
    """
    rows = conn.execute(
        """SELECT employee_code FROM oams.workforce_members
            WHERE employment_status = 'active' AND employee_code IS NOT NULL""").fetchall()
    return {row["employee_code"] for row in rows if row["employee_code"]}


def _activate_page(conn, principal: dict[str, Any], page: Any, note: str,
                   acting: str = "department") -> str | None:
    """Make an approved page the live screen for its department slug.

    Returns None when the page went live, or a sentence explaining why the
    approval could not be written into it. That second case is not expected to
    happen; it is here because publishing a page whose own descriptor denies it
    was approved is precisely the lie this round exists to remove, and refusing
    is cheaper than explaining later.
    """
    # Which level this signature belongs to, spelled out instead of inferred from
    # `acting` later: a stand-in still signs the *department's* half, and a reader
    # of the log must not have to know the vocabulary to see that.
    signed_level = "company" if acting == "company" else "department"
    # The signature is written here, not read from the document. An author can
    # type "approved" into their own JSON; until this line existed nothing in
    # the system could tell that apart from a real sign-off, which is what made
    # "declare a public page" impossible to do honestly.
    signer = _employee_code_of(conn, principal)
    if not signer:
        return "该账号无工号，无法签署：批准须写入页面描述，且仅认可在职成员工号"
    stamped = review_rules.stamp_approval(
        page["descriptor"] or {},
        reviewed_by=signer,
        stage=signed_level,
        version_no=page["version_no"],
    )
    gaps = recorded_approval_gaps(stamped, known_employee_codes=_active_employee_codes(conn))
    if gaps:
        return "批准没能写进页面描述，页面没有上线：" + "；".join(gaps[:3])
    # Approving replaces whatever was live for this slug: a department must never
    # end up with two pages claiming to be the current one.
    conn.execute(
        """UPDATE oams.interfaces SET status = 'archived', updated_at = now()
           WHERE org_unit_id = %s AND slug = %s AND status = 'active'""",
        (page["org_unit_id"], page["slug"]))
    # The audience the department asked for only takes effect now: a public
    # template has to be signed off, so the row keeps 'department' while the page
    # waits and the approval is what promotes it.
    requested_visibility = review_rules.visibility_of(page["descriptor"] or {})
    # The row records the level that actually signed, not the level a reviewer
    # happens to be sitting at: a department approval that goes straight live must
    # not read as if the company had signed it, and the row, the stamp inside the
    # descriptor and the audit entry have to tell the same story.
    conn.execute(
        """UPDATE oams.interfaces
              SET status = 'active', review_stage = %s,
                  reviewed_by = %s, reviewed_at = now(),
                  review_note = %s, visibility = COALESCE(%s, visibility),
                  descriptor = %s, updated_at = now()
            WHERE interface_id = %s""",
        (signed_level, principal["member_id"], note.strip() or None,
         requested_visibility if requested_visibility in ("department", "public") else None,
         Jsonb(stamped), page["interface_id"]))
    # The approval records what was actually reviewed, so "why did the number move
    # on the 12th" can be answered from the audit log alone.
    bundle = _review_bundle(conn, page)
    summary = bundle["summary"]["headline"] if bundle else ""
    api.audit(conn, principal["member_id"], "interface.approved", "interface", page["interface_id"],
              (note.strip() or "审核通过") + (f"｜{summary}" if summary else ""),
              {"to": "active", "version_no": page["version_no"], "stage": signed_level,
               "acting": acting, "changes": bundle["summary"]["total"] if bundle else 0})
    return None


@router.get("/reviews", response_class=HTMLResponse)
def review_queue(request: Request, saved: str | None = None, error: str | None = None):
    """「页面管理 · 待审核」：左侧栏三条里的第一条，也是这一节的落地屏。

    三条是**三个页面**，不是一页里的三个锚点——左侧栏是二级菜单，菜单项得是真页面。
    以前三条都是 `/reviews` 加锚点，而「待审核」那条正好就是页面本身，于是另外两条
    读起来像被塞进了它里面（用户原话：「为什么最近决定和各部门页面会在待审核里」）。
    """
    return _review_view(request, "pending", saved=saved, error=error)


@router.get("/reviews/settings", response_class=HTMLResponse)
def review_page_settings(request: Request, saved: str | None = None):
    """「页面管理 · 页面设置」：这个人管得到的每一页，连它现在谁能查看、谁能编辑。

    以前叫「各部门页面」——那说的是「有哪些页」，可这一屏真正要管的是**每页的设置**
    （谁能查看、谁能编辑，在这页上的权限弹窗里改），所以名字跟着用途走。
    """
    return _review_view(request, "settings", saved=saved)


@router.get("/reviews/decided", response_class=HTMLResponse)
def review_decided(request: Request):
    """「页面管理 · 最近决定」：谁在什么时候签了什么、按哪个理由退回。"""
    return _review_view(request, "decided")


#: 页面权限表单的令牌范围：与审核、填表的分开，三种令牌互不通用。
PAGE_ACCESS_PURPOSE = "oams:page-access-form:v1"


def _page_by_address(conn, org_code: str, slug: str):
    """一页的「现在该管的那一版」。

    地址是 (org_code, slug)，版本行只是外壳：权限挂在 (owner_org_unit_id, slug) 上，
    所以改标题、重发一版都不会把授权清零。挑选规则与 `/pages/{org_code}/{slug}` 同一条。
    """
    return conn.execute(
        """SELECT i.interface_id, i.org_unit_id, i.slug, i.name, i.status, i.version_no,
                  o.org_code, o.name AS org_name
             FROM oams.interfaces i
             JOIN oams.org_units o ON o.org_unit_id = i.org_unit_id
            WHERE o.org_code = %s AND i.slug = %s AND i.status <> 'archived'
            ORDER BY (i.status = 'active') DESC, i.version_no DESC
            LIMIT 1""",
        (org_code, slug)).fetchone()


def _company_root(conn):
    """公司根节点：它就是界面上的「全公司」。"""
    return conn.execute(
        """SELECT org_unit_id, name FROM oams.org_units
           WHERE unit_type = 'company' AND status = 'active'
           ORDER BY created_at LIMIT 1""").fetchone()


@router.get("/reviews/settings/{org_code}/{slug}/access", response_class=HTMLResponse)
def page_access_dialog(request: Request, org_code: str, slug: str,
                       error: str | None = None):
    """页面设置的权限弹窗：这一页现在谁能查看、谁能编辑，能改成什么。

    只读与可写由 `_access_editor` 判（系统管理员 / 该部门的部门管理员），灰态由
    `security.grantable_org_unit_ids` 给：**前端灰只是提示，保存时服务端再按人复核**。
    """
    principal = _member(request)
    if principal is None:
        return RedirectResponse(url="/login?next=" + request.url.path, status_code=302)
    with connection() as conn:
        powers = _review_powers(conn, principal)
        page = _page_by_address(conn, org_code, slug)
        if page is None:
            return _denied(request, "没有这一页，或者它还没有可管理的版本。")
        can_edit, why = _access_editor(powers, page["org_unit_id"])
        if not can_edit:
            return _denied(request, why)
        audience = security.interface_audience(conn, page["org_unit_id"], slug)
        granted = {row["org_unit_id"]: row for row in audience}
        grantable = security.grantable_org_unit_ids(conn, principal["member_id"])
        root = _company_root(conn)
        units = conn.execute(
            """SELECT org_unit_id, org_code, name, unit_type FROM oams.org_units
               WHERE status = 'active'
               ORDER BY (unit_type = 'company') DESC, org_code""").fetchall()
    choices = []
    for unit in units:
        is_owner = unit["org_unit_id"] == page["org_unit_id"]
        row = granted.get(unit["org_unit_id"])
        allowed = is_owner or grantable is None or unit["org_unit_id"] in grantable
        choices.append({
            "org_unit_id": unit["org_unit_id"], "org_code": unit["org_code"],
            "name": unit["name"], "unit_type": unit["unit_type"],
            "is_owner": is_owner, "is_company": root is not None and unit["org_unit_id"] == root["org_unit_id"],
            "can_read": is_owner or bool(row and row["can_read"]),
            "can_write": is_owner or bool(row and row["can_write"]),
            "can_base": is_owner or bool(row and row.get("can_base")),
            "allowed": allowed,
            "closed_reason": (None if allowed else
                              ("只有系统管理员能把页面开给全公司" if root is not None
                               and unit["org_unit_id"] == root["org_unit_id"]
                               else f"「{unit['name']}」不在管理范围内")),
        })
        choices[-1]["summary"] = _access_summary(choices[-1])
    return TEMPLATES.TemplateResponse(request, "access_dialog.html", {
        "page": page, "choices": choices, "audience": audience,
        "audience_text": _audience_text(audience),
        "error": error, "csrf": _form_token(request, PAGE_ACCESS_PURPOSE),
        "company_root": root,
    })


@router.post("/reviews/settings/{org_code}/{slug}/access")
async def page_access_save(request: Request, org_code: str, slug: str, csrf: str = Form(...)):
    """保存这一页的可见范围：本部门永远是能看能填，其余按勾选。

    服务端按**这个人**复核一遍（`grantable_org_unit_ids`）——前端灰只是提示，
    不是权限；出现越界的部门就整笔拒绝，不落库、不留半截。
    """
    principal = _member(request)
    if principal is None:
        return RedirectResponse(url="/login?next=" + request.url.path, status_code=302)
    _check_form_token(request, csrf, PAGE_ACCESS_PURPOSE)
    form = await request.form()
    read_ids = {str(value) for value in form.getlist("read")}
    write_ids = {str(value) for value in form.getlist("write")}
    base_ids = {str(value) for value in form.getlist("base")}
    with connection() as conn:
        powers = _review_powers(conn, principal)
        page = _page_by_address(conn, org_code, slug)
        if page is None:
            return _denied(request, "没有这一页，或者它还没有可管理的版本。")
        can_edit, why = _access_editor(powers, page["org_unit_id"])
        if not can_edit:
            return _denied(request, why)
        grantable = security.grantable_org_unit_ids(conn, principal["member_id"])
        owner_id = page["org_unit_id"]
        wanted: list[dict[str, Any]] = []
        for raw in sorted(write_ids | read_ids | base_ids):
            try:
                unit_id = UUID(raw)
            except ValueError:
                continue
            if unit_id == owner_id:
                continue  # 本部门不写表：它永远能看能改能参考
            # 能编辑必然能查看（表上有 CHECK）；「能参考」不蕴含能查看——参考的是
            # 页面定义，不是条目内容，两件事分开勾。
            wanted.append({"org_unit_id": unit_id,
                           "can_read": raw in read_ids or raw in write_ids,
                           "can_write": raw in write_ids,
                           "can_base": raw in base_ids})
        if wanted:
            known = conn.execute(
                """SELECT org_unit_id, name FROM oams.org_units
                   WHERE status = 'active' AND org_unit_id = ANY(%s)""",
                ([row["org_unit_id"] for row in wanted],)).fetchall()
            names = {row["org_unit_id"]: row["name"] for row in known}
            missing = [row["org_unit_id"] for row in wanted if row["org_unit_id"] not in names]
            if missing:
                return RedirectResponse(
                    url=f"/reviews/settings/{org_code}/{slug}/access?error="
                        + urllib.parse.quote("这些部门不在用，不能授权"),
                    status_code=303)
            if grantable is not None:
                over = [names[row["org_unit_id"]] for row in wanted
                        if row["org_unit_id"] not in grantable]
                if over:
                    return RedirectResponse(
                        url=f"/reviews/settings/{org_code}/{slug}/access?error="
                            + urllib.parse.quote("以下部门不在管理范围内：" + "、".join(over)),
                        status_code=303)
        before = security.interface_audience(conn, owner_id, slug)
        if grantable is not None:
            # 管不到的部门：它本来就有权限的话原样留着。看不见不等于可以撤掉——
            # 否则一个部门管理员保存一次，就把系统管理员给别人的授权悄悄删了。
            keep = [{"org_unit_id": row["org_unit_id"], "can_read": row["can_read"],
                     "can_write": row["can_write"], "can_base": bool(row.get("can_base"))}
                    for row in before if row["org_unit_id"] not in grantable]
            wanted.extend(keep)
        security.set_interface_audience(conn, owner_id, slug, wanted,
                                        granted_by=principal["member_id"])
        after = security.interface_audience(conn, owner_id, slug)
        api.audit(conn, principal["member_id"], "interface.access_changed", "interface",
                  page["interface_id"],
                  f"改了「{page['name']}」的可见范围：现在{_audience_text(after)}",
                  after={"audience": _audience_payload(after)},
                  before={"audience": _audience_payload(before)},
                  metadata={"owner_org_unit_id": str(owner_id), "slug": slug,
                            "org_code": page["org_code"],
                            "audience": _audience_payload(after)})
    return RedirectResponse(url="/reviews/settings?saved="
                            + urllib.parse.quote(f"「{page['name']}」的权限已保存"),
                            status_code=303)


def _review_view(request: Request, view: str, saved: str | None = None,
                 error: str | None = None):
    """Two queues, because two people sign: the department first, the platform last.

    A reviewer sees what they can decide -- a department lead the first-level
    pages of their own departments, the platform what the departments passed up --
    plus, for the platform, a read-only list of everything still pending, so
    "why is this page not live yet" has an answer without anyone guessing.

    `view` 只决定模板画哪一段；三段数据一次取齐（各自都是一页的量级），
    菜单之间切换不用维护三套查询。
    """
    principal = _member(request)
    if principal is None:
        return RedirectResponse(url="/login?next=" + request.url.path, status_code=302)
    with connection() as conn:
        powers = _review_powers(conn, principal)
        if not (powers["department"] or powers["company"]):
            return _denied(request, "审核部门页面需要 workforce.interfaces/review 或 review_company 权限。")
        awaiting = conn.execute(
            """SELECT i.interface_id, i.name, i.slug, i.version_no, i.visibility, i.schema_version,
                      i.descriptor, i.based_on, i.status, i.review_stage, i.updated_by,
                      o.name AS org_name, o.org_unit_id, p.title AS position_title,
                      m.display_name AS author, i.updated_at
               FROM oams.interfaces i
               JOIN oams.org_units o USING (org_unit_id)
               LEFT JOIN oams.positions p ON p.position_id = i.position_id
               LEFT JOIN oams.workforce_members m ON m.member_id = i.updated_by
               WHERE i.status = 'pending'
               ORDER BY (i.review_stage = 'company') DESC, i.updated_at""").fetchall()
        decided = conn.execute(
            """SELECT i.interface_id, i.name, i.status, i.review_note, i.review_code, o.name AS org_name,
                      m.display_name AS reviewer, i.reviewed_at
               FROM oams.interfaces i
               JOIN oams.org_units o USING (org_unit_id)
               LEFT JOIN oams.workforce_members m ON m.member_id = i.reviewed_by
               WHERE i.reviewed_at IS NOT NULL
               ORDER BY i.reviewed_at DESC LIMIT 10""").fetchall()
        # 页面设置这一屏：这个人能管到的每一页，连它现在谁能看、谁能填。
        # 谁能看/谁能填是**页面自己的属性**（`oams.interface_access`），跟 `visibility`
        # 那个「公共模板」不是一回事——后者只表示别的部门能拿它当底子另建一版。
        catalog = conn.execute(
            """SELECT i.interface_id, i.org_unit_id, i.slug, i.name, i.status, i.version_no, i.visibility,
                      o.name AS org_name, o.org_code,
                      (SELECT count(*) FROM oams.interface_entries e
                        WHERE e.interface_id = i.interface_id AND e.status_entry = 'active') AS entry_count
               FROM oams.interfaces i
               JOIN oams.org_units o USING (org_unit_id)
               WHERE i.status IN ('active', 'pending')
                 AND (%s OR i.org_unit_id = ANY(%s))
               ORDER BY o.name, i.name""",
            (powers["system_admin"], list(powers["units"]))).fetchall()
        # 每页现在谁能看、谁能填（`oams.interface_access` 那几行），外加「这个人能不能改」。
        # 一次取齐：清单是一页的量级，别让模板为每行再要一次数据。
        catalog = [dict(
            row,
            audience=security.interface_audience(conn, row["org_unit_id"], row["slug"]),
        ) for row in catalog]
        for row in catalog:
            row["audience_text"] = _audience_text(row["audience"])
            row["fill_text"] = _fill_text(row["audience"])
            row["base_text"] = _base_text(row["audience"])
            row["can_edit_access"], row["access_why"] = _access_editor(powers, row["org_unit_id"])
    mine = [row for row in awaiting if _review_refusal(powers, row) is None]
    others = [row for row in awaiting if powers["company"] and _review_refusal(powers, row) is not None]
    # Every pending page is read as a diff against the version it was written
    # against, not as a whole page: that is the only part a human still has to
    # think about, and the part where a quiet re-mapping would otherwise slip by.
    with connection() as conn:
        review_cards = [dict(row, bundle=_review_bundle(conn, row),
                             acting=_acting_stage(powers, row),
                             # 签之前先试着画一遍：画不出来的页不该走到审核人手里
                             draw_health=_draw_health(row["descriptor"]))
                        for row in mine]
    # The decision list reads a code, not prose: "what do departments keep getting
    # wrong" has to be answerable by counting, not by re-reading old notes.
    decided_cards = [dict(row, code_label=review_rules.rejection_label(row["review_code"]))
                     for row in decided]
    return TEMPLATES.TemplateResponse(request, "reviews.html", {
        "view": view,
        "pending": review_cards, "others": others, "decided": decided_cards,
        "catalog": catalog, "member": principal,
        "powers": powers, "saved": saved, "error": error, "reasons": review_rules.REJECTION_CHOICES,
        "csrf": _form_token(request, "oams:review-form:v1")})


#: Statuses a reviewer may look at a drawn version in: the one being decided, and
#: the one already live (looking back at what was signed off).
PREVIEW_STATUSES = ("pending", "active")


def _preview_refusal(powers: dict[str, Any], page: Any) -> str | None:
    """Why this member may not open the preview of this version, or None.

    Same predicate as `approve` -- one rule, so a card can never offer a preview
    the server then refuses. Only the first branch is widened: `_review_refusal`
    requires `status = 'pending'`, while a version that already went live is a
    page the same people are still entitled to look at. Everything else (who may
    sign which department and stage, and whether an app is allowed to sign for
    somebody) is asked unchanged, by handing the same row back as pending.
    """
    if page["status"] not in PREVIEW_STATUSES:
        return "该页面当前既不在待审核、也未上线，无可预览版本"
    if page["status"] == "pending":
        return _review_refusal(powers, page)
    probe = dict(page)
    probe["status"] = "pending"
    return _review_refusal(powers, probe)


def _preview_reason(exc: Exception) -> str:
    """One sentence a reviewer can act on, without quoting the traceback.

    A descriptor that calls a module nobody registers any more (the platform
    indicators and their modules went away with the product hub) is a fact about
    *that version*, not a server failure. The exception text never reaches the
    page whole: only the module name it names is quoted, the rest goes to the log.
    """
    text = str(exc)
    marker = "未注册的模块类型 '"
    at = text.find(marker)
    module = text[at + len(marker):].split("'", 1)[0] if at != -1 else ""
    if module:
        return f"{module} 已下线"
    if isinstance(exc, RenderError):
        return "描述符里有渲染器不认识的写法"
    return f"渲染时抛了 {type(exc).__name__}，细节在服务端日志里"


def _preview_degraded(exc: Exception) -> str:
    """What the card shows when this version cannot be drawn at all."""
    return (
        '<div class="preview-degraded" data-degraded="1" role="status">'
        '<p class="caption">预览不可用</p>'
        f'<p class="sub">这一版渲不出来：{html_text.escape(_preview_reason(exc))}。'
        '先按差异表审，或让作者改完重发。</p>'
        '</div>')


def _draw_health(descriptor: Any) -> dict[str, Any]:
    """Can this version be drawn at all? Asked before the reviewer signs.

    Rendering is the only honest probe: this is the same call the preview route
    makes (`render_preview`, sample values, no department data). A page used to
    pass validation, pass review, and then answer 500 the first time somebody
    opened it -- the reviewer had signed a definition nobody had ever drawn.
    """
    try:
        render_preview(descriptor or {})
    except Exception as exc:  # noqa: BLE001 - any failure means "cannot draw"
        _RENDER_LOG.warning("draw health: page would not render: %s", exc)
        return {"ok": False, "reason": _preview_reason(exc)}
    return {"ok": True, "reason": ""}


def _preview_problem(request: Request, message: str, *, status_code: int):
    """Refusals from the preview route keep their own status and their own shape.

    The route is an htmx fragment target, not a page anybody navigates to: a
    redirect here would swap the landing page into the review card, and a 200
    with an empty body would look like a version that draws nothing. So the
    status says what happened (403 not allowed, 404 no such page, 500 will not
    render) and the body says why -- as a one-block fragment when htmx asked
    (it would otherwise paste a whole page inside the card), as a normal page
    when a person opened the URL.
    """
    if request.headers.get("HX-Request"):
        return HTMLResponse(
            f'<div class="flash error" role="alert">{html_text.escape(message)}</div>',
            status_code=status_code)
    return TEMPLATES.TemplateResponse(request, "denied.html",
                                      {"message": message, "member": _member(request)},
                                      status_code=status_code)


@router.get("/reviews/{interface_id}/preview", response_class=HTMLResponse)
def review_preview(request: Request, interface_id: UUID):
    """Draw one version the way it will look live -- from its descriptor alone.

    The reviewer signs off "can this definition go live", so what is drawn is the
    definition: `render_preview(sample=True)` takes every value from
    `_sample_values()` / `_sample_aggregates()` (status word, `example`, a neutral
    128 for the page's own emit metrics) and **no department's real entries**. This
    route therefore never reads `interface_entries`, never calls
    `build_department_aggregates`, and passes neither `values` nor `aggregates`:
    that is exactly what separates it from `/interfaces/{id}`, which is the
    "fill in real data" screen and needs `reports/read + submit` plus a live page.
    """
    principal = _member(request)
    if principal is None:
        return RedirectResponse(url="/login?next=/reviews", status_code=302)
    with connection() as conn:
        powers = _review_powers(conn, principal)
        page = conn.execute(
            """SELECT i.interface_id, i.name, i.slug, i.status, i.version_no, i.schema_version,
                      i.descriptor, i.org_unit_id, i.review_stage, i.updated_by, i.based_on,
                      o.name AS org_name
               FROM oams.interfaces i
               JOIN oams.org_units o USING (org_unit_id)
               WHERE i.interface_id = %s""", (interface_id,)).fetchone()
    if page is None:
        return _preview_problem(request, "页面不存在。", status_code=404)
    refusal = _preview_refusal(powers, page)
    if refusal is not None:
        return _preview_problem(request, refusal + "。", status_code=403)
    try:
        # descriptor only: no connection is open here on purpose.
        html = render_preview(page["descriptor"] or {}, request=request)
    except RenderError as exc:
        # A version that cannot be drawn is the descriptor's problem, not the
        # route's: the reviewer gets a sentence she can act on, and the details
        # go to the log rather than into a 500 the card cannot render. A real
        # 500 stays for the failures that mean the route itself is broken.
        _RENDER_LOG.warning(
            "preview degraded: interface=%s slug=%s schema=%s org=%s error=%s",
            page.get("interface_id"), page.get("slug"), page.get("schema_version"),
            page.get("org_name"), exc)
        return HTMLResponse(_preview_degraded(exc), status_code=200)
    response = HTMLResponse(html)
    # A version changes while it waits in the queue; a cached preview would show
    # the reviewer the previous drawing.
    response.headers["Cache-Control"] = "no-store"
    return response


def _approve_page(conn, principal: dict[str, Any], page: Any, note: str,
                  acting: str) -> tuple[str | None, str | None]:
    """这一票盖下去之后发生的事：返回（跳回列表的 saved 值，失败原因）。

    部门那一级，只给自己用的页当场上线；向外/进公司汇总的页只是换了级别，等平台再签。
    表单与 `/v1` 那条 JSON 出口共用这一个函数——同一颗按钮、同一套后果。
    """
    if page["review_stage"] == "company":
        return "approved", _activate_page(conn, principal, page, note, acting=acting)
    escalate = review_rules.needs_company_review(
        page["descriptor"] or {}, cross_department=_cross_department(conn, page))
    if not escalate:
        return "approved", _activate_page(conn, principal, page, note, acting=acting)
    conn.execute(
        """UPDATE oams.interfaces SET review_stage = 'company', updated_at = now()
           WHERE interface_id = %s""", (page["interface_id"],))
    api.audit(conn, principal["member_id"], "interface.review_stage_passed", "interface",
              page["interface_id"],
              note.strip() or "部门一审通过，转公司审",
              {"from": "department", "to": "company", "version_no": page["version_no"],
               "stage": "department", "acting": acting})
    return "passed", None


def _reject_page(conn, principal: dict[str, Any], page: Any, note: str,
                 code: str | None, acting: str) -> None:
    """退回一版：页子回到草稿，并从第一级重新开始。"""
    conn.execute(
        """UPDATE oams.interfaces
              SET status = 'draft', review_stage = 'department',
                  reviewed_by = %s, reviewed_at = now(),
                  review_note = %s, review_code = %s, updated_at = now()
            WHERE interface_id = %s""",
        (principal["member_id"], note.strip(), code, page["interface_id"]))
    api.audit(conn, principal["member_id"], "interface.rejected", "interface",
              page["interface_id"], note.strip(),
              {"to": "draft", "review_code": code,
               "from_stage": page["review_stage"], "acting": acting})


@router.post("/reviews/{interface_id}/approve")
def review_approve(request: Request, interface_id: UUID, csrf: str = Form(...),
                   note: str = Form(default="")):
    """Sign a page off -- at the department, or at the company, as the page asks.

    A department's yes on a page that only it uses is the whole decision and the
    page goes live. A page that leaves the department -- public, claiming a
    company figure, or written on another department's page -- keeps waiting
    after that yes, now at the company stage: the department passed it, the
    platform still has to agree.

    The first-level pass records no `reviewed_by`/`reviewed_at`: those two mean "a
    decision was given and the department has to act on it", and nothing was
    refused, so the page stays withdrawable and its note stays empty.
    """
    principal = _member(request)
    if principal is None:
        return RedirectResponse(url="/login?next=/reviews", status_code=302)
    _check_form_token(request, csrf, "oams:review-form:v1")
    with connection() as conn:
        powers = _review_powers(conn, principal)
        page = conn.execute(
            """SELECT i.interface_id, i.org_unit_id, i.slug, i.status, i.version_no, i.descriptor,
                      i.based_on, i.review_stage, i.updated_by
               FROM oams.interfaces i WHERE i.interface_id = %s FOR UPDATE""",
            (interface_id,)).fetchone()
        if page is None:
            return RedirectResponse(url="/reviews?error=" + urllib.parse.quote("页面不存在"), status_code=303)
        refusal = _review_refusal(powers, page)
        if refusal is not None:
            return RedirectResponse(url="/reviews?error=" + urllib.parse.quote(refusal), status_code=303)
        acting = _acting_stage(powers, page)
        saved, failed = _approve_page(conn, principal, page, note, acting)
        if failed:
            return RedirectResponse(url="/reviews?error=" + urllib.parse.quote(failed), status_code=303)
    return RedirectResponse(url=f"/reviews?saved={saved}", status_code=303)


@router.post("/reviews/{interface_id}/reject")
def review_reject(request: Request, interface_id: UUID, csrf: str = Form(...),
                  note: str = Form(...), reason_code: str = Form(default="")):
    """Send a page back with a reason; the department keeps its trial entries."""
    principal = _member(request)
    if principal is None:
        return RedirectResponse(url="/login?next=/reviews", status_code=302)
    _check_form_token(request, csrf, "oams:review-form:v1")
    if not note.strip():
        return RedirectResponse(url="/reviews?error=" + urllib.parse.quote("退回必须写明原因"), status_code=303)
    # A code is optional for scripts and older forms but never guessed: an empty
    # code stays NULL and shows as 未分类, because inventing a class from prose
    # would put a fact in the record that the reviewer never stated.
    code = (reason_code or "").strip() or None
    if code is not None and not review_rules.is_rejection_code(code):
        return RedirectResponse(url="/reviews?error=" + urllib.parse.quote("未知的退回原因类型"),
                                status_code=303)
    with connection() as conn:
        powers = _review_powers(conn, principal)
        page = conn.execute(
            """SELECT interface_id, org_unit_id, status, review_stage, updated_by
               FROM oams.interfaces WHERE interface_id = %s FOR UPDATE""",
            (interface_id,)).fetchone()
        if page is None:
            return RedirectResponse(url="/reviews?error=" + urllib.parse.quote("页面不存在"), status_code=303)
        refusal = _review_refusal(powers, page)
        if refusal is not None:
            return RedirectResponse(url="/reviews?error=" + urllib.parse.quote(refusal), status_code=303)
        # A returned page starts over at the first level: whatever the company said
        # about it, the department's own lead reviews the fix first.
        _reject_page(conn, principal, page, note, code, _acting_stage(powers, page))
    return RedirectResponse(url="/reviews?saved=rejected", status_code=303)


@router.get("/interfaces", response_class=HTMLResponse)
def interfaces(request: Request, saved: str | None = None, error: str | None = None):
    try:
        principal = _require(request, "workforce.reports", "read")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/interfaces", status_code=302)
    except _NotPermitted:
        return _denied(request, "查看部门页面需要 workforce.reports/read 权限。")
    with connection() as conn:
        company_scope = has_company_scope(conn, principal["member_id"])
        scoped = list(active_org_unit_ids(conn, principal["member_id"]))
        rows = conn.execute(
            """SELECT i.interface_id, i.slug, i.name, i.visibility, i.version_no,
                      i.org_unit_id, o.name AS org_name, o.org_code AS org_code,
                      p.title AS position_title,
                      (SELECT count(*) FROM oams.interface_entries e
                        WHERE e.interface_id = i.interface_id AND e.status_entry = 'active') AS entry_count
               FROM oams.interfaces i
               JOIN oams.org_units o USING (org_unit_id)
               LEFT JOIN oams.positions p ON p.position_id = i.position_id
               WHERE i.status = 'active' AND (%s OR i.org_unit_id = ANY(%s))
               ORDER BY o.name, i.name""", (company_scope, scoped)).fetchall()
        # 别的部门开给我看的页也要出现在这里，否则「勾了能查看」等于只给了一个
        # 得自己背下来的网址——授权在界面上没有落点。判据不另写：逐页问
        # `security.can_view_interface`（与打开那一页时用的是同一个函数）。
        # 候选只取「不属于我管的部门」的页，通常只有个位数，列表页不是热路径。
        mine = {row["interface_id"] for row in rows}
        candidates = conn.execute(
            """SELECT i.interface_id, i.slug, i.name, i.visibility, i.version_no,
                      i.org_unit_id, o.name AS org_name, o.org_code AS org_code,
                      p.title AS position_title,
                      (SELECT count(*) FROM oams.interface_entries e
                        WHERE e.interface_id = i.interface_id AND e.status_entry = 'active') AS entry_count
               FROM oams.interfaces i
               JOIN oams.org_units o USING (org_unit_id)
               LEFT JOIN oams.positions p ON p.position_id = i.position_id
               WHERE i.status = 'active' AND NOT (%s OR i.org_unit_id = ANY(%s))
               ORDER BY o.name, i.name""", (company_scope, scoped)).fetchall()
        # 别部门开给我的页：三格分开算，整行带上「我拿到的是哪一档」。
        # 只拿到「可作参考」的页也列进来——那一格本来就是给出去的东西，只列能打开的
        # 页等于让它没有落点；但它的下一步不是「打开填写」，而是「照着做一版」。
        shared = []
        for row in candidates:
            if row["interface_id"] in mine:
                continue
            rights = security.interface_rights(conn, principal["member_id"],
                                               row["org_unit_id"], row["slug"])
            if not rights or not (rights["can_read"] or rights["can_base"]):
                continue
            shared.append({**row, "rights": rights,
                           "grant": _granted_text(rights)})
        rows = [{**row, "rights": None} for row in rows] + shared
        # 「照着做一版」要有落点：参考权只给页面定义，不让他打开这一页，所以下一步是去
        # 自己部门的建页页、把这个页面选成基础。没有可建页的部门就不给链接（给了也是死路）。
        build_target = None
        for unit in _visible_departments(conn, principal["member_id"]):
            if can_access_org_unit(conn, principal["member_id"], unit["org_unit_id"]):
                build_target = unit
                break
        # 建页入口挂在「部门页面」这一屏上，所以这一屏得知道自己能不能建：与
        # /setup/interfaces 用同一条判据（workforce.work_items/manage），别在模板里另判。
        can_build = has_permission(conn, principal["member_id"],
                                   "workforce.work_items", "manage")
    return TEMPLATES.TemplateResponse(request, "interfaces.html", {
        "interfaces": rows, "mine": mine, "member": _member(request),
        "saved": saved, "error": error, "can_build": can_build,
        "build_target": build_target})



@router.get("/interfaces/board", response_class=HTMLResponse)
def interface_board(request: Request, stale_days: int = Query(default=7, ge=1, le=365)):
    """Manager view: what each department last reported through its own screen."""
    try:
        principal = _require(request, "workforce.work_items", "read")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/interfaces/board", status_code=302)
    except _NotPermitted:
        return _denied(request, "查看汇报中心需要工作项查看权限。")
    member_id = principal["member_id"]
    with connection() as conn:
        # What you can see here follows your level: everything, your own
        # departments, or only the entries you reported yourself.
        level = admin_level(conn, member_id)
        where = "i.status = 'active'"
        # Staff look at their own submissions, so the "latest entry" they read has
        # to be the latest *theirs* -- otherwise a colleague's newer entry would
        # hide their own from them.
        entry_filter = ""
        params: list[Any] = []
        if level == ROLE_DEPARTMENT:
            where = where + " AND i.org_unit_id = ANY(%s::uuid[])"
            params.append(list(administered_org_unit_ids(conn, member_id)))
        elif level == ROLE_STAFF:
            entry_filter = " AND reported_by = %s"
            where = where + " AND e.entry_id IS NOT NULL"
            params.append(member_id)
        rows = conn.execute(
            f"""SELECT i.interface_id, i.name, i.slug, o.name AS org_name, p.title AS position_title,
                      e.title, e.status, e.blocked_reason, e.needs_decision, e.progress_value,
                      e.note, e.evidence, e.reported_at, m.display_name AS reporter,
                      e.extra
               FROM oams.interfaces i
               JOIN oams.org_units o USING (org_unit_id)
               LEFT JOIN oams.positions p ON p.position_id = i.position_id
               LEFT JOIN LATERAL (
                   SELECT * FROM oams.interface_entries
                    WHERE interface_id = i.interface_id AND status_entry = 'active'
                      AND entry_mode = 'live'{entry_filter}
                    ORDER BY reported_at DESC, entry_id DESC LIMIT 1
               ) e ON true
               LEFT JOIN oams.workforce_members m ON m.member_id = e.reported_by
               WHERE {where}
               ORDER BY o.name, i.name""", params).fetchall()
    return TEMPLATES.TemplateResponse(request, "interface_board.html", {
        "rows": rows, "member": _member(request), "stale_days": stale_days,
        "status_labels": STATUS_LABELS})

@router.get("/interfaces/{interface_id}", response_class=HTMLResponse)
def interface_fill(request: Request, interface_id: UUID, saved: str | None = None,
                   error: str | None = None, lookup: str | None = None):
    try:
        principal = _require(request, "workforce.reports", "read")
        _require(request, "workforce.reports", "submit")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/interfaces", status_code=302)
    except _NotPermitted:
        return _denied(request, "填写部门页面需要 workforce.reports/read 与 submit 权限。")
    with connection() as conn:
        company_scope = has_company_scope(conn, principal["member_id"])
        scoped = list(active_org_unit_ids(conn, principal["member_id"]))
        row = conn.execute(
            """SELECT i.*, o.name AS org_name FROM oams.interfaces i
               JOIN oams.org_units o USING (org_unit_id)
               WHERE i.interface_id = %s AND i.status = 'active'
                 AND (%s OR i.org_unit_id = ANY(%s))""", (interface_id, company_scope, scoped)).fetchone()
        if row is None:
            return _denied(request, "部门页面不存在，或不在该部门范围内。")
        mode = _entry_mode_for(row["status"])
        if lookup is not None and request.headers.get("HX-Request"):
            # 填报表单页也画查件框（同一个 render_interface(edit)），模板里
            # hx-get="?" 打的是页面地址，所以这条路由必须跟工作台一样回那一块。
            # 少了这个分支，整页 HTML 会被 hx-swap 灌进结果区：盒子当场从一百多
            # 像素撑成一千多（实测 119 → 1007），换页之后才恢复。
            body = _lookup_fragment(conn, interface_id, mode, row["descriptor"], lookup)
            if not body:
                return HTMLResponse('<p class="wh-empty">这一页没有查件框。</p>', status_code=404,
                                    headers={"Cache-Control": "no-store"})
            return HTMLResponse(body, status_code=200, headers={"Cache-Control": "no-store"})
        latest = conn.execute(
            """SELECT * FROM oams.interface_entries
               WHERE interface_id = %s AND status_entry = 'active' AND entry_mode = %s
               ORDER BY reported_at DESC, entry_id DESC LIMIT 1""", (interface_id, mode)).fetchone()
        # 整页带 ?lookup= 打开时，结果区里放的必须是已经算好的那一块——否则同一
        # 个单号在片段和整页上会显示两样东西。
        lookup_html = (_lookup_fragment(conn, interface_id, mode, row["descriptor"], lookup)
                       if lookup is not None else "")
    return _interface_fill_page(request, row, latest=latest, saved=saved, error=error,
                                lookup_prefill=lookup_html)


def _interface_fill_page(request: Request, row: dict[str, Any], *, latest: dict[str, Any] | None = None,
                         saved: str | None = None, error: str | None = None,
                         values: dict[str, Any] | None = None, status_code: int = 200,
                         lookup_prefill: str = ""):
    """Draw a department interface for filling.

    ``values`` overrides what the fields show, so a refused POST can come back with
    the text the person typed instead of the last saved entry or an empty form.

    ``lookup_prefill`` is the already-rendered lookup result for a full page opened
    with ``?lookup=`` -- the same fragment the htmx partial returns, handed to the
    renderer as text so the two paths cannot disagree.
    """
    descriptor = row["descriptor"]
    fields = [f for f in descriptor.get("fields", []) if isinstance(f, dict) and f.get("key")]
    if values is None:
        values = _interface_values(fields, latest)
    # Same numbers the department workbench shows, computed for this one page: a
    # display module on the fill page reads the department aggregate, not the entry
    # the person is typing.
    with connection() as conn:
        rollup = api.build_department_aggregates(
            conn, row["org_unit_id"], descriptor=descriptor,
            interface_id=row.get("interface_id"))
        records = _records_context(conn, request=request, page=row,
                                   descriptor=descriptor,
                                   member_id=(_member(request) or {}).get("member_id"))
        # 成员名单与关联记录候选也要在 with 里查好：连接一关，渲染时的任何查询都会炸成 500。
        field_choices = _field_choices(conn, descriptor, row["org_unit_id"])
    # 与工作台同一条探活口径：填写页也是真人看的一页，打不开就别画空白 iframe。
    embeds = _embed_reachability(embed_targets(
        descriptor, str(request.query_params.get("tab") or ""), request))
    try:
        rendered = render_interface(descriptor, values=values, include_unbound=True,
                                    aggregates=rollup.get("aggregates") or {},
                                    lookup=lookup_prefill,
                                    records=records, request=request,
                                    choices=field_choices, embeds=embeds)
    except RenderError as exc:
        return _render_failed(request, page=row, exc=exc, org_name=row.get("org_name"),
                              back_href="/interfaces", back_label="返回界面列表")
    return TEMPLATES.TemplateResponse(request, "interface_fill.html", {
        "interface": row, "rendered": rendered, "latest": latest,
        # 只有查看块的一页没有可填的东西：模板据此不画提交表单（画出来点下去
        # 只会被必填拦回来，页面上根本没有那个输入框）。
        "has_entry_modules": has_entry_modules(descriptor,
                                               str(request.query_params.get("tab") or "")),
        "page_tint": page_tint(descriptor,
                               str(request.query_params.get("tab") or "")),
        "page_tint_ink": page_tint_ink(descriptor,
                                       str(request.query_params.get("tab") or "")),
        "member": _member(request), "saved": saved, "error": error,
        "csrf": _form_token(request, "oams:interface-form:v1")}, status_code=status_code)


@router.post("/interfaces/{interface_id}")
async def interface_submit(request: Request, interface_id: UUID, csrf: str = Form(...)):
    try:
        principal = _require(request, "workforce.reports", "read")
        _require(request, "workforce.reports", "submit")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/interfaces", status_code=302)
    except _NotPermitted:
        return _denied(request, "填写部门页面需要 workforce.reports/read 与 submit 权限。")
    api.require_app_scope(principal, "entries:write")
    _check_form_token(request, csrf, "oams:interface-form:v1")
    with connection() as conn:
        company_scope = has_company_scope(conn, principal["member_id"])
        scoped = list(active_org_unit_ids(conn, principal["member_id"]))
        row = conn.execute(
            """SELECT i.*, o.name AS org_name FROM oams.interfaces i
               JOIN oams.org_units o USING (org_unit_id)
               WHERE i.interface_id = %s AND i.status = 'active'
                 AND (%s OR i.org_unit_id = ANY(%s))""", (interface_id, company_scope, scoped)).fetchone()
        if row is None:
            return _denied(request, "部门页面不存在，或不在该部门范围内。")
        descriptor = row["descriptor"]
        fields = [f for f in descriptor.get("fields", []) if isinstance(f, dict) and f.get("key")]
        form = await request.form()
        # 与部门工作台同一条取值路径：表格的每一行（`item_name@0`）各存一条，
        # 没有行号的单条页面落一条。填写页以前按裸名取值，表格页从页面上永远
        # 交不进去（控件名带行号，裸名找不到那个键），只能靠脚本绕过去。
        sub_lists = _sub_list_specs(descriptor.get("modules"))
        rows = _entry_rows(form, {f["key"] for f in fields}, sub_lists)
        solid = _records_from_rows(fields, descriptor.get("status_map", {}), rows, conn=conn,
                                   interface_id=row["interface_id"],
                                   org_unit_id=row["org_unit_id"], sub_lists=sub_lists)
        mode = _entry_mode_for(row["status"])

        def _refuse(problem: str):
            """把填过的东西原样退回去：浏览器那边的 required 挡不住手搓的 POST，
            重定向又会把人敲了几分钟的字丢掉。"""
            latest = conn.execute(
                """SELECT * FROM oams.interface_entries
                   WHERE interface_id = %s AND status_entry = 'active' AND entry_mode = %s
                   ORDER BY reported_at DESC, entry_id DESC LIMIT 1""", (interface_id, mode)).fetchone()
            return _interface_fill_page(request, row, latest=latest, error=problem,
                                        values=_fill_values_from_form(fields, form),
                                        status_code=400)

        # 先把每一行都判完，再动手写：一行有问题就整次不落库。以前是边写边判，
        # 前几行已经落库、后一行报 400，页面上说「没交上」，库里却多了一条。
        planned = []
        for index, standard, extra, problem in solid:
            if problem is not None:
                return _refuse(problem)
            planned.append((standard, extra))
        if not planned:
            return _refuse("一格都没填：填一条再提交。")
        created = []
        for standard, extra in planned:
            columns = dict(standard)
            columns["extra"] = Jsonb(extra)
            columns["reported_by"] = principal["member_id"]
            columns["entry_mode"] = mode
            keys = ", ".join(columns)
            placeholders = ", ".join(["%s"] * len(columns))
            entry = conn.execute(
                "INSERT INTO oams.interface_entries (interface_id, " + keys + ") VALUES (%s, " + placeholders + ")"
                + " RETURNING entry_id, title, status, progress_value, evidence, reported_at",
                (interface_id, *columns.values())).fetchone()
            created.append(entry)
            api.audit(conn, principal["member_id"], "interface_entry.created", "interface_entry",
                      entry["entry_id"], f"在页面填报页填了一条「{entry['title']}」", entry)
    return RedirectResponse(url="/interfaces/" + str(interface_id)
                            + ("?saved=%d" % len(created) if len(created) > 1 else "?saved=1"),
                            status_code=303)


@router.get("/setup/interfaces", response_class=HTMLResponse)
def setup_interfaces(request: Request, saved: str | None = None, error: str | None = None):
    try:
        principal = _require(request, "workforce.work_items", "manage")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/setup/interfaces", status_code=302)
    except _NotPermitted:
        return _denied(request, "建立部门页面需要 workforce.work_items/manage 权限。")
    with connection() as conn:
        company_scope = has_company_scope(conn, principal["member_id"])
        scoped = list(active_org_unit_ids(conn, principal["member_id"]))
        org_units = conn.execute(
            """SELECT org_unit_id, org_code, name FROM oams.org_units WHERE status = 'active'
                 AND (%s OR org_unit_id = ANY(%s)) ORDER BY org_code""", (company_scope, scoped)).fetchall()
        positions = conn.execute(
            """SELECT p.position_id, p.position_code, p.title, o.name AS org_name
               FROM oams.positions p JOIN oams.org_units o USING (org_unit_id)
               WHERE p.status = 'active' AND (%s OR p.org_unit_id = ANY(%s))
               ORDER BY o.org_code, p.position_code""", (company_scope, scoped)).fetchall()
        existing = conn.execute(
            """SELECT i.interface_id, i.slug, i.name, i.status, i.visibility, i.version_no, o.name AS org_name
               FROM oams.interfaces i JOIN oams.org_units o USING (org_unit_id)
               WHERE (%s OR i.org_unit_id = ANY(%s)) ORDER BY o.name, i.name""",
            (company_scope, scoped)).fetchall()
    return TEMPLATES.TemplateResponse(request, "setup_interfaces.html", {
        "org_units": org_units, "positions": positions, "existing": existing,
        "member": _member(request), "saved": saved, "error": error,
        "csrf": _form_token(request, "oams:interface-setup-form:v1")})

@router.post("/setup/interfaces")
def setup_create_interface(request: Request, csrf: str = Form(...), org_unit_id: UUID = Form(...),
                           slug: str = Form(...), name: str = Form(...),
                           position_id: str = Form(default=""), descriptor_text: str = Form(...)):
    try:
        principal = _require(request, "workforce.work_items", "manage")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/setup/interfaces", status_code=302)
    except _NotPermitted:
        return _denied(request, "建立部门页面需要 workforce.work_items/manage 权限。")
    _check_form_token(request, csrf, "oams:interface-setup-form:v1")
    try:
        descriptor = json.loads(descriptor_text)
    except ValueError:
        return RedirectResponse(url="/setup/interfaces?error=json", status_code=303)
    if not isinstance(descriptor, dict):
        return RedirectResponse(url="/setup/interfaces?error=json", status_code=303)
    with connection() as conn:
        # The connection uses dict_row, so these come back keyed, not positional.
        codes = {row["org_code"] for row in conn.execute(
            "SELECT org_code FROM oams.org_units WHERE status = 'active'").fetchall()}
        positions_known = {row["position_code"] for row in conn.execute(
            "SELECT position_code FROM oams.positions WHERE status = 'active'").fetchall()}
        problems = validate_descriptor(descriptor, known_org_unit_codes=codes,
                                       known_position_codes=positions_known,
                                       known_page_slugs=_active_slugs(conn, org_unit_id),
                                       # This is the one door that reaches a live
                                       # page without anyone signing it, so the
                                       # file has to carry the signature itself --
                                       # and the signature has to name an active
                                       # member, not a plausible-looking string.
                                       require_recorded_approval=True,
                                       known_employee_codes=_active_employee_codes(conn))
        if problems:
            return RedirectResponse(url="/setup/interfaces?error=" +
                                    urllib.parse.quote("；".join(problems)[:500]), status_code=303)
        require_org_unit_access(conn, principal["member_id"], org_unit_id)
        position = UUID(position_id) if position_id.strip() else None
        next_version = conn.execute(
            """SELECT COALESCE(max(version_no), 0) + 1 AS next_version FROM oams.interfaces
               WHERE org_unit_id = %s AND slug = %s""",
            (org_unit_id, slug.strip())).fetchone()["next_version"]
        # Redrawing a screen must not leave two of them claiming to be current:
        # the previous live version is archived in the same transaction.
        conn.execute(
            """UPDATE oams.interfaces SET status = 'archived', updated_at = now()
               WHERE org_unit_id = %s AND slug = %s AND status = 'active'""",
            (org_unit_id, slug.strip()))
        # This door skips the review page, so the signature travels in the file --
        # and has to be written into the row as well, not just quoted in the JSON.
        # A public page without a reviewer on the row is exactly what the table's
        # own constraint forbids, and leaving it to the database would turn a
        # readable "your file's signer is unknown" into a 500.
        review = (descriptor.get("meta") or {}).get("review") or {}
        signer_code = review.get("reviewed_by")
        signer_id = (_member_id_for_code(conn, signer_code)
                     if isinstance(signer_code, str) and signer_code else None)
        row = conn.execute(
            """INSERT INTO oams.interfaces
                   (org_unit_id, slug, name, status, visibility, schema_version, descriptor,
                    position_id, version_no, created_by, updated_by,
                    reviewed_by, reviewed_at)
               VALUES (%s, %s, %s, 'active', %s, %s, %s, %s, %s, %s, %s, %s, %s::timestamptz)
               RETURNING interface_id, version_no""",
            (org_unit_id, slug.strip(), name.strip(),
             (descriptor.get("meta") or {}).get("visibility", "department"),
             descriptor.get("schema_version", "0.1"), Jsonb(descriptor), position, next_version,
             principal["member_id"], principal["member_id"],
             signer_id, review.get("reviewed_at") or None)).fetchone()
        api.audit(conn, principal["member_id"], "interface.created", "interface", row["interface_id"],
                  f"在新建页面里建了页面草稿「{name.strip()}」",
                  {"slug": slug.strip(), "version_no": row["version_no"]})
    return RedirectResponse(url="/setup/interfaces?saved=1", status_code=303)

@router.get("/progress", response_class=HTMLResponse)
def progress_center(request: Request, stale_days: int = Query(default=7, ge=1, le=365)):
    try:
        _require(request, "workforce.work_items", "read")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/progress", status_code=302)
    except _NotPermitted:
        return _denied(request, "查看进度中心需要工作项查看权限。")
    member_id = request.state.member["member_id"]
    with connection() as conn:
        level = admin_level(conn, member_id)
        everyone = conn.execute(
            """SELECT DISTINCT o.org_unit_id, o.name FROM oams.org_units o
               JOIN oams.work_items w USING (org_unit_id)
               WHERE o.status = 'active' ORDER BY o.name""").fetchall()
        # The company totals are the whole company for everybody; what changes by
        # role is the department detail underneath them. Building one board per
        # department is what /board does anyway, and there are only a handful.
        boards = [{"unit": unit, "board": api.build_board(conn, unit["org_unit_id"], stale_days)}
                  for unit in everyone]
        if level == ROLE_STAFF:
            mine = active_org_unit_ids(conn, member_id)
            shown = [entry for entry in boards if entry["unit"]["org_unit_id"] in mine]
        else:
            shown = boards
    totals = {key: sum(entry["board"]["summary"][key] for entry in boards)
              for key in ("open_items", "blocked", "needs_decision", "never_reported", "overdue")}
    return TEMPLATES.TemplateResponse(request, "progress.html", {
        "member": _member(request), "departments": shown, "totals": totals,
        "stale_days": stale_days, "status_labels": STATUS_LABELS,
        "channel_labels": CHANNEL_LABELS})


@router.get("/reports", response_class=HTMLResponse)
def department_reports(request: Request, org: UUID | None = None, saved: str | None = None,
                       error: str | None = None):
    try:
        principal = _require(request, "workforce.work_items", "read")
        _require(request, "workforce.reports", "submit")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/reports", status_code=302)
    except _NotPermitted:
        return _denied(request, "汇报需要工作项查看和进度提交权限。")
    with connection() as conn:
        assignments = conn.execute(
            """SELECT DISTINCT p.position_id, p.title, p.org_unit_id, o.name AS org_name
               FROM oams.position_assignments a
               JOIN oams.positions p USING (position_id)
               JOIN oams.org_units o ON o.org_unit_id = p.org_unit_id
               WHERE a.member_id = %s AND a.status IN ('active', 'scheduled')
                 AND a.starts_at <= now() AND (a.ends_at IS NULL OR now() < a.ends_at)
                 AND p.status = 'active' ORDER BY o.name, p.title""",
            (principal["member_id"],)).fetchall()
        allowed = {row["position_id"] for row in assignments}
        items = conn.execute(
            """SELECT w.work_item_id, w.org_unit_id, w.position_id, w.title, w.status,
                      o.name AS org_name, p.title AS position_title, r.progress_value,
                      r.note, r.evidence, r.submitted_via, r.reported_at
               FROM oams.work_items w JOIN oams.positions p USING (position_id)
               JOIN oams.org_units o ON o.org_unit_id = w.org_unit_id
               LEFT JOIN LATERAL (
                   SELECT progress_value, note, evidence, submitted_via, reported_at
                   FROM oams.work_item_reports WHERE work_item_id = w.work_item_id
                     AND status = 'active' ORDER BY reported_at DESC, report_id DESC LIMIT 1
               ) r ON true
               WHERE w.status IN ('planned', 'in_progress', 'blocked')
               ORDER BY o.name, p.title, w.updated_at DESC""").fetchall()
    # The reporting form shows only the member's active positions, even when
    # the member can manage work items elsewhere through the management API.
    visible = [row for row in items if row["position_id"] in allowed]
    departments = list(dict.fromkeys((row["org_unit_id"], row["org_name"]) for row in visible))
    if org and org not in {department_id for department_id, _ in departments}:
        return _denied(request, "该部门当前没有汇报事项。")
    selected = org or (departments[0][0] if departments else None)
    return TEMPLATES.TemplateResponse(request, "reports.html", {
        "member": _member(request), "departments": departments, "selected": selected,
        "items": [row for row in visible if row["org_unit_id"] == selected],
        "status_labels": STATUS_LABELS, "channel_labels": CHANNEL_LABELS,
        "saved": saved, "error": error, "csrf": _report_csrf(request)})


@router.post("/reports/{work_item_id}")
def submit_department_report(request: Request, work_item_id: UUID,
                             csrf: str = Form(...), progress_value: str = Form(""),
                             note: str = Form(""), evidence: str = Form(...)):
    try:
        principal = _require(request, "workforce.work_items", "read")
        _require(request, "workforce.reports", "submit")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/reports", status_code=302)
    except _NotPermitted:
        return _denied(request, "汇报需要工作项查看和进度提交权限。")
    if not hmac.compare_digest(csrf, _report_csrf(request)):
        raise HTTPException(status_code=403, detail="invalid report form token")
    with connection() as conn:
        item = conn.execute(
            """SELECT w.position_id, w.org_unit_id FROM oams.work_items w
               WHERE w.work_item_id = %s""", (work_item_id,)).fetchone()
        if not item:
            raise HTTPException(status_code=404, detail="work item not found")
        owns_position = conn.execute(
            """SELECT 1 FROM oams.position_assignments WHERE member_id = %s
                 AND position_id = %s AND status IN ('active', 'scheduled')
                 AND starts_at <= now() AND (ends_at IS NULL OR now() < ends_at)""",
            (principal["member_id"], item["position_id"])).fetchone()
        if not owns_position:
            return _denied(request, "只能汇报自己负责岗位的事项。")
    try:
        payload = ReportCreate(progress_value=int(progress_value) if progress_value.strip() else None,
                               note=note.strip() or None, evidence=evidence.strip())
    except (ValueError, ValidationError):
        return RedirectResponse(url=f"/reports?org={item['org_unit_id']}&error=invalid", status_code=303)
    try:
        # 浏览器表单这条路永远是人在填：票走的是上面的 JSON 端点，不到这里。
        api.create_report(work_item_id, payload, principal["member_id"], submitted_via="human")
    except HTTPException as exc:
        if exc.status_code in (409, 422):
            return RedirectResponse(url=f"/reports?org={item['org_unit_id']}&error=invalid", status_code=303)
        raise
    return RedirectResponse(url=f"/reports?org={item['org_unit_id']}&saved=1", status_code=303)


@router.get("/board", response_class=HTMLResponse)
def board(request: Request, org: UUID | None = None, stale_days: int = Query(default=7, ge=1, le=365),
          layer: str = Query(default="all"), stage: str | None = Query(default=None)):
    try:
        _require(request, "workforce.work_items", "read")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/board", status_code=302)
    except _NotPermitted:
        return _denied(request, "查看看板需要 workforce.work_items/read 权限。")
    layer = api.normalize_layer(layer)
    stage = api.normalize_stage(stage)

    with connection() as conn:
        if has_company_scope(conn, request.state.member["member_id"]):
            org_units = conn.execute(
                """SELECT org_unit_id, org_code, name, unit_type FROM oams.org_units
                   WHERE status = 'active' ORDER BY unit_type DESC, org_code""").fetchall()
        else:
            org_units = conn.execute(
                """SELECT org_unit_id, org_code, name, unit_type FROM oams.org_units
                   WHERE status = 'active' AND org_unit_id = ANY(%s)
                   ORDER BY unit_type DESC, org_code""",
                (list(active_org_unit_ids(conn, request.state.member["member_id"])),)).fetchall()
        if not org_units:
            return TEMPLATES.TemplateResponse(request, "board.html",
                                              {"org_units": [], "board": None, "member": _member(request)})
        selected_id = org or org_units[0]["org_unit_id"]
        require_org_unit_access(conn, request.state.member["member_id"], selected_id)
        data = api.build_board(conn, selected_id, stale_days, layer, stage)
    return TEMPLATES.TemplateResponse(request, "board.html", {
        "org_units": org_units,
        "selected_id": str(selected_id),
        "board": data,
        "stale_days": stale_days,
        "layer": layer,
        "stage": stage,
        "member": _member(request),
        "status_labels": STATUS_LABELS,
        "kind_labels": KIND_LABELS,
        "channel_labels": CHANNEL_LABELS,
    })


@router.get("/board/body", response_class=HTMLResponse)
def board_body(request: Request, org: UUID, stale_days: int = Query(default=7, ge=1, le=365),
               layer: str = Query(default="all"), stage: str | None = Query(default=None)):
    """The board content alone, so switching department or layer does not reload the page."""
    try:
        _require(request, "workforce.work_items", "read")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/board", status_code=302)
    except _NotPermitted:
        return _denied(request, "查看看板需要 workforce.work_items/read 权限。")
    layer = api.normalize_layer(layer)
    stage = api.normalize_stage(stage)
    with connection() as conn:
        require_org_unit_access(conn, request.state.member["member_id"], org)
        data = api.build_board(conn, org, stale_days, layer, stage)
        if has_company_scope(conn, request.state.member["member_id"]):
            org_units = conn.execute(
                """SELECT org_unit_id, org_code, name, unit_type FROM oams.org_units
                   WHERE status = 'active' ORDER BY unit_type DESC, org_code""").fetchall()
        else:
            org_units = conn.execute(
                """SELECT org_unit_id, org_code, name, unit_type FROM oams.org_units
                   WHERE status = 'active' AND org_unit_id = ANY(%s)
                   ORDER BY unit_type DESC, org_code""",
                (list(active_org_unit_ids(conn, request.state.member["member_id"])),)).fetchall()
    return TEMPLATES.TemplateResponse(request, "board_body.html", {
        "org_units": org_units,
        "selected_id": str(org),
        "board": data,
        "stale_days": stale_days,
        "layer": layer,
        "stage": stage,
        "status_labels": STATUS_LABELS,
        "kind_labels": KIND_LABELS,
        "channel_labels": CHANNEL_LABELS,
    })


PILOT_REPORTING_GRANTS = (
    ("workforce.org_units", "read"),
    ("workforce.positions", "read"),
    ("workforce.work_items", "read"),
    ("workforce.reports", "read"),
    ("workforce.reports", "submit"),
)


def _require_org_access(principal: dict, org_unit_id: Any) -> None:
    with connection() as conn:
        require_org_unit_access(conn, principal["member_id"], org_unit_id)


@router.get("/setup", response_class=HTMLResponse)
def setup(request: Request, saved: str | None = None, error: str | None = None,
          member_id: str | None = None, login: str | None = None, expires: str | None = None,
          lead: str | None = None):
    """Guided pilot setup: department, position, member, assignment, grants, login link.

    `lead=1` is the receipt for `as_department_lead`: it is set only when the
    position the new member was seated on holds first-level page review, so the
    page never claims a grant the table does not have.
    """
    try:
        principal = _require(request, "workforce.grants", "manage")
        _require(request, "workforce.members", "manage")
        _require(request, "workforce.positions", "manage")
        _require(request, "workforce.assignments", "manage")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/setup", status_code=302)
    except _NotPermitted:
        return _denied(request, "组织与成员需要组织、成员、岗位、任职和授权管理权限。")
    with connection() as conn:
        org_units = conn.execute(
            """SELECT org_unit_id, org_code, name, unit_type FROM oams.org_units
               WHERE status = 'active' ORDER BY unit_type DESC, org_code""").fetchall()
        positions = conn.execute(
            """SELECT p.position_id, p.position_code, p.title, o.name AS org_name
               FROM oams.positions p JOIN oams.org_units o USING (org_unit_id)
               WHERE p.status = 'active' ORDER BY o.org_code, p.position_code""").fetchall()
        members = conn.execute(
            """SELECT member_id, employee_code, display_name, employment_status
               FROM oams.workforce_members ORDER BY display_name""").fetchall()
    return TEMPLATES.TemplateResponse(request, "setup.html", {
        "org_units": org_units, "positions": positions, "members": members,
        "saved": saved, "error": error, "created_member_id": member_id,
        "login_token": login, "login_expires": expires, "lead_granted": lead == "1",
        "member": _member(request),
        "csrf_org": _form_token(request, "oams:org-form:v1"),
        "csrf_position": _form_token(request, "oams:position-form:v1"),
        "csrf_member": _form_token(request, "oams:member-form:v1"),
        "csrf_pilot": _form_token(request, "oams:pilot-form:v1"),
    })


@router.post("/setup/org-units")
def setup_create_org_unit(request: Request, csrf: str = Form(...), org_code: str = Form(...),
                          name: str = Form(...), parent_org_unit_id: str = Form(default=""),
                          unit_type: str = Form("department")):
    try:
        principal = _require(request, "workforce.org_units", "manage")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/setup", status_code=302)
    except _NotPermitted:
        return _denied(request, "新建部门需要 workforce.org_units/manage 权限。")
    _check_form_token(request, csrf, "oams:org-form:v1")
    try:
        payload = OrgUnitCreate(org_code=org_code.strip(), name=name.strip(),
                                parent_org_unit_id=UUID(parent_org_unit_id) if parent_org_unit_id.strip() else None,
                                unit_type=unit_type)
    except (ValidationError, ValueError):
        return RedirectResponse(url="/setup?error=org", status_code=303)
    try:
        with connection() as conn:
            api.insert_org_unit(conn, payload, principal["member_id"])
    except HTTPException as exc:
        if exc.status_code == 409:
            return RedirectResponse(url="/setup?error=org-duplicate", status_code=303)
        raise
    return RedirectResponse(url="/setup?saved=org", status_code=303)


@router.post("/setup/positions")
def setup_create_position(request: Request, csrf: str = Form(...), position_code: str = Form(...),
                          title: str = Form(...), org_unit_id: UUID = Form(...)):
    try:
        principal = _require(request, "workforce.positions", "manage")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/setup", status_code=302)
    except _NotPermitted:
        return _denied(request, "新建岗位需要 workforce.positions/manage 权限。")
    _check_form_token(request, csrf, "oams:position-form:v1")
    _require_org_access(principal, org_unit_id)
    try:
        payload = PositionCreate(position_code=position_code.strip(), title=title.strip(), org_unit_id=org_unit_id)
    except ValidationError:
        return RedirectResponse(url="/setup?error=position", status_code=303)
    try:
        with connection() as conn:
            api.insert_position(conn, payload, principal["member_id"])
    except UniqueViolation:
        return RedirectResponse(url="/setup?error=position-duplicate", status_code=303)
    return RedirectResponse(url="/setup?saved=position", status_code=303)


#: The one extra right `as_department_lead` adds: signing off this department's pages.
PILOT_LEAD_GRANT = ("workforce.interfaces", "review")


def _grant_pilot_department_lead(conn, position_id: Any, actor_member_id: Any, now: str) -> bool:
    """Give the position first-level page review **inside its own department**.

    A fresh install has nobody who may sign a department's first review: the only
    `workforce.interfaces/review` grant sits on COMPANY/SYSADMIN, and that member
    is also the author of the page they just created, so the page can never go
    live (see docs/reports/20261103-onboarding-dryrun.md). The guided setup page
    therefore offers to make the member it creates that department's reviewer.

    **The row says `scope_type='all'` on purpose, and that is not a mistake to be
    "fixed" later by narrowing it.** `security.effective_grants` only honours
    `scope_type='all'` (see its SCOPE GAP comment), so an `org_unit` row here
    would grant nothing at all. The department boundary lives one layer up, in
    route code: `_review_refusal` lets a department reviewer sign only pages whose
    `org_unit_id` is among their own positions' departments, and refuses pages
    they authored themselves. So the grant record is wide and the behaviour is
    narrow -- do not read `all` here as "can sign the whole company".

    Returns whether the position holds that right afterwards -- true both when
    this call wrote the row and when an earlier call already had. The receipt the
    setup page shows is a statement about the grant table, not about who wrote it,
    so re-submitting the form for the same position shows the same receipt and
    writes nothing twice.
    """
    resource, action = PILOT_LEAD_GRANT
    existing = conn.execute(
        """SELECT 1 FROM oams.permission_grants
            WHERE subject_type = 'position' AND position_id = %s
              AND resource = %s AND action = %s
              AND scope_type = 'all' AND effect = 'allow' AND revoked_at IS NULL""",
        (position_id, resource, action)).fetchone()
    if existing is not None:
        return True
    api.insert_grant(conn, GrantCreate(
        subject_type="position", position_id=position_id, resource=resource, action=action,
        scope_type="all", valid_from=now,
        reason="pilot department lead from guided setup page"), actor_member_id)
    return True


@router.post("/setup/pilot")
def setup_pilot_member(request: Request, csrf: str = Form(...), display_name: str = Form(...),
                       employee_code: str = Form(default=""), position_id: UUID = Form(...),
                       as_department_lead: bool = Form(default=False)):
    """Create an active member, seat them on one position, grant reporting, hand back a login link.

    `as_department_lead` is optional and off by default; when set, the position
    also gets first-level page review within its own department only.
    """
    try:
        principal = _require(request, "workforce.members", "manage")
        _require(request, "workforce.assignments", "manage")
        _require(request, "workforce.grants", "manage")
        _require(request, "workforce.positions", "read")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/setup", status_code=302)
    except _NotPermitted:
        return _denied(request, "建立试用成员需要成员、任职和授权管理权限。")
    _check_form_token(request, csrf, "oams:pilot-form:v1")
    now = datetime.now(timezone.utc).isoformat()
    try:
        member_payload = MemberCreate(employee_code=employee_code.strip() or None, display_name=display_name.strip())
    except ValidationError:
        return RedirectResponse(url="/setup?error=pilot", status_code=303)
    lead_granted = False
    try:
        with connection() as conn:
            created = api.insert_member(conn, member_payload, principal["member_id"])
            member_id = created["member_id"]
            for resource, action in PILOT_REPORTING_GRANTS:
                api.insert_grant(conn, GrantCreate(
                    subject_type="position", position_id=position_id, resource=resource, action=action,
                    scope_type="all", valid_from=now, reason="pilot reporting access from guided setup page"),
                    principal["member_id"])
            api.insert_assignment(conn, AssignmentCreate(
                member_id=member_id, position_id=position_id, assignment_type="primary", starts_at=now,
                reason="pilot setup from guided setup page"), principal["member_id"])
            if as_department_lead:
                lead_granted = _grant_pilot_department_lead(conn, position_id, principal["member_id"], now)
        token, expires_at = issue_session(str(member_id), "pilot-setup")
    except HTTPException as exc:
        if exc.status_code == 409:
            # 409 有两件事：员工编号被人用了，或者这个岗位已经坐着别人（一个岗位同时
            # 只能坐一个人）。两者以前都翻成「这个员工编号已经存在」——第二次把人往
            # 同一岗位放的人就去改一个没错的编号。判据是 api 侧给的稳定标记
            # （api.CONFLICT_HEADER），不是 detail 的措辞。
            conflict = (exc.headers or {}).get(api.CONFLICT_HEADER)
            if conflict == api.CONFLICT_POSITION_OCCUPIED:
                return RedirectResponse(url="/setup?error=pilot-position-taken", status_code=303)
            if conflict == api.CONFLICT_MEMBER_PRIMARY_TAKEN:
                # 这张表单每次新造一个人，新人不可能已经有在用主岗——所以这条分支
                # 正常走不到，留着是为了标记对齐：api 侧多加一种真相时，这里不许
                # 悄悄折回「编号重复」（那会让人去改一个没错的编号）。
                return RedirectResponse(url="/setup?error=pilot-primary-taken", status_code=303)
            return RedirectResponse(url="/setup?error=pilot-duplicate", status_code=303)
        raise
    return RedirectResponse(url="/setup?saved=pilot&member_id=" + str(member_id)
                            + "&login=" + urllib.parse.quote(token)
                            + "&expires=" + urllib.parse.quote(expires_at.isoformat())
                            + ("&lead=1" if lead_granted else ""), status_code=303)


@router.get("/admin/work-items", response_class=HTMLResponse)
def admin_work_items(request: Request, created: str | None = None, error: str | None = None):
    try:
        principal = _require(request, "workforce.work_items", "read")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/admin/work-items", status_code=302)
    except _NotPermitted:
        return _denied(request, "查看工作项需要 workforce.work_items/read 权限。")
    with connection() as conn:
        can_manage = has_permission(conn, principal["member_id"], "workforce.work_items", "manage")
        # 两个范围问的是两件事，别合成一个：能看哪些工作项（`readable_org_unit_ids`，
        # 与 /v1/work-items 同一处判），能往哪些部门写（`accessible_org_unit_ids`，
        # 与 POST 走的 `require_org_unit_access` 同源）。原先这里两处都用
        # `active_org_unit_ids`，于是「被点名授权的部门」既看不到也选不到岗位，
        # 人却能通过接口往那儿写——能写进去、页面上读不出来。
        readable = readable_org_unit_ids(conn, principal["member_id"], "workforce.work_items", "read")
        writable = accessible_org_unit_ids(conn, principal["member_id"])
        everywhere = readable is None
        # 建工作项放行的是 `require_org_unit_access`：公司级管理员对哪个部门都放行，
        # 其余人只认 accessible。岗位下拉必须照这条放行规则来，否则系统管理员会只剩
        # 公司本级一个岗位可选。
        company_writer = has_company_scope(conn, principal["member_id"])
        scoped_orgs = [] if everywhere else sorted(readable, key=str)
        scope_sql = "" if everywhere else "WHERE w.org_unit_id = ANY(%s)"
        scope_params = [] if everywhere else [scoped_orgs]
        items = conn.execute(
            f"""SELECT {api.WORK_ITEM_SELECT}
                  FROM oams.work_items w
                  JOIN oams.positions p USING (position_id)
                  JOIN oams.org_units o ON o.org_unit_id = w.org_unit_id
                  {scope_sql}
                 ORDER BY CASE w.status WHEN 'blocked' THEN 0 WHEN 'in_progress' THEN 1
                                        WHEN 'planned' THEN 2 ELSE 3 END, w.updated_at DESC""", scope_params).fetchall()
        positions = conn.execute(
            """SELECT p.position_id, p.position_code, p.title, o.org_code
               FROM oams.positions p JOIN oams.org_units o USING (org_unit_id)
               WHERE p.status = 'active' AND (%s OR p.org_unit_id = ANY(%s))
               ORDER BY o.org_code, p.position_code""", (company_writer, sorted(writable, key=str))).fetchall()
    return TEMPLATES.TemplateResponse(request, "admin_work_items.html", {
        "items": items, "positions": positions, "can_manage": can_manage,
        "created": created, "error": error, "member": _member(request),
        "status_labels": STATUS_LABELS, "kind_labels": KIND_LABELS,
        "csrf": _form_token(request, "oams:work-item-form:v1"),
    })


@router.post("/admin/work-items")
def admin_create_work_item(request: Request,
                           csrf: str = Form(...),
                           position_id: UUID = Form(...),
                           title: str = Form(...),
                           kind: str = Form("routine"),
                           status: str = Form("planned"),
                           blocked_reason: str = Form(""),
                           needs_decision: bool = Form(False)):
    try:
        principal = _require(request, "workforce.work_items", "manage")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/admin/work-items", status_code=302)
    except _NotPermitted:
        return _denied(request, "新建工作项需要 workforce.work_items/manage 权限。")
    _check_form_token(request, csrf, "oams:work-item-form:v1")
    try:
        payload = WorkItemCreate(
            position_id=position_id, title=title.strip(), kind=kind, status=status,
            blocked_reason=blocked_reason.strip() or None, needs_decision=needs_decision)
    except ValidationError:
        # "blocked" without a reason is the one people will trip over; send them
        # back with the message instead of a stack trace.
        return RedirectResponse(url="/admin/work-items?error=blocked", status_code=303)
    try:
        with connection() as conn:
            position = conn.execute("SELECT org_unit_id FROM oams.positions WHERE position_id = %s",
                                    (payload.position_id,)).fetchone()
            if position:
                require_org_unit_access(conn, principal["member_id"], position["org_unit_id"])
            api.insert_work_item(conn, payload, principal["member_id"])
    except CheckViolation:
        return RedirectResponse(url="/admin/work-items?error=blocked", status_code=303)
    return RedirectResponse(url="/admin/work-items?created=1", status_code=303)


@router.get("/admin/positions", response_class=HTMLResponse)
def admin_positions(request: Request, created: str | None = None, error: str | None = None):
    try:
        principal = _require(request, "workforce.positions", "read")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/admin/positions", status_code=302)
    except _NotPermitted:
        return _denied(request, "查看岗位需要 workforce.positions/read 权限。")
    with connection() as conn:
        can_manage = has_permission(conn, principal["member_id"], "workforce.positions", "manage")
        rows = conn.execute(
            """SELECT p.position_id, p.position_code, p.title, p.status, o.org_code, o.name AS org_name,
                      (SELECT count(*) FROM oams.position_assignments a
                        WHERE a.position_id = p.position_id AND a.status IN ('active', 'scheduled')
                          AND a.starts_at <= now() AND (a.ends_at IS NULL OR now() < a.ends_at)) AS holder_count
               FROM oams.positions p JOIN oams.org_units o USING (org_unit_id)
               ORDER BY o.org_code, p.position_code""").fetchall()
        org_units = conn.execute(
            "SELECT org_unit_id, org_code, name FROM oams.org_units WHERE status = 'active' ORDER BY org_code"
        ).fetchall()
    return TEMPLATES.TemplateResponse(request, "admin_positions.html", {
        "positions": rows, "org_units": org_units, "can_manage": can_manage,
        "created": created, "error": error, "member": _member(request),
        "csrf": _form_token(request, "oams:position-form:v1")})


@router.post("/admin/positions")
def admin_create_position(request: Request,
                          csrf: str = Form(...),
                          position_code: str = Form(...),
                          title: str = Form(...),
                          org_unit_id: UUID = Form(...)):
    try:
        principal = _require(request, "workforce.positions", "manage")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/admin/positions", status_code=302)
    except _NotPermitted:
        return _denied(request, "新建岗位需要 workforce.positions/manage 权限。")
    _check_form_token(request, csrf, "oams:position-form:v1")
    payload = PositionCreate(position_code=position_code.strip(), title=title.strip(), org_unit_id=org_unit_id)
    try:
        with connection() as conn:
            api.insert_position(conn, payload, principal["member_id"])
    except UniqueViolation:
        return RedirectResponse(url="/admin/positions?error=duplicate", status_code=303)
    except ForeignKeyViolation:
        return RedirectResponse(url="/admin/positions?error=org", status_code=303)
    return RedirectResponse(url="/admin/positions?created=1", status_code=303)


#: 「成员与权限」这一屏能发的两件事。要加项就加在这里，别把字面量散落进模板。
MEMBER_GRANT_CAPABILITIES: tuple[tuple[str, str, str], ...] = (
    ("workforce.reports", "submit", "在这几个部门提交汇报、建页面"),
    ("workforce.interfaces", "review", "审这几个部门的页面"),
)
MEMBER_GRANT_PURPOSE = "oams:grants-form:v1"
MEMBER_GRANT_REVOKE_PURPOSE = "oams:grant-revoke-form:v1"
MEMBER_GRANT_DEFAULT_DAYS = 90

#: 这一屏与清单共用的授权行字段（成员、岗位、部门名都连出来，省得模板各查一遍）。
_MEMBER_GRANT_SELECT = """
    g.grant_id, g.subject_type, g.resource, g.action, g.scope_type, g.scope_org_unit_id,
    g.valid_from, g.valid_until, g.revoked_at, g.reason,
    m.display_name AS member_name, m.employee_code,
    p.title AS position_title, p.position_code,
    po.name AS position_org_name,
    u.name AS org_name
      FROM oams.permission_grants g
      LEFT JOIN oams.workforce_members m ON m.member_id = g.member_id
      LEFT JOIN oams.positions p ON p.position_id = g.position_id
      LEFT JOIN oams.org_units po ON po.org_unit_id = p.org_unit_id
      LEFT JOIN oams.org_units u ON u.org_unit_id = g.scope_org_unit_id
"""


def _member_grant_capability(resource: str, action: str) -> str | None:
    """这一屏能发的那两件事的中文说明；不是那两件事就返回 None。"""
    for known_resource, known_action, label in MEMBER_GRANT_CAPABILITIES:
        if (known_resource, known_action) == (resource, action):
            return label
    return None


def _reachable_departments(conn, member_id: Any) -> set[Any]:
    """这个人的可及部门：界面拿它写「他现在能进哪些」，发授权时拿它判越界。

    不能只取 `accessible_org_unit_ids`：公司级管理员既没有座位、也没有一条能被那个
    函数认出来的窄授权时，它给的是空集，而 `can_access_org_unit` 对他直接放行。两处
    口径不一致，界面上就会把该发的授权判成越界——所以这里补上「公司级 = 全部在用部门」。
    """
    units = security.accessible_org_unit_ids(conn, member_id)
    if security.has_company_scope(conn, member_id):
        units = units | security.all_department_ids(conn)
    return units


def _member_grant_rows(conn, where: str) -> list[dict[str, Any]]:
    """清单用的授权行，已经压成模板要的几列（谁、什么事、哪个部门、被点名还是岗位）。"""
    pairs = " OR ".join("(g.resource = %s AND g.action = %s)" for _ in MEMBER_GRANT_CAPABILITIES)
    params = [value for resource, action, _label in MEMBER_GRANT_CAPABILITIES
              for value in (resource, action)]
    rows = conn.execute(
        f"SELECT {_MEMBER_GRANT_SELECT} WHERE ({pairs}) AND {where}"
        " ORDER BY m.display_name NULLS LAST, p.title NULLS LAST, g.valid_until NULLS LAST",
        params).fetchall()
    shaped = []
    for row in rows:
        if row["subject_type"] == "member":
            who, source = row["member_name"] or "（已删除的成员）", "点名授权"
        else:
            # 岗位档是长期安排，它的范围靠岗位所在的部门来解释（授权行本身写 all 是
            # 历史原因，部门边界在路由层收窄，见 _grant_pilot_department_lead 的注释）。
            who = row["position_title"] or "（已删除的岗位）"
            source = "岗位"
        scope = "全公司" if row["scope_type"] == "all" else (row["org_name"] or "（已删除的部门）")
        shaped.append(dict(row, who=who, source=source, scope=scope,
                           capability=_member_grant_capability(row["resource"], row["action"])
                           or f'{row["resource"]}/{row["action"]}'))
    return shaped


@router.get("/admin/grants", response_class=HTMLResponse)
def admin_grants(request: Request, saved: str | None = None, error: str | None = None,
                 app_changed: str | None = None, app_revoked: str | None = None,
                 app_name: str | None = None, app_error: str | None = None):
    """「成员与权限」：点名给某个人几个部门，不给系统配置。

    读的就是授权表本身，不另造聚合接口（契约 docs/architecture/member-grant-contract.md）：
    要给人看的是「这一行是什么、谁给的、什么时候到期、为什么给」，压成一句话就反查不回去了。
    """
    try:
        principal = _require(request, "workforce.grants", "manage")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/admin/grants", status_code=302)
    except _NotPermitted:
        return _denied(request, "「成员与权限」需要 workforce.grants/manage 权限。")
    with connection() as conn:
        members = conn.execute(
            """SELECT member_id, employee_code, display_name FROM oams.workforce_members
                WHERE employment_status = 'active' ORDER BY display_name""").fetchall()
        units = conn.execute(
            """SELECT org_unit_id, org_code, name, unit_type FROM oams.org_units
                WHERE status = 'active' ORDER BY name""").fetchall()
        names = {row["org_unit_id"]: row["name"] for row in units}
        grantable = _reachable_departments(conn, principal["member_id"])
        can_company = security.has_company_scope(conn, principal["member_id"])
        # 外部应用也是授权的一种，清单并在这一页（2026-11-17 老大定的）：
        # 判据跟原来那页一样——公司级 + workforce.grants/manage。
        can_manage_apps = _is_company_app_admin(conn, principal)
        apps = _connected_app_rows(conn) if can_manage_apps else []
        active_rows = _member_grant_rows(
            conn, "g.revoked_at IS NULL AND g.valid_from <= now()"
                  " AND (g.valid_until IS NULL OR now() < g.valid_until)")
        retired_rows = _member_grant_rows(
            conn, "(g.revoked_at IS NOT NULL OR g.valid_until <= now() OR g.valid_from > now())")
        # 「这个人现在到底能进哪些部门」只有 security 那一处算得对；模板不许自己把
        # 座位和授权行加一遍——两套算法迟早有一处算漏，界面上就写着「他能进财务部」
        # 而点进去 403。
        reach = {}
        for row in members:
            reached = _reachable_departments(conn, row["member_id"])
            reach[row["member_id"]] = "、".join(
                names.get(unit, "？") for unit in sorted(reached, key=lambda item: names.get(item, ""))
            ) or "还没有范围"
        member_rows = [dict(row, reach=reach[row["member_id"]]) for row in members]
    for row in active_rows + retired_rows:
        row["revocable"] = row["subject_type"] == "member" and (
            can_company or (row["scope_type"] == "org_unit"
                            and row["scope_org_unit_id"] in grantable))
    default_until = (datetime.now(timezone.utc).astimezone(DISPLAY_TZ).date()
                     + timedelta(days=MEMBER_GRANT_DEFAULT_DAYS)).isoformat()
    return TEMPLATES.TemplateResponse(request, "member_grants.html", {
        "member": _member(request),
        "members": member_rows,
        "org_units": [row for row in units if row["unit_type"] != "company"],
        "capabilities": [{"value": f"{resource}|{action}", "label": label}
                         for resource, action, label in MEMBER_GRANT_CAPABILITIES],
        "active_rows": active_rows, "retired_rows": retired_rows,
        "grantable": grantable, "can_company": can_company,
        "default_until": default_until, "default_days": MEMBER_GRANT_DEFAULT_DAYS,
        "saved": saved, "error": error,
        "csrf": _form_token(request, MEMBER_GRANT_PURPOSE),
        "csrf_revoke": _form_token(request, MEMBER_GRANT_REVOKE_PURPOSE),
        "apps": apps, "can_manage_apps": can_manage_apps,
        "app_csrf": _form_token(request, CONNECTED_APPS_PURPOSE),
        "app_changed": app_changed, "app_revoked": app_revoked,
        "app_name": app_name, "app_error": app_error,
    })


def _grant_until_from(date_text: str) -> datetime | None:
    """把表单上的「到期日」读成本地时区当天最后一刻。

    按日而不是按到点：勾一个日期，人想的是「这一天还能用」。写 00:00 会让当天一到就
    失效，跟肉眼看到的日子差一天。
    """
    try:
        day = datetime.strptime(date_text.strip(), "%Y-%m-%d").date()
    except (ValueError, AttributeError):
        return None
    return datetime(day.year, day.month, day.day, 23, 59, 59, tzinfo=DISPLAY_TZ)


@router.post("/admin/grants")
async def admin_create_grant(request: Request):
    """发授权：勾几个部门就写几行（一行一个部门），到期自动失效。

    底层那道门是宽的（`require_permission` 不传部门，见 api.py 的 SCOPE WARNING），
    所以这里按**发的人**自己复核：目标部门得在他自己范围内，越界整笔拒绝，库里一行
    都不落。`all` 在这一屏干脆不发（见下面那段注释），所以没有第二道要复核。
    """
    form = await request.form()
    back = "/admin/grants"
    try:
        principal = _require(request, "workforce.grants", "manage")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/admin/grants", status_code=302)
    except _NotPermitted:
        return _denied(request, "发授权需要 workforce.grants/manage 权限。")
    _check_form_token(request, str(form.get("csrf") or ""), MEMBER_GRANT_PURPOSE)

    def refuse(code: str, message: str):
        return RedirectResponse(url=f"{back}?error={urllib.parse.quote(message)}&code={code}",
                                status_code=303)

    raw_capability = str(form.get("capability") or "").strip()
    if "|" not in raw_capability:
        return refuse("capability", "要选一件事：提交汇报，还是审页面。")
    resource, action = raw_capability.split("|", 1)
    if _member_grant_capability(resource, action) is None:
        return refuse("capability", "这一屏只发「提交汇报」和「审页面」两件事。")
    reason = str(form.get("reason") or "").strip()
    if not reason:
        return refuse("reason", "请填写授权理由：这是后续判断该授权依据的唯一说明。")
    valid_until = _grant_until_from(str(form.get("valid_until") or ""))
    if valid_until is None:
        return refuse("date", "到期日要填成 2026-12-31 这样的一天。")
    try:
        target_member = UUID(str(form.get("member_id") or ""))
    except (ValueError, TypeError):
        return refuse("member", "要选一个成员。")
    company_wide = str(form.get("company_wide") or "").lower() in ("1", "true", "on", "yes")
    if company_wide:
        # 这一屏不发 `scope_type='all'`。理由不是「危险」，是**它在这儿不生效**：
        # security.accessible_org_unit_ids 只在「这个人没有岗位座位」时才把 all 摊成
        # 全部在用部门，有座位的人拿到 all 之后权限判据过得了门、range 一点没变——
        # 勾了「全公司」还是只能进自己那几个部门。一个兑现不了的选项比没有更坏。
        # 而界面上建不出「没有座位的人」：/setup 建成员必须选岗位，岗位一定挂在部门上。
        # 全公司范围只有 `oams bootstrap-admin` 在初始化时能造（在建库那条路上）。
        return refuse("scope", "这一屏不发「全公司」：它对有岗位的人不生效——"
                               "有岗位的人拿到全公司授权，能进的部门还是自己那几个。"
                               "全公司范围属于系统管理员，目前只能在建库初始化时用 "
                               "`oams bootstrap-admin` 建，界面上没有入口。")
    wanted: list[UUID] = []
    for raw in form.getlist("org_unit_id"):
        try:
            wanted.append(UUID(str(raw)))
        except (ValueError, TypeError):
            return refuse("scope", "部门没选对，刷新这一页重来。")
    if not wanted:
        return refuse("scope", "至少选一个部门。")
    if valid_until <= datetime.now(timezone.utc):
        return refuse("date", "到期日要在今天之后。")

    with connection() as conn:
        target = conn.execute(
            """SELECT member_id, display_name, employment_status FROM oams.workforce_members
                WHERE member_id = %s""", (target_member,)).fetchone()
        if target is None:
            return refuse("member", "成员不存在。")
        if target["employment_status"] != "active":
            return refuse("member", f'{target["display_name"]} 已经不在职，不能给他在职授权。')
        grantable = _reachable_departments(conn, principal["member_id"])
        known = conn.execute(
            """SELECT org_unit_id, name, unit_type, status FROM oams.org_units
                WHERE org_unit_id = ANY(%s)""", (wanted,)).fetchall() if wanted else []
        by_id = {row["org_unit_id"]: row for row in known}
        for unit_id in wanted:
            row = by_id.get(unit_id)
            if row is None or row["status"] != "active" or row["unit_type"] == "company":
                return refuse("scope", "这些部门里有不在用的，不能授权。")
        over = [by_id[unit_id]["name"] for unit_id in wanted if unit_id not in grantable]
        if over:
            return _denied(request, "以下部门不在管理范围内：" + "、".join(over))

        # 同一个人、同一件事、同一个部门，只许一行有效授权：两行到期时间不一样，
        # 谁也说不清哪行算数。所以不覆盖，直接拒，并把已有的那一行指出来。
        # （这里只剩 `org_unit` 一档：`all` 在更上面已经整笔拒掉了。）
        for unit_id in wanted:
            # 只看「没收回、还没到期」：**故意不看 valid_from**。将来才生效的那行
            # 一样是「这个人已经有一条了」，两行同时挂着仍然说不清哪行算数；
            # 而且这条判据和插入在同一个事务里，`now()` 是事务开始时刻，
            # 刚插入那行的 valid_from 比它晚，带上这句就会漏掉自己刚写的那行。
            clash = conn.execute(
                """SELECT valid_until FROM oams.permission_grants
                    WHERE subject_type = 'member' AND member_id = %s
                      AND resource = %s AND action = %s AND scope_type = 'org_unit'
                      AND scope_org_unit_id = %s AND revoked_at IS NULL
                      AND (valid_until IS NULL OR now() < valid_until)""",
                (target_member, resource, action, unit_id)).fetchone()
            if clash is not None:
                until_text = (clash["valid_until"].astimezone(DISPLAY_TZ).strftime("%Y-%m-%d")
                              if clash["valid_until"] else "无期限")
                return refuse(
                    "duplicate",
                    f'{target["display_name"]} 在「{by_id[unit_id]["name"]}」已经有这一条了'
                    f"（到期 {until_text}）。"
                    "要改日期就先收回那条，再发新的——两行同时有效，就说不清哪行算数。")

        now = datetime.now(timezone.utc)
        for unit_id in wanted:
            api.insert_grant(conn, GrantCreate(
                subject_type="member", member_id=target_member,
                resource=resource, action=action,
                scope_type="org_unit", scope_org_unit_id=unit_id,
                valid_from=now, valid_until=valid_until, reason=reason),
                principal["member_id"])
    return RedirectResponse(url=f"{back}?saved={len(wanted)}", status_code=303)


@router.post("/admin/grants/{grant_id}/revoke")
async def admin_revoke_grant(request: Request, grant_id: UUID):
    """收授权：只置 `revoked_at`，不删行——删行会把审计里那条 `grant.created` 的指向也抹掉。"""
    form = await request.form()
    back = "/admin/grants"
    try:
        principal = _require(request, "workforce.grants", "manage")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/admin/grants", status_code=302)
    except _NotPermitted:
        return _denied(request, "收回授权需要 workforce.grants/manage 权限。")
    _check_form_token(request, str(form.get("csrf") or ""), MEMBER_GRANT_REVOKE_PURPOSE)
    reason = str(form.get("reason") or "").strip()
    if not reason:
        return RedirectResponse(
            url=f"{back}?error={urllib.parse.quote('收回也要写一句原因，审计里会带上它。')}",
            status_code=303)
    with connection() as conn:
        row = conn.execute(
            """SELECT grant_id, subject_type, member_id, position_id, resource, action,
                      scope_type, scope_org_unit_id, revoked_at,
                      (valid_from <= now() AND (valid_until IS NULL OR now() < valid_until)) AS in_window,
                      (SELECT name FROM oams.org_units WHERE org_unit_id = p.scope_org_unit_id) AS org_name
                 FROM oams.permission_grants p WHERE grant_id = %s""", (grant_id,)).fetchone()
        if row is None or row["revoked_at"] is not None:
            return RedirectResponse(
                url=f"{back}?error={urllib.parse.quote('这条授权已经收回过了，刷新看看。')}",
                status_code=303)
        if row["subject_type"] != "member":
            return RedirectResponse(
                url=f"{back}?error=" + urllib.parse.quote(
                    "这是岗位档的长期安排，不在这里收。要撤，去「组织与成员」改那个岗位。"),
                status_code=303)
        if row["scope_type"] == "all":
            if not security.has_company_scope(conn, principal["member_id"]):
                return _denied(request, "全公司范围的授权仅可由系统管理员撤销。")
        elif row["scope_org_unit_id"] not in _reachable_departments(conn, principal["member_id"]):
            return _denied(request, f'「{row["org_name"] or "该部门"}」不在你的范围内，收不了这条授权。')
        api.revoke_grant(grant_id, reason, {"member_id": principal["member_id"]})
    return RedirectResponse(url=f"{back}?saved=0", status_code=303)


@router.get("/admin/audit", response_class=HTMLResponse)
def admin_audit(request: Request, limit: int = Query(default=100, ge=1, le=500)):
    try:
        principal = _require(request, "workforce.audit", "read")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/admin/audit", status_code=302)
    except _NotPermitted:
        return _denied(request, "查看审计需要 workforce.audit/read 权限。")
    with connection() as conn:
        # 与 /v1/audit-events 同一处判据（api.audit_scope_clause），页面不另写一套过滤。
        where, params = api.audit_scope_clause(conn, principal["member_id"])
        events = conn.execute(
            f"""SELECT e.event_id, e.actor_member_id, m.display_name AS actor_name, e.event_type,
                       e.subject_type, e.subject_id, e.reason, e.occurred_at
               FROM oams.workforce_audit_events e
               LEFT JOIN oams.workforce_members m ON m.member_id = e.actor_member_id
               {where}
               ORDER BY e.occurred_at DESC LIMIT %s""", [*params, limit]).fetchall()
    return TEMPLATES.TemplateResponse(request, "admin_audit.html",
                                      {"events": events, "limit": limit, "member": _member(request)})


@router.get("/settings", response_class=HTMLResponse)
def settings_home(request: Request, changed: str | None = None, error: str | None = None):
    """Who exists, what each job can reach, what changed lately.

    One screen answers the three questions a manager actually asks about the
    setup, in that order. The step-by-step wizard -- create a department, create
    a job, create the first person -- keeps its own page at /setup: it is a
    one-off flow, and mixing a wizard into an overview makes both harder to read.
    """
    try:
        _require(request, "workforce.grants", "manage")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/settings", status_code=302)
    except _NotPermitted:
        return _denied(request, "设置页只有管理员可以打开。")
    member = _member(request)
    with connection() as conn:
        # 左栏图标改的是全站导航的视觉：只有公司级管理员能挑（与 /settings/apps 同一道判据）。
        can_pick_icon = bool(member) and _is_company_app_admin(conn, member)
        org_units = conn.execute(
            """SELECT u.org_unit_id, u.name, u.org_code, u.unit_type, u.icon_key,
                      parent.name AS parent_name,
                      (SELECT count(*)
                         FROM oams.position_assignments a
                         JOIN oams.positions held ON held.position_id = a.position_id
                        WHERE held.org_unit_id = u.org_unit_id
                          AND a.status = 'active') AS member_count,
                      (SELECT count(*)
                         FROM oams.interfaces i
                        WHERE i.org_unit_id = u.org_unit_id
                          AND i.status = 'active') AS page_count
               FROM oams.org_units u
               LEFT JOIN oams.org_units parent ON parent.org_unit_id = u.parent_org_unit_id
               WHERE u.status = 'active'
               ORDER BY u.name""").fetchall()
        positions = conn.execute(
            """SELECT p.position_id, p.title, p.position_code, o.name AS org_name
               FROM oams.positions p
               JOIN oams.org_units o ON o.org_unit_id = p.org_unit_id
               WHERE p.status = 'active'
               ORDER BY o.name, p.title""").fetchall()
        grants = conn.execute(
            """SELECT position_id, resource, action
               FROM oams.permission_grants
               WHERE subject_type = 'position' AND revoked_at IS NULL
               ORDER BY resource, action""").fetchall()
        events = conn.execute(
            """SELECT e.event_type, e.subject_type, e.reason, e.occurred_at,
                      m.display_name AS actor_name
               FROM oams.workforce_audit_events e
               LEFT JOIN oams.workforce_members m ON m.member_id = e.actor_member_id
               ORDER BY e.occurred_at DESC, e.event_id DESC
               LIMIT 5""").fetchall()

    by_position: dict = {}
    for grant in grants:
        by_position.setdefault(grant["position_id"], []).append(grant)
    position_rows = [
        dict(row, capabilities=admin_labels.summarize_capabilities(by_position.get(row["position_id"], [])))
        for row in positions
    ]
    recent = [dict(row, action=admin_labels.describe_event(row["event_type"])) for row in events]
    return TEMPLATES.TemplateResponse(request, "settings.html", {
        "member": member,
        "org_units": org_units,
        "positions": position_rows,
        "recent": recent,
        # 部门图标的入口：清单与令牌都在这里给，模板只管照着画（不自己拼一把钥）。
        "icon_keys": api.DEPARTMENT_ICON_KEYS,
        "icon_csrf": _form_token(request, DEPT_ICON_PURPOSE),
        "can_pick_icon": can_pick_icon,
        "changed": changed,
        "error": error,
    })


# --------------------------------------------------------------------------- #
# 协作室：右下角按钮呼出的全局讨论层
#
# 三条规则（谁能看见哪个群、什么算未读、消息只能发不能改）都写在 collab.py，
# 这一层只负责把数据端到界面上。所以这里没有一处自己判断可见性——一律走
# collab.can_see / collab.visible_*，页面的答案和将来 MCP 工具的答案才会是同一个。
#
# 形态是「底部两栏弹层」：从窗口底边升起，上两角 26（--r-card）、下两角 0，左栏会话列表
# 264 定宽，右栏对话自适应。它不是导航项，也不和当前停在哪个页面有关——
# 左栏列的就是全部会话。
# --------------------------------------------------------------------------- #

#: 一次取多少条消息。这是分页参数，不是设计值：界面只承诺「加载行不占位」。
COLLAB_PAGE_LIMIT = 30

COLLAB_PLACEHOLDER = {
    collab.KIND_MANAGE: "向该部门发言…",
    collab.KIND_FILL: "围绕本页内容交流…",
}

#: 发言表单的 CSRF 用途串。跟其它表单一样，令牌绑在会话 cookie 上。
COLLAB_FORM_PURPOSE = "oams:collab-form:v1"


def _collab_columns(conn, member_id: Any, q: str | None = None) -> dict[str, Any]:
    """左栏的三段会话 + 总未读。

    q 只按会话名过滤。设计上搜索最终要同时搜消息与同事（那是独立检索面），
    这一版先只做到「左栏能筛」，所以占位文案也只写「搜索会话」——说了能搜
    消息却搜不到，比没有这个框更糟。
    """
    objects = collab.visible_objects(conn, member_id)
    dms = collab.visible_dms(conn, member_id)
    needle = (q or "").strip().lower()
    if needle:
        objects = [row for row in objects if needle in row["title"].lower()]
        dms = [row for row in dms if needle in row["title"].lower()]
    for row in objects + dms:
        row["is_dm"] = row["kind"] == collab.KIND_DM
        row["avatar"] = (row["title"] or "群")[:1]
        if row["thread_id"]:
            row["href"] = "/collab/threads/" + str(row["thread_id"])
        else:
            params = ["kind=" + row["kind"]]
            if row["org_unit_id"]:
                params.append("org_unit_id=" + str(row["org_unit_id"]))
            if row["interface_id"]:
                params.append("interface_id=" + str(row["interface_id"]))
            row["href"] = "/collab/open?" + "&".join(params)
    groups = []
    for kind in collab.KIND_ORDER:
        rows = dms if kind == collab.KIND_DM else [r for r in objects if r["kind"] == kind]
        if rows:
            groups.append({"kind": kind, "label": collab.KIND_LABELS[kind], "rows": rows})
    return {"groups": groups, "unread_total": collab.unread_total(conn, member_id),
            "q": q or ""}



def _collab_items(messages: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """把消息切成「日期分隔 + 消息」的流水。

    日期分隔只在跨天处插一条，同一天连续消息之间不插。切在服务端而不是模板里，
    是因为模板一旦开始判断日期，分页拼接上来的那一段就没有上下文可比了。
    """
    items: list[dict[str, Any]] = []
    last_day = None
    for message in messages:
        day = _display_time(message["created_at"], "%Y-%m-%d")
        if day != last_day:
            items.append({"type": "day",
                          "label": _display_time(message["created_at"], "%m月%d日")})
            last_day = day
        items.append({"type": "msg", "msg": message})
    return items


def _collab_thread_payload(conn, member_id: Any, thread: dict[str, Any], *,
                           before_seq: int | None = None,
                           error: str | None = None,
                           draft: str = "",
                           csrf: str = "") -> dict[str, Any]:
    """右栏要的全部东西。

    before_seq 是「加载更早」的游标：取到它之前的那一批，多取一条用来判断还有
    没有更早的。多取的那条是这批里最旧的一条，看完就丢——它已经在更早的那一
    屏里出现过了。
    """
    messages = collab.list_messages(conn, thread["thread_id"], before_seq=before_seq,
                                    limit=COLLAB_PAGE_LIMIT + 1)
    has_more = len(messages) > COLLAB_PAGE_LIMIT
    if has_more:
        messages = messages[1:]
    return {
        "header": collab.thread_header(conn, member_id, thread),
        "thread": thread,
        "items": _collab_items(messages),
        "has_more": has_more,
        "earlier_cursor": messages[0]["seq"] if (has_more and messages) else None,
        "placeholder": COLLAB_PLACEHOLDER.get(thread["kind"], "发言…"),
        "error": error,
        "draft": draft,
        "csrf": csrf,
    }


def _collab_error(request: Request, member: dict[str, Any], message: str,
                  status_code: int = 404):
    """会话打不开时：右栏说一句实话，左栏照常可用。

    传输层给 404，不给 403 也不给 200：403 等于告诉外面「这个会话是存在的」，
    给枚举留了一道缝；200 又让浏览器和外部工具以为这是一张打开了的正常页面。
    文案本来就同时盖住「不存在」和「不开放给你」，所以两种原因共用一个码。
    `/collab/threads/{id}/messages` 那个数据片段仍然回 403——它是接口不是页面。
    """
    with connection() as conn:
        data = _collab_columns(conn, member["member_id"])
    return TEMPLATES.TemplateResponse(request, "collab/error.html",
                                      {"member": member, "message": message, **data},
                                      status_code=status_code)

# 在职状态的说法：库里四个值（pending/active/suspended/departed），页面上要说人话。
EMPLOYMENT_LABELS = {"pending": "待入职", "active": "在职",
                     "suspended": "停职", "departed": "已离职"}

# 花名册＝**全公司在册的人**，按部门排。跟通讯录（collab.directory）不是同一件事：
# 通讯录给的是「找人说话」，只列在职的别人、按能不能管人分成两段；花名册给的是
# 「这公司里有谁」，含自己在内、含待入职与已离职，按部门分。
# 两者都只露出组织架构上本来就挂着的东西（姓名、工号、部门、岗位、在职状态），
# 不碰联系方式、证件、薪资——所以都不按 workforce.members:read 卡。
_ROSTER_SQL = """SELECT m.member_id, m.employee_code, m.display_name, m.employment_status,
          pa.title AS position_title, pa.org_name, pa.org_code
     FROM oams.workforce_members m
     LEFT JOIN LATERAL (
       SELECT p.title, o.name AS org_name, o.org_code
         FROM oams.position_assignments a
         JOIN oams.positions p USING (position_id)
         JOIN oams.org_units o USING (org_unit_id)
        WHERE a.member_id = m.member_id
          AND a.status IN ('active', 'scheduled')
          AND a.starts_at <= now()
          AND (a.ends_at IS NULL OR now() < a.ends_at)
        ORDER BY a.starts_at DESC LIMIT 1) pa ON true
    ORDER BY (m.employment_status <> 'active'), pa.org_code NULLS LAST, m.display_name"""


def _roster_groups(conn) -> list[dict[str, Any]]:
    """按部门分好组的人；组跟着公司架构走，没归部门的人落在最后一组。"""
    groups: list[dict[str, Any]] = []
    by_org: dict[str, dict[str, Any]] = {}
    for row in conn.execute(_ROSTER_SQL).fetchall():
        org = row["org_name"] or "还没归到部门"
        group = by_org.get(org)
        if group is None:
            group = {"org_name": org, "people": []}
            by_org[org] = group
            groups.append(group)
        group["people"].append({
            "member_id": row["member_id"],
            "employee_code": row["employee_code"],
            "display_name": row["display_name"],
            "position_title": row["position_title"] or "还没分配岗位",
            "status": EMPLOYMENT_LABELS.get(row["employment_status"], row["employment_status"]),
            "active": row["employment_status"] == "active",
        })
    return groups


@router.get("/roster", response_class=HTMLResponse)
def roster(request: Request):
    """花名册：全公司在册的人，按部门排。登录就能看，不要授权。

    认人不是一种权限——新来的人靠它知道谁是谁，这件事跟能不能改人、能不能审页
    没有关系。所以这里只挡未登录，不挡权限。
    """
    member = _member(request)
    if member is None:
        return RedirectResponse(url="/login?next=/roster", status_code=302)
    with connection() as conn:
        groups = _roster_groups(conn)
    return TEMPLATES.TemplateResponse(request, "roster.html",
                                      {"member": member, "groups": groups,
                                       "total": sum(len(g["people"]) for g in groups)})


@router.get("/collab", response_class=HTMLResponse)
def collab_panel(request: Request):
    """打开协作室。不标已读——面板只是打开，还没点进任何会话。"""
    member = _member(request)
    if member is None:
        return RedirectResponse(url="/login", status_code=302)
    with connection() as conn:
        data = _collab_columns(conn, member["member_id"])
        directory = collab.directory(conn, member["member_id"],
                                     limit=collab.DIRECTORY_CHUNK)
    return TEMPLATES.TemplateResponse(request, "collab/panel.html",
                                      {"member": member, "directory": directory,
                                       "total_admins": directory["total_admins"],
                                       "total_peers": directory["total_peers"], **data})


def _collab_side(conn, member_id: Any, view: str,
                 q: str | None = None, offset: int = 0,
                 after: str | None = None,
                 limit: int | None = None) -> dict[str, Any]:
    """左栏那一个容器的两种内容：会话列表 / 通讯录。

    view 由界面上的 data-collab-view 决定，服务端不记这个状态：左栏只有一个
    容器，谁最后写谁说了算，多存一份服务端状态就多一处会和 DOM 对不上的地方。

    通讯录按 window 发：首包、搜索、滚到底都走这里，`offset` 是已经发下去的行数，
    `limit` 只让「点开一个私聊之后左栏重取」把已经滚出来的行原样重发一遍——
    不传的话那一重取会把列表缩回首包那一窗，人滚到一半的名单全没了。
    """
    directory = view == "directory"
    if directory:
        data = collab.directory(conn, member_id, q, offset=max(offset, 0),
                                limit=limit or collab.DIRECTORY_CHUNK,
                                after=after or None)
        # 会话分支的 `_collab_columns` 已经把未读一起算回来了，这里只补通讯录这一半：
        # 一次渲染只准问一次库，角标和列表不许各算一遍。
        data["unread_total"] = collab.unread_total(conn, member_id)
    else:
        data = _collab_columns(conn, member_id, q)
    data["view"] = "directory" if directory else "threads"
    return data


@router.get("/collab/side", response_class=HTMLResponse)
def collab_side(request: Request, view: str = "threads", q: str | None = None,
                offset: int = 0, after: str | None = None,
                limit: int | None = None):
    """左栏。搜索框打一个字、切一次视图、通讯录滚到底，都是换这一段。"""
    member = _member(request)
    if member is None:
        return HTMLResponse("", status_code=401)
    with connection() as conn:
        data = _collab_side(conn, member["member_id"], view, q, offset=offset,
                            after=after, limit=min(limit, 200) if limit else None)
    return TEMPLATES.TemplateResponse(request, "collab/side.html",
                                      {"member": member, **data})


@router.get("/collab/threads", response_class=HTMLResponse)
def collab_threads(request: Request, q: str | None = None):
    """左栏会话列表（只要会话那一版）。留着是给测试与文档里的旧链接用。"""
    member = _member(request)
    if member is None:
        return HTMLResponse("", status_code=401)
    with connection() as conn:
        data = _collab_columns(conn, member["member_id"], q)
    return TEMPLATES.TemplateResponse(request, "collab/thread_list.html",
                                      {"member": member, **data})


@router.get("/collab/open", response_class=HTMLResponse)
def collab_open(request: Request, kind: str,
                org_unit_id: UUID | None = None,
                interface_id: UUID | None = None,
                peer_id: UUID | None = None):
    """点一个「还没有人说过话」的对象：这一刻才建线程。

    会话不预建，所以左栏列的是对象；点进来才 INSERT。并发点两次撞上部分唯一
    索引是正常结果，ensure_thread 用 ON CONFLICT DO NOTHING 吃掉它。
    """
    member = _member(request)
    if member is None:
        return HTMLResponse("", status_code=401)
    member_id = member["member_id"]
    with connection() as conn:
        try:
            thread = collab.ensure_thread(conn, member_id, kind=kind, org_unit_id=org_unit_id,
                                          interface_id=interface_id, peer_id=peer_id)
        except collab.CollabError as exc:
            return _collab_error(request, member, str(exc))
        collab.mark_read(conn, thread["thread_id"], member_id)
        payload = _collab_thread_payload(conn, member_id, thread,
                                         csrf=_form_token(request, COLLAB_FORM_PURPOSE))
        payload.update(_collab_columns(conn, member_id))
    return TEMPLATES.TemplateResponse(request, "collab/thread.html",
                                      {"member": member, **payload})


@router.get("/collab/threads/{thread_id}", response_class=HTMLResponse)
def collab_thread(request: Request, thread_id: UUID):
    """打开一个会话：读到底、把它标成已读、回右栏整屏。"""
    member = _member(request)
    if member is None:
        return HTMLResponse("", status_code=401)
    member_id = member["member_id"]
    with connection() as conn:
        thread = collab.get_thread(conn, thread_id)
        if thread is None or thread["status"] != "active" or not collab.can_see(conn, member_id, thread):
            return _collab_error(request, member, "该会话不存在，或未获授权访问。")
        collab.mark_read(conn, thread_id, member_id)
        payload = _collab_thread_payload(conn, member_id, thread,
                                         csrf=_form_token(request, COLLAB_FORM_PURPOSE))
        payload.update(_collab_columns(conn, member_id))
    return TEMPLATES.TemplateResponse(request, "collab/thread.html",
                                      {"member": member, **payload})


@router.get("/collab/threads/{thread_id}/messages", response_class=HTMLResponse)
def collab_earlier(request: Request, thread_id: UUID, before_seq: int):
    """「加载更早」那一批：只回更早的消息，由前端插到列表最前面。

    只回这一段而不是整屏，是因为整屏替换会把滚动位置和自己刚发的那句一起弄丢。
    """
    member = _member(request)
    if member is None:
        return HTMLResponse("", status_code=401)
    member_id = member["member_id"]
    with connection() as conn:
        thread = collab.get_thread(conn, thread_id)
        if thread is None or thread["status"] != "active" or not collab.can_see(conn, member_id, thread):
            return HTMLResponse("", status_code=403)
        messages = collab.list_messages(conn, thread_id, before_seq=before_seq,
                                        limit=COLLAB_PAGE_LIMIT + 1)
        has_more = len(messages) > COLLAB_PAGE_LIMIT
        if has_more:
            messages = messages[1:]
    return TEMPLATES.TemplateResponse(request, "collab/earlier.html", {
        "member": member, "thread": thread, "items": _collab_items(messages),
        "has_more": has_more,
        "earlier_cursor": messages[0]["seq"] if (has_more and messages) else None,
    })


@router.post("/collab/threads/{thread_id}/messages", response_class=HTMLResponse)
async def collab_post_message(request: Request, thread_id: UUID, body: str = Form(""),
                              csrf: str = Form(""), client_msg_id: str = Form(""),
                              image: UploadFile | None = File(None)):
    """发一条。失败时把正文原样退回输入框，输入框上方给一句原因。

    表单令牌跟其它写入表单同一套：绑在会话 cookie 上，转发别人的链接发不出去。

    `client_msg_id` 是断网重发的幂等键，由界面生成：同一条消息重发复用同一个 id，
    后端只落一条、第二遍返回已有那条。空串当没带——否则所有「没带 id」的消息
    会撞上 `UNIQUE (thread_id, client_msg_id)`。
    """
    member = _member(request)
    if member is None:
        return HTMLResponse("", status_code=401)
    _check_form_token(request, csrf, COLLAB_FORM_PURPOSE)
    member_id = member["member_id"]
    idempotency_key = (client_msg_id or "").strip()[:100] or None
    try:
        form = await request.form()
        image_data = None
        if image is not None:
            data = await image.read(5 * 1024 * 1024 + 1)
            image_data = (str(getattr(image, "filename", "") or "image"), data)
            evidence_files.check_collab_image(data)
    except evidence_files.FileRefused as refused:
        with connection() as conn:
            thread = collab.get_thread(conn, thread_id)
            if thread is None or not collab.can_see(conn, member_id, thread):
                return _collab_error(request, member, "该会话不存在，或未获授权访问。")
            payload = _collab_thread_payload(conn, member_id, thread, error=str(refused),
                                             draft=body, csrf=_form_token(request, COLLAB_FORM_PURPOSE))
            payload.update(_collab_columns(conn, member_id))
        return TEMPLATES.TemplateResponse(request, "collab/thread.html",
                                          {"member": member, **payload})
    with connection() as conn:
        thread = collab.get_thread(conn, thread_id)
        if thread is None or thread["status"] != "active" or not collab.can_see(conn, member_id, thread):
            return _collab_error(request, member, "该会话不存在，或未获授权访问。")
        error = None
        try:
            collab.post_message(conn, thread, member_id, body,
                                client_msg_id=idempotency_key, image=image_data)
        except collab.CollabError as exc:
            error = str(exc)
        collab.mark_read(conn, thread_id, member_id)
        payload = _collab_thread_payload(conn, member_id, thread, error=error,
                                         draft="" if error is None else body,
                                         csrf=_form_token(request, COLLAB_FORM_PURPOSE))
        payload.update(_collab_columns(conn, member_id))
    return TEMPLATES.TemplateResponse(request, "collab/thread.html",
                                      {"member": member, **payload})


@router.get("/collab/images/{file_id}")
def collab_image(request: Request, file_id: UUID):
    """只允许能看见图片所属会话的成员读取协作图片。"""
    member = _member(request)
    if member is None:
        raise HTTPException(status_code=401, detail="需要登录")
    with connection() as conn:
        stored = conn.execute(
            """SELECT f.file_id, f.message_id, f.filename, f.content_type, f.thread_id
                 FROM oams.collab_message_files f
                 JOIN oams.collab_threads t ON t.thread_id = f.thread_id
                WHERE f.file_id = %s AND t.status = 'active'""",
            (file_id,),
        ).fetchone()
        if stored is None:
            raise HTTPException(status_code=404, detail="没有这张图片")
        thread = collab.get_thread(conn, stored["thread_id"])
        if thread is None or not collab.can_see(conn, member["member_id"], thread):
            raise HTTPException(status_code=403, detail="该图片未获授权访问")
        target = evidence_files.path_for(file_id)
    if not target.exists():
        raise HTTPException(status_code=404, detail="图片文件不存在")
    return FileResponse(
        target, media_type=stored["content_type"],
        headers={"Content-Disposition": "inline; filename*=UTF-8''"
                                      + urllib.parse.quote(stored["filename"]),
                 "X-Content-Type-Options": "nosniff",
                 "Cache-Control": "private, no-store"})


@router.get("/collab/unread.json")
def collab_unread(request: Request):
    """入口按钮上那个数。没有实时推送：进页面算一次，开面板再算一次。"""
    member = _member(request)
    if member is None:
        return JSONResponse({"total": 0})
    with connection() as conn:
        return JSONResponse({"total": collab.unread_total(conn, member["member_id"])})



# ---------------------------------------------------------------------------
# 接入方（connected app）：页面那一半 + 给应用用的三个 JSON 出口
#
# 页面这一半只有一件事：人登录后看见「谁、要什么、到哪天」，勾一次允许。
# 应用那一半是 JSON：建草稿页、读条目、记条目；每个出口都要一张换来的票，
# 而且票上的范围必须在（api.require_app_scope），不能靠「有票就等于全权」。
# ---------------------------------------------------------------------------

CONNECT_FORM_PURPOSE = "oams:app-connect:v1"


def _api_principal(request: Request) -> dict[str, Any]:
    """Bearer 票或浏览器会话都收；这是 JSON 出口，不跳登录页。"""
    header = request.headers.get("authorization", "")
    if header.lower().startswith("bearer "):
        row = principal_for_token(header[7:].strip())
        if row is None:
            raise HTTPException(status_code=401, detail="令牌无效、已过期或已被吊销")
        return row
    member = _member(request)
    if member is None:
        raise HTTPException(status_code=401, detail="需要会话令牌")
    return member


class _JsonForm:
    """把 JSON 对象当表单读：`getlist()`、`multi_items()`、`__contains__`、`get()`。

    `_read_entry_form` / `_entry_rows` 是照 Starlette 的 `FormData` 写的，表单那边
    一个键可以有多个值（同一字段在几行、几块模块里各有一个控件）。JSON 这边也一样：
    值给数组就摊成多条，给标量就一条。少实现一个 `multi_items()` 曾让
    `POST /v1/interfaces/{id}/entries` 一调就 500——那时没有测试走过这条路。
    """

    def __init__(self, data: dict[str, Any]):
        self._data = data

    def getlist(self, key: str) -> list[str]:
        value = self._data.get(key)
        if value is None:
            return []
        if isinstance(value, (list, tuple)):
            return [str(item) for item in value]
        return [str(value)]

    def multi_items(self) -> list[tuple[str, str]]:
        pairs: list[tuple[str, str]] = []
        for key, value in self._data.items():
            if isinstance(value, (list, tuple)):
                pairs.extend((key, str(item)) for item in value)
            else:
                pairs.append((key, str(value)))
        return pairs

    def __contains__(self, key: object) -> bool:
        return key in self._data

    def get(self, key: str, default: Any = None) -> Any:
        value = self._data.get(key)
        if isinstance(value, (list, tuple)):
            return str(value[0]) if value else default
        return default if value is None else str(value)


def _json_error(detail: str, code: int = 422):
    return JSONResponse({"error": detail}, status_code=code)


def _app_name_for(conn, principal) -> str | None:
    """这张票是哪个应用换来的（接入方票才有；普通会话返回 None）。"""

    app_id = api.app_id_of(principal)
    if not app_id:
        return None
    row = conn.execute("SELECT name FROM oams.connected_apps WHERE app_id = %s",
                       (app_id,)).fetchone()
    return row["name"] if row is not None else None


@router.get("/connect/{code}", response_class=HTMLResponse)
def connect_app_page(request: Request, code: str, error: str | None = None):
    """人打开一次一码的地方：看清是谁、要什么，再决定点不点。"""
    member = _member(request)
    if member is None:
        return RedirectResponse(url=f"/login?next=/connect/{urllib.parse.quote(code)}", status_code=302)
    with connection() as conn:
        row = conn.execute(
            """SELECT c.*, p.name AS app_name, p.status AS app_status
                 FROM oams.app_codes c JOIN oams.connected_apps p USING (app_id)
                WHERE c.code = %s""", (code.strip(),)).fetchone()
        selectable = _selectable_app_scopes(conn, member) if row and row["approved_at"] is None else {}
        authorization = None
        if (row is not None and row["authorization_id"] is not None
                and row["approved_member_id"] == member["member_id"]):
            authorization = conn.execute(
                "SELECT * FROM oams.app_authorizations WHERE authorization_id = %s",
                (row["authorization_id"],)).fetchone()
    now = datetime.now(timezone.utc)
    reason = None
    if row is None:
        reason = "此码不存在。"
    elif row["app_status"] != "active":
        reason = "该应用已停用。"
    elif row["approved_at"] is not None and row["approved_member_id"] != member["member_id"]:
        reason = "此码已由其他成员使用，请让 AI 重新生成。"
    elif row["approved_at"] is None and row["expires_at"] <= now:
        reason = "此码已过期，请重新获取。"
    requested = list(row["requested_scopes"] or []) if row else []
    return TEMPLATES.TemplateResponse(request, "connect_app.html", {
        "member": member, "code": code, "app": row, "authorization": authorization,
        "reason": reason, "error": error, "now": now,
        "scopes": [scope for scope in requested if scope in selectable],
        "full_connection": set(requested) == set(api.APP_SCOPE_LABELS),
        "labels": api.APP_SCOPE_LABELS,
        "days_options": (1, 7, 30),
        "default_days": api.APP_DEFAULT_AUTH_DAYS,
        "csrf": _form_token(request, CONNECT_FORM_PURPOSE),
    }, status_code=404 if row is None else 200)


@router.post("/connect/{code}")
def connect_app_approve(request: Request, code: str, csrf: str = Form(...),
                        scope: list[str] = Form(default=[]), days: str = Form(default="7"),
                        approve_all: bool = Form(False)):
    """人点「允许」：把范围写进 app_authorizations，并把码标成「已批准」。"""
    member = _member(request)
    back = f"/connect/{urllib.parse.quote(code.strip())}"
    if member is None:
        return RedirectResponse(url=f"/login?next={back}", status_code=302)
    _check_form_token(request, csrf, CONNECT_FORM_PURPOSE)
    try:
        want_days = int(days)
    except (TypeError, ValueError):
        want_days = api.APP_DEFAULT_AUTH_DAYS
    want_days = max(1, min(want_days, api.APP_MAX_AUTH_DAYS))
    now = datetime.now(timezone.utc)
    with connection() as conn:
        row = conn.execute(
            """SELECT c.*, p.name AS app_name, p.status AS app_status
                 FROM oams.app_codes c JOIN oams.connected_apps p USING (app_id)
                WHERE c.code = %s FOR UPDATE""", (code.strip(),)).fetchone()
        if row is None:
            return RedirectResponse(url=back + "?error=" + urllib.parse.quote("此码不存在"), status_code=303)
        if row["app_status"] != "active":
            return RedirectResponse(url=back + "?error=" + urllib.parse.quote("该应用已停用"),
                                    status_code=303)
        if row["approved_at"] is not None:
            return RedirectResponse(url=back, status_code=303)
        if row["expires_at"] <= now:
            return RedirectResponse(url=back + "?error=" + urllib.parse.quote("此码已过期，请重新获取"),
                                    status_code=303)
        requested = list(row["requested_scopes"] or [])
        selectable = _selectable_app_scopes(conn, member)
        if approve_all and set(requested) != set(api.APP_SCOPE_LABELS):
            return RedirectResponse(url=back + "?error=" + urllib.parse.quote("请核对该应用申请的权限"),
                                    status_code=303)
        selection = requested if approve_all else scope
        chosen = [item for item in dict.fromkeys(selection) if item in requested and item in selectable]
        valid_until = now + timedelta(days=want_days)
        existing = conn.execute(
            """SELECT * FROM oams.app_authorizations
                WHERE app_id = %s AND member_id = %s AND revoked_at IS NULL FOR UPDATE""",
            (row["app_id"], member["member_id"])).fetchone()
        if existing is None:
            authorization = conn.execute(
                """INSERT INTO oams.app_authorizations
                       (app_id, member_id, scopes, valid_until, approved_by, approved_at)
                   VALUES (%s, %s, %s, %s, %s, now()) RETURNING authorization_id""",
                (row["app_id"], member["member_id"], chosen, valid_until,
                 member["member_id"])).fetchone()
        else:
            # 同一个人再点一次允许 = 更新这一票，而不是叠出第二票：
            # 「我有几张票、哪一张在被用」这个问题没有意义。
            conn.execute(
                """UPDATE oams.app_authorizations
                      SET scopes = %s, valid_until = %s, approved_by = %s, approved_at = now()
                    WHERE authorization_id = %s""",
                (chosen, valid_until, member["member_id"], existing["authorization_id"]))
            authorization = existing
        conn.execute(
            """UPDATE oams.app_codes
                  SET approved_at = now(), approved_member_id = %s, authorization_id = %s
                WHERE code = %s AND approved_at IS NULL""",
            (member["member_id"], authorization["authorization_id"], row["code"]))
        conn.execute(
            """UPDATE oams.connected_apps
                  SET owner_member_id = COALESCE(owner_member_id, %s),
                      created_by = COALESCE(created_by, %s)
                WHERE app_id = %s""",
            (member["member_id"], member["member_id"], row["app_id"]))
        labels = "、".join(api.APP_SCOPE_LABELS.get(item, item) for item in chosen) or "（没有勾任何范围）"
        api.audit(conn, member["member_id"], "app.authorization.approved", "app_authorization",
                  authorization["authorization_id"],
                  f"通过 {row['app_name']} 代表 {member['display_name']} 允许：{labels}，"
                  f"有效期到 {valid_until.astimezone().strftime('%Y-%m-%d %H:%M')}",
                  {"app_id": str(row["app_id"]), "app_name": row["app_name"],
                   "scopes": chosen, "valid_until": valid_until.isoformat()},
                  metadata={"app_id": str(row["app_id"]), "app_name": row["app_name"]})
    return RedirectResponse(url=back + "?approved=1", status_code=303)


# ---------------------------------------------------------------------------
# 我的授权：允许过哪些应用、它们能做什么、到哪一天，以及一个「断开」
#
# 允许这一下是人在 /connect 里点的，收回也必须由人自己点得动。最早这一屏没有，
# 只在允许成功那页写「找管理员在审计里按应用名撤」——而审计是只读的，等于没退路。
# ---------------------------------------------------------------------------

APPS_PAGE_PURPOSE = "oams:apps-page:v1"


def _selectable_app_scopes(conn, member):
    member_id = member["member_id"]
    report_read = has_permission(conn, member_id, "workforce.reports", "read")
    report_submit = has_permission(conn, member_id, "workforce.reports", "submit")
    review = _review_powers(conn, member)
    available = {
        "entries:read:dept": report_read,
        "interfaces:draft": report_read and report_submit and (review["system_admin"] or bool(review["units"])),
        "entries:write": report_read and report_submit,
        "interfaces:review": (review["system_admin"] or review["company"]
                              or (review["department"] and bool(review["units"]))),
        "work_items:read:dept": has_permission(conn, member_id, "workforce.work_items", "read"),
        "reports:submit": report_submit,
        "collab:read": True,
        "collab:post": True,
        "queries:execute": review["system_admin"] or bool(review["units"]),
    }
    return {scope: label for scope, label in api.APP_SCOPE_LABELS.items() if available.get(scope)}


@router.get("/apps", response_class=HTMLResponse)
def my_app_authorizations(request: Request, disconnected: str | None = None,
                          invalid_code: bool = False):
    """我允许过的应用：范围用人话写、有效期写日期，每条一个「断开」。"""

    member = _member(request)
    if member is None:
        return RedirectResponse(url="/login?next=/apps", status_code=302)
    with connection() as conn:
        rows = conn.execute(
            """SELECT a.authorization_id, a.app_id, a.scopes, a.valid_until, a.approved_at,
                      a.last_token_issued_at, p.name AS app_name
                 FROM oams.app_authorizations a JOIN oams.connected_apps p USING (app_id)
                WHERE a.member_id = %s AND a.revoked_at IS NULL AND a.valid_until > now()
                ORDER BY a.approved_at DESC""", (member["member_id"],)).fetchall()
    base_url = (os.environ.get("OAMS_BASE_URL", "").strip() or str(request.base_url)).rstrip("/")
    parsed = urllib.parse.urlsplit(base_url)
    local_address = parsed.hostname in {"localhost", "127.0.0.1", "::1", "0.0.0.0"}
    return TEMPLATES.TemplateResponse(request, "app_authorizations.html", {
        "member": member,
        "authorizations": rows,
        "labels": api.APP_SCOPE_LABELS,
        "csrf": _form_token(request, APPS_PAGE_PURPOSE),
        "disconnected": disconnected,
        "invalid_code": invalid_code,
        "base_url": base_url,
        "local_address": local_address,
    })


@router.post("/apps/connect")
def my_app_connect(request: Request, code: str = Form(""), csrf: str = Form("")):
    if _member(request) is None:
        return RedirectResponse(url="/login?next=/apps", status_code=303)
    _check_form_token(request, csrf, APPS_PAGE_PURPOSE)
    code = code.strip()
    if not re.fullmatch(r"[0-9]{6}", code):
        return RedirectResponse(url="/apps?invalid_code=1", status_code=303)
    return RedirectResponse(url=f"/connect/{code}", status_code=303)


@router.get("/settings/help", response_class=HTMLResponse)
def settings_help(request: Request):
    member = _member(request)
    if member is None:
        return RedirectResponse(url="/login?next=/settings/help", status_code=302)
    return TEMPLATES.TemplateResponse(request, "settings_help.html", {"member": member})


@router.get("/connect-guide", response_class=PlainTextResponse, include_in_schema=False)
def connect_guide():
    """不含组织数据，供尚未取得授权的 AI 阅读。"""
    scopes = "\n".join(f"- {scope}：{label}" for scope, label in api.APP_SCOPE_LABELS.items())
    return (
        "# OAMS AI 接入指南\n\n"
        "OAMS 是组织应用中台。各部门用页面录入、查询和处理业务记录，也可用工作项汇报进度、"
        "在协作室交流。部门页面可以由 AI 按约定制作并送审，由有权人员审核后启用。"
        "AI 代表当前成员工作，操作范围同时受授权项、成员权限、部门和页面规则限制。\n\n"
        "## 连接账号\n\n"
        "要连接成员账号，使用下列全部范围申请连接码。"
        "申请连接码不授予任何权限。由成员在 OAMS 确认一次，后台只授予该账号当前可委托的权限。"
        "组织管理等操作不向 AI 授权。仅咨询用法时无需连接。\n\n"
        f"{scopes}\n\n"
        "## 连接步骤\n\n"
        "1. 用同一站点的 POST /api/apps/codes 申请连接码。请求类型为 application/json，"
        f'正文：{json.dumps({"name": "客户端名称", "scopes": list(api.APP_SCOPE_LABELS), "purpose": "连接 AI"}, ensure_ascii=False)}。'
        "请将客户端名称换为实际名称。\n"
        "2. 用返回的 `code` 和 `connect_url` 给成员一句话："
        "「连接码是 {code}，10 分钟内有效。请打开 [OAMS 确认页]({connect_url})，点『允许连接』。」"
        "申请过程和权限清单无需在聊天里复述。\n"
        '3. 确认后向同一站点 POST /api/apps/token，正文为 {"code":"该连接码"}。'
        "只在客户端本地保存令牌，用它调用获准的 OAMS 工具；不要索要登录密码或把令牌发到聊天。"
        "先用 GET /v1/me 核对身份，再根据任务操作。成员可在「连接 AI」页断开。\n\n"
        "## 接入后从哪里开始\n\n"
        "查找部门页面：GET /v1/pages；读填报记录：GET /v1/interfaces/{interface_id}/entries；"
        "查本人工作项：GET /v1/work-items?mine=true&open_only=true；读协作室会话：GET /v1/collab/threads。"
        "支持 MCP 的客户端可先列出 OAMS 工具，按各工具说明操作；涉及写入时核对目标，操作后回读结果。\n\n"
        "无法访问站点时说明网络问题。回环地址仅对能访问该地址的运行环境有效。\n"
    )


@router.post("/apps/{authorization_id}/revoke")
def my_app_authorization_revoke(request: Request, authorization_id: UUID, csrf: str = Form(...)):
    """断开一个应用：与 JSON 出口共用 api.revoke_authorization，票当场吊销。"""

    member = _member(request)
    if member is None:
        return RedirectResponse(url="/login?next=/apps", status_code=302)
    _check_form_token(request, csrf, APPS_PAGE_PURPOSE)
    with connection() as conn:
        killed = api.revoke_authorization(conn, member["member_id"], authorization_id,
                                          "在「我的授权」里断开")
    return RedirectResponse(url=f"/apps?disconnected={killed}", status_code=303)


# ---------------------------------------------------------------------------
# 已连接应用（管理员）：公司里连了哪些 AI、各自连着几个人、要不要停
#
# 「我的授权」只回答「我允许过谁」，管理员问的是另一组问题，所以是另一张表。
# 能给谁看：与 api.require_company_app_admin 同一条判据（workforce.grants/manage
# 且坐公司本级）——部门管理员管的是自己部门的人与权，管不到全公司的接入方名单。
# 判据在页面这边是「说一句」，不是 403 白墙：他打开这一屏，得知道为什么看不见。
# 改状态不在这里自己写 SQL：停用要同时吊销票并写审计，那套只在 api 那一处，
# 页面转发过去，两边不会走岔。
# ---------------------------------------------------------------------------

CONNECTED_APPS_PURPOSE = "oams:connected-apps:v1"
# 部门图标那张小表单的用途串：跟 /connect 那几张表单一样，令牌按用途单独签一份。
DEPT_ICON_PURPOSE = "oams:dept-icon:v1"


def _is_company_app_admin(conn, member: dict[str, Any]) -> bool:
    return (has_company_scope(conn, member["member_id"])
            and has_permission(conn, member["member_id"], "workforce.grants", "manage"))


def _connected_app_rows(conn) -> list[Any]:
    """公司里连了哪些应用：清单要的那几列（「谁建的」只取 display_name）。"""

    return conn.execute(
        """SELECT p.app_id, p.name, p.status, p.created_at,
                  (SELECT count(*) FROM oams.app_authorizations a
                    WHERE a.app_id = p.app_id AND a.revoked_at IS NULL
                      AND a.valid_until > now()) AS authorized_members,
                  (SELECT max(a.last_token_issued_at) FROM oams.app_authorizations a
                    WHERE a.app_id = p.app_id) AS last_token_issued_at,
                  m.display_name AS owner_name
             FROM oams.connected_apps p
             LEFT JOIN oams.workforce_members m ON m.member_id = p.owner_member_id
            ORDER BY last_token_issued_at DESC NULLS LAST, p.created_at DESC"""
    ).fetchall()


@router.get("/settings/apps")
def connected_apps_page():
    """旧入口：外部应用的清单已经并进「成员与权限」页，这里只把人送过去。"""

    return RedirectResponse(url="/admin/grants#apps", status_code=303)


@router.post("/settings/apps/{app_id}/status")
def connected_app_status(request: Request, app_id: UUID, csrf: str = Form(...),
                         status: str = Form(...), reason: str = Form("")):
    """停用 / 启用一个应用：转发给 api 那一处，理由必填、停用当场吊销票。"""

    member = _member(request)
    if member is None:
        return RedirectResponse(url="/login?next=/settings/apps", status_code=302)
    _check_form_token(request, csrf, CONNECTED_APPS_PURPOSE)
    with connection() as conn:
        if not _is_company_app_admin(conn, member):
            return RedirectResponse(
                url="/admin/grants?app_error=" + urllib.parse.quote("只有公司级管理员能改应用状态。") + "#apps",
                status_code=303)
    try:
        result = api.set_connected_app_status(
            app_id, AppStatusUpdate(status=status, reason=reason), member)
    except HTTPException as exc:
        return RedirectResponse(
            url="/admin/grants?app_error=" + urllib.parse.quote(str(exc.detail)) + "#apps",
            status_code=303)
    except (ValidationError, ValueError):
        return RedirectResponse(
            url="/admin/grants?app_error=" + urllib.parse.quote("状态只能是启用或停用。") + "#apps",
            status_code=303)
    query = f"app_changed={result['status']}&app_revoked={result['sessions_revoked']}&app_name=" + \
            urllib.parse.quote(result["name"])
    return RedirectResponse(url=f"/admin/grants?{query}#apps", status_code=303)


@router.post("/settings/departments/{org_unit_id}/icon")
def department_icon(request: Request, org_unit_id: UUID, csrftoken: str = Form(...),
                    icon_key: str = Form("")):
    """系统管理员给部门挑左栏图标：转发给 api 那一处，判据与失败话都在那边。

    失败一律 303 回设置页并带一个短原因码（`denied` / `unknown-icon` /
    `no-such-department`）——这张表单是页面里的一个小提交，回整页比回 JSON 好懂。
    令牌对不上照旧 403：那是「别处的页面在替我提交」，不是可以漂白成提示的错误。
    """
    member = _member(request)
    if member is None:
        return RedirectResponse(url="/login?next=/settings", status_code=302)
    _check_form_token(request, csrftoken, DEPT_ICON_PURPOSE)
    with connection() as conn:
        if not _is_company_app_admin(conn, member):
            return RedirectResponse(url="/settings?error=denied", status_code=303)
    try:
        api.set_department_icon(org_unit_id, icon_key, member)
    except HTTPException as exc:
        code = "unknown-icon" if exc.status_code == 422 else "no-such-department"
        return RedirectResponse(url=f"/settings?error={code}", status_code=303)
    return RedirectResponse(url="/settings?changed=icon", status_code=303)


@router.post("/v1/interfaces", status_code=201)
async def api_create_interface(request: Request):
    """应用建一张草稿页：和页面里「新建页面」同一个校验，只是出口换成 JSON。"""
    principal = _api_principal(request)
    try:
        payload = await request.json()
    except Exception:
        return _json_error("请求体必须是 JSON", 400)
    if not isinstance(payload, dict):
        return _json_error("请求体必须是 JSON 对象", 400)
    slug = str(payload.get("slug") or "").strip()
    name = str(payload.get("name") or "").strip()
    if not slug or not name:
        return _json_error("slug 和 name 都是必填的")
    descriptor = payload.get("descriptor")
    if isinstance(descriptor, str):
        try:
            descriptor = json.loads(descriptor)
        except ValueError:
            return _json_error("descriptor 不是合法的 JSON")
    if not isinstance(descriptor, dict):
        return _json_error("descriptor 要是一个 JSON 对象")
    position_id = str(payload.get("position_id") or "").strip()
    try:
        target = UUID(position_id) if position_id else None
    except ValueError:
        return _json_error("position_id 不是合法的编号")
    with connection() as conn:
        if not (has_permission(conn, principal["member_id"], "workforce.reports", "read")
                and has_permission(conn, principal["member_id"], "workforce.reports", "submit")):
            raise HTTPException(status_code=403, detail="建页面需要 workforce.reports 读写权限")
        api.require_app_scope(principal, "interfaces:draft")
        # 部门线索的取法：请求体显式给的 > descriptor 顶层 > descriptor.meta。
        # 顶层那条最要紧：descriptor 自己就写着 org_unit_code，调用方不该被迫再抄一遍。
        org_hint = payload.get("org_unit_id") or payload.get("org_unit_code")
        if not org_hint:
            org_hint = descriptor.get("org_unit_code")
        if not org_hint:
            org_hint = (descriptor.get("meta") or {}).get("org_unit_code")
        if not org_hint:
            return _json_error(
                "未指明页面所属部门：请在请求体提供 org_unit_code（或 org_unit_id），"
                "或写进 descriptor 的顶层 org_unit_code。")
        # 先认出部门，再判权限：「认不出这个部门」是请求写错了，不是「你没有权限」。
        row = None
        if isinstance(org_hint, str) and org_hint.strip():
            row = conn.execute(
                "SELECT org_unit_id FROM oams.org_units WHERE org_code = %s AND status = 'active'",
                (org_hint.strip(),)).fetchone()
        if row is None:
            try:
                row = conn.execute(
                    """SELECT org_unit_id FROM oams.org_units
                        WHERE org_unit_id = %s AND status = 'active'""",
                    (UUID(str(org_hint)),)).fetchone()
            except (ValueError, TypeError):
                row = None
        if row is None:
            return _json_error(f"部门不存在：{org_hint}——请提供部门的 org_code（如 IT）或 org_unit_id")
        unit = _resolve_department(conn, principal, row["org_unit_id"])
        if unit is None:
            raise HTTPException(status_code=403, detail="不在该部门范围内")
        org_unit_id = unit["org_unit_id"]
        codes = {row["org_code"] for row in conn.execute(
            "SELECT org_code FROM oams.org_units WHERE status = 'active'").fetchall()}
        known_positions = {row["position_code"] for row in conn.execute(
            "SELECT position_code FROM oams.positions WHERE status = 'active'").fetchall()}
        problems = validate_descriptor(descriptor, known_org_unit_codes=codes,
                                       known_position_codes=known_positions,
                                       known_page_slugs=_active_slugs(conn, org_unit_id))
        if problems:
            return JSONResponse({"error": "描述符没通过校验", "problems": problems}, status_code=422)
        if target is not None:
            owned = conn.execute(
                "SELECT 1 FROM oams.positions WHERE position_id = %s AND org_unit_id = %s AND status = 'active'",
                (target, org_unit_id)).fetchone()
            if owned is None:
                return _json_error("position_id 不是该部门在用的岗位")
        open_version = conn.execute(
            """SELECT interface_id FROM oams.interfaces
                WHERE org_unit_id = %s AND slug = %s AND status IN ('draft', 'pending')
                ORDER BY version_no DESC LIMIT 1""", (org_unit_id, slug)).fetchone()
        if open_version is not None:
            return JSONResponse({"error": "该页面已有一版在修改或待审核",
                                 "interface_id": str(open_version["interface_id"])}, status_code=409)
        live = conn.execute(
            """SELECT interface_id FROM oams.interfaces
                WHERE org_unit_id = %s AND slug = %s AND status = 'active'""",
            (org_unit_id, slug)).fetchone()
        version = conn.execute(
            """SELECT COALESCE(max(version_no), 0) + 1 FROM oams.interfaces
                WHERE org_unit_id = %s AND slug = %s""", (org_unit_id, slug)).fetchone()["?column?"]
        row = conn.execute(
            """INSERT INTO oams.interfaces
                   (org_unit_id, slug, name, status, visibility, schema_version, descriptor,
                    position_id, version_no, based_on, created_by, updated_by)
               VALUES (%s, %s, %s, 'draft', 'department', %s, %s, %s, %s, %s, %s, %s)
               RETURNING interface_id""",
            (org_unit_id, slug, name, descriptor.get("schema_version", "0.1"), Jsonb(descriptor),
             target, version, live["interface_id"] if live is not None else None,
             principal["member_id"], principal["member_id"])).fetchone()
        app_name = _app_name_for(conn, principal) or "接入方"
        api.audit(conn, principal["member_id"], "interface.created", "interface", row["interface_id"],
                  f"通过 {app_name} 代表 {principal.get('display_name') or '该成员'} 新建了页面草稿"
                  f"「{name}」",
                  {"slug": slug, "version_no": version,
                   "app_id": api.app_id_of(principal)},
                  metadata={"app_id": api.app_id_of(principal), "slug": slug})
    return JSONResponse({
        "interface_id": str(row["interface_id"]),
        "org_unit_id": str(org_unit_id),
        "slug": slug,
        "name": name,
        "status": "draft",
        "version_no": version,
        "url": f"/departments/{org_unit_id}/{row['interface_id']}",
    }, status_code=201)


@router.post("/v1/interfaces/{interface_id}/submit")
def api_submit_interface(request: Request, interface_id: UUID):
    """应用把一张草稿页送审：和工作台「提交送审」同一条规则，出口换成 JSON。

    送审本身不认作者（工作台表单也不认）：部门里任何一个有填报权的人都能把草稿
    送上去。审核那一侧同样不看作者：部门主管签自己部门交的页（包括自己交的），
    系统管理员签任何页。
    """
    principal = _api_principal(request)
    with connection() as conn:
        page = conn.execute("SELECT * FROM oams.interfaces WHERE interface_id = %s",
                            (interface_id,)).fetchone()
        if page is None:
            raise HTTPException(status_code=404, detail="页面不存在")
        if not (has_permission(conn, principal["member_id"], "workforce.reports", "read")
                and has_permission(conn, principal["member_id"], "workforce.reports", "submit")):
            raise HTTPException(status_code=403, detail="送审需要 workforce.reports 读写权限")
        api.require_app_scope(principal, "interfaces:draft")
        if _resolve_department(conn, principal, page["org_unit_id"]) is None:
            raise HTTPException(status_code=403, detail="不在该部门范围内")
        status_now = page["status"]
        if status_now == "pending":
            return _json_error("该页面已提交，正在等待审核", 409)
        if status_now == "active":
            return _json_error("该页面已启用，无须再次提交", 409)
        if status_now == "archived":
            current = _current_version_id(conn, page["org_unit_id"], page["slug"])
            return JSONResponse({
                "error": "这一版已归档，不能送审。要改就改现在的版本。",
                "current_interface_id": str(current) if current is not None else None,
            }, status_code=409)
        if not _is_page_author(page, principal):
            return _json_error("该页面非本人创建，不可代为提交审核：须由作者提交。", 403)
        conn.execute(
            """UPDATE oams.interfaces
                  SET status = 'pending', review_stage = 'department', review_note = NULL,
                      updated_at = now()
                WHERE interface_id = %s""", (interface_id,))
        app_name = _app_name_for(conn, principal)
        who = principal.get("display_name") or "该成员"
        reason = (f"通过 {app_name} 代表 {who} 提交了页面送审，等公司审"
                  if app_name else "提交了页面送审，等待公司审核")
        api.audit(conn, principal["member_id"], "interface.review_requested", "interface",
                  interface_id, reason, {"from": status_now, "to": "pending"},
                  metadata={"app_id": api.app_id_of(principal), "slug": page["slug"]})
    return JSONResponse({
        "interface_id": str(interface_id),
        "org_unit_id": str(page["org_unit_id"]),
        "slug": page["slug"],
        "name": page["name"],
        "status": "pending",
        "review_stage": "department",
        "version_no": page["version_no"],
        "author_member_id": str(page["created_by"]) if page["created_by"] else None,
        "url": f"/departments/{page['org_unit_id']}/{interface_id}",
    })


@router.post("/v1/interfaces/{interface_id}/review")
async def api_review_interface(request: Request, interface_id: UUID):
    """接入方替人签一版页面：和工作台那两颗按钮同一条判据，出口换成 JSON。

    审核是**人**的动作，所以这张票要有 `interfaces:review`（人在允许时勾的那一项），
    并且它代表的那个人本来就够审核权——应用签得不会比这个人多。谁签哪一级由
    `_review_refusal` 一个函数说了算，这里不另立规矩。
    """
    principal = _api_principal(request)
    try:
        payload = await request.json()
    except Exception:
        return _json_error("请求体必须是 JSON", 400)
    if not isinstance(payload, dict):
        return _json_error("请求体必须是 JSON 对象", 400)
    decision = str(payload.get("decision") or "").strip().lower()
    note = str(payload.get("note") or "").strip()
    reason_code = str(payload.get("reason_code") or "").strip() or None
    if decision not in ("approve", "reject"):
        return _json_error("decision 只能是 approve 或 reject")
    if decision == "reject" and not note:
        return _json_error("退回必须写明原因")
    if reason_code is not None and not review_rules.is_rejection_code(reason_code):
        return _json_error("未知的退回原因类型")
    api.require_app_scope(principal, "interfaces:review")
    with connection() as conn:
        powers = _review_powers(conn, principal)
        page = conn.execute(
            """SELECT interface_id, org_unit_id, name, slug, status, version_no, descriptor,
                      review_stage, updated_by, based_on
               FROM oams.interfaces WHERE interface_id = %s FOR UPDATE""",
            (interface_id,)).fetchone()
        if page is None:
            raise HTTPException(status_code=404, detail="页面不存在")
        refusal = _review_refusal(powers, page)
        if refusal is not None:
            raise HTTPException(status_code=403, detail=refusal)
        acting = _acting_stage(powers, page)
        if decision == "reject":
            _reject_page(conn, principal, page, note, reason_code, acting)
            saved = None
        else:
            saved, failed = _approve_page(conn, principal, page, note, acting)
            if failed:
                return _json_error(failed, 409)
        refreshed = conn.execute(
            """SELECT status, review_stage, version_no FROM oams.interfaces
                WHERE interface_id = %s""", (interface_id,)).fetchone()
    return JSONResponse({
        "interface_id": str(interface_id),
        "decision": decision,
        "saved": saved,
        "status": refreshed["status"],
        "review_stage": refreshed["review_stage"],
        "version_no": refreshed["version_no"],
        "acting": acting,
        "url": f"/departments/{page['org_unit_id']}/{interface_id}",
    })


def _require_any_app_scope(principal, *scopes):
    """应用票只要命中其中任意一个范围就放行（普通会话照旧按人判权）。"""
    if api.app_id_of(principal) is None:
        return None
    authorization = api.live_app_authorization(principal)
    if authorization is None:
        raise HTTPException(status_code=403, detail="该授权已被撤销或已到期")
    allowed = authorization["scopes"] or []
    if not any(scope in allowed for scope in scopes):
        wanted = "或".join(f"「{api.APP_SCOPE_LABELS.get(scope, scope)}」" for scope in scopes)
        raise HTTPException(status_code=403, detail=f"该接入方未获授权{wanted}")
    return authorization


@router.get("/v1/interfaces/{interface_id}")
def api_get_interface(request: Request, interface_id: UUID):
    """回读一页现在的状态与定义：送审之后用它确认 status 真变成了 pending。

    定义（字段、模块、版式）也在这里给：「照着一页做本部门一版」的起点是拿到那一页
    的定义，而外面能拿到它的唯一出口就是这个接口。条目内容不在这里——参考权只给
    定义，不给数据。

    「我把页面送审了」不是证据，回读到的 status 才是——外部 AI 自报完成不算数，
    所以给它一个不靠猜的出口。
    """
    principal = _api_principal(request)
    with connection() as conn:
        page = _page_for_app_or_reference(conn, principal, interface_id)
        _require_any_app_scope(principal, "interfaces:draft", "entries:read:dept")
        rights = security.interface_rights(conn, principal["member_id"],
                                          page["org_unit_id"], page["slug"]) or {}
        versions = conn.execute(
            """SELECT interface_id, version_no, status FROM oams.interfaces
                WHERE org_unit_id = %s AND slug = %s ORDER BY version_no DESC""",
            (page["org_unit_id"], page["slug"])).fetchall()
    return {
        "interface_id": str(page["interface_id"]),
        "org_unit_id": str(page["org_unit_id"]),
        "slug": page["slug"],
        "name": page["name"],
        "status": page["status"],
        "review_stage": page["review_stage"],
        "version_no": page["version_no"],
        "author_member_id": str(page["created_by"]) if page["created_by"] else None,
        "updated_at": page["updated_at"].isoformat() if page["updated_at"] else None,
        "versions": [{"interface_id": str(row["interface_id"]), "version_no": row["version_no"],
                      "status": row["status"]} for row in versions],
        "descriptor": page["descriptor"],
        # 「可作参考」的页也能读到这里：定义拿得到，条目拿不到。外部 AI 照着一页
        # 做自己的版本时靠的就是它，而 `can_read` 让它知道这一页自己打不开。
        "can_read": bool(rights.get("can_read")),
        "can_base": bool(rights.get("can_base")),
        "url": f"/departments/{page['org_unit_id']}/{page['interface_id']}",
    }


def _page_for_app(conn, principal, interface_id):
    """应用票能碰的页面：必须是这个人在部门范围内看得见的某一版。

    条目（读、写）走这里：**参考权不算**——参考只给定义，条目内容一概不给。
    """

    page = _one_page(conn, interface_id)
    if not can_access_org_unit(conn, principal["member_id"], page["org_unit_id"]):
        if not security.can_view_interface(conn, principal["member_id"],
                                          page["org_unit_id"], page["slug"]):
            raise HTTPException(
                status_code=403,
                detail="该部门不在授权范围内：本人岗位与被授权部门均不含该部门。")
    return page


def _page_for_app_or_reference(conn, principal, interface_id):
    """读**定义**时用的那一支：能打开，或者只拿到「可作参考」。

    参考权本来就是给定义的（`security.can_base_interface` 的 docstring 写着），所以
    定义出口认它；而条目出口认它就是一个泄漏，两边必须分开，不能图省事共用一个函数。
    """

    page = _one_page(conn, interface_id)
    if can_access_org_unit(conn, principal["member_id"], page["org_unit_id"]):
        return page
    rights = security.interface_rights(conn, principal["member_id"],
                                      page["org_unit_id"], page["slug"]) or {}
    if not (rights.get("can_read") or rights.get("can_base")):
        raise HTTPException(
            status_code=403,
            detail="该部门不在授权范围内：本人岗位与被授权部门均不含该部门。")
    return page


def _one_page(conn, interface_id):
    page = conn.execute("SELECT * FROM oams.interfaces WHERE interface_id = %s",
                        (interface_id,)).fetchone()
    if page is None:
        raise HTTPException(status_code=404, detail="页面不存在")
    return page


def _declared_entry_query(conn, principal, page, node, payload):
    descriptor = page["descriptor"] or {}
    params = params_of(node)
    query_key = str(params.get("query_key") or "").strip()
    declared = (descriptor.get("queries") or {}).get(query_key, {}) if query_key else {}
    effective = {**params, **(declared if isinstance(declared, dict) else {})}
    fields = [field for field in descriptor.get("fields") or []
              if isinstance(field, dict) and field.get("key")]
    fields_by_key = {field["key"]: field for field in fields}
    allowed_filters = {key for key in effective.get("filter", []) if key in fields_by_key}
    if effective.get("search") and "title" in fields_by_key:
        allowed_filters.add("title")
    raw_filters = payload.get("filters", {})
    if not isinstance(raw_filters, dict):
        raise HTTPException(status_code=422, detail="filters 必须是对象")
    if any(not isinstance(value, (str, int, float, bool)) for value in raw_filters.values()):
        raise HTTPException(status_code=422, detail="筛选值必须是文本或数字")
    filters = {key: str(value).strip() for key, value in raw_filters.items()
               if key in allowed_filters and str(value).strip()}
    search = payload.get("query", "").strip()[:RECORD_SEARCH_MAX]
    if not effective.get("search"):
        search = ""
    declared_sort = str(effective.get("sort") or "reported_at_desc")
    sort = payload.get("sort") or declared_sort
    if sort not in RECORD_SORTS:
        sort = declared_sort if declared_sort in RECORD_SORTS else "reported_at_desc"
    elif payload.get("sort") and sort != declared_sort:
        raise HTTPException(status_code=422, detail="排序方式须按页面声明使用")
    try:
        declared_page_size = int(effective.get("page_size") or RECORD_PAGE_SIZE)
        page_size = int(payload.get("page_size") or declared_page_size)
        if not 5 <= declared_page_size <= 50 or page_size > declared_page_size:
            raise HTTPException(status_code=422, detail="每页数量不能超过页面声明")
        page_size = min(declared_page_size, max(5, page_size))
        page_no = max(1, int(payload.get("page") or 1))
    except (TypeError, ValueError):
        raise HTTPException(status_code=422, detail="页码和每页数量必须是整数") from None
    show_mine = bool(effective.get("show_mine"))
    active_id = page["interface_id"]
    total = _record_count(conn, active_id=active_id, fields=fields_by_key,
                          member_id=principal["member_id"], show_mine=show_mine,
                          q=search or None, filters=filters)
    pages = max(1, (total + page_size - 1) // page_size)
    page_no = min(page_no, pages)
    rows = _record_entries(conn, active_id=active_id, fields=fields_by_key,
                           member_id=principal["member_id"], show_mine=show_mine,
                           q=search or None, filters=filters, sort=sort, limit=page_size,
                           offset=(page_no - 1) * page_size)
    projection = _record_fields(fields, effective.get("fields"))
    entries = []
    for row in rows:
        rendered = _record_row(row, projection, principal["member_id"])
        entries.append({"entry_id": str(row["entry_id"]), "title": row["title"],
                        "status": row["status"], "reported_at": row["reported_at"].isoformat()
                        if row["reported_at"] else None, "values": rendered["values"]})
    return {"state": "ready" if entries else "empty", "count": len(entries),
            "total": total, "page": page_no, "page_size": page_size,
            "pages": pages, "sort": sort, "filters": filters, "q": search,
            "entries": entries}


@router.post("/v1/interfaces/{interface_id}/queries/{module_key}")
async def api_execute_declared_query(request: Request, interface_id: UUID, module_key: str):
    """Run one declared query against the active page using its allowlisted projection."""
    principal = _api_principal(request)
    try:
        payload = await request.json()
    except Exception:
        raise HTTPException(status_code=400, detail="请求体必须是 JSON") from None
    allowed_input = {"query", "filters", "sort", "page", "page_size"}
    if not isinstance(payload, dict) or set(payload) - allowed_input:
        raise HTTPException(status_code=422, detail="只能提供查询词和页面声明的筛选条件")
    query = payload.get("query", "")
    if not isinstance(query, str) or len(query) > 200:
        raise HTTPException(status_code=422, detail="查询词须为不超过 200 字的文本")
    if not isinstance(payload.get("filters", {}), dict):
        raise HTTPException(status_code=422, detail="filters 必须是对象")
    with connection() as conn:
        page = _one_page(conn, interface_id)
        if not can_access_org_unit(conn, principal["member_id"], page["org_unit_id"]):
            raise HTTPException(status_code=403, detail="执行页面查询需要所属部门访问范围")
        if not security.can_view_interface(conn, principal["member_id"],
                                           page["org_unit_id"], page["slug"]):
            raise HTTPException(status_code=403, detail="没有查看此页面的权限")
        active_id = _current_version_id(conn, page["org_unit_id"], page["slug"])
        if active_id is None or str(active_id) != str(interface_id):
            raise HTTPException(status_code=404, detail="页面没有已启用版本")
        descriptor = page["descriptor"] or {}
        pending = list(descriptor.get("modules") or [])
        node = None
        while pending:
            candidate = pending.pop(0)
            if not isinstance(candidate, dict):
                continue
            if candidate.get("key") == module_key and candidate.get("type") in {
                    "external_lookup", "record_list"}:
                node = candidate
                break
            pending.extend(candidate.get("children") or [])
        if node is None:
            raise HTTPException(status_code=404, detail="页面没有这项已声明查询")
        api.require_app_scope(principal, "entries:read:dept" if node["type"] ==
                               "record_list" else "queries:execute")
        params = params_of(node)
        if node["type"] == "record_list":
            result = _declared_entry_query(conn, principal, page, node, payload)
            return {"interface_id": str(interface_id), "module_key": module_key,
                    "query_type": "entries", **result}
        source = settings.external_sources.get(params.get("source"))
        unit = _department_row(conn, page["org_unit_id"])
        sections = params.get("sections") or []
        address = f"{unit['org_code']}/{page['slug']}" if unit else ""
        if (not source or address not in source.pages or not sections
                or any(section not in source.sections for section in sections)):
            raise HTTPException(status_code=403, detail="此页面查询来源未获配置")
    result = await run_in_threadpool(external_sources.search, source, query, sections)
    if result.get("state") == "invalid":
        raise HTTPException(status_code=422, detail="查询词须为 1 至 100 字")
    return {"interface_id": str(interface_id), "module_key": module_key,
            "query_type": "external", **result}


@router.get("/v1/interfaces/{interface_id}/entries")
def api_list_entries(request: Request, interface_id: UUID, limit: int = 200):
    principal = _api_principal(request)
    limit = max(1, min(limit, 500))
    with connection() as conn:
        if not has_permission(conn, principal["member_id"], "workforce.reports", "read"):
            raise HTTPException(status_code=403, detail="读条目需要 workforce.reports 读权限")
        api.require_app_scope(principal, "entries:read:dept")
        page = _page_for_app(conn, principal, interface_id)
        initial_nodes = _record_nodes(page["descriptor"] or {})
        active_id = _current_version_id(conn, page["org_unit_id"], page["slug"])
        if active_id is None and (initial_nodes["record_list"] is not None
                                  or initial_nodes["record_detail"] is not None):
            return {"interface_id": str(interface_id), "slug": page["slug"],
                    "count": 0, "total": 0, "page": 1, "pages": 1, "entries": [],
                    "detail": None}
        if active_id is None:
            active_id = page["interface_id"]
        active_page = conn.execute(
            "SELECT * FROM oams.interfaces WHERE interface_id = %s", (active_id,)).fetchone()
        descriptor = active_page["descriptor"] or {}
        nodes = _record_nodes(descriptor)
        list_node, detail_node = nodes["record_list"], nodes["record_detail"]
        params = params_of(list_node) if list_node else {}
        query_key = str(params.get("query_key") or "").strip()
        query = (descriptor.get("queries") or {}).get(query_key, {}) if query_key else {}
        if not isinstance(query, dict):
            query = {}
        effective = {**params, **query}
        fields = [field for field in descriptor.get("fields") or []
                  if isinstance(field, dict) and field.get("key")]
        fields_by_key = {field["key"]: field for field in fields}
        declared_filters = [str(key) for key in (effective.get("filter") or [])
                            if isinstance(key, str) and key in fields_by_key]
        picked: dict[str, str] = {}
        filters_json = request.query_params.get("filters")
        if filters_json:
            try:
                parsed = json.loads(filters_json)
            except ValueError:
                raise HTTPException(status_code=400, detail="filters 必须是 JSON 对象") from None
            if not isinstance(parsed, dict):
                raise HTTPException(status_code=400, detail="filters 必须是 JSON 对象")
            picked = {str(key): str(value).strip() for key, value in parsed.items()
                      if key in declared_filters and isinstance(value, (str, int, float, bool))
                      and str(value).strip()}
        if not filters_json:
            for key in declared_filters:
                value = (request.query_params.get("f_" + key)
                         or request.query_params.get(key) or "").strip()
                if value:
                    picked[key] = value
        for pair in request.query_params.getlist("filter"):
            key, separator, value = pair.partition("=")
            if separator and key in declared_filters and value.strip():
                picked[key] = value.strip()
        q = (request.query_params.get("q") or "").strip()[:RECORD_SEARCH_MAX]
        if not effective.get("search"):
            q = ""
        declared_sort = str(effective.get("sort") or "reported_at_desc")
        sort = request.query_params.get("sort") or declared_sort
        if sort not in RECORD_SORTS:
            sort = declared_sort if declared_sort in RECORD_SORTS else "reported_at_desc"
        try:
            page_no = max(1, int(request.query_params.get("page") or 1))
            requested_size = int(request.query_params.get(
                "page_size") or effective.get("page_size") or RECORD_PAGE_SIZE)
            if list_node is not None:
                declared_size = min(50, max(5, int(effective.get("page_size") or RECORD_PAGE_SIZE)))
                page_size = min(limit, declared_size, max(5, requested_size))
            else:
                page_size = min(limit, 500, max(1, requested_size))
        except (TypeError, ValueError):
            raise HTTPException(status_code=400, detail="page、page_size 和 limit 必须是数字") from None
        show_mine = str(request.query_params.get("show_mine") or "").lower() in (
            "1", "true", "yes", "on") if "show_mine" in request.query_params else bool(
                effective.get("show_mine"))
        if list_node is not None:
            total = _record_count(conn, active_id=active_id, fields=fields_by_key,
                                  member_id=principal["member_id"], show_mine=show_mine,
                                  q=q or None, filters=picked)
        else:
            total = conn.execute(
                "SELECT count(*) AS n FROM oams.interface_entries "
                "WHERE interface_id = %s AND status_entry = 'active'",
                (str(active_id),)).fetchone()["n"]
        pages = max(1, (total + page_size - 1) // page_size)
        page_no = min(page_no, pages)
        rows = (_record_entries(conn, active_id=active_id, fields=fields_by_key,
                                member_id=principal["member_id"], show_mine=show_mine,
                                q=q or None, filters=picked, sort=sort, limit=page_size,
                                offset=(page_no - 1) * page_size)
                if list_node is not None else conn.execute(
                    "SELECT " + RECORD_COLUMNS + ", m.display_name AS reporter_name, "
                    "e.revision, %s AS version_no "
                    "FROM oams.interface_entries e LEFT JOIN oams.workforce_members m "
                    "ON m.member_id = e.reported_by "
                    "WHERE e.interface_id = %s AND e.status_entry = 'active' "
                    "ORDER BY e.reported_at DESC LIMIT %s OFFSET %s",
                    (active_page["version_no"], str(active_id), page_size,
                     (page_no - 1) * page_size)).fetchall())
        choices = _field_choices(conn, descriptor, page.get("org_unit_id"))
        detail = None
        entry_arg = (request.query_params.get("entry_id") or "").strip()
        if entry_arg:
            if detail_node is None:
                raise HTTPException(status_code=400, detail="此页面没有声明记录详情")
            try:
                wanted_entry = UUID(entry_arg)
            except ValueError:
                raise HTTPException(status_code=400, detail="entry_id 格式不正确") from None
            detail_row = conn.execute(
                "SELECT " + RECORD_COLUMNS + ", m.display_name AS reporter_name, "
                "e.revision, %s AS version_no "
                "FROM oams.interface_entries e LEFT JOIN oams.workforce_members m "
                "ON m.member_id = e.reported_by "
                "WHERE e.entry_id = %s AND e.interface_id = %s AND e.status_entry = 'active'",
                (active_page["version_no"], wanted_entry, str(active_id))).fetchone()
            if detail_row is not None:
                detail_fields = _record_fields(fields, params_of(detail_node).get("fields"))
                detail = _record_row(detail_row, detail_fields, principal["member_id"],
                                     choices=choices)
        # 每条记录挂着的凭证：一次查完，别一条一条问——清单一动就是上百条。
        files_by_entry = evidence_files.for_entries(conn, [row["entry_id"] for row in rows])
    status_map = descriptor.get("status_map", {})
    status_field = next((f.get("key") for f in fields if f.get("map_to") == "status"), None)
    entries = []
    for row in rows:
        rendered = _record_row(row, _record_fields(fields, effective.get("fields")),
                               principal["member_id"], choices=choices)
        item = {key: (str(row[key]) if key == "entry_id" else row[key])
                for key in ("entry_id", "title", "note", "evidence", "progress_value")}
        item["interface_id"] = str(active_id)
        item["status_entry"] = row.get("status_entry") or "active"
        item["entry_mode"] = row.get("entry_mode") or "live"
        item["values"] = rendered["values"]
        item["status"] = row["status"]
        item["status_word"] = ((row["extra"] or {}).get(status_field) if status_field else None) \
            or next((word for word, state in status_map.items() if state == row["status"]), None) \
            or row["status"]
        item["version_no"] = active_page.get("version_no")
        item["revision"] = row.get("revision")
        item["reported_at"] = row["reported_at"].isoformat() if row["reported_at"] else None
        item["extra"] = row["extra"] or {}
        # 凭证文件（2026-11-13）：AI 挂上去的图片/PDF。`url` 是站内地址，
        # 打开时还要过头一道「你能不能读这一页」的检查，不是外链。
        item["files"] = files_by_entry.get(item["entry_id"], [])
        # 这条记录现在能做哪几个动作：AI 读完就知道下一步能调什么，不必猜动作名。
        # 与工作台同一个口径（`entry_actions` + `action_applies`），不另写一套。
        item["actions"] = [action.get("key") for action in entry_actions(descriptor)
                           if action_applies(action, item["status_word"])]
        entries.append(item)
    return {"interface_id": str(active_id), "slug": page["slug"], "count": len(entries),
            "total": total, "page": page_no, "pages": pages, "page_size": page_size,
            "sort": sort, "filters": picked, "q": q, "entries": entries,
            "detail": detail}


@router.post("/v1/interfaces/{interface_id}/entries", status_code=201)
async def api_create_entry(request: Request, interface_id: UUID):
    principal = _api_principal(request)
    try:
        payload = await request.json()
    except Exception:
        return _json_error("请求体必须是 JSON", 400)
    if not isinstance(payload, dict):
        return _json_error("请求体必须是 JSON 对象", 400)
    values = payload.get("values") if isinstance(payload.get("values"), dict) else payload
    with connection() as conn:
        if not (has_permission(conn, principal["member_id"], "workforce.reports", "read")
                and has_permission(conn, principal["member_id"], "workforce.reports", "submit")):
            raise HTTPException(status_code=403, detail="填报条目需要 workforce.reports 读写权限")
        api.require_app_scope(principal, "entries:write")
        page = conn.execute("SELECT * FROM oams.interfaces WHERE interface_id = %s FOR UPDATE",
                            (interface_id,)).fetchone()
        if page is None:
            raise HTTPException(status_code=404, detail="页面不存在")
        if not can_access_org_unit(conn, principal["member_id"], page["org_unit_id"]):
            if not security.can_fill_interface(conn, principal["member_id"],
                                              page["org_unit_id"], page["slug"]):
                raise HTTPException(
                    status_code=403,
                    detail="该页面对本部门只读：可查看，不可填表；填写由页面所属部门负责。")
        if page["status"] == "archived":
            return _json_error("该版本已归档，不可继续填写：请先打开该页面当前版本。", 409)
        descriptor = page["descriptor"] or {}
        fields = [field for field in descriptor.get("fields", [])
                  if isinstance(field, dict) and field.get("key")]
        standard, extra, problem = _read_entry_form(fields, descriptor.get("status_map", {}),
                                                    _JsonForm(values), conn=conn,
                                                    interface_id=page["interface_id"],
                                                    org_unit_id=page.get("org_unit_id"))
        if problem is not None:
            return _json_error(problem)
        mode = _entry_mode_for(page["status"])
        columns = dict(standard)
        columns["extra"] = Jsonb(extra)
        columns["reported_by"] = principal["member_id"]
        columns["entry_mode"] = mode
        keys = ", ".join(columns)
        placeholders = ", ".join(["%s"] * len(columns))
        entry = conn.execute(
            "INSERT INTO oams.interface_entries (interface_id, " + keys + ") VALUES (%s, "
            + placeholders + ") RETURNING entry_id, title, status, note, evidence, reported_at, revision",
            (interface_id, *columns.values())).fetchone()
        app_name = _app_name_for(conn, principal) or "接入方"
        wrote = "本页现行的条目" if mode == "live" else "草稿版里的条目"
        api.audit(conn, principal["member_id"], "interface_entry.created", "interface_entry",
                  entry["entry_id"],
                  f"通过 {app_name} 代表 {principal.get('display_name') or '该成员'} 记了一条"
                  f"「{entry['title']}」（{wrote}）",
                  dict(entry, app_id=api.app_id_of(principal)),
                  metadata={"app_id": api.app_id_of(principal)})
    return JSONResponse({
        "entry_id": str(entry["entry_id"]),
        "interface_id": str(interface_id),
        "title": entry["title"],
        "status": entry["status"],
        "entry_mode": mode,
        "status_entry": "active",
        "revision": entry["revision"],
        "extra": extra,
    }, status_code=201)


@router.get("/v1/pages")
def api_department_interfaces(request: Request, org_code: str = ""):
    """应用看一个部门里有哪些页面。

    AI 不该从人嘴里抄 `interface_id`：它拿着一张票，票代表的那个人本来就看得见
    自己部门的页面清单。这里给的就是那份清单（草稿也在内，并标出状态），
    拿到 `interface_id` 之后再用 `/v1/interfaces/{id}` 读定义、读条目。

    只给**部门范围内**的页：别人开给你的「参考页」不在这里，走 `/v1/me` 的
    `reference_pages`——那批页只给定义，不给条目，混在一起会让人以为也能填。
    """
    principal = _api_principal(request)
    with connection() as conn:
        unit = conn.execute(
            """SELECT org_unit_id, org_code, name FROM oams.org_units
                WHERE upper(org_code) = upper(%s) AND status = 'active'""",
            ((org_code or "").strip(),)).fetchone()
        if unit is None:
            return _json_error(f"部门不存在：{org_code}——部门码取自 /v1/me 的 "
                               "writable_org_units 里取")
        # 读页面清单与读条目同一条范围：`interfaces:draft`（要建页的人）或
        # `entries:read:dept`（只看不建的人）。两个都没有就是没被允许读这一部门。
        _require_any_app_scope(principal, "interfaces:draft", "entries:read:dept")
        if _resolve_department(conn, principal, unit["org_unit_id"]) is None:
            raise HTTPException(
                status_code=403,
                detail="不在该部门范围内：如需以他人开放的参考页为基础，请使用 /v1/me 的 "
                       "reference_pages")
        rows = _department_pages(conn, unit["org_unit_id"])
    pages = [{
        "interface_id": str(row["interface_id"]),
        "slug": row["slug"],
        "name": row["name"],
        "status": row["status"],
        "version_no": row["version_no"],
        "entry_count": row["entry_count"],
        "url": f"/departments/{unit['org_unit_id']}/{row['interface_id']}",
    } for row in rows]
    return {"org_unit_code": unit["org_code"], "name": unit["name"],
            "count": len(pages), "pages": pages}


@router.patch("/v1/interfaces/{interface_id}/entries/{entry_id}")
async def api_edit_entry(request: Request, interface_id: UUID, entry_id: UUID):
    """编辑一条现行记录；网页与接入方共用同一 revision 和审计逻辑。"""
    principal = _api_principal(request)
    try:
        payload = await request.json()
    except Exception:
        return _json_error("请求体必须是 JSON", 400)
    if not isinstance(payload, dict):
        return _json_error("请求体必须是 JSON 对象", 400)
    with connection() as conn:
        if not (has_permission(conn, principal["member_id"], "workforce.reports", "read")
                and has_permission(conn, principal["member_id"], "workforce.reports", "submit")):
            raise HTTPException(status_code=403, detail="修改条目需要 workforce.reports 读写权限")
        api.require_app_scope(principal, "entries:write")
        try:
            page = _page_for_app(conn, principal, interface_id)
        except HTTPException:
            raise
        if page["status"] == "archived":
            return _json_error("该版本已归档，不可修改记录：请先打开该页面当前版本。", 409)
        # 最终编辑者判定由共享函数完成：提交人、页面填报者、所属部门管理员
        # 三者取并集；这里不能先用页面的 can_fill 把提交人挡掉。
        try:
            outcome = _edit_entry(conn, principal, page, entry_id, payload)
        except _EntryEditRefused as refused:
            return _json_error(str(refused), refused.status_code)
    outcome.update({"interface_id": str(interface_id), "slug": page["slug"],
                    "url": f"/departments/{page['org_unit_id']}/{interface_id}"})
    return JSONResponse(outcome)


@router.post("/v1/interfaces/{interface_id}/entries/{entry_id}/actions")
async def api_entry_action(request: Request, interface_id: UUID, entry_id: UUID):
    """应用替人按一下记录上的动作（通过／驳回这一类，动作由页面自己声明）。

    与网页那颗按钮走**同一个函数**（`_apply_entry_action`），所以判据、审计、
    落成哪个标准态都一样：票能做的等于这个人能做的，不多一分。这张票要有
    `entries:write`（和填报同一条范围）——按动作就是在改记录。
    """
    principal = _api_principal(request)
    try:
        payload = await request.json()
    except Exception:
        return _json_error("请求体必须是 JSON", 400)
    if not isinstance(payload, dict):
        return _json_error("请求体必须是 JSON 对象")
    action = str(payload.get("action") or "").strip()
    note = str(payload.get("note") or "").strip()
    if not action:
        return _json_error("action 是必填的：这一页有哪些动作从 oams_page_definition 取")
    with connection() as conn:
        if not (has_permission(conn, principal["member_id"], "workforce.reports", "read")
                and has_permission(conn, principal["member_id"], "workforce.reports", "submit")):
            raise HTTPException(status_code=403, detail="改记录状态需要 workforce.reports 读写权限")
        api.require_app_scope(principal, "entries:write")
        page = _one_page(conn, interface_id)
        if page["status"] == "archived":
            return _json_error("该版本已归档，不可修改记录：请先打开该页面当前版本。", 409)
        if not can_access_org_unit(conn, principal["member_id"], page["org_unit_id"]):
            if not security.can_fill_interface(conn, principal["member_id"],
                                              page["org_unit_id"], page["slug"]):
                raise HTTPException(
                    status_code=403,
                    detail="该页面对本部门只读：可查看，不可修改记录。")
        entry = conn.execute(
            """SELECT entry_id, title, status, extra, interface_id
                 FROM oams.interface_entries
                WHERE entry_id = %s AND interface_id = %s AND status_entry = 'active'""",
            (entry_id, interface_id)).fetchone()
        if entry is None:
            return _json_error("这条记录不在这里：条目编号要来自这一版的条目清单", 404)
        try:
            outcome = _apply_entry_action(conn, principal, page, entry, action, note)
        except _EntryActionRefused as refused:
            return _json_error(str(refused), 409)
    outcome.update({"interface_id": str(interface_id), "slug": page["slug"],
                    "url": f"/departments/{page['org_unit_id']}/{interface_id}"})
    return JSONResponse(outcome)


# ---------------------------------------------------------------------------
# 凭证文件（2026-11-13）：一条记录挂几张图片或 PDF，只有读得到这条记录的人能打开
# ---------------------------------------------------------------------------


async def _uploaded_bytes(request: Request) -> tuple[str, bytes]:
    """收一份上传，回 (原始文件名, 字节)；两种夹子都认。

    表单上传（`multipart/form-data`）与 JSON（`{"filename": ..., "content_base64": ...}`）
    给同一件事开了两扇门：网页与 curl 用前者，MCP 工具用后者。判类型不看这里的
    `content_type`，一律交给 `evidence_files.check()` 看头几个字节。
    """

    content_type = (request.headers.get("content-type") or "").lower()
    if "multipart/form-data" in content_type:
        form = await request.form()
        upload = form.get("file")
        if upload is None or isinstance(upload, str):
            raise evidence_files.FileRefused("没有收到文件：表单里的字段名要叫 file。")
        return str(getattr(upload, "filename", "") or ""), await upload.read()
    if "application/json" in content_type:
        try:
            payload = await request.json()
        except Exception:
            raise evidence_files.FileRefused("请求体不是合法 JSON。")
        if not isinstance(payload, dict):
            raise evidence_files.FileRefused("请求体必须是 JSON 对象。")
        raw = payload.get("content_base64")
        if not isinstance(raw, str) or not raw.strip():
            raise evidence_files.FileRefused(
                "JSON 上传要给 content_base64（文件内容的 base64），文件名给 filename。")
        import base64
        try:
            return str(payload.get("filename") or ""), base64.b64decode(raw, validate=True)
        except Exception:
            raise evidence_files.FileRefused("content_base64 解不开：要标准 base64。")
    raise evidence_files.FileRefused(
        "上传要用 multipart/form-data（字段 file）或 application/json（content_base64）。")


@router.post("/v1/interfaces/{interface_id}/entries/{entry_id}/files", status_code=201)
async def api_attach_file(request: Request, interface_id: UUID, entry_id: UUID):
    """给一条记录挂一份凭证：图片（PNG/JPG/WebP）或 PDF，单份不超过 8 MB。

    票要有 `entries:write`（和填报同一条范围）——挂凭证就是在往这条记录里补东西。
    文件落在站点本机目录，库里只记一行；下载地址 `/files/{id}` 按「能不能读这一页
    的条目」判，所以**不要**把这个地址当外链贴出去：它对着人给，人登录了才打得开。
    """
    principal = _api_principal(request)
    try:
        filename, data = await _uploaded_bytes(request)
    except evidence_files.FileRefused as refused:
        return _json_error(str(refused))
    with connection() as conn:
        if not (has_permission(conn, principal["member_id"], "workforce.reports", "read")
                and has_permission(conn, principal["member_id"], "workforce.reports", "submit")):
            raise HTTPException(status_code=403, detail="挂凭证需要 workforce.reports 读写权限")
        api.require_app_scope(principal, "entries:write")
        page = _page_for_app(conn, principal, interface_id)
        if page["status"] == "archived":
            return _json_error("该版本已归档，不可上传凭证：请先打开该页面当前版本。", 409)
        if not can_access_org_unit(conn, principal["member_id"], page["org_unit_id"]):
            if not security.can_fill_interface(conn, principal["member_id"],
                                              page["org_unit_id"], page["slug"]):
                raise HTTPException(
                    status_code=403,
                    detail="该页面对本部门只读：可查看，不可上传凭证。")
        entry = conn.execute(
            """SELECT entry_id, title FROM oams.interface_entries
                WHERE entry_id = %s AND interface_id = %s AND status_entry = 'active'""",
            (entry_id, interface_id)).fetchone()
        if entry is None:
            return _json_error("这条记录不在这里：条目编号要来自这一版的条目清单", 404)
        try:
            stored = evidence_files.save(
                conn, entry_id=entry_id, interface_id=interface_id,
                org_unit_id=page["org_unit_id"], member_id=principal["member_id"],
                filename=filename, data=data,
                uploaded_via="agent" if api.app_id_of(principal) else "human")
        except evidence_files.FileRefused as refused:
            return _json_error(str(refused))
        app_name = _app_name_for(conn, principal) or "接入方"
        api.audit(conn, principal["member_id"], "interface_entry.file_attached", "interface_entry",
                  entry_id,
                  f"通过 {app_name} 给「{entry['title']}」挂了一份凭证「{stored['filename']}」",
                  dict(stored), metadata={"app_id": api.app_id_of(principal)})
    return JSONResponse({
        "file_id": str(stored["file_id"]),
        "entry_id": str(entry_id),
        "interface_id": str(interface_id),
        "filename": stored["filename"],
        "content_type": stored["content_type"],
        "byte_size": stored["byte_size"],
        "sha256": stored["sha256"],
        "url": f"/files/{stored['file_id']}",
    }, status_code=201)


@router.get("/files/{file_id}")
def file_download(request: Request, file_id: UUID):
    """打开一份凭证：先认你是谁，再问你能不能读这一页的条目。

    **这道门就是隐私边界**：凭证是病假条、发票、合同照片，地址不能像图床那样
    谁拿到谁能开。能打开它的人，和能在条目清单里看见这条记录的人，是同一批。
    """

    principal = _api_principal(request)
    # 票要有读条目或填条目其中之一：只被允许建页的票，不该借此看见别人部门的凭证。
    _require_any_app_scope(principal, "entries:read:dept", "entries:write")
    with connection() as conn:
        stored = evidence_files.one(conn, file_id)
        if stored is None:
            raise HTTPException(status_code=404, detail="没有这份凭证，或者它已经被撤下了")
        _page_for_app(conn, principal, stored["interface_id"])
        page = _one_page(conn, stored["interface_id"])
        target = evidence_files.path_for(file_id)
    if not target.exists():
        raise HTTPException(status_code=404, detail="这份凭证的记录还在，文件却不在盘上——"
                                                    "请站点维护的人看一眼备份")
    return FileResponse(
        target, media_type=stored["content_type"], filename=stored["filename"],
        headers={
            # 文件名里有中文，走 RFC 5987；不给浏览器猜类型的机会，也不让它缓存到别人那。
            "Content-Disposition": "inline; filename*=UTF-8''"
                                   + urllib.parse.quote(stored["filename"]),
            "X-Content-Type-Options": "nosniff",
            "Cache-Control": "private, no-store",
        })


@router.post("/departments/{org_unit_id}/{interface_id}/entries/{entry_id}/image")
async def entry_attach_image(request: Request, org_unit_id: UUID, interface_id: UUID,
                             entry_id: UUID, csrf: str = Form(...),
                             file: UploadFile = File(...)):
    """人自己把一张图传上去，拿回来的地址就能填进图片块。

    门与凭证那条完全一致（同一个部门、同一页、同一条记录、同一个写权），差别只有
    类型：这里只收 PNG/JPG/WebP。传完 303 回页面并带 `?saved=image`，地址在页面上
    显示成 `/images/<id>`——那是本站的取图口，打开时还要再判一次权限。
    """
    try:
        principal = _require(request, "workforce.reports", "read")
        _require(request, "workforce.reports", "submit")
    except _NotSignedIn:
        return RedirectResponse(url="/login?next=/departments", status_code=302)
    except _NotPermitted:
        return _denied(request, "传图需要 workforce.reports/read 与 submit 权限。")
    api.require_app_scope(principal, "entries:write")
    _check_form_token(request, csrf, ENTRY_FILE_PURPOSE)
    base = f"/departments/{org_unit_id}/{interface_id}"
    # 选完文件就传、传完就地回显，所以页面上那颗按钮带 `Accept: application/json`：
    # 同样一条地址，要 JSON 的回一句 {url, filename}，不带的仍 303 回页面（没有脚本也能用）。
    wants_json = "application/json" in request.headers.get("accept", "")

    def _refuse(why: str):
        if wants_json:
            return JSONResponse({"error": why}, status_code=400)
        return RedirectResponse(url=base + "?error=" + urllib.parse.quote(why),
                                status_code=303)

    try:
        data = await file.read()
    except Exception:  # noqa: BLE001 - 读上传流出错只可能来自客户端断线
        return _refuse("这张图没读上来，再传一次。")
    with connection() as conn:
        unit = _resolve_department(conn, principal, org_unit_id)
        if unit is None:
            return _denied(request, "不在该部门范围内。")
        page = _page_version(conn, org_unit_id, interface_id)
        if page is None:
            return _denied(request, "该页面不存在或不属于该部门。")
        can_view, can_fill = _page_access(conn, principal, page)
        if not can_view:
            return _denied(request, "不在该部门范围内。")
        if not can_fill:
            return _denied(request, "该页面仅可查看，不可传图：归所属部门管理。")
        if page["status"] == "archived":
            return _archived_writer_response(org_unit_id, page, conn)
        entry = conn.execute(
            """SELECT e.entry_id, e.title FROM oams.interface_entries e
                WHERE e.entry_id = %s AND e.interface_id IN (
                    SELECT v.interface_id FROM oams.interfaces v
                     WHERE v.org_unit_id = %s AND v.slug = %s)""",
            (entry_id, org_unit_id, page["slug"])).fetchone()
        if entry is None:
            return _denied(request, "找不到这条记录。")
        try:
            evidence_files.check_image(data)
        except evidence_files.FileRefused as refused:
            return _refuse(str(refused))
        try:
            stored = evidence_files.save(
                conn, entry_id=entry_id, interface_id=interface_id,
                org_unit_id=page["org_unit_id"], member_id=principal["member_id"],
                filename=file.filename or "", data=data, uploaded_via="human")
        except evidence_files.FileRefused as refused:
            return _refuse(str(refused))
        api.audit(conn, principal["member_id"], "interface_entry.image_added", "interface_entry",
                  entry_id,
                  f"给「{entry['title']}」传了一张图「{stored['filename']}」",
                  dict(stored, via="human",
                       url=evidence_files.image_url(stored["file_id"])))
        image_url = evidence_files.image_url(stored["file_id"])
    if wants_json:
        return JSONResponse({"url": image_url, "filename": stored["filename"],
                             "content_type": stored.get("content_type")})
    return RedirectResponse(url=base + "?saved=image", status_code=303)


@router.post("/v1/interfaces/{interface_id}/entries/{entry_id}/image", status_code=201)
async def api_attach_image(request: Request, interface_id: UUID, entry_id: UUID):
    """接入方给一条记录传一张图（PNG/JPG/WebP），返回 `/images/<id>`。

    票要 `entries:write`，判范围的口径与挂凭证同一条；不接 PDF——PDF 走
    `/files`，图片块画不出来。返回的 `url` 是本站取图口，可以直接写进记录或图片块：
    它对着人给，人登录了、能读这一页才打得开，**不要**当外链贴到别处。
    """
    principal = _api_principal(request)
    try:
        filename, data = await _uploaded_bytes(request)
    except evidence_files.FileRefused as refused:
        return _json_error(str(refused))
    try:
        evidence_files.check_image(data)
    except evidence_files.FileRefused as refused:
        return _json_error(str(refused))
    with connection() as conn:
        if not (has_permission(conn, principal["member_id"], "workforce.reports", "read")
                and has_permission(conn, principal["member_id"], "workforce.reports", "submit")):
            raise HTTPException(status_code=403, detail="传图需要 workforce.reports 读写权限")
        api.require_app_scope(principal, "entries:write")
        page = _page_for_app(conn, principal, interface_id)
        if page["status"] == "archived":
            return _json_error("该版本已归档，不可传图：请先打开该页面当前版本。", 409)
        if not can_access_org_unit(conn, principal["member_id"], page["org_unit_id"]):
            if not security.can_fill_interface(conn, principal["member_id"],
                                              page["org_unit_id"], page["slug"]):
                raise HTTPException(status_code=403,
                                    detail="该页面对本部门只读：可查看，不可传图。")
        entry = conn.execute(
            """SELECT entry_id, title FROM oams.interface_entries
                WHERE entry_id = %s AND interface_id = %s AND status_entry = 'active'""",
            (entry_id, interface_id)).fetchone()
        if entry is None:
            return _json_error("这条记录不在这里：条目编号要来自这一版的条目清单", 404)
        try:
            stored = evidence_files.save(
                conn, entry_id=entry_id, interface_id=interface_id,
                org_unit_id=page["org_unit_id"], member_id=principal["member_id"],
                filename=filename, data=data,
                uploaded_via="agent" if api.app_id_of(principal) else "human")
        except evidence_files.FileRefused as refused:
            return _json_error(str(refused))
        url = evidence_files.image_url(stored["file_id"])
        app_name = _app_name_for(conn, principal) or "接入方"
        api.audit(conn, principal["member_id"], "interface_entry.image_added", "interface_entry",
                  entry_id,
                  f"通过 {app_name} 给「{entry['title']}」传了一张图「{stored['filename']}」",
                  dict(stored, url=url), metadata={"app_id": api.app_id_of(principal)})
    return JSONResponse({
        "file_id": str(stored["file_id"]),
        "entry_id": str(entry_id),
        "interface_id": str(interface_id),
        "filename": stored["filename"],
        "content_type": stored["content_type"],
        "byte_size": stored["byte_size"],
        "url": url,
    }, status_code=201)


@router.get("/images/{file_id}")
def image_download(request: Request, file_id: UUID):
    """取一张图：与凭证同一个门，只多一条「它得真是图」。

    进 <img src> 的地址带浏览器会话，权限按「能不能读这一页的条目」判；把 PDF 的
    id 拼到 /images 上不会蒙混过去——这一层再看一次类型，不是图就 404，不让浏览器
    在一个叫「图片」的地址上执行别的东西。
    """
    principal = _api_principal(request)
    _require_any_app_scope(principal, "entries:read:dept", "entries:write")
    with connection() as conn:
        stored = evidence_files.one(conn, file_id)
        if stored is None or stored["content_type"] not in evidence_files.IMAGE_TYPES:
            raise HTTPException(status_code=404, detail="没有这张图，或者它不是图片")
        _page_for_app(conn, principal, stored["interface_id"])
        target = evidence_files.path_for(file_id)
    if not target.exists():
        raise HTTPException(status_code=404, detail="这张图的记录还在，文件却不在盘上——"
                                                    "请站点维护的人看一眼备份")
    return FileResponse(
        target, media_type=stored["content_type"],
        headers={
            "Content-Disposition": "inline; filename*=UTF-8''"
                                   + urllib.parse.quote(stored["filename"]),
            "X-Content-Type-Options": "nosniff",
            "Cache-Control": "private, no-store",
        })


# ── 活动（一场会）：三屏 ───────────────────────────────────────────────
# 契约 docs/architecture/activity-sessions.md §4。表结构与读写都在 oams.activity，
# 这里只把它的三个视图模型接到模板上，并给表单与轮询接路由。延迟 import：
# activity 还没落盘时，站上其它页照常起，只有活动页报错。


def _activity_module():
    from . import activity as mod

    return mod


def _activity_uuid(raw: str) -> UUID:
    try:
        return UUID(raw)
    except (ValueError, AttributeError):
        raise HTTPException(status_code=404, detail="没有这场活动")


def _activity_or_404(conn, activity_id: UUID) -> None:
    """这场活动在不在。不在给 404，别退成一句「回看板」；判据问 activity，不在这里拼 SQL。"""
    try:
        _activity_module().get_activity(conn, activity_id)
    except _activity_module().ActivityError:
        raise HTTPException(status_code=404, detail="没有这场活动")


def _activity_signed_in(request: Request):
    """返回 (member, 需要时给调用方的跳转)。"""
    member = _member(request)
    return member


def _activity_redirect_to_login(activity_id: str) -> RedirectResponse:
    return RedirectResponse(url=f"/login?next=/activities/{activity_id}", status_code=302)


def _activity_neighbours(conn, view: dict[str, Any], member_id: Any) -> tuple[dict | None, dict | None]:
    """上一项 / 下一项：只有主持人看得见那两颗按钮，所以只给主持人算。"""
    if not view.get("can_host") or view.get("current") is None:
        return None, None
    items = _activity_module().host_screen(conn, view["activity"]["activity_id"], member_id)["items"]
    for index, item in enumerate(items):
        if item["item_id"] == view["current"]["item_id"]:
            prev_item = items[index - 1] if index > 0 else None
            next_item = items[index + 1] if index + 1 < len(items) else None
            return prev_item, next_item
    return None, None


def _activity_vote_view(conn, activity_id: UUID, member_id: Any) -> dict[str, Any]:
    """投票屏的模板上下文：把 activity.vote_screen 的键摊成模板直接读的那几个。"""
    view = _activity_module().vote_screen(conn, activity_id, member_id)
    current = view["current"]
    prev_item, next_item = _activity_neighbours(conn, view, member_id)
    return {
        "activity": view["activity"],
        "item": current,
        "index": view["index"],
        "total": view["total"],
        "options": view["options"],
        "counts": view["counts"],
        "my_value": view["my_value"],
        "voted": view["rated"],
        "participants": view["participants"],
        "can_vote": view["can_vote"],
        "can_host": view["can_host"],
        "is_participant": view["is_participant"],
        "prev": prev_item,
        "next": next_item,
        "polling": view["activity"]["status"] == "live" and current is not None,
    }


def _activity_host_rows(conn, activity_id: UUID, member_id: Any) -> dict[str, Any]:
    screen = _activity_module().host_screen(conn, activity_id, member_id)
    items = screen["items"]
    rows = []
    for index, item in enumerate(items):
        rows.append({
            "item": item,
            "counts": item["counts"],
            "voted": item["rated"],
            "current": item["item_id"] == screen["current_item_id"],
            "first": index == 0,
            "last": index == len(items) - 1,
        })
    return {
        "activity": screen["activity"],
        "options": screen["options"],
        "rows": rows,
        "participants": len(screen["participants"]),
    }


def _activity_people_view(conn, activity_id: UUID, member_id: Any, *,
                          note: str | None = None, error: str | None = None) -> dict[str, Any]:
    """控制台「参与 N 人」点开的名单：本部门在岗的人＋已经进来的人，各自加还是移。

    先走 host_screen 做主人校验：不是主持人连名单都拿不到。
    这里只回答「这场里是谁、他投了几项」，不返回任何人的单条选值。
    """
    screen = _activity_module().host_screen(conn, activity_id, member_id)
    activity = screen["activity"]
    joined = {row["member_id"]: row for row in screen["participants"]}
    votes = {row["member_id"]: row["votes"] for row in conn.execute(
        """SELECT member_id, count(*) AS votes FROM oams.activity_votes
            WHERE activity_id = %s GROUP BY member_id""",
        (activity_id,)).fetchall()}
    people = []
    for row in _activity_department_members(conn, activity["org_unit_id"]):
        inside = joined.get(row["member_id"])
        people.append({
            "member_id": row["member_id"],
            "name": row["display_name"],
            "joined": inside is not None,
            "host": bool(inside is not None and inside["role"] == "host"),
            "votes": votes.get(row["member_id"], 0),
        })
    listed = {person["member_id"] for person in people}
    for pid, inside in joined.items():
        if pid in listed:
            continue
        people.append({
            "member_id": pid,
            "name": inside["display_name"],
            "joined": True,
            "host": inside["role"] == "host",
            "votes": votes.get(pid, 0),
        })
    return {
        "activity": activity,
        "people": people,
        "joined_count": len(joined),
        "note": note,
        "error": error,
    }


def _activity_error(request: Request, exc: Exception):
    """活动自己的拒绝（不在参与人名单、当前不在这一项…）要看得见，不能静默。"""
    return _denied(request, str(exc))


# ── 活动列表：本部门的活动，一行一场 ─────────────────────────────────
_ACTIVITY_STATUS_TEXT = {"draft": "未开始", "live": "进行中", "ended": "已结束"}


def _activity_department_members(conn, org_unit_id: Any) -> list[Any]:
    """本部门在岗的人（编号＋姓名）：新建一场时他们就是参与人，控制台的名单也用这份。

    契约 §2「本轮＝本组织成员」，所以建的人不用再挑名单；名单以后要放宽也改这里。
    姓名一并取回来是因为控制台那张名单要认人——只取编号就只能显示一串号。
    """
    return conn.execute(
        """SELECT DISTINCT m.member_id, m.display_name
             FROM oams.workforce_members m
             JOIN oams.position_assignments a USING (member_id)
             JOIN oams.positions p USING (position_id)
             JOIN oams.org_units o USING (org_unit_id)
            WHERE o.org_unit_id = %s AND m.employment_status = 'active'
            ORDER BY m.display_name""",
        (org_unit_id,)).fetchall()


def _activity_create_units(conn, member_id: Any) -> list[dict[str, Any]]:
    """能在这里建活动的部门（本人是这些部门的管理员）。空列表＝不给「新建」。

    公司本级的人管全部部门，但他的岗位挂在公司那一级，`administered_org_unit_ids`
    只会给出那一个——所以这一档单独摊成全部在用部门，别让管理员反倒建不了。
    """
    if security.has_company_scope(conn, member_id):
        unit_ids = {row["org_unit_id"] for row in conn.execute(
            "SELECT org_unit_id FROM oams.org_units WHERE status = 'active'").fetchall()}
    else:
        unit_ids = security.administered_org_unit_ids(conn, member_id)
    if not unit_ids:
        return []
    rows = conn.execute(
        """SELECT org_unit_id, org_code, name FROM oams.org_units
            WHERE org_unit_id = ANY(%s::uuid[]) AND status = 'active'
              AND unit_type <> 'company'
            ORDER BY name""", (list(unit_ids),)).fetchall()
    return [dict(row) for row in rows]


def _activity_list_view(conn, member, org_code: str | None) -> dict[str, Any]:
    """列表页的模板上下文。

    一行一场：「当前第几项」从活动自己的项里数，不在这儿再拼一遍 SQL；「参与人数」
    是后端算好的。看得见哪些场与 `activity.list_activities` 同一套判据，
    所以点进去不会被拒。
    """
    mod = _activity_module()
    unit = None
    if org_code:
        unit = conn.execute(
            """SELECT org_unit_id, org_code, name FROM oams.org_units
                WHERE org_code = %s AND status = 'active'""", (org_code,)).fetchone()
        if unit is None:
            raise HTTPException(status_code=404, detail="该部门不存在。")
        if not can_access_org_unit(conn, member["member_id"], unit["org_unit_id"]):
            raise HTTPException(status_code=403, detail="该部门不在授权范围内：本人岗位与被授权部门均不含该部门。")
    rows = []
    for raw in mod.list_activities(conn, member["member_id"],
                                   unit["org_unit_id"] if unit is not None else None):
        item = dict(raw)
        item["status_text"] = _ACTIVITY_STATUS_TEXT.get(item["status"], item["status"])
        item["current_index"] = None
        if item.get("current_item_id"):
            screen = mod.items_screen(conn, item["activity_id"], member["member_id"])
            item["item_count"] = len(screen["items"])
            for index, entry in enumerate(screen["items"]):
                if entry["item_id"] == item["current_item_id"]:
                    item["current_index"] = index + 1
                    break
        rows.append(item)
    units = _activity_create_units(conn, member["member_id"])
    for option in units:
        option["on"] = unit is not None and option["org_unit_id"] == unit["org_unit_id"]
    if units and not any(option["on"] for option in units):
        units[0]["on"] = True
    return {
        "rows": rows,
        "units": units,
        "org_label": unit["name"] if unit is not None else None,
        "org_code": unit["org_code"] if unit is not None else None,
        "can_create": bool(units),
    }


@router.get("/activities", response_class=HTMLResponse)
def activity_list_page(request: Request, org: str | None = None, error: str | None = None):
    """活动列表：参与者从这里进投票屏，主持人多一个「控制台」入口。"""
    member = _member(request)
    if member is None:
        return RedirectResponse(url="/login?next=/activities", status_code=302)
    with connection() as conn:
        context = _activity_list_view(conn, member, org)
    return TEMPLATES.TemplateResponse(request, "activity_list.html",
                                      {"member": member, "csrf": _form_token(request),
                                       "error": error, **context})


@router.post("/activities")
def activity_create(request: Request, csrf: str = Form(""), title: str = Form(""),
                    org_unit_id: str = Form("")):
    """新建一场：建完直接跳控制台加项，中间不多一步空白页。"""
    _check_form_token(request, csrf, "oams:form:v1")
    member = _member(request)
    if member is None:
        return RedirectResponse(url="/login?next=/activities", status_code=302)
    mod = _activity_module()
    try:
        unit_id = UUID(org_unit_id)
    except (ValueError, AttributeError, TypeError):
        return RedirectResponse(
            url="/activities?error=" + urllib.parse.quote("该部门编号无效。"), status_code=303)
    try:
        with connection() as conn:
            participants = [row["member_id"]
                            for row in _activity_department_members(conn, unit_id)]
            made = mod.create_activity(conn, actor_id=member["member_id"],
                                       org_unit_id=unit_id, title=title,
                                       participant_ids=participants)
    except mod.ActivityError as exc:
        return RedirectResponse(
            url="/activities?error=" + urllib.parse.quote(str(exc)), status_code=303)
    return RedirectResponse(url=f"/activities/{made['activity_id']}/host", status_code=303)


@router.get("/activities/{activity_id}", response_class=HTMLResponse)
def activity_vote_page(request: Request, activity_id: str):
    """参与人投票屏：手机优先，一屏一项，点一个档就投出去。"""
    member = _member(request)
    if member is None:
        return _activity_redirect_to_login(activity_id)
    wanted = _activity_uuid(activity_id)
    try:
        with connection() as conn:
            _activity_or_404(conn, wanted)
            context = _activity_vote_view(conn, wanted, member["member_id"])
    except _activity_module().ActivityError as exc:
        return _activity_error(request, exc)
    return TEMPLATES.TemplateResponse(request, "activity_vote.html",
                                      {"member": member, "csrf": _form_token(request), **context})


@router.get("/activities/{activity_id}/body", response_class=HTMLResponse)
def activity_vote_body(request: Request, activity_id: str):
    """轮询只换这一块：主持人切项后，别人的屏 3 秒内跟着换。"""
    member = _member(request)
    if member is None:
        return _activity_redirect_to_login(activity_id)
    wanted = _activity_uuid(activity_id)
    try:
        with connection() as conn:
            _activity_or_404(conn, wanted)
            context = _activity_vote_view(conn, wanted, member["member_id"])
    except _activity_module().ActivityError as exc:
        return _activity_error(request, exc)
    return TEMPLATES.TemplateResponse(request, "activity_vote_body.html",
                                      {"csrf": _form_token(request), **context})


@router.post("/activities/{activity_id}/vote")
def activity_cast_vote(request: Request, activity_id: str, csrf: str = Form(""),
                       item_id: str = Form(...), value: str = Form(...)):
    """点一个档就提交：重复投覆盖自己那一票，库里仍是一条。"""
    _check_form_token(request, csrf, "oams:form:v1")
    member = _member(request)
    if member is None:
        return _activity_redirect_to_login(activity_id)
    wanted = _activity_uuid(activity_id)
    mod = _activity_module()
    error = None
    try:
        with connection() as conn:
            mod.cast_vote(conn, wanted, item_id, member_id=member["member_id"], value=value)
            context = _activity_vote_view(conn, wanted, member["member_id"])
    except mod.ActivityError as exc:
        error = str(exc)
        try:
            with connection() as conn:
                context = _activity_vote_view(conn, wanted, member["member_id"])
        except mod.ActivityError:
            return _denied(request, error)
    return TEMPLATES.TemplateResponse(request, "activity_vote_body.html",
                                      {"csrf": _form_token(request), "error": error, **context})


@router.get("/activities/{activity_id}/host", response_class=HTMLResponse)
def activity_host_page(request: Request, activity_id: str, error: str | None = None):
    """主持人控制台（桌面）：排项、切项、开始结束，一列实时计数。"""
    member = _member(request)
    if member is None:
        return _activity_redirect_to_login(activity_id)
    wanted = _activity_uuid(activity_id)
    try:
        with connection() as conn:
            _activity_or_404(conn, wanted)
            context = _activity_host_rows(conn, wanted, member["member_id"])
    except _activity_module().ActivityError as exc:
        return _activity_error(request, exc)
    return TEMPLATES.TemplateResponse(request, "activity_host.html",
                                      {"member": member, "csrf": _form_token(request),
                                       "error": error, **context})


@router.get("/activities/{activity_id}/host/body", response_class=HTMLResponse)
def activity_host_body(request: Request, activity_id: str):
    member = _member(request)
    if member is None:
        return _activity_redirect_to_login(activity_id)
    wanted = _activity_uuid(activity_id)
    try:
        with connection() as conn:
            _activity_or_404(conn, wanted)
            context = _activity_host_rows(conn, wanted, member["member_id"])
    except _activity_module().ActivityError as exc:
        return _activity_error(request, exc)
    return TEMPLATES.TemplateResponse(request, "activity_host_body.html",
                                      {"csrf": _form_token(request), **context})


def _activity_back(request: Request, fallback: str, error: str | None = None) -> RedirectResponse:
    """表单提交后回原处：从投票屏点的回投票屏，从控制台点的回控制台。"""
    referer = request.headers.get("referer") or ""
    path = urllib.parse.urlsplit(referer).path or ""
    target = path if path.startswith("/activities/") else fallback
    if error:
        sep = "&" if "?" in target else "?"
        target = f"{target}{sep}error={urllib.parse.quote(error)}"
    return RedirectResponse(url=target, status_code=303)


@router.get("/activities/{activity_id}/people", response_class=HTMLResponse)
def activity_people_panel(request: Request, activity_id: str):
    """「参与 N 人」点开的那张名单：本部门在岗的人，勾着的就是本场参与人。"""
    member = _member(request)
    if member is None:
        return _activity_redirect_to_login(activity_id)
    wanted = _activity_uuid(activity_id)
    mod = _activity_module()
    try:
        with connection() as conn:
            _activity_or_404(conn, wanted)
            context = _activity_people_view(conn, wanted, member["member_id"])
    except mod.ActivityError as exc:
        return _activity_error(request, exc)
    return TEMPLATES.TemplateResponse(request, "activity_people.html",
                                      {**context, "csrf": _form_token(request),
                                       "oob": False})


@router.post("/activities/{activity_id}/people")
def activity_people_change(request: Request, activity_id: str, csrf: str = Form(""),
                           member_id: str = Form(""), action: str = Form("")):
    """加入或移出一位参与人：只换名单这一块，页头那颗人数顺手换掉。

    移出的人投过的票留着——他不是没投过，只是不再参与这一场。
    """
    _check_form_token(request, csrf, "oams:form:v1")
    member = _member(request)
    if member is None:
        return _activity_redirect_to_login(activity_id)
    wanted = _activity_uuid(activity_id)
    mod = _activity_module()
    note = None
    error = None
    try:
        with connection() as conn:
            _activity_or_404(conn, wanted)
            before = _activity_people_view(conn, wanted, member["member_id"])
            if not member_id:
                raise mod.ActivityError("没有指明是哪一位。")
            target = next((person for person in before["people"]
                           if str(person["member_id"]) == member_id), None)
            if target is None:
                raise mod.ActivityError("名单里没有这个人。")
            if action == "remove":
                left = mod.leave_activity(conn, wanted, target["member_id"],
                                          actor_id=member["member_id"])
                if left.get("removed_with_votes"):
                    note = (f"已移出「{target['name']}」；"
                            f"他有 {left['votes']} 项投票，票会留着。")
                else:
                    note = f"已移出「{target['name']}」。"
            elif action == "add":
                mod.join_activity(conn, wanted, target["member_id"],
                                  actor_id=member["member_id"])
                note = f"已加入「{target['name']}」。"
            else:
                raise mod.ActivityError("没有指明要加入还是移出。")
    except mod.ActivityError as exc:
        error = str(exc)
    try:
        with connection() as conn:
            context = _activity_people_view(conn, wanted, member["member_id"])
    except mod.ActivityError as exc:
        return _activity_error(request, exc)
    # note / error 放在 **context 之后：context 里也有这两个键（默认 None），
    # 反过来写会被它们盖成空，面板就一声不响了。
    return TEMPLATES.TemplateResponse(request, "activity_people.html",
                                      {**context, "csrf": _form_token(request),
                                       "oob": True, "note": note, "error": error})


@router.post("/activities/{activity_id}/start")
def activity_start(request: Request, activity_id: str, csrf: str = Form("")):
    _check_form_token(request, csrf, "oams:form:v1")
    member = _member(request)
    if member is None:
        return _activity_redirect_to_login(activity_id)
    mod = _activity_module()
    try:
        with connection() as conn:
            mod.start_activity(conn, _activity_uuid(activity_id), actor_id=member["member_id"])
    except mod.ActivityError as exc:
        return _activity_back(request, f"/activities/{activity_id}/host", str(exc))
    return _activity_back(request, f"/activities/{activity_id}/host")


@router.post("/activities/{activity_id}/end")
def activity_end(request: Request, activity_id: str, csrf: str = Form("")):
    _check_form_token(request, csrf, "oams:form:v1")
    member = _member(request)
    if member is None:
        return _activity_redirect_to_login(activity_id)
    mod = _activity_module()
    try:
        with connection() as conn:
            mod.end_activity(conn, _activity_uuid(activity_id), actor_id=member["member_id"])
    except mod.ActivityError as exc:
        return _activity_back(request, f"/activities/{activity_id}/host", str(exc))
    return _activity_back(request, f"/activities/{activity_id}/host")


@router.post("/activities/{activity_id}/resume")
def activity_resume(request: Request, activity_id: str, csrf: str = Form("")):
    """把结束的活动恢复成进行中：当前项回到第 1 项，已投的票都留着。"""
    _check_form_token(request, csrf, "oams:form:v1")
    member = _member(request)
    if member is None:
        return _activity_redirect_to_login(activity_id)
    mod = _activity_module()
    try:
        with connection() as conn:
            mod.resume_activity(conn, _activity_uuid(activity_id),
                                actor_id=member["member_id"])
    except mod.ActivityError as exc:
        return _activity_back(request, f"/activities/{activity_id}/host", str(exc))
    return _activity_back(request, f"/activities/{activity_id}/host")


@router.post("/activities/{activity_id}/switch")
def activity_switch(request: Request, activity_id: str, csrf: str = Form(""),
                    item_id: str = Form("")):
    _check_form_token(request, csrf, "oams:form:v1")
    member = _member(request)
    if member is None:
        return _activity_redirect_to_login(activity_id)
    if not item_id:
        return _activity_back(request, f"/activities/{activity_id}/host", "没有指明要切到哪一项")
    mod = _activity_module()
    try:
        with connection() as conn:
            mod.switch_current_item(conn, _activity_uuid(activity_id), item_id,
                                    actor_id=member["member_id"])
    except mod.ActivityError as exc:
        return _activity_back(request, f"/activities/{activity_id}/host", str(exc))
    return _activity_back(request, f"/activities/{activity_id}/host")


@router.post("/activities/{activity_id}/items")
def activity_add_item(request: Request, activity_id: str, csrf: str = Form(""),
                      title: str = Form(""), subtitle: str = Form("")):
    """加一项。给人看的信息全在标题与副标题里——活动项不再有「字段」那栏输入。

    `payload` 是机器字段（排序、筛选、以后的外部同步用），由外部写入，不上屏、
    也不让人手填：填了看不见，等于白填一场。
    """
    _check_form_token(request, csrf, "oams:form:v1")
    member = _member(request)
    if member is None:
        return _activity_redirect_to_login(activity_id)
    mod = _activity_module()
    try:
        with connection() as conn:
            mod.add_item(conn, _activity_uuid(activity_id), actor_id=member["member_id"],
                         title=title, subtitle=subtitle or None)
    except mod.ActivityError as exc:
        return _activity_back(request, f"/activities/{activity_id}/host", str(exc))
    return _activity_back(request, f"/activities/{activity_id}/host")


@router.post("/activities/{activity_id}/items/{item_id}/move")
def activity_move_item(request: Request, activity_id: str, item_id: str,
                       csrf: str = Form(""), dir: str = Form("up"), order: str = Form("")):
    """调顺序，只有这一条路由：带 dir 换相邻两项，带 order 整份重排。

    拖动落点是整份顺序（第 3 项拖到第 1 位不是一次相邻交换），所以拖完带
    `order`（新顺序的完整排列）走这里，落到同一个 `reorder_items`；上移/下移
    按钮仍带 `dir`，是触摸屏与键盘的兜底。
    拖动要就地知道成没成，所以带 `X-Oams-Order` 头时回 JSON，失败给中文原因
    与 409——页面据此把整列还原，而不是整页跳走。
    """
    _check_form_token(request, csrf, "oams:form:v1")
    member = _member(request)
    if member is None:
        return _activity_redirect_to_login(activity_id)
    mod = _activity_module()
    wanted = _activity_uuid(activity_id)
    wants_json = request.headers.get("x-oams-order") == "1"
    ids: list[str] = []
    try:
        with connection() as conn:
            if order:
                ids = [part.strip() for part in order.split(",") if part.strip()]
                mod.reorder_items(conn, wanted, actor_id=member["member_id"],
                                  item_ids=ids)
            else:
                items = mod.host_screen(conn, wanted, member["member_id"])["items"]
                current = [item["item_id"] for item in items]
                if UUID(item_id) in current:
                    at = current.index(UUID(item_id))
                    step = -1 if dir == "up" else 1
                    other = at + step
                    if 0 <= other < len(current):
                        current[at], current[other] = current[other], current[at]
                        mod.reorder_items(conn, wanted, actor_id=member["member_id"],
                                          item_ids=current)
    except mod.ActivityError as exc:
        if wants_json:
            return JSONResponse({"error": str(exc)}, status_code=409)
        return _activity_back(request, f"/activities/{activity_id}/host", str(exc))
    if wants_json:
        return JSONResponse({"order": [str(item_id) for item_id in ids]})
    return _activity_back(request, f"/activities/{activity_id}/host")


@router.post("/activities/{activity_id}/items/{item_id}/delete")
def activity_delete_item(request: Request, activity_id: str, item_id: str,
                         csrf: str = Form("")):
    _check_form_token(request, csrf, "oams:form:v1")
    member = _member(request)
    if member is None:
        return _activity_redirect_to_login(activity_id)
    mod = _activity_module()
    try:
        with connection() as conn:
            mod.delete_item(conn, _activity_uuid(activity_id), item_id,
                            actor_id=member["member_id"])
    except mod.ActivityError as exc:
        return _activity_back(request, f"/activities/{activity_id}/host", str(exc))
    return _activity_back(request, f"/activities/{activity_id}/host")


@router.get("/activities/{activity_id}/items", response_class=HTMLResponse)
def activity_items_page(request: Request, activity_id: str, detail: int = Query(0)):
    """只读清单：全部项 × 各档计数 × 已评人数；结束后才给逐条汇总入口。"""
    member = _member(request)
    if member is None:
        return _activity_redirect_to_login(activity_id)
    wanted = _activity_uuid(activity_id)
    mod = _activity_module()
    try:
        with connection() as conn:
            _activity_or_404(conn, wanted)
            screen = mod.items_screen(conn, wanted, member["member_id"])
    except mod.ActivityError as exc:
        return _activity_error(request, exc)
    rows = []
    for index, item in enumerate(screen["items"]):
        rows.append({
            "item": item,
            "counts": item["counts"],
            "voted": item["rated"],
            "first": index == 0,
            "last": index == len(screen["items"]) - 1,
        })
    return TEMPLATES.TemplateResponse(request, "activity_items.html", {
        "member": member,
        "csrf": _form_token(request),
        "activity": screen["activity"],
        "options": screen["options"],
        "rows": rows,
        "participants": screen["participants"],
        "show_details": screen["show_details"],
        "detail": bool(detail and screen["show_details"]),
    })
