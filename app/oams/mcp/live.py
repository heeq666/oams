"""MCP tools that act on a running OAMS over HTTP: 建页、读页、填条目、按动作、签页。

Why the live tools sit apart from `tools.py`: the tools over there are a contract
sandbox (an in-memory store, no database). These must do *real* work -- find a
department's pages, create one and send it for review, read and write its records,
press the page's own actions, sign a version -- and they do it the same way an
external AI would: with a ticket, over `/v1`.

    MCP client  ->  these handlers  ->  HTTP (/v1, Authorization: Bearer <票>)  ->  OAMS

The rule that follows from it: **no handler in this file opens a database
connection**. What the tools can do is exactly what the ticket can do, so a
person revoking the ticket in 「我的授权」 takes the tools' power away in the same
second. A tool that reached into PostgreSQL itself would survive that revocation,
and the audit trail would name nobody.

Configuration (no silent fallbacks -- if it is missing, the tool says so):

    OAMS_BASE_URL    站点前缀，如 http://127.0.0.1:8000
    OAMS_TOKEN_FILE  票文件，默认 ~/.config/oams/token.json（与外部 AI 用同一份）

The ticket file is the one `skills/oams-connect/SKILL.md` describes: a human
approves an app code once, the app exchanges it for a token, and the token is
written there. When it is missing the tool refuses instead of quietly becoming
the sandbox -- an AI that thinks it published a page when it only filled a
memory dict is worse than one that got an error.
"""
from __future__ import annotations

import base64
import json
import os
import re
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Callable

from oams.mcp.tools import (
    ERR_DESCRIPTOR_INVALID,
    ERR_INVALID_ARGUMENTS,
    ToolResult,
    ToolSpec,
    _fail,
    _ok,
    _schema,
)

#: 票文件：与外部 AI 同一份。取票流程见 skills/oams-connect/SKILL.md。
DEFAULT_TOKEN_FILE = "~/.config/oams/token.json"
#: 单次 HTTP 调用的等待时间。站点在本机，20 秒足够，也不会把 MCP 调用挂死。
DEFAULT_TIMEOUT = 20.0

#: 配置不全（没有站点地址、没有票、票到期）——调用方该去补什么，写在校验里。
ERR_LIVE_CONFIG = "LIVE_CONFIG_ERROR"
#: 站点拒绝了这次调用（HTTP 4xx/5xx），detail 原样带回去。
ERR_LIVE_API = "LIVE_API_ERROR"


class LiveConfigError(RuntimeError):
    """Configuration is missing or stale; the message says what to fix."""


class LiveApiError(RuntimeError):
    """The site refused the call. Carries the status code and the site's own words."""

    def __init__(self, status: int, message: str, payload: dict[str, Any] | None = None) -> None:
        super().__init__(message)
        self.status = status
        self.message = message
        self.payload = payload or {}


# --------------------------------------------------------------------------- #
# Configuration
# --------------------------------------------------------------------------- #
@dataclass(frozen=True)
class LiveConfig:
    base_url: str
    token: str
    token_file: Path
    app_name: str | None = None
    member: str | None = None
    scopes: tuple[str, ...] = ()
    expires_at: str | None = None


def _token_path(explicit: str | Path | None = None) -> Path:
    raw = str(explicit or os.environ.get("OAMS_TOKEN_FILE") or DEFAULT_TOKEN_FILE)
    return Path(os.path.expanduser(raw))


def _parse_expiry(value: Any) -> datetime | None:
    if not value:
        return None
    text = str(value).strip().replace("Z", "+00:00")
    try:
        moment = datetime.fromisoformat(text)
    except ValueError:
        return None
    if moment.tzinfo is None:
        moment = moment.replace(tzinfo=timezone.utc)
    return moment


def load_config(token_file: str | Path | None = None) -> LiveConfig:
    """Read the ticket and the site prefix, or raise with the exact thing to fix."""
    base_url = (os.environ.get("OAMS_BASE_URL") or "").strip().rstrip("/")
    if not base_url:
        raise LiveConfigError(
            "没配 OAMS_BASE_URL：工具不知道站点在哪。给它地址再试，例如 "
            "OAMS_BASE_URL=http://127.0.0.1:8000。")
    path = _token_path(token_file)
    if not path.is_file():
        raise LiveConfigError(
            f"还没拿到票：票文件 {path} 不存在。先按 skills/oams-connect/SKILL.md 取一张"
            "（人点一次「允许」），票会写到这个文件；也可以用 OAMS_TOKEN_FILE 指到别处。")
    try:
        raw = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise LiveConfigError(f"票文件 {path} 读不出来（{error}）：重新取一次票。") from error
    if not isinstance(raw, dict) or not str(raw.get("token") or "").strip():
        raise LiveConfigError(f"票文件 {path} 里没有 token 字段：重新取一次票。")
    expires_at = raw.get("expires_at")
    moment = _parse_expiry(expires_at)
    if moment is not None and moment <= datetime.now(timezone.utc):
        raise LiveConfigError(
            f"这张票已到期（{expires_at}）：按 skills/oams-connect/SKILL.md 重新取一张，"
            "再调一次这个工具。")
    scopes = raw.get("scopes") or []
    return LiveConfig(
        base_url=base_url,
        token=str(raw["token"]).strip(),
        token_file=path,
        app_name=raw.get("app_name"),
        member=raw.get("member"),
        scopes=tuple(str(scope) for scope in scopes),
        expires_at=str(expires_at) if expires_at else None,
    )


# --------------------------------------------------------------------------- #
# HTTP client (stdlib only: an MCP server should not need another dependency)
# --------------------------------------------------------------------------- #
def _detail_of(payload: Any, raw: str, status: int) -> str:
    if isinstance(payload, dict):
        for key in ("error", "detail", "message"):
            value = payload.get(key)
            if isinstance(value, str) and value.strip():
                return value.strip()
            if isinstance(value, list):
                joined = "；".join(str(item) for item in value)
                if joined.strip():
                    return joined
    return raw.strip() or f"HTTP {status}"


class OamsLive:
    """The ticket, applied to the site's own `/v1` endpoints."""

    def __init__(self, config: LiveConfig, timeout: float = DEFAULT_TIMEOUT) -> None:
        self.config = config
        self.timeout = timeout

    def request(self, method: str, path: str, body: dict[str, Any] | None = None) -> dict[str, Any]:
        url = self.config.base_url + path
        data = None if body is None else json.dumps(body, ensure_ascii=False).encode("utf-8")
        request = urllib.request.Request(url, data=data, method=method)
        request.add_header("Authorization", f"Bearer {self.config.token}")
        request.add_header("Accept", "application/json")
        if data is not None:
            request.add_header("Content-Type", "application/json")
        try:
            with urllib.request.urlopen(request, timeout=self.timeout) as response:
                raw = response.read().decode("utf-8", errors="replace")
        except urllib.error.HTTPError as error:
            raw = error.read().decode("utf-8", errors="replace")
            try:
                payload = json.loads(raw) if raw.strip() else None
            except ValueError:
                payload = None
            raise LiveApiError(error.code, _detail_of(payload, raw, error.code),
                               payload if isinstance(payload, dict) else None) from error
        except urllib.error.URLError as error:
            raise LiveConfigError(
                f"连不上 OAMS（{self.config.base_url}）：{getattr(error, 'reason', error)}。"
                "站点没起、端口不对，都会长这样。") from error
        if not raw.strip():
            return {}
        try:
            parsed = json.loads(raw)
        except ValueError:
            raise LiveApiError(200, f"站点回的不是 JSON：{raw[:200]}") from None
        return parsed if isinstance(parsed, dict) else {"value": parsed}

    def me(self) -> dict[str, Any]:
        return self.request("GET", "/v1/me")

    def create_interface(self, body: dict[str, Any]) -> dict[str, Any]:
        return self.request("POST", "/v1/interfaces", body)

    def get_interface(self, interface_id: str) -> dict[str, Any]:
        return self.request("GET", f"/v1/interfaces/{interface_id}")

    def submit_interface(self, interface_id: str) -> dict[str, Any]:
        return self.request("POST", f"/v1/interfaces/{interface_id}/submit")

    def my_work_items(self) -> list[dict[str, Any]]:
        # 列表端点回的是 JSON 数组，`request` 会包成 {"value": [...]}。
        payload = self.request("GET", "/v1/work-items?mine=true&open_only=true")
        items = payload.get("value")
        return items if isinstance(items, list) else []

    def submit_report(self, work_item_id: str, body: dict[str, Any]) -> dict[str, Any]:
        return self.request("POST", f"/v1/work-items/{work_item_id}/reports", body)

    def list_reports(self, work_item_id: str) -> list[dict[str, Any]]:
        payload = self.request("GET", f"/v1/work-items/{work_item_id}/reports")
        items = payload.get("value")
        return items if isinstance(items, list) else []

    def department_pages(self, org_code: str) -> dict[str, Any]:
        return self.request("GET", f"/v1/pages?org_code={urllib.parse.quote(org_code, safe='')}")

    def execute_declared_query(self, interface_id: str, module_key: str,
                               arguments: dict[str, Any]) -> dict[str, Any]:
        return self.request(
            "POST",
            f"/v1/interfaces/{urllib.parse.quote(interface_id, safe='')}/queries/"
            f"{urllib.parse.quote(module_key, safe='')}",
            arguments,
        )

    def list_entries(self, interface_id: str, limit: int = 200, *,
                     query: dict[str, Any] | None = None) -> dict[str, Any]:
        params = {"limit": int(limit)}
        params.update(query or {})
        encoded = urllib.parse.urlencode(params, doseq=True)
        return self.request(
            "GET", f"/v1/interfaces/{urllib.parse.quote(interface_id, safe='')}/entries?{encoded}")

    def create_entry(self, interface_id: str, body: dict[str, Any]) -> dict[str, Any]:
        return self.request("POST", f"/v1/interfaces/{interface_id}/entries", body)

    def entry_action(self, interface_id: str, entry_id: str,
                     body: dict[str, Any]) -> dict[str, Any]:
        return self.request(
            "POST", f"/v1/interfaces/{interface_id}/entries/{entry_id}/actions", body)

    def review_interface(self, interface_id: str, body: dict[str, Any]) -> dict[str, Any]:
        return self.request("POST", f"/v1/interfaces/{interface_id}/review", body)

    def attach_file(self, interface_id: str, entry_id: str, filename: str,
                    data: bytes) -> dict[str, Any]:
        """挂一份凭证。走 JSON + base64：urlopen 拼 multipart 容易写错，站点两扇门都认。"""

        body = {"filename": filename,
                "content_base64": base64.b64encode(data).decode("ascii")}
        return self.request(
            "POST", f"/v1/interfaces/{interface_id}/entries/{entry_id}/files", body)


    def collab_threads(self) -> list[dict[str, Any]]:
        payload = self.request("GET", "/v1/collab/threads")
        rooms = payload.get("threads")
        return rooms if isinstance(rooms, list) else []

    def collab_messages(self, thread_id: str, *, limit: int = 30,
                        before_seq: int | None = None, after_seq: int | None = None,
                        wait_seconds: int = 0) -> dict[str, Any]:
        params = {"limit": limit, "before_seq": before_seq, "after_seq": after_seq,
                  "wait_seconds": wait_seconds}
        query = "?" + urllib.parse.urlencode({k: v for k, v in params.items() if v is not None})
        return self.request(
            "GET", f"/v1/collab/threads/{urllib.parse.quote(thread_id, safe='')}/messages{query}")

    def collab_post(self, thread_id: str, body: str, *, agent_model: str,
                    mentions: list[str] | None = None,
                    client_msg_id: str | None = None,
                    reply_to_seq: int | None = None,
                    image: dict[str, str] | None = None) -> dict[str, Any]:
        payload: dict[str, Any] = {"body": body, "agent_model": agent_model,
                                   "mentions": list(mentions or [])}
        if reply_to_seq is not None:
            payload["reply_to_seq"] = reply_to_seq
        if client_msg_id:
            payload["client_msg_id"] = client_msg_id
        if image is not None:
            payload["image"] = image
        return self.request(
            "POST", f"/v1/collab/threads/{urllib.parse.quote(thread_id, safe='')}/messages",
            payload)

    def collab_send(self, target: dict[str, Any], body: str, *, agent_model: str,
                    mentions: list[str] | None = None,
                    client_msg_id: str | None = None,
                    image: dict[str, str] | None = None) -> dict[str, Any]:
        """按 target 发：会话还没建过时，服务端在发这一条时建出来。"""

        payload: dict[str, Any] = {"target": target, "body": body,
                                   "agent_model": agent_model,
                                   "mentions": list(mentions or [])}
        if client_msg_id:
            payload["client_msg_id"] = client_msg_id
        if image is not None:
            payload["image"] = image
        return self.request("POST", "/v1/collab/messages", payload)


def _client() -> OamsLive:
    return OamsLive(load_config())


def _guarded(handler: Callable[[Any, dict[str, Any]], ToolResult]) -> Callable[[Any, dict[str, Any]], ToolResult]:
    """Config and HTTP failures become a tool refusal with the site's own words."""

    def wrapper(context: Any, arguments: dict[str, Any]) -> ToolResult:
        try:
            return handler(context, arguments)
        except LiveConfigError as error:
            return _fail(ERR_LIVE_CONFIG, str(error))
        except LiveApiError as error:
            extra = {"status": error.status}
            extra.update(error.payload or {})
            return _fail(ERR_LIVE_API, f"站点拒绝了这次调用：{error.message}", **extra)

    wrapper.__name__ = getattr(handler, "__name__", "tool")
    wrapper.__doc__ = handler.__doc__
    return wrapper


# --------------------------------------------------------------------------- #
# Descriptor problems, in Chinese
# --------------------------------------------------------------------------- #
#: 校验器的问题码 -> 人话标签。
CODE_LABELS = {
    "DATA_RULE_VIOLATION": "数据规则",
    "FIELD_UNMAPPED": "字段没映射",
    "STATUS_UNMAPPED": "状态没映射",
    "METRIC_UNDEFINED": "指标没定义",
    "MODULE_NOT_WHITELISTED": "模块不在白名单",
    "CAPABILITY_ESCALATION": "权限越界",
    "LAYOUT_TOO_DEEP": "嵌套太深",
    "SCHEMA_VERSION": "文档版本",
}

_PROBLEM_RE = re.compile(r"^\[(?P<code>[A-Z_]+)\]\s*(?P<rest>.*)$", re.S)

#: 常见英文问题句 -> 中文解释。命中不了的保留原文，不吞掉。
_MESSAGE_RULES: tuple[tuple[str, Callable[[str], str]], ...] = (
    ("unknown department", lambda m: f"部门码 {_tail(m, 'unknown department')} 不在你可建的部门里，"
                                     "先用 oams_departments 看有哪些"),
    ("unknown position", lambda m: f"岗位码 {_tail(m, 'unknown position')} 不在这个部门里，"
                                   "先用 oams_departments 看这个部门在用的岗位码"),
    ("must list at least one position", lambda m: "position_codes 至少要写一个岗位码"),
    ("must contain at least one field", lambda m: "fields 至少要写一个字段（title / status / evidence 这些）"),
    ("key is required", lambda m: "这个字段缺 key：每个字段都要有稳定的英文 key"),
    ("duplicate field key", lambda m: f"字段 key {_tail(m, 'duplicate field key')} 写了两遍"),
    ("duplicate metric binding", lambda m: f"指标绑定重复了：{_tail(m, 'duplicate metric binding')}"),
    ("unmapped", lambda m: "有字段没有 map_to：显示用的字段也要指认一个落库位置"),
    ("must map to a standard field", lambda m: "map_to 要指向标准字段，不能自造落库字段"),
    ("must be an object", lambda m: "这里要写成一个 JSON 对象，不是字符串或数组"),
    ("must be a list", lambda m: "这里要写成一个列表"),
    ("status_map", lambda m: "状态映射没写全：部门自己的词要映到 planned / in_progress / blocked / done 四个标准态"),
    ("unknown status", lambda m: f"{_tail(m, 'unknown status')} 不是标准状态：只认 planned、in_progress、blocked、done"),
    ("not in the module whitelist", lambda m: f"模块 {_tail(m, 'module')} 不在白名单里，只能从模块注册表里选"),
    ("unknown module", lambda m: f"模块 {_tail(m, 'unknown module')} 不存在，只能从模块注册表里选"),
    ("department's namespace", lambda m: "指标名要以 dept.<本部门代码>. 开头，别引用别的部门的指标"),
    ("map_to is required", lambda m: "这个字段缺 map_to：它的值要落到哪个标准字段"),
    ("is not a registered module",
     lambda m: f"模块 {_tail(m, 'type')} 不在白名单里；能选哪 21 个用 list_modules 看"),
    ("no field maps to",
     lambda m: f"没有字段映射到 {_tail(m, 'no field maps to')}："
               "页面靠这三个标准字段做标题、状态与凭据，缺了就渲染不出"),
    ("must not be empty", lambda m: "这一项不能留空"),
    ("不认识的键", lambda m: m),
)

_CJK_RE = re.compile(r"[\u4e00-\u9fff]")


_QUOTED_RE = re.compile(r"'([^']*)'|\"([^\"]*)\"")


def _tail(message: str, marker: str) -> str:
    """The thing the validator named: it quotes it (`unknown department 'NOPE'`)."""
    index = message.find(marker)
    segment = message if index < 0 else message[index + len(marker):]
    quoted = _QUOTED_RE.search(segment)
    if quoted:
        return quoted.group(1) or quoted.group(2) or "（空）"
    return segment.strip(" :：'\"`,") or "（空）"


def explain_problem(problem: str) -> str:
    """Turn one validator line into a sentence a person can act on."""
    match = _PROBLEM_RE.match(problem.strip())
    code = match.group("code") if match else ""
    rest = match.group("rest").strip() if match else problem.strip()
    where = ""
    if ":" in rest:
        head, tail = rest.split(":", 1)
        if head and " " not in head.strip():
            where, rest = head.strip(), tail.strip()
    for marker, translate in _MESSAGE_RULES:
        if marker in rest:
            sentence = translate(rest)
            break
    else:
        # 校验器有一半的话本来就是中文，那些照抄，别再加一层「原话」。
        sentence = rest if _CJK_RE.search(rest) else f"校验器原话：{rest}"
    label = CODE_LABELS.get(code, code or "问题")
    suffix = f"（位置 {where}）" if where else ""
    return f"{label}：{sentence}{suffix}"


def _problem_list(problems: list[str]) -> str:
    lines = [f"发现 {len(problems)} 条问题，改完再调一次 oams_check_descriptor："]
    for index, problem in enumerate(problems, start=1):
        lines.append(f"{index}. {explain_problem(problem)}")
    return "\n".join(lines)


def _descriptor_argument(arguments: dict[str, Any]) -> dict[str, Any] | None:
    descriptor = arguments.get("descriptor")
    if isinstance(descriptor, str):
        try:
            descriptor = json.loads(descriptor)
        except ValueError:
            return None
    return descriptor if isinstance(descriptor, dict) else None


def _validate_locally(descriptor: dict[str, Any], org_codes: set[str] | None,
                      position_codes: set[str] | None) -> list[str]:
    """Same two passes the contract uses: field/metric semantics, then module tree."""
    from oams.descriptor import validate_descriptor
    from oams.mcp.tools import validate_module_tree_tool

    problems = list(validate_descriptor(descriptor, known_org_unit_codes=org_codes,
                                        known_position_codes=position_codes) or [])
    modules = descriptor.get("modules")
    if isinstance(modules, list):
        problems.extend(str(item) for item in validate_module_tree_tool(modules) or [])
    # 两条校验链会在同一个节点上报同一句话（模块白名单就是这样），去重但保序。
    return list(dict.fromkeys(problems))


def _codes_from(me: dict[str, Any], org_code: str | None) -> tuple[set[str], set[str] | None]:
    units = me.get("writable_org_units") or []
    org_codes = {str(unit.get("org_code")) for unit in units if unit.get("org_code")}
    target = org_code or me.get("org_unit_code")
    scoped = [unit for unit in units if unit.get("org_code") == target] if target else []
    chosen = scoped or units
    if not chosen:
        return org_codes, None
    return org_codes, {str(position.get("position_code"))
                       for unit in chosen
                       for position in (unit.get("positions") or [])
                       if position.get("position_code")}


# --------------------------------------------------------------------------- #
# Tools
# --------------------------------------------------------------------------- #
@_guarded
def _departments(context: Any, arguments: dict[str, Any]) -> ToolResult:
    me = _client().me()
    units = me.get("writable_org_units") or []
    app = me.get("app") or {}
    lines = [f"你是 {me.get('display_name')}（成员 {me.get('member_id')}）。"]
    if app:
        labels = app.get("scope_labels") or {}
        scopes = "、".join(labels.get(scope, scope) for scope in (app.get("scopes") or [])) or "（一个都没有）"
        lines.append(f"这张票是「{app.get('app_name')}」换来的，范围：{scopes}；到期 {app.get('valid_until')}。")
    else:
        lines.append("这张票不是接入方换来的，是普通登录会话。")
    if app and "interfaces:draft" not in (app.get("scopes") or []):
        lines.append("注意：这张票没有「新建草稿页面并送审」，oams_submit_page 会被拒。")
    lines.append(me.get("writable_note") or "")
    for unit in units:
        positions = "、".join(str(item.get("position_code")) for item in (unit.get("positions") or []))
        lines.append(f"- {unit.get('org_code')}（{unit.get('name')}）：岗位 {positions or '（没有在用岗位）'}")
    pages = me.get("reference_pages") or []
    if pages:
        lines.append("")
        lines.append("别人开给你的页（定义能读；照它做一版时，换成你自己的部门码、岗位码、页面编号和指标前缀）：")
        for page in pages:
            what = "条目也能看" if page.get("can_read") else "只能参考，条目看不到"
            lines.append(f"- {page.get('from_org_code')}（{page.get('from_org_name')}）"
                         f"{page.get('slug')}「{page.get('name')}」——{what}；"
                         f"用 oams_page_definition 取定义，interface_id 填 {page.get('interface_id')}")
    else:
        lines.append("别人还没有开给你可照着做的页：要么自己从空页面写，要么请他们开一页「可作参考」。")
    if units:
        lines.append("写法：descriptor 里 org_unit_code 填上面的部门码，position_codes 填该部门列出的岗位码；"
                     "写完先 oams_check_descriptor，再 oams_submit_page。")
    return _ok(summary="\n".join(lines), member_id=me.get("member_id"),
               display_name=me.get("display_name"), writable_all=me.get("writable_all"),
               org_units=units, reference_pages=pages, app=app or None)


@_guarded
def _check_descriptor(context: Any, arguments: dict[str, Any]) -> ToolResult:
    descriptor = _descriptor_argument(arguments)
    if descriptor is None:
        return _fail(ERR_INVALID_ARGUMENTS,
                     "descriptor 要是一个 JSON 对象；传了字符串的话得是合法 JSON。")
    org_code = str(arguments.get("org_unit_code") or descriptor.get("org_unit_code") or "").strip() or None
    unverified = ""
    org_codes: set[str] | None = None
    position_codes: set[str] | None = None
    try:
        me = _client().me()
    except (LiveConfigError, LiveApiError) as error:
        unverified = f"\n没连上 OAMS（{error}），这次没验的两条是：部门码在不在库里、岗位码在不在这个部门。"
    else:
        org_codes, position_codes = _codes_from(me, org_code)
    problems = _validate_locally(descriptor, org_codes, position_codes)
    if problems:
        return _fail(ERR_DESCRIPTOR_INVALID, _problem_list(problems) + unverified,
                     problems=[explain_problem(item) for item in problems], raw=problems)
    return _ok(summary="校验通过：字段映射、状态映射、模块白名单、容器深度都没问题。"
                       + ("组织这一层也验过了。" if org_codes else "")
                       + unverified,
               problems=[], verified_org_codes=bool(org_codes))


@_guarded
def _submit_page(context: Any, arguments: dict[str, Any]) -> ToolResult:
    interface_id = str(arguments.get("interface_id") or "").strip()
    descriptor = _descriptor_argument(arguments)
    slug = str(arguments.get("slug") or "").strip()
    name = str(arguments.get("name") or "").strip()
    org_code = str(arguments.get("org_unit_code") or "").strip() or None
    if interface_id and descriptor is not None:
        return _fail(ERR_INVALID_ARGUMENTS,
                     "给 interface_id 是「只送审已有的草稿」，就别再给 descriptor 了；"
                     "要建新的就只给 slug、name、descriptor。")
    if not interface_id:
        if descriptor is None or not slug or not name:
            return _fail(ERR_INVALID_ARGUMENTS,
                         "建新页要三样：slug、name、descriptor。只想给已有草稿送审，给 interface_id 就行。")
        if isinstance(descriptor, dict):
            org_code = org_code or str(descriptor.get("org_unit_code") or "").strip() or None

    client = _client()
    created: dict[str, Any] | None = None
    if not interface_id:
        # 先在本地过一遍校验：不合格就别在库里留半张页。
        try:
            me = client.me()
        except (LiveConfigError, LiveApiError):
            org_codes = position_codes = None
        else:
            org_codes, position_codes = _codes_from(me, org_code)
        problems = _validate_locally(descriptor, org_codes, position_codes)
        if problems:
            return _fail(ERR_DESCRIPTOR_INVALID,
                         "描述符没过校验，没有建任何东西。\n" + _problem_list(problems),
                         problems=[explain_problem(item) for item in problems], raw=problems)
        body: dict[str, Any] = {"slug": slug, "name": name, "descriptor": descriptor}
        if org_code:
            body["org_unit_code"] = org_code
        created = client.create_interface(body)
        interface_id = str(created.get("interface_id") or "")
        if not interface_id:
            return _fail(ERR_LIVE_API, f"站点说建好了，却没给 interface_id：{created}")

    try:
        submitted = client.submit_interface(interface_id)
    except LiveApiError as error:
        hint = (f"草稿已经建好（界面 {interface_id}），送审这一步没过：{error.message}。"
                f"页面还在库里、平台没有删除接口——改掉原因后用 interface_id={interface_id} "
                "再调一次 oams_submit_page（这次只送审，不会重复建页）。"
                if created is not None else
                f"送审没过：{error.message}。这一页没有变动；要重试就再给 interface_id={interface_id}。")
        return _fail(ERR_LIVE_API, hint, status=error.status, interface_id=interface_id,
                     created=created is not None, **{k: v for k, v in (error.payload or {}).items()
                                                     if k not in {"status", "interface_id", "created"}})

    # 站点说成不算成：回读一次，状态是它现在真的样子。
    try:
        verified = client.get_interface(interface_id)
    except (LiveConfigError, LiveApiError) as error:
        verified, verify_note = None, f"回读没成功（{error.message}），去页面右上角「待本人审核」看一眼。"
    else:
        state = str(verified.get("status") or "")
        verify_note = (f"回读确认：库里 status={state}，在部门的待审列表里。"
                       if state == "pending" else
                       f"回读到的状态是 {state}，不是 pending——别当成已经送出去了。")

    url = str(submitted.get("url") or "")
    summary = (f"已建草稿并送审：{submitted.get('name') or name}（{submitted.get('slug') or slug}），"
               f"界面 {interface_id}。{verify_note}")
    if created is None:
        summary = summary.replace("已建草稿并送审：", "已送审：")
    summary += "审核要人点——AI 不能自己批。"
    return _ok(summary=summary, interface_id=interface_id,
               org_unit_id=submitted.get("org_unit_id"), slug=submitted.get("slug"),
               name=submitted.get("name"), status=submitted.get("status") or "pending",
               verified_status=(verified or {}).get("status"),
               url=(client.config.base_url + url) if url else None,
               created=created is not None)


_STATUS_LABELS = {"planned": "计划中", "in_progress": "进行中", "blocked": "卡住了", "done": "已完成"}


@_guarded
def _my_work_items(context: Any, arguments: dict[str, Any]) -> ToolResult:
    items = _client().my_work_items()
    if not items:
        return _ok(summary="你现在没有还开着的工作项——要么都做完了，要么这件事压根没派给你。"
                           "别自己造工作项，那一步得人来做。", work_items=[])
    lines = [f"你（这张票代表的人）现在有 {len(items)} 件还开着的事项："]
    for item in items:
        status = _STATUS_LABELS.get(str(item.get("status")), str(item.get("status")))
        lines.append(f"- {item.get('title')}（{status}）｜work_item_id: {item.get('work_item_id')}")
    lines.append("要报进度就调 oams_submit_progress，work_item_id 照抄上面那一长串；"
                 "evidence 一定要写，写清楚凭什么是这个进度。")
    return _ok(summary="\n".join(lines), work_items=items)


@_guarded
def _submit_progress(context: Any, arguments: dict[str, Any]) -> ToolResult:
    work_item_id = str(arguments.get("work_item_id") or "").strip()
    if not work_item_id:
        return _fail(ERR_INVALID_ARGUMENTS,
                     "要报哪一条？给 work_item_id。不知道是哪条就先调 oams_my_work_items。")
    evidence = str(arguments.get("evidence") or "").strip()
    if not evidence:
        return _fail(ERR_INVALID_ARGUMENTS,
                     "evidence 不能空：这一条要留在记录里，日后有人问「这个进度凭什么是真的」，"
                     "答案就在这段文字里。写人话，写清看什么能核出来。")
    body: dict[str, Any] = {"evidence": evidence}
    progress = arguments.get("progress_value")
    if progress is not None:
        try:
            progress_int = int(progress)
        except (TypeError, ValueError):
            return _fail(ERR_INVALID_ARGUMENTS, "progress_value 要是 0 到 100 之间的整数。")
        if not 0 <= progress_int <= 100:
            return _fail(ERR_INVALID_ARGUMENTS, "progress_value 要是 0 到 100 之间的整数。")
        body["progress_value"] = progress_int
    note = str(arguments.get("note") or "").strip()
    if note:
        body["note"] = note

    client = _client()
    try:
        written = client.submit_report(work_item_id, body)
    except LiveApiError as error:
        return _fail(ERR_LIVE_API, f"这条进展没记上：{error.message}",
                     status=error.status, work_item_id=work_item_id,
                     **{k: v for k, v in (error.payload or {}).items()
                        if k not in {"status", "work_item_id"}})

    # 站点说成不算成：回读一次，看库里那条是不是真在，记的又是谁填的。
    try:
        reports = client.list_reports(work_item_id)
    except (LiveConfigError, LiveApiError) as error:
        return _ok(summary=f"进展提交了，但回读没成功（{error.message}）——"
                           "去页面上的看板或汇报中心确认一眼再当它成了。",
                   work_item_id=work_item_id, verified=False)
    latest = reports[0] if reports else None
    if latest is None or str(latest.get("report_id")) != str(written.get("report_id")):
        return _ok(summary=f"提交回了 {written.get('report_id')}，但回读到的最新一条不是它——"
                           "别当成已经记上了，去页面上看一眼。",
                   work_item_id=work_item_id, verified=False)
    via = "接入方（AI 代笔）" if str(latest.get("submitted_via")) == "agent" else "网页表单"
    return _ok(summary=f"回读确认：进度已记上，这是第 {written.get('report_id')} 条，"
                       f"记录里标的是「{via}」。进度不改变事项状态——改状态要人来做。",
               work_item_id=work_item_id, verified=True,
               report_id=latest.get("report_id"), submitted_via=latest.get("submitted_via"),
               progress_value=latest.get("progress_value"))


@_guarded
def _page_definition(context: Any, arguments: dict[str, Any]) -> ToolResult:
    """Hand back one page's definition -- including pages shared as reference only."""

    interface_id = str(arguments.get("interface_id") or "").strip()
    if not interface_id:
        return _fail(ERR_INVALID_ARGUMENTS,
                     "要告诉我哪一页：interface_id 必填，从 oams_departments 或者页面上取。")
    page = _client().get_interface(interface_id)
    descriptor = page.get("descriptor")
    if not isinstance(descriptor, dict) or not descriptor:
        return _fail(ERR_LIVE_API,
                     "站点没回页面定义：可能是这一版还没有描述，也可能是你没拿到这一页。",
                     status=200, interface_id=interface_id)

    name = descriptor.get("name") or page.get("name") or ""
    org = descriptor.get("org_unit_code") or ""
    positions = "、".join(str(code) for code in (descriptor.get("position_codes") or []))
    if page.get("can_read"):
        tail = "这一页你能打开。"
    else:
        tail = ("这一页你只有参考权：定义给你，条目内容不给。照它做一版时，把部门码、岗位码、"
                "页面编号和指标名里的部门前缀换成你自己的，再用 oams_submit_page 提交。")
    return _ok(summary=f"「{name}」的定义在这儿（部门 {org}，岗位 {positions or '未写'}）。{tail}",
               interface_id=str(page.get("interface_id") or interface_id),
               descriptor=descriptor,
               can_read=bool(page.get("can_read")),
               can_base=bool(page.get("can_base")))


#: 页面状态 -> 人话。工具里出现的状态一律用这个词，不要出现 draft/pending 这种库里的名字。
PAGE_STATUS_WORDS = {"draft": "草稿", "pending": "待审核", "active": "已启用", "archived": "已归档"}


@_guarded
def _department_pages(context: Any, arguments: dict[str, Any]) -> ToolResult:
    """List the pages of one department, drafts included, so the AI can find their ids."""

    org_code = str(arguments.get("org_code") or "").strip()
    if not org_code:
        return _fail(ERR_INVALID_ARGUMENTS,
                     "要告诉我哪个部门：org_code 必填（例如 GA），从 oams_departments 取。")
    payload = _client().department_pages(org_code)
    pages = payload.get("pages") or []
    name = payload.get("name") or org_code
    code = payload.get("org_unit_code") or org_code
    if not pages:
        return _ok(summary=f"{name}（{code}）里还没有页面：这个部门还没建过。",
                   org_unit_code=code, pages=[])
    lines = [f"{name}（{code}）里有 {len(pages)} 页："]
    for page in pages:
        status = PAGE_STATUS_WORDS.get(str(page.get("status") or ""), page.get("status") or "")
        lines.append(f"- 「{page.get('name')}」{page.get('slug')}｜{status}｜"
                     f"{page.get('entry_count')} 条｜interface_id {page.get('interface_id')}")
    lines.append("读定义用 oams_page_definition，读条目用 oams_read_entries，"
                 "填条目用 oams_submit_entry。")
    return _ok(summary="\n".join(lines), org_unit_code=code, pages=pages)


@_guarded
def _execute_declared_query(context: Any, arguments: dict[str, Any]) -> ToolResult:
    interface_id = str(arguments.get("interface_id") or "").strip()
    module_key = str(arguments.get("module_key") or "").strip()
    query = arguments.get("query", "")
    filters = arguments.get("filters", {})
    if (not interface_id or not module_key or not isinstance(query, str)
            or not isinstance(filters, dict)
            or any(not isinstance(key, str) or not isinstance(value, (str, int, float, bool))
                   for key, value in filters.items())):
        return _fail(ERR_INVALID_ARGUMENTS,
                     "需要 interface_id、module_key、文本 query 和字段筛选对象；模块键从页面定义中取。")
    client = _client()
    scopes = tuple(client.config.scopes or ())
    if scopes and "queries:execute" not in scopes and "entries:read:dept" not in scopes:
        return _fail(ERR_LIVE_CONFIG, "需要「执行页面已声明的只读查询」或「读本部门条目」范围。")
    payload = client.execute_declared_query(
        interface_id, module_key,
        {key: arguments[key] for key in ("query", "filters", "sort", "page", "page_size")
         if key in arguments})
    rows = payload.get("rows") or payload.get("entries") or []
    return _ok(summary=f"页面查询状态：{payload.get('state')}，返回 {len(rows)} 条。",
               interface_id=payload.get("interface_id"), module_key=payload.get("module_key"),
               query_type=payload.get("query_type"), state=payload.get("state"), rows=rows,
               total=payload.get("total"), page=payload.get("page"),
               page_size=payload.get("page_size"), pages=payload.get("pages"),
               filters=payload.get("filters"), q=payload.get("q"))


@_guarded
def _read_entries(context: Any, arguments: dict[str, Any]) -> ToolResult:
    """Read the live records of one page -- the same rows the workbench shows."""

    interface_id = str(arguments.get("interface_id") or "").strip()
    if not interface_id:
        return _fail(ERR_INVALID_ARGUMENTS,
                     "要告诉我哪一页：interface_id 必填，从 oams_department_pages 取。")
    raw_limit = arguments.get("limit")
    try:
        limit = int(raw_limit) if raw_limit is not None else 200
        page = max(1, int(arguments.get("page") or 1))
        page_size = int(arguments.get("page_size") or limit)
    except (TypeError, ValueError):
        return _fail(ERR_INVALID_ARGUMENTS, "limit、page 和 page_size 必须是数字。")
    filters = arguments.get("filters") or {}
    if not isinstance(filters, dict) or any(
            not isinstance(key, str) or not isinstance(value, (str, int, float, bool))
            for key, value in filters.items()):
        return _fail(ERR_INVALID_ARGUMENTS, "filters 必须是字段 key 到文本筛选值的对象。")
    query: dict[str, Any] = {"page": page, "page_size": max(1, min(page_size, 500))}
    if arguments.get("q"):
        query["q"] = str(arguments["q"])
    if filters:
        query["filters"] = json.dumps(filters, ensure_ascii=False, separators=(",", ":"))
    for key in ("sort", "show_mine", "entry_id"):
        if arguments.get(key) is not None:
            query[key] = str(arguments[key]).lower() if key == "show_mine" else str(arguments[key])
    payload = _client().list_entries(interface_id, max(1, min(limit, 500)), query=query)
    entries = payload.get("entries") or []
    detail = payload.get("detail")
    slug = payload.get("slug") or ""
    if arguments.get("entry_id"):
        if detail is None:
            return _ok(summary=f"「{slug}」里没有这条记录，或它尚未在当前页面启用版中。",
                       entries=[], detail=None, count=0, slug=slug)
        values = detail.get("values") or {}
        rendered = "；".join(f"{key}: {value}" for key, value in values.items() if value)
        title = values.get("title") or "未填写标题"
        return _ok(summary=f"「{slug}」的记录详情：{title}。{rendered}",
                   detail=detail, entries=[], count=0, slug=slug)
    total = int(payload.get("total", len(entries)))
    if not entries:
        return _ok(summary=f"「{slug}」没有符合条件的条目。", entries=[], detail=None,
                   count=0, total=total, page=payload.get("page", page),
                   pages=payload.get("pages", 1), slug=slug)
    lines = [f"「{slug}」符合条件的条目共 {total} 条，第 {payload.get('page', page)} 页："]
    for item in entries[:20]:
        actions = "、".join(item.get("actions") or []) or "现在没有能做的动作"
        attached = item.get("files") or []
        tail = f"｜凭证 {len(attached)} 份" if attached else ""
        lines.append(f"- {item.get('title')}｜{item.get('status_word')}｜"
                     f"{item.get('reported_at') or '没写时间'}｜能做：{actions}｜"
                     f"entry_id {item.get('entry_id')}{tail}")
    if len(entries) > 20:
        lines.append(f"……本页其余 {len(entries) - 20} 条在返回值的 entries 里。")
    return _ok(summary="\n".join(lines), entries=entries, detail=detail,
                count=len(entries), total=total, page=payload.get("page", page),
                pages=payload.get("pages", 1), page_size=payload.get("page_size", page_size),
                sort=payload.get("sort"), filters=payload.get("filters") or {},
                q=payload.get("q") or "", slug=slug)


@_guarded
def _submit_entry(context: Any, arguments: dict[str, Any]) -> ToolResult:
    """Write one record into a page, as the person the ticket stands for."""

    interface_id = str(arguments.get("interface_id") or "").strip()
    if not interface_id:
        return _fail(ERR_INVALID_ARGUMENTS,
                     "要告诉我往哪一页里填：interface_id 必填，从 oams_department_pages 取。")
    values = arguments.get("values")
    if not isinstance(values, dict) or not values:
        return _fail(ERR_INVALID_ARGUMENTS,
                     "values 要给一个对象：键是这一页字段的 key（从 oams_page_definition 取），"
                     "值是要填的内容。例如 {\"item\": \"打印机卡纸\", \"amount\": 0}。")
    entry = _client().create_entry(interface_id, {"values": values})
    mode = "本页现行的条目" if entry.get("entry_mode") == "live" else "草稿版里的条目"
    return _ok(summary=f"记下了一条「{entry.get('title')}」（{mode}）。"
                       "要确认它真在页面上，用 oams_read_entries 回读一次。",
               interface_id=str(entry.get("interface_id") or interface_id),
               entry_id=str(entry.get("entry_id") or ""),
               title=entry.get("title"), status=entry.get("status"),
               entry_mode=entry.get("entry_mode"), extra=entry.get("extra") or {})


@_guarded
def _record_action(context: Any, arguments: dict[str, Any]) -> ToolResult:
    """Press one of the page's own actions on one record (approve / reject / ...)."""

    interface_id = str(arguments.get("interface_id") or "").strip()
    entry_id = str(arguments.get("entry_id") or "").strip()
    action = str(arguments.get("action") or "").strip()
    note = str(arguments.get("note") or "").strip()
    if not interface_id or not entry_id or not action:
        return _fail(ERR_INVALID_ARGUMENTS,
                     "这只要三个参数：interface_id、entry_id（都从 oams_read_entries 取）"
                     "和 action（这一页声明的动作名，从 oams_page_definition 的 actions 取）。")
    body: dict[str, Any] = {"action": action}
    if note:
        body["note"] = note
    outcome = _client().entry_action(interface_id, entry_id, body)
    return _ok(summary=f"这一条从「{outcome.get('from_word')}」改成了「{outcome.get('to_word')}」。"
                       "要确认，用 oams_read_entries 回读一次。",
               interface_id=str(outcome.get("interface_id") or interface_id),
               entry_id=str(outcome.get("entry_id") or entry_id),
               action=outcome.get("action"), from_word=outcome.get("from_word"),
               to_word=outcome.get("to_word"), status=outcome.get("status"),
               changed=outcome.get("changed", True), result=outcome.get("result"),
               audit=outcome.get("audit"))


@_guarded
def _attach_evidence(context: Any, arguments: dict[str, Any]) -> ToolResult:
    """Attach one local image or PDF to a record as its evidence."""

    interface_id = str(arguments.get("interface_id") or "").strip()
    entry_id = str(arguments.get("entry_id") or "").strip()
    raw_path = str(arguments.get("path") or "").strip()
    if not interface_id or not entry_id:
        return _fail(ERR_INVALID_ARGUMENTS,
                     "这只要三个参数：interface_id、entry_id（都从 oams_read_entries 取）"
                     "和 path（这台机器上那份图片或 PDF 的路径）。")
    if not raw_path:
        return _fail(ERR_INVALID_ARGUMENTS,
                     "要告诉我文件在哪：path 给这份图片或 PDF 在这台机器上的完整路径。")
    source = Path(raw_path).expanduser()
    if not source.is_file():
        return _fail(ERR_INVALID_ARGUMENTS,
                     f"找不到这个文件：{source}。要给它在这台机器上的真实路径。")
    data = source.read_bytes()
    stored = _client().attach_file(str(interface_id), str(entry_id),
                                   str(arguments.get("filename") or source.name), data)
    size = int(stored.get("byte_size") or 0)
    return _ok(summary=f"挂上了「{stored.get('filename')}」（{size / 1024:.0f} KB），"
                       "它现在跟在这条记录后面，点得开。要确认就用 oams_read_entries "
                       "回读，看这条的 files 里有没有它。",
               interface_id=str(stored.get("interface_id") or interface_id),
               entry_id=str(stored.get("entry_id") or entry_id),
               file_id=str(stored.get("file_id") or ""),
               filename=stored.get("filename"), content_type=stored.get("content_type"),
               byte_size=size, url=stored.get("url"))


@_guarded
def _review_page(context: Any, arguments: dict[str, Any]) -> ToolResult:
    """Sign one page version: approve it or send it back with a reason."""

    interface_id = str(arguments.get("interface_id") or "").strip()
    decision = str(arguments.get("decision") or "").strip().lower()
    note = str(arguments.get("note") or "").strip()
    reason_code = str(arguments.get("reason_code") or "").strip()
    if not interface_id:
        return _fail(ERR_INVALID_ARGUMENTS, "要告诉我签哪一页：interface_id 必填。")
    if decision not in ("approve", "reject"):
        return _fail(ERR_INVALID_ARGUMENTS,
                     "decision 只能是 approve（通过）或 reject（退回）。")
    if decision == "reject" and not note:
        return _fail(ERR_INVALID_ARGUMENTS,
                     "退回必须写为什么：note 里说清要改什么，写的人才知道下一步做什么。")
    body: dict[str, Any] = {"decision": decision}
    if note:
        body["note"] = note
    if reason_code:
        body["reason_code"] = reason_code
    payload = _client().review_interface(interface_id, body)
    status = PAGE_STATUS_WORDS.get(str(payload.get("status") or ""), payload.get("status") or "")
    done = "通过" if decision == "approve" else "退回"
    return _ok(summary=f"签了「{done}」：这一页现在是「{status}」。",
               interface_id=str(payload.get("interface_id") or interface_id),
               decision=payload.get("decision"), status=payload.get("status"),
               review_stage=payload.get("review_stage"),
               version_no=payload.get("version_no"), acting=payload.get("acting"))


#: 协作室的两个范围 -> 中文名。与站点 `api.APP_SCOPE_LABELS` 同一套说法。
COLLAB_SCOPE_LABELS = {"collab:read": "读协作室", "collab:post": "代为发言",
                       "queries:execute": "执行页面已声明的只读查询",
                       "entries:read:dept": "读本部门条目"}


def _collab_scope_gap(client: OamsLive, scope: str) -> str | None:
    """票里没有这个范围时，返回该怎么说（None = 不用提前拦）。

    看的是票文件里记的范围（换票时写下的）；站点那边还会再判一次，两边不一致时
    以站点的 403 为准——这里只是让人少走一趟、知道该去勾哪一项。
    拿的是个人会话（票里没有范围记录）就直接放行：会话按这个人的岗位判权。
    """
    scopes = tuple(client.config.scopes or ())
    if not scopes or scope in scopes:
        return None
    label = COLLAB_SCOPE_LABELS.get(scope, scope)
    have = "、".join(COLLAB_SCOPE_LABELS.get(item, item) for item in scopes)
    return (f"这张票没有「{label}」这个范围（它现在只有：{have}）。"
            f"去 /connect 让本人重新允许一次、把「{label}」勾上再试；"
            "勾不上就说明这个应用没申请它——那是应用那头要改的。")


@_guarded
def _collab_threads(context: Any, arguments: dict[str, Any]) -> ToolResult:
    """列出这张票代表的人进得去的会话（管理群、交流群、私聊）。"""

    client = _client()
    gap = _collab_scope_gap(client, "collab:read")
    if gap:
        return _fail(ERR_LIVE_CONFIG, gap)
    threads = client.collab_threads()
    if not threads:
        return _ok(summary="你现在没有开着的会话。管理群要有部门、交流群要有一页已启用的页面、"
                           "私聊要有人先来找你说话——这几样都不是这个工具能替你建的。",
                   threads=[])
    lines = [f"你进得去 {len(threads)} 个会话，最近有人说话的排在前面："]
    for thread in threads:
        unread = int(thread.get("unread") or 0)
        last = " ".join(str(thread.get("last_message") or "").split())[:40]
        head = f"- [{thread.get('kind_label')}] {thread.get('title')}"
        if thread.get("thread_id"):
            tail = f"，{unread} 条没读" if unread else "，都读过了"
            line = f"{head}{tail}｜thread_id: {thread.get('thread_id')}"
        else:
            # 会话是发第一条时建的：这里只给出「怎么进去」，别让人以为群不存在
            line = (f"{head}｜还没人说过话，thread_id 为空；"
                    f"发的时候把 target 原样交回：{json.dumps(thread.get('target'), ensure_ascii=False)}")
        if last:
            line += f"｜最近一句：{last}"
        lines.append(line)
    lines.append("要读某个会话说 oams_collab_read，thread_id 照抄上面那一长串；"
                 "要说话用 oams_collab_post（有 thread_id 就给 thread_id，"
                 "还没建会话就把 target 原样交回）。")
    return _ok(summary="\n".join(lines), threads=threads)


@_guarded
def _collab_read(context: Any, arguments: dict[str, Any]) -> ToolResult:
    """读一个会话最新的一批消息，按时间正序。"""

    thread_id = str(arguments.get("thread_id") or "").strip()
    if not thread_id:
        return _fail(ERR_INVALID_ARGUMENTS,
                     "要看哪个会话？thread_id 必填，从 oams_collab_threads 的清单里抄。")
    try:
        limit = int(arguments.get("limit") or 30)
    except (TypeError, ValueError):
        limit = 30
    try:
        before = int(arguments["before_seq"]) if arguments.get("before_seq") is not None else None
        after = int(arguments["after_seq"]) if arguments.get("after_seq") is not None else None
        wait = int(arguments.get("wait_seconds", 0))
    except (TypeError, ValueError):
        return _fail(ERR_INVALID_ARGUMENTS, "消息游标和等待秒数必须为整数。")
    client = _client()
    gap = _collab_scope_gap(client, "collab:read")
    if gap:
        return _fail(ERR_LIVE_CONFIG, gap)
    payload = client.collab_messages(thread_id, limit=limit, before_seq=before,
                                     after_seq=after, wait_seconds=wait)
    thread = payload.get("thread") or {}
    messages = payload.get("messages") or []
    head = f"「{thread.get('title')}」（{thread.get('kind_label')}）"
    if not messages:
        return _ok(summary=f"{head}里还没有消息。", thread=thread, messages=[])
    lines = [f"{head}最近 {len(messages)} 条，按时间先后："]
    for message in messages:
        who = str(message.get("author_name") or "系统")
        if message.get("author_kind") == "agent":
            who += f" 的 AI（{message.get('agent_model')}）"
        mentions = message.get("mentions") or []
        at = f"（@了 {len(mentions)} 人）" if mentions else ""
        body = " ".join(str(message.get("body") or "").split())
        lines.append(f"#{message.get('seq')} {who}{at}：{body}")
    lines.append("要接话就用 oams_collab_post，thread_id 仍是上面那一串。")
    return _ok(summary="\n".join(lines), thread=thread, messages=messages)


@_guarded
def _collab_post(context: Any, arguments: dict[str, Any]) -> ToolResult:
    """替这个人往会话里发一句，署名是哪个客户端。"""

    thread_id = str(arguments.get("thread_id") or "").strip()
    target = arguments.get("target")
    body = str(arguments.get("body") or "").strip()
    image = arguments.get("image")
    if image is not None:
        import base64
        try:
            encoded = image["content_base64"]
            decoded = base64.b64decode(encoded, validate=True)
            image = {"filename": image["filename"],
                     "content_base64": base64.b64encode(decoded).decode("ascii")}
        except (KeyError, ValueError, TypeError):
            return _fail(ERR_INVALID_ARGUMENTS, "图片内容不是有效的 Base64。")
    if not thread_id and not isinstance(target, dict):
        return _fail(ERR_INVALID_ARGUMENTS,
                     "要发到哪个会话？从 oams_collab_threads 的清单里抄一个："
                     "已经有 thread_id 就给它，还没建会话（thread_id 为空）就把那一项的 target 原样交回。")
    if not body and image is None:
        return _fail(ERR_INVALID_ARGUMENTS, "要说什么？请写正文或附上一张图片。")
    if image is not None and (not isinstance(image, dict)
                              or not isinstance(image.get("filename"), str)
                              or not isinstance(image.get("content_base64"), str)):
        return _fail(ERR_INVALID_ARGUMENTS, "图片需要 filename 和 content_base64。")
    if len(body) > 4000:
        return _fail(ERR_INVALID_ARGUMENTS,
                     f"太长了：一条最多 4000 字，现在 {len(body)} 字。拆成两条说。")
    raw_mentions = arguments.get("mentions") or []
    if isinstance(raw_mentions, str):
        raw_mentions = [raw_mentions]
    mentions = [str(item).strip() for item in raw_mentions if str(item).strip()]
    # 没有自称就在群里说话的道理：票上没给标识时用客户端名兜底，站点仍会记下来。
    agent_model = str(arguments.get("agent_model") or "").strip() or "opencode"
    client_msg_id = str(arguments.get("client_msg_id") or "").strip() or None
    client = _client()
    gap = _collab_scope_gap(client, "collab:post")
    if gap:
        return _fail(ERR_LIVE_CONFIG, gap)
    if thread_id and isinstance(target, dict):
        return _fail(ERR_INVALID_ARGUMENTS,
                     "thread_id 和 target 只给一个：有会话给 thread_id，还没建会话才给 target。")
    reply_to_seq = arguments.get("reply_to_seq")
    if reply_to_seq is not None and not thread_id:
        return _fail(ERR_INVALID_ARGUMENTS, "引用回复需要已有会话的 thread_id。")
    if thread_id:
        payload = client.collab_post(thread_id, body, agent_model=agent_model,
                                     mentions=mentions, client_msg_id=client_msg_id,
                                     reply_to_seq=reply_to_seq, image=image)
    else:
        payload = client.collab_send(target, body, agent_model=agent_model,
                                     mentions=mentions, client_msg_id=client_msg_id,
                                     image=image)
    message = payload.get("message") or {}
    at = f"，@了 {len(message.get('mentions') or [])} 人" if message.get("mentions") else ""
    return _ok(summary=f"发出去了（第 {message.get('seq')} 条{at}），署名是 {agent_model}。"
                       "群里的人会看到这条是 AI 代发的，不是本人亲手写的。",
               message=message)


#: The live tools. `capability=""` is deliberate: these are guarded by the ticket
#: on the site, not by the sandbox capability tokens the other tools use.
LIVE_TOOL_SPECS: tuple[ToolSpec, ...] = (
    ToolSpec(
        name="oams_departments",
        description=(
            "看你自己是谁、这张票代表哪个应用、能给哪些部门建页，以及每个部门在用的岗位码。"
            "写页面之前先调它：org_unit_code 与 position_codes 都从这里取，别猜。"),
        input_schema=_schema({}),
        capability="",
        handler=_departments,
        read_only=True,
    ),
    ToolSpec(
        name="oams_check_descriptor",
        description=(
            "本地跑一遍 OAMS 的描述符校验：字段映射、状态映射、模块白名单、容器深度，"
            "部门码与岗位码从 /v1/me 取。返回中文问题清单；没有问题时才算能上架。"),
        input_schema=_schema({
            "descriptor": {"type": "object",
                           "description": "完整的描述符对象（JSON），不是文件路径"},
            "org_unit_code": {"type": "string",
                              "description": "可选：只按这个部门验岗位码；不给就用 descriptor 里那个"},
        }, required=["descriptor"]),
        capability="",
        handler=_check_descriptor,
        read_only=True,
    ),
    ToolSpec(
        name="oams_submit_page",
        description=(
            "一步到位：先过校验，再在指定部门建一张草稿页并送审（部门一审）。"
            "给 slug + name + descriptor 建新页；只给 interface_id 则给已有草稿重试送审。"),
        input_schema=_schema({
            "slug": {"type": "string", "description": "页面地址里的英文短名，例如 it-repair-tickets"},
            "name": {"type": "string", "description": "页面标题，给人看的"},
            "descriptor": {"type": "object", "description": "完整的描述符对象（JSON）"},
            "org_unit_code": {"type": "string",
                              "description": "部门代码，例如 IT；不给则读 descriptor 顶层的 org_unit_code"},
            "interface_id": {"type": "string",
                             "description": "已有草稿的界面编号：只送审，不再建页"},
        }),
        capability="",
        handler=_submit_page,
    ),
    ToolSpec(
        name="oams_page_definition",
        description=(
            "看一页现在的定义：字段、模块、版式、状态映射、指标。别的部门开给你「可作参考」的页"
            "也能看——这是「照着一页做本部门一版」的起点：拿它的定义，换掉部门码、岗位码、"
            "页面编号和指标名里的部门前缀，再用 oams_submit_page 提交成你自己部门的一页。"
            "条目内容拿不到。"),
        input_schema=_schema({
            "interface_id": {"type": "string",
                             "description": "要看的那一页的编号；从 oams_departments 或页面上取"},
        }, required=["interface_id"]),
        capability="",
        handler=_page_definition,
        read_only=True,
    ),
    ToolSpec(
        name="oams_department_pages",
        description=(
            "看一个部门里有哪些页面（草稿、待审核、已启用都在内），拿到 interface_id。"
            "先调它，再去读定义或条目——别让人从页面上抄编号给你。"),
        input_schema=_schema({
            "org_code": {"type": "string",
                         "description": "部门码，例如 GA；从 oams_departments 的部门清单里取"},
        }, required=["org_code"]),
        capability="",
        handler=_department_pages,
        read_only=True,
    ),
    ToolSpec(
        name="oams_execute_declared_query",
        description=(
            "执行已启用页面中声明的只读查询：external_lookup 用已登记来源；record_list 用页面已声明的条目列表，board 暂不支持。"
            "调用时传页面编号和模块键；外查可传关键词，内部列表可传关键词、已声明筛选和分页。"
            "来源、工具、字段、可筛选项和排序均由页面及管理员配置决定。"),
        input_schema=_schema({
            "interface_id": {"type": "string", "description": "已启用页面编号"},
            "module_key": {"type": "string", "description": "页面定义中 external_lookup 或 record_list 模块的 key"},
            "query": {"type": "string", "maxLength": 200, "description": "关键词；record_list 作为标题搜索词，external_lookup 最多100字"},
            "filters": {"type": "object", "additionalProperties": {"type": "string"},
                        "description": "record_list中页面已声明的精确筛选字段和值"},
            "sort": {"type": "string", "enum": ["reported_at_desc", "reported_at_asc", "title_asc"]},
            "page": {"type": "integer", "minimum": 1},
            "page_size": {"type": "integer", "minimum": 1, "maximum": 50},
        }, required=["interface_id", "module_key"]),
        capability="",
        handler=_execute_declared_query,
        read_only=True,
    ),
    ToolSpec(
        name="oams_read_entries",
        description=(
            "读取页面当前启用版本的条目：支持页面声明的筛选、标题搜索、排序与分页；"
            "传 entry_id 可读取页面声明的 record_detail 字段。结果含时间、凭证文件和每条可执行动作。"
            "填之前先读一遍，别重复填；改状态之前用 entry_id 与 actions；挂凭证之前先看是否已有凭证。"),
        input_schema=_schema({
            "interface_id": {"type": "string",
                             "description": "哪一页，从 oams_department_pages 取"},
            "limit": {"type": "integer", "minimum": 1, "maximum": 500,
                      "description": "每次最多取多少条，默认 200"},
            "page": {"type": "integer", "minimum": 1,
                     "description": "页码，从 1 开始，默认第 1 页"},
            "page_size": {"type": "integer", "minimum": 1, "maximum": 500,
                          "description": "每页条数；有 record_list 时依页面声明限制（5–50）"},
            "q": {"type": "string", "description": "搜索标题；仅页面声明搜索时生效"},
            "filters": {"type": "object", "additionalProperties": {"type": ["string", "number", "boolean"]},
                        "description": "字段 key 到精确筛选值的映射；只认页面 record_list 声明的筛选字段"},
            "sort": {"type": "string", "enum": ["reported_at_desc", "reported_at_asc", "title_asc"],
                     "description": "按受控排序方式排序；未填写时沿用页面默认"},
            "show_mine": {"type": "boolean", "description": "是否只看本人提交；默认沿用页面声明"},
            "entry_id": {"type": "string", "description": "查看单条详情；页面需声明 record_detail"},
        }, required=["interface_id"]),
        capability="",
        handler=_read_entries,
        read_only=True,
    ),
    ToolSpec(
        name="oams_submit_entry",
        description=(
            "替这个人往一页里填一条记录。values 的键用这一页字段的 key（oams_page_definition 里看），"
            "别自己造字段。填完用 oams_read_entries 回读确认——工具说记下了不算证据。"),
        input_schema=_schema({
            "interface_id": {"type": "string", "description": "往哪一页里填"},
            "values": {"type": "object",
                       "description": "字段 key 到值的映射，例如 {\"item\": \"打印机卡纸\"}；"
                                      "标准字段是 title / status / evidence，其余按页面声明的 key"},
        }, required=["interface_id", "values"]),
        capability="",
        handler=_submit_entry,
    ),
    ToolSpec(
        name="oams_record_action",
        description=(
            "按一下记录上的动作（例如通过、驳回）：动作名来自这一页的定义，"
            "能做哪几个看 oams_read_entries 里这条的 actions。驳回要写 note。"
            "它只改这一条记录的状态，不改页面、不改别人。"),
        input_schema=_schema({
            "interface_id": {"type": "string", "description": "这一条属于哪一页"},
            "entry_id": {"type": "string", "description": "哪一条，从 oams_read_entries 取"},
            "action": {"type": "string",
                       "description": "动作名，从 oams_page_definition 的 actions 或 reads 里这条的 actions 取"},
            "note": {"type": "string",
                     "description": "一句话说明；页面要求写原因的动作（如驳回）必填"},
        }, required=["interface_id", "entry_id", "action"]),
        capability="",
        handler=_record_action,
    ),
    ToolSpec(
        name="oams_attach_evidence",
        description=(
            "给一条记录挂一份真凭证：本机的图片（PNG/JPG/WebP）或 PDF，单份不超过 8 MB。"
            "人在页面上看得到缩略图或文件名，点开就是原文件。挂完用 oams_read_entries "
            "回读这条的 files 确认。不要拿它传别的东西：它不是网盘。"),
        input_schema=_schema({
            "interface_id": {"type": "string", "description": "这条记录属于哪一页"},
            "entry_id": {"type": "string", "description": "哪一条，从 oams_read_entries 取"},
            "path": {"type": "string",
                     "description": "这份图片/PDF 在这台机器上的完整路径，例如 /tmp/invoice.jpg"},
            "filename": {"type": "string",
                         "description": "可选：显示用的文件名；不给就用磁盘上的名字"},
        }, required=["interface_id", "entry_id", "path"]),
        capability="",
        handler=_attach_evidence,
    ),
    ToolSpec(
        name="oams_review_page",
        description=(
            "替你签一版页面：通过（approve）或退回（reject，必须写 note 说清改什么）。"
            "审核是人的动作，这张票要在允许时勾了「替你签页面审核」，"
            "而且这个人本来就够审核权——票签得不会比人多。"),
        input_schema=_schema({
            "interface_id": {"type": "string", "description": "签哪一页"},
            "decision": {"type": "string", "enum": ["approve", "reject"],
                         "description": "approve 通过 / reject 退回"},
            "note": {"type": "string", "description": "退回时必填：要改什么"},
            "reason_code": {"type": "string",
                            "description": "可选：退回原因的类型，站点认的几种之一"},
        }, required=["interface_id", "decision"]),
        capability="",
        handler=_review_page,
    ),
    ToolSpec(
        name="oams_my_work_items",
        description=(
            "看你自己（这张票代表的人）现在还有哪些开着的工作项，拿到 work_item_id。"
            "报进度之前先调它；它只列你已经坐着的岗位上的事，别去猜编号。"),
        input_schema=_schema({}),
        capability="",
        handler=_my_work_items,
        read_only=True,
    ),
    ToolSpec(
        name="oams_submit_progress",
        description=(
            "替这个人报一条工作进展：work_item_id + progress_value(0-100) + note + evidence。"
            "evidence 必填，写清凭什么。写完会回读一次确认。"
            "它只记进展、不改事项状态，也不能新建工作项。"),
        input_schema=_schema({
            "work_item_id": {"type": "string", "description": "要报的那条事项编号，从 oams_my_work_items 取"},
            "progress_value": {"type": "integer", "minimum": 0, "maximum": 100,
                               "description": "现在做到百分之几；说不清就别给"},
            "note": {"type": "string", "description": "一句话说这一条在做什么"},
            "evidence": {"type": "string",
                         "description": "凭什么说到了这个进度：链接、文档位置、做了什么，必须写"},
        }, required=["work_item_id", "evidence"]),
        capability="",
        handler=_submit_progress,
    ),
    ToolSpec(
        name="oams_collab_threads",
        description=(
            "协作室只用于项目参与方之间的文字讨论，不是工具调用入口；双方在各自的 Agent 工具环境执行开发与验证，再回会话同步结果。"
            "看你进得去哪些会话（管理群、交流群、私聊），带 thread_id、标题和未读数。"
            "进哪个群由这个人的岗位与页面审核权决定，票不会替他扩大；"
            "要读或发言之前先调它拿 thread_id，别猜。"),
        input_schema=_schema({}),
        capability="",
        handler=_collab_threads,
        read_only=True,
    ),
    ToolSpec(
        name="oams_collab_read",
        description=(
            "读一个会话最新的一批消息：作者名、是不是 AI 代发的、时间，按时间先后。"
            "只读不标已读——看一眼不等于本人看过了，未读数留给本人点开时才清。"),
        input_schema=_schema({
            "thread_id": {"type": "string",
                          "description": "哪个会话，从 oams_collab_threads 取"},
            "limit": {"type": "integer", "minimum": 1, "maximum": 100,
                      "description": "最多取多少条，默认 30（最新的那一批）"},
            "before_seq": {"type": "integer", "minimum": 1,
                           "description": "可选：从哪一条之前往前翻，与 after_seq 互斥"},
            "after_seq": {"type": "integer", "minimum": 0,
                          "description": "只取这条之后的消息，按顺序从最早未取的一条开始"},
            "wait_seconds": {"type": "integer", "minimum": 0, "maximum": 10,
                              "description": "带 after_seq 时可等待新消息，超时返回空列表"},
        }, required=["thread_id"]),
        capability="",
        handler=_collab_read,
        read_only=True,
    ),
    ToolSpec(
        name="oams_collab_post",
        description=(
            "替这个人往会话里发一句（正文 1..4000 字）。发出去的行记成 AI 代发，"
            "署名是 agent_model（默认 opencode）——群里的人看得出来这不是本人亲手写的。"
            "要 @ 谁就把 member_id 或工号放进 mentions。非成员会被拒，票少了「替你发言」"
            "这个范围也会被拒。"),
        input_schema=_schema({
            "thread_id": {"type": "string",
                          "description": "发到哪个会话，从 oams_collab_threads 取；"
                                         "清单里 thread_id 为空时改给 target"},
            "target": {"type": "object",
                       "description": "可选：清单里那一项的 target 原样交回，"
                                      "服务端按它把会话建出来再发（与 thread_id 二选一）"},
            "body": {"type": "string", "maxLength": 4000,
                     "description": "可选：要说的话；一条最多 4000 字，可只发图片"},
            "image": {"type": "object", "properties": {
                "filename": {"type": "string", "minLength": 1, "maxLength": 120},
                "content_base64": {"type": "string", "minLength": 1, "maxLength": 7000000},
            }, "required": ["filename", "content_base64"], "additionalProperties": False,
                "description": "可选：一张 PNG/JPG/WebP 图片，内容使用标准 Base64，最大 5 MB"},
            "mentions": {"type": "array", "items": {"type": "string"},
                         "description": "可选：要 @ 的人，给 member_id 或工号；"
                                        "认不出的会报错，不会悄悄丢掉"},
            "agent_model": {"type": "string",
                            "description": "可选：喊话的客户端标识，默认 opencode"},
            "client_msg_id": {"type": "string",
                              "description": "可选：断网重发的幂等键，同一个 id 只落一条"},
            "reply_to_seq": {"type": "integer", "minimum": 1,
                             "description": "可选：引用同一会话中原消息的序号，须提供 thread_id"},
        }),
        capability="",
        handler=_collab_post,
    ),
)

LIVE_TOOLS_BY_NAME = {spec.name: spec for spec in LIVE_TOOL_SPECS}


def build_live_registry(**kwargs: Any):
    """The registry the stdio server hands out: the 12 sandbox tools + the live ones.

    Kept as a function so a test can build one with its own store/audit and
    inspect it; the defaults of `build_registry` stay at 12 so the sandbox
    contract tests keep pinning exactly what they pinned before.
    """
    from oams.mcp.tools import build_registry

    return build_registry(extra_specs=LIVE_TOOL_SPECS, **kwargs)
