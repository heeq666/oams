"""Turn an OAMS interface descriptor into HTML -- three viewpoints, one template set.

The renderer is still deliberately dumb: it reads a descriptor and paints it. It
never executes descriptor content, never runs a query, and never treats a string
from the descriptor or from a submitted value as HTML -- Jinja autoescape is on
for every template, and the handful of markup fragments built in Python go
through html.escape / markupsafe.Markup explicitly.

What changed with interface v0.2: a page is no longer a flat list of bespoke
modules. It is a tree -- containers arrange a fixed registry of preset modules,
and only preset modules carry data. So the renderer looks a module up in
oams.modules, loads templates/modules/<key>.html, and renders it with the
contract's fixed context {module, spec, values, aggregates, mode}. Container
templates recurse into module.children themselves.

Three viewpoints share the same templates; 'mode' is the only difference:

* 'edit'     -- department filling the page in: inputs, live values.
* 'readonly' -- management reading the page: no input anywhere, and modules that
                can never reach the company aggregate are skipped entirely.
* 'preview'  -- MCP preview_descriptor / review screen: sample data rendered
                with disabled widgets -- the reviewer inspects the page's definition.

The registry lives in oams.modules (unit A). While that file is still being
written, the import below falls back to a mirror of the frozen contract table
(docs/architecture/p0-interface-contract.md section 1) so this unit can be built
and tested on its own; the moment oams/modules.py lands, the real registry
wins and the mirror is dead weight.

Note on validation: this module validates only what it needs in order to paint
(a name, a module tree it can recognise, a legal nesting depth). Semantic
validation (field mapping, metrics, capabilities) belongs to
oams/descriptor.py; duplicating it here would make the renderer a second,
silently diverging rulebook.
"""
from __future__ import annotations

import contextvars
import html
import json
import re
from dataclasses import dataclass, field as dataclass_field
from decimal import Decimal, InvalidOperation
from datetime import datetime, timezone
from pathlib import Path
from typing import Any
from urllib.parse import urlencode, urlsplit
from zoneinfo import ZoneInfo

from jinja2 import Environment, FileSystemLoader, StrictUndefined, TemplateError
from markupsafe import Markup

MODULE_TEMPLATE_DIR = Path(__file__).resolve().parent / "templates" / "modules"
MAX_RENDER_DEPTH = 8
MODES = ("edit", "readonly", "preview")
INLINE_MODES = ("edit", "preview")  # modes in which a module may show <input>

FIELD_TYPE_TO_INPUT = {
    "text": "text",
    "number": "number",
    "percent": "number",
    "date": "date",
    "enum": "select",
    "link": "url",
    "file": "text",
    # 2026-11-20 第一批：下拉、多选、金额、开关、邮箱、电话。member 的选项来自
    # 成员名单（由 web.py 查好传进来），渲染层不查库。
    "member": "member",
    "multi_enum": "checkbox",
    "money": "number",
    "bool": "checkbox",
    "email": "email",
    "phone": "tel",
    # 2026-11-20 第二批：自动编号（不画输入框，只印一句「提交后自动生成编号」）、
    # 关联记录（下拉选项由 web.py 查好传进来，与 member 同一个口子）。
    "auto_no": "readonly_note",
    "relation": "member",
}

#: 金额的符号只在展示时用；没列出来的币种就印代码本身（`SGD 1,200.00`）。
CURRENCY_SIGNS = {"CNY": "¥", "USD": "$", "EUR": "€", "JPY": "¥", "HKD": "HK$", "GBP": "£"}

SAFE_URL_SCHEMES = ("http", "https", "mailto")


class RenderError(Exception):
    """Raised when a descriptor cannot be rendered; the caller shows the reasons."""


# ---------------------------------------------------------------------------
# Registry access: oams.modules (unit A) wins, contract mirror is the fallback
# ---------------------------------------------------------------------------

@dataclass(frozen=True)
class _MirrorSpec:
    """Same field names as oams.modules.ModuleSpec, so templates cannot tell."""

    key: str
    name: str
    layer: str
    version: str
    description: str
    params: dict
    consumes: tuple
    produces: tuple
    aggregatable: bool | None
    can_nest: bool


# key, layer, name, params, consumes, produces, aggregatable  (contract section 1)
_CONTRACT_TABLE: tuple[tuple, ...] = (
    ("columns", "container", "列", {"columns": 2, "gap": "md"}, (), (), None),
    ("rows", "container", "行", {"gap": "md"}, (), (), None),
    ("grid", "container", "网格", {"columns": 3, "gap": "md"}, (), (), None),
    ("card", "container", "卡片", {"title": ""}, (), (), None),
    ("tabs", "container", "标签页", {"labels": [], "keys": []}, (), (), None),
    ("divider", "container", "分隔线", {"label": ""}, (), (), None),
    ("spacer", "container", "留白", {"size": "md"}, (), (), None),
    ("progress_row", "input", "进度行",
     {}, ("title", "status", "progress_value", "note", "evidence"),
     ("status", "progress_value", "note", "evidence"), True),
    ("table", "input", "明细表", {"columns": [], "rows": 1},
     ("title", "status", "note"), ("status", "note"), True),
    ("timeline", "input", "里程碑", {},
     ("title", "due_at", "status"), ("due_at", "status"), True),
    ("blocker_list", "input", "阻塞清单", {},
     ("title", "blocked_reason", "needs_decision", "status"),
     ("blocked_reason", "needs_decision"), True),
    ("metric_input", "input", "数值录入", {"unit": ""},
     ("title", "metric_value"), ("metric_value",), True),
    ("evidence_gallery", "input", "证据区", {},
     ("title", "evidence_url", "note"), ("evidence_url",), False),
    ("metric_card", "display", "指标卡", {"metric_key": "", "span": 1}, (), (), None),
    ("metric_grid", "display", "指标网格", {"metric_keys": [], "columns": 3}, (), (), None),
    ("flow_strip", "display", "流程条", {"metrics": [], "labels": []}, (), (), None),
    ("status_chart", "display", "状态分布", {"dimension": "status"}, (), (), None),
    ("rank_list", "display", "排行榜", {"metric_key": "", "limit": 5}, (), (), None),
    ("activity_feed", "display", "动态流", {"limit": 10}, (), (), None),
    ("note_block", "display", "说明块", {"text": ""}, (), (), None),
)

MIRROR_REGISTRY: dict[str, _MirrorSpec] = {
    row[0]: _MirrorSpec(key=row[0], name=row[2], layer=row[1], version="1.0",
                        description="", params=row[3], consumes=row[4],
                        produces=row[5], aggregatable=row[6],
                        can_nest=row[1] == "container")
    for row in _CONTRACT_TABLE
}

try:  # pragma: no cover - exercised by whichever branch the checkout is in
    from oams.modules import MODULE_REGISTRY as _MODULE_REGISTRY  # noqa: F401
    from oams.modules import get_module as _real_get_module
except Exception:  # unit A has not landed yet (or is mid-write)
    _MODULE_REGISTRY = {}
    _real_get_module = None

_REGISTRY_SOURCE = "oams.modules" if _real_get_module is not None else "contract-mirror"


def registry_source() -> str:
    """Where module specs came from -- 'oams.modules' once unit A has landed."""
    return _REGISTRY_SOURCE


def resolve_spec(key: str | None):
    """Return the ModuleSpec for a module key, from the real registry when present."""
    if not key:
        return None
    if _real_get_module is not None:
        try:
            spec = _real_get_module(key)
        except Exception:
            spec = None
        if spec is not None:
            return spec
    if isinstance(_MODULE_REGISTRY, dict):
        spec = _MODULE_REGISTRY.get(key)
        if spec is not None:
            return spec
    return MIRROR_REGISTRY.get(key)


def known_module_keys() -> tuple[str, ...]:
    """Every key the renderer can paint (the two unions, mirror last)."""
    keys = list(MIRROR_REGISTRY)
    if isinstance(_MODULE_REGISTRY, dict):
        keys = list(_MODULE_REGISTRY) + [k for k in keys if k not in _MODULE_REGISTRY]
    return tuple(keys)


# ---------------------------------------------------------------------------
# Metric catalogue access: oams.metrics (unit A) wins, mirror is the fallback
# ---------------------------------------------------------------------------

# key -> (name, unit); contract section 2, platform metrics only.


try:  # pragma: no cover - branch depends on whether unit A has landed
    from oams.metrics import get_metric as _real_get_metric
except Exception:
    _real_get_metric = None

try:  # pragma: no cover - 格式化实现在 metric_format，页面与看板共用同一份
    from oams.metric_format import format_metric as _real_format_metric
except Exception:
    _real_format_metric = None

try:  # pragma: no cover - 部门指标前缀只写在一处（oams/metrics.py）
    from oams.metrics import DEPARTMENT_METRIC_PREFIX as _DEPARTMENT_PREFIX
except Exception:
    _DEPARTMENT_PREFIX = "dept"

# `dept.<部门代码>.<指标键>`：部门自己 emit 的指标，没有镜像表可查。
_DEPARTMENT_KEY = re.compile(rf"^{re.escape(_DEPARTMENT_PREFIX)}\.[A-Za-z0-9_]+\..+$")


def _metric_tail(metric_key: str) -> str:
    """`dept.PRODUCTION.done_count` -> `done_count`。

    只切前缀，剩下的仍是键本身（可逆的截断，不是另起名字——不换空格、不大写、
    不拼中英文）。图表标题上原样写 `dept.PRODUCTION.done_count`，看的人会以为
    报错了。真名字要等 emit binding 支持可选 `label`，那时 label 优先、这里退居兜底。
    """
    if not _DEPARTMENT_KEY.match(metric_key):
        return metric_key
    return metric_key.split(".", 2)[2]


def _emit_binding_meta(metric_key: str) -> dict[str, str]:
    """This page's own `mode=emit` declaration for `metric_key`, if there is one.

    名字与单位属**声明方**（契约 §2/§7）：只有 emit 绑定能写 `label` / `unit`，
    display 绑定写了会被 descriptor 校验判红。所以这里只找 emit，不找 display。
    没有渲染上下文（纯函数测试直接调 metric_name）时返回空——回落逻辑照旧。
    """
    if not metric_key:
        return {}
    state = _STATE.get()
    if state is None:
        return {}
    for binding in state.descriptor.get("metrics") or []:
        if not isinstance(binding, dict) or binding.get("mode") != "emit":
            continue
        if str(binding.get("metric_key") or "").strip() != metric_key:
            continue
        label = binding.get("label")
        unit = binding.get("unit")
        return {"label": str(label).strip() if isinstance(label, str) else "",
                "unit": str(unit).strip() if isinstance(unit, str) else ""}
    return {}


def metric_meta(metric_key: str | None) -> dict[str, str]:
    """Name and unit for a metric key, without ever trusting the descriptor."""
    if not metric_key:
        return {"key": "", "name": "", "unit": ""}
    declared = _emit_binding_meta(str(metric_key))
    spec = None
    if _real_get_metric is not None:
        try:
            spec = _real_get_metric(metric_key)
        except Exception:
            spec = None
    if spec is not None:
        return {"key": metric_key,
                "name": declared.get("label") or str(getattr(spec, "name", "") or metric_key),
                "unit": declared.get("unit") or str(getattr(spec, "unit", "") or "")}
    # 平台指标下线后没有镜像表可查：名字先看本页 emit 绑定的 `label`，再退到键末段
    # （部门 emit 指标多切一层 `dept.<代码>.`，见 _metric_tail）；单位同理。
    return {"key": metric_key,
            "name": declared.get("label") or _metric_tail(metric_key),
            "unit": declared.get("unit") or ""}


def _number(value: Any) -> float | None:
    try:
        return float(value)
    except (TypeError, ValueError):
        return None


EMPTY = "\u2014"  # 空值的唯一写法（em dash）；0 永远显示成 0


def format_number(value: Any, unit: str = "", with_unit: bool = True) -> str:
    """Human formatting for one aggregate number (unit-aware, never raises).

    with_unit=False keeps the number bare so a card can show the unit in its own
    element; currency and percent always carry their own mark either way.
    Missing is EMPTY ("—"), never "0" and never "--": 未填 与 零 是两件事。
    """
    if value is None or value == "":
        return EMPTY
    number = _number(value)
    if number is None:
        return str(value)
    if unit == "元":
        return f"\u00a5{number / 10000:,.2f} 万" if abs(number) >= 10000 else f"\u00a5{number:,.2f}"
    text = f"{number:,.0f}" if number.is_integer() else f"{number:,.2f}"
    if unit == "%":
        return f"{text}%"
    return f"{text} {unit}".strip() if (with_unit and unit) else text


# ---------------------------------------------------------------------------
# Per-render state (kept out of the template context on purpose)
# ---------------------------------------------------------------------------

@dataclass
class _RenderState:
    descriptor: dict
    values: dict
    aggregates: dict
    mode: str
    fields_by_key: dict
    key_by_standard: dict
    status_words: tuple
    seen_fields: dict  # field key -> how many widgets already rendered for it
    uid_seq: int = 0  # monotonic counter for unique in-page DOM ids
    lookup: str = ""  # 查件框的预填结果：整页带 ?lookup= 打开时由 web.py 先算好
    # 只读列表与详情的数据：由 web.py 按整页口径查好、按本页字段拍平。渲染层
    # 不认识数据库，只负责把已经算好的行画出来（分页、筛选都在 web.py 做）。
    records: dict | None = None
    # 整页请求对象只给「上一页/下一页」「点一行看详情」这类链接用；预览与
    # 只读视角没有它，模板里必须容忍为空。
    request: object | None = None
    # 这一页有没有录入型模块。没有就是「只用来查看」：不补输入框，页面自己说一句。
    has_entry_modules: bool = False
    # 字段 key -> 可选项 [{value,label}]：`member` 的下拉要用成员名单，名单只有
    # web.py 查得到（渲染层不认识数据库）。其余类型自己带 options，不用这张表。
    choices: dict = dataclass_field(default_factory=dict)
    # 嵌入地址 -> 探活结果（True 能打开）。整页渲染前由 web.py 并行探好传进来：
    # 渲染层不做网络。None 表示「没探」（预览/编辑视角），照旧画 iframe。
    embeds: dict | None = None


_STATE: contextvars.ContextVar = contextvars.ContextVar("oams_render_state", default=None)
_DEPTH: contextvars.ContextVar = contextvars.ContextVar("oams_render_depth", default=0)
_STACK: contextvars.ContextVar = contextvars.ContextVar("oams_render_stack", default=())
#: 正在画的子页容器（`tabs`）：`tabs_state()` 靠它知道是哪一组。
_TABS_STACK: contextvars.ContextVar = contextvars.ContextVar("oams_tabs_stack", default=())


def _state() -> _RenderState:
    state = _STATE.get()
    if state is None:
        raise RenderError("渲染器尚未初始化：没有可用的渲染上下文")
    return state


def _text(value: Any) -> str:
    return html.escape("" if value is None else str(value))


# 标准态在界面上的显示名。只读的值（页面上补出来的那一行）用它把库里存的
# planned / in_progress 翻成人话——界面上不印代码符号。web.py 的 STATUS_LABELS
# 直接引用这一份，不另写一套：同一条记录在一屏上被叫两个名字，读的人会以为
# 状态被改过（`_entry_status_word` 上方那段说明是同一件事）。
STATUS_TEXT = {"planned": "未开始", "in_progress": "进行中", "blocked": "阻塞",
               "done": "已完成", "cancelled": "已取消"}


# ---------------------------------------------------------------------------
# Small template-facing helpers
# ---------------------------------------------------------------------------

def _param_default(decl: Any) -> Any:
    """Defaults may be declared bare (2) or as a schema ({'type':..,'default':2})."""
    if isinstance(decl, dict):
        if "default" in decl:
            return decl["default"]
        return None
    return decl


def params_of(module: Any) -> dict:
    """Merged params: registry defaults overridden by the node's own params."""
    if not isinstance(module, dict):
        return {}
    spec = resolve_spec(module.get("type"))
    merged: dict[str, Any] = {}
    declared = getattr(spec, "params", None) or {}
    if isinstance(declared, dict):
        for name, decl in declared.items():
            merged[name] = _param_default(decl)
    override = module.get("params")
    given = override if isinstance(override, dict) else {}
    merged.update(given)
    # A declared param may also be written flat on the node (`rows: 3` beside
    # params.columns). Precedence matches oams.modules.module_params: the nested
    # shape wins. Without this the validator would accept a value the page ignores.
    for name in declared:
        if name in module and name not in given:
            merged[name] = module[name]
    return merged


def _as_int(value: Any, default: int, *, low: int = 1, high: int = 6) -> int:
    try:
        number = int(value)
    except (TypeError, ValueError):
        return default
    return max(low, min(high, number))


def _as_list(value: Any) -> list:
    return list(value) if isinstance(value, (list, tuple)) else []


def _as_columns(value: Any) -> list[dict]:
    """Table columns, whatever shape a descriptor wrote them in.

    The module registry declares `list[{key,label}]`, but an outside author who
    wrote plain field keys is producing a shape that really happens -- and a page
    that answers 500 teaches the reviewer nothing. A bare key becomes
    `{key, label}` with the label taken from that field's declaration, so the
    table still reads in the department's own words instead of bare keys.
    """
    columns: list[dict] = []
    for item in _as_list(value):
        if isinstance(item, str):
            key = item.strip()
            if not key:
                continue
            field = field_of(key) or {}
            columns.append({"key": key, "label": _text(field.get("label")) or key})
        elif isinstance(item, dict):
            columns.append(item)
    return columns


def field_of(source: Any) -> dict | None:
    """Descriptor field behind a standard source name (or a field key itself)."""
    state = _state()
    if not isinstance(source, str) or not source:
        return None
    field = state.fields_by_key.get(source)
    if field is not None:
        return field
    field_key = state.key_by_standard.get(source)
    if field_key is not None:
        return state.fields_by_key.get(field_key)
    return None


def _value_for(source: Any) -> Any:
    """Submitted value for a source: field-key lookup first, then standard name."""
    state = _state()
    field = field_of(source)
    if field is not None and field.get("key") in state.values:
        return state.values.get(field["key"])
    if isinstance(source, str) and source in state.values:
        return state.values.get(source)
    return None


def value_of(source: Any) -> str:
    value = _value_for(source)
    return "" if value is None else str(value)


def text_of(source: Any) -> str:
    """Escaped text for readonly/preview display (autoescape does the escaping)."""
    return value_of(source)


def safe_url(value: Any) -> str:
    """Only http/https/mailto links survive; javascript: and data: become ''."""
    raw = "" if value is None else str(value).strip()
    if not raw:
        return ""
    parts = urlsplit(raw)
    if parts.scheme and parts.scheme.lower() not in SAFE_URL_SCHEMES:
        return ""
    return raw


#: An `<img src>` may only be one of these two schemes, or a same-site path.
IMAGE_URL_SCHEMES = ("http", "https")


def safe_image_url(value: Any) -> str:
    """The only addresses an image block may draw; anything else becomes ''.

    Stricter than `safe_url` on purpose: a link may be `mailto:`, an image cannot.
    A relative address is accepted (that is how an uploaded picture is served —
    `/images/<id>` / `/files/<id>`, both permission-checked on read), but not a
    protocol-relative `//host/path`, which quietly points at somebody else's server.
    """
    raw = safe_url(value)
    if not raw:
        return ""
    parts = urlsplit(raw)
    scheme = parts.scheme.lower()
    if scheme in IMAGE_URL_SCHEMES:
        return raw
    if not scheme and raw.startswith("/") and not raw.startswith("//"):
        return raw
    return ""


def image_src(module: Any) -> str:
    """Which picture this image block draws: the author's `src`, else the record's field.

    两个来源，先作者写死的 `src`，再本页映射到 `image_url` 的那一格（选品会走这条）。
    两个都过 `safe_image_url`：`javascript:` / `data:` 回空，模板就退成占位，
    不画 <img>——把危险地址换成一张碎图也算「画出来了」，那不算数。
    """
    for candidate in (params_of(module).get("src"), value_of("image_url")):
        src = safe_image_url(candidate)
        if src:
            return src
    return ""


def image_state(module: Any) -> str:
    """`ok` / `empty` / `unavailable`：图片块该画图、还是该说哪句话。

    三档分开是为了说准话：页面本来就没图说「还没有图片」，写了地址却画不出来
    （`javascript:`、`data:`、指着别人家的 `//host/x`）说「图片暂时取不到」。
    两句话都只说这一块的事，不印地址、不解释为什么——读者要的是「这里本该有张图」。
    """
    if image_src(module):
        return "ok"
    for candidate in (params_of(module).get("src"), value_of("image_url")):
        if isinstance(candidate, str) and candidate.strip():
            return "unavailable"
    return "empty"


# --- status -----------------------------------------------------------------

def status_options() -> tuple:
    return _state().status_words


def status_word() -> str:
    return value_of("status")


def status_badge() -> Markup:
    """One escaped status chip; the descriptor's own word, mapped to a tone."""
    word = status_word()
    if not word:
        return Markup('<span class="wh-badge wh-badge-empty">&mdash;</span>')
    state = _state()
    standard = (state.descriptor.get("status_map") or {}).get(word, "")
    tone = {"blocked": "blocked", "done": "done", "in_progress": "progress",
            "planned": "planned"}.get(str(standard), "plain")
    return Markup(f'<span class="wh-badge wh-badge-{tone}">{_text(word)}</span>')


def progress_percent() -> int | None:
    """Rounded 0-100 progress, or None when the department has not filled it in.

    None is not 0: an untouched progress field must not read as "0% done", and
    the bar must not paint a zero-length track as if it were a measurement.
    """
    raw = _value_for("progress_value")
    if raw is None or raw == "":
        return None
    try:
        number = float(raw)
    except (TypeError, ValueError):
        return None
    return int(max(0, min(100, round(number))))


def tabs_uid(module: Any) -> str:
    """Stable, unique-per-render id base for a tab group (radio group name)."""
    state = _state()
    state.uid_seq += 1
    raw = str((module or {}).get("id") or "") if isinstance(module, dict) else ""
    tail = re.sub(r"[^a-zA-Z0-9_-]+", "-", raw).strip("-") or str(state.uid_seq)
    return f"wh-tabs-{tail}"


def uid_for(module: Any, prefix: Any) -> str:
    """Unique-per-render id base for a module that has to name a DOM target.

    The in-page id has to be unique per render (a page may draw the same module
    twice), so the counter is the fallback whenever the node has no stable key.
    """
    state = _state()
    state.uid_seq += 1
    raw = str((module or {}).get("key") or "") if isinstance(module, dict) else ""
    tail = re.sub(r"[^a-zA-Z0-9_-]+", "-", raw).strip("-") or str(state.uid_seq)
    return f"{_text(str(prefix or 'wh-node'))}-{tail}"


def progress_text() -> str:
    """Progress as the page shows it: "35%" or a dash when nothing was filled in."""
    percent = progress_percent()
    return EMPTY if percent is None else f"{percent}%"


def inline_widgets() -> bool:
    """True when this viewpoint shows widgets (edit and preview both live)."""
    return _state().mode in INLINE_MODES


# --- widgets ----------------------------------------------------------------

def money_text(field: dict, raw: Any) -> str:
    """金额的展示形态：`¥1,200.00`；币种不认识就印代码，不猜符号。"""
    text = "" if raw is None else str(raw)
    if not text:
        return ""
    currency = str((field.get("params") or {}).get("currency") or "CNY")
    try:
        amount = Decimal(text)
    except (InvalidOperation, ValueError):
        return text
    shown = f"{amount:,.2f}"
    sign = CURRENCY_SIGNS.get(currency)
    return f"{sign}{shown}" if sign else f"{currency} {shown}"


def _member_label(field: dict, raw: str) -> str:
    """成员显示名：名单里的那一位；查不到（人已离开名单）就不印一串编号。"""
    state = _STATE.get()
    options = (state.choices.get(str(field.get("key"))) if state is not None else None) or []
    return _picked_name(options, raw)


def _picked_name(options: list[dict], raw: str) -> str:
    """名单里那一位的名字；下拉标签带着编号，展示只要名字。"""
    for option in options:
        if str(option.get("value")) == raw:
            return str(option.get("name") or option.get("label") or "")
    return ""


def display_text(field: dict, raw: Any, choices: dict | None = None) -> str:
    """同一份展示口径的纯文本版：记录清单与详情把它当字念，不带任何标签。

    模块渲染那条路要标签（多选一值一枚 `wh-tag`），记录清单那条路是表格里的一格，
    只能是字。两条路共用这一份规则，页面上才不会出现「同一个字段两种念法」。
    """
    text = "" if raw is None else str(raw)
    if not text:
        return ""
    kind = str(field.get("type") or "text")
    if kind == "bool":
        return "是" if text == "true" else "否"
    if kind == "money":
        return money_text(field, text)
    if kind == "multi_enum":
        return "、".join(part.strip() for part in text.split(",") if part.strip())
    if kind in ("member", "relation"):
        # member 与 relation 都是「库里存 id、名单/目标页给名字」。
        return _picked_name((choices or {}).get(str(field.get("key"))) or [], text)
    return text


def _display_value(field: dict, raw: Any) -> Markup:
    """只读视角下这一格怎么念：金额带符号、开关是／否、多选是标签、成员是名字。"""
    text = "" if raw is None else str(raw)
    if not text:
        return Markup("&mdash;")
    kind = str(field.get("type") or "text")
    if kind == "bool":
        return Markup("是" if text == "true" else "否")
    if kind == "money":
        return Markup(_text(money_text(field, text)))
    if kind == "multi_enum":
        parts = [part.strip() for part in text.split(",") if part.strip()]
        if not parts:
            return Markup("&mdash;")
        return Markup(" ".join(f'<span class="wh-tag">{_text(part)}</span>' for part in parts))
    if kind in ("member", "relation"):
        label = _member_label(field, text)
        return Markup(_text(label) if label else "&mdash;")
    return Markup(_text(display_text(field, text)))


def _input_html(field: dict, value: Any, *, textarea: bool = False,
                labelled: bool = True, row: int | None = None) -> Markup:
    """One escaped widget for one descriptor field, respecting the render mode."""
    state = _state()
    key = str(field.get("key") or "")
    label = _text(field.get("label") or key)
    # A field may be bound by more than one module (and a table repeats its
    # columns per row), so the DOM id carries an occurrence suffix while the
    # form name stays the field key -- web.py reads values by field key.
    occurrence = state.seen_fields.get(key, 0) + 1
    state.seen_fields[key] = occurrence
    fid = f"wh-f-{_text(key)}" if occurrence == 1 else f"wh-f-{_text(key)}-{occurrence}"
    # 表格的每一行都可能是「要存的一条」（2026-11-11 起一次能交多条）：
    # 第 N 行的控件名带 `@N`，服务端靠它把格子按行归组。没有行号时保持原名，
    # 单条记录的老路径、非表格控件都不受影响。
    form_name = f"{_text(key)}@{row}" if row is not None else _text(key)
    # 行内控件给一个稳定的 id：`再加一行`复制出来的行按行号改 id，不靠出现序号猜。
    if row is not None:
        fid = f"wh-f-{_text(key)}-r{row}"
    raw = "" if value is None else str(value)
    # 表格单元格里列头已经是标签，再给每个格子挂一遍 label 就是三行表头；
    # 那时用 aria-label 保可读性，视觉上不重复。
    label_html = f'<label class="wh-field-label" for="{fid}">{label}</label>' if labelled else ""
    aria = "" if labelled else f' aria-label="{label}"'
    if state.mode not in INLINE_MODES:
        shown = _display_value(field, raw)
        static_label = f'<span class="wh-field-label">{label}</span>' if labelled else ""
        return Markup(f'<div class="wh-field wh-field-static">{static_label}'
                      f'<span class="wh-field-value">{shown}</span></div>')
    # preview 的控件是活的（老大 2026-11-10 拍板：预览要能试填，否则启用前没法
    # 拿它做测试）。它仍然不提交、不写库——预览页没有表单动作，顶上还有一条横幅
    # 说明「填写不会保存」，所以填了也不会被谁当真。
    #
    # 浏览器层面的 required 只在 edit 里出现：一个填报页有三块模块、每块各一行，
    # 只填一行的用户会被另外两行空控件的 required 拦死（端到端试用 R2：按钮
    # 点了毫无反应）。必填只留 aria-required 给读屏，真正的校验在服务端
    # （web.py 的 _read_entry_form 只对主记录字段强制）。预览根本不收数据，
    # 标必填只会让人以为「不填完就过不去」。
    required = (' aria-required="true"'
                if state.mode == "edit" and field.get("required") else "")
    inert = ""
    kind = str(field.get("type") or "text")
    if kind == "auto_no":
        # 值由服务端生成：这里只是一个交代，别给人一个能填的框（填了也会被忽略）。
        return Markup(f'<div class="wh-field">{label_html}'
                      f'<p class="wh-hint">提交后自动生成编号</p></div>')
    if kind in ("member", "relation"):
        options = state.choices.get(str(field.get("key"))) or []
        if options:
            inner = ['<option value="">请选择</option>']
            for option in options:
                picked = " selected" if str(option.get("value")) == raw else ""
                inner.append(f'<option value="{_text(option.get("value"))}"{picked}>'
                             f'{_text(option.get("label"))}</option>')
            return Markup(f'<div class="wh-field">{label_html}'
                          f'<select class="wh-input" id="{fid}" name="{form_name}"{aria}{required}{inert}>'
                          f'{"".join(inner)}</select></div>')
        # 名单取不到（预览、脱离请求的渲染）：退回文本框，别画一个只剩「请选择」的空下拉。
    if kind == "multi_enum":
        chosen = {part.strip() for part in raw.split(",") if part.strip()}
        boxes = []
        for option in _as_list(field.get("options")):
            checked = " checked" if str(option) in chosen else ""
            boxes.append(f'<label class="wh-choice"><input type="checkbox" name="{form_name}"'
                         f' value="{_text(option)}"{checked}> <span>{_text(option)}</span></label>')
        # 一个都不勾时浏览器什么都不发，服务端就当「清空」——这正是多选该有的行为。
        return Markup(f'<div class="wh-field">{label_html}'
                      f'<div class="wh-choices">{"".join(boxes)}</div></div>')
    if kind == "bool":
        checked = " checked" if raw == "true" else ""
        # 未勾选时浏览器不发这个键，先摆一个 false 的隐藏项：服务端读到「有 true 才是是」，
        # 于是「改回否」也存得下去，不会因为没发键而保留旧值。
        return Markup(f'<div class="wh-field">{label_html}'
                      f'<label class="wh-choice"><input type="hidden" name="{form_name}" value="false">'
                      f'<input type="checkbox" name="{form_name}" value="true"{checked}>'
                      f' <span>是</span></label></div>')
    if textarea:
        return Markup(f'<div class="wh-field">{label_html}'
                      f'<textarea class="wh-input" id="{fid}" name="{form_name}" rows="2"{aria}{required}{inert}>'
                      f'{_text(raw)}</textarea></div>')
    widget = FIELD_TYPE_TO_INPUT.get(str(field.get("type") or "text"), "text")
    if widget == "select":
        options = _as_list(field.get("options"))
        inner = ['<option value="">请选择</option>']
        for option in options:
            selected = " selected" if str(option) == raw else ""
            inner.append(f'<option value="{_text(option)}"{selected}>{_text(option)}</option>')
        return Markup(f'<div class="wh-field">{label_html}'
                      f'<select class="wh-input" id="{fid}" name="{form_name}"{aria}{required}{inert}>'
                      f'{"".join(inner)}</select></div>')
    attrs = ""
    if widget == "number":
        attrs = ' min="0" step="any"'
        if kind == "percent":
            attrs = ' min="0" max="100" step="any"'
        elif kind == "money":
            attrs = ' min="0" step="0.01"'
    placeholder = _text(field.get("example") or "")
    return Markup(f'<div class="wh-field">{label_html}'
                  f'<input class="wh-input" id="{fid}" name="{form_name}" type="{widget}"'
                  f'{attrs}{aria}{required}{inert} placeholder="{placeholder}" value="{_text(raw)}"></div>')


def input_for(source: Any, *, textarea: bool = False, labelled: bool = True) -> Markup:
    """Widget for a standard source name -- empty when the descriptor has no field.

    `labelled=False` drops the per-widget label (table cells already carry the
    column header, otherwise the table reads as three header rows).
    """
    field = field_of(source)
    if field is None:
        return Markup("")
    return _input_html(field, _value_for(source), textarea=textarea, labelled=labelled)


def input_for_key(field_key: Any, *, textarea: bool = False, labelled: bool = True,
                  prefill: bool = True, row: int | None = None) -> Markup:
    """Widget addressed by the descriptor field key itself (table columns).

    `prefill=False` renders the widget empty even when the page has values. 表格
    模块连着画好几行"填新记录"的空行（`rows` 1–5），它们共用同一份 `values`；
    每行都预填的话，一次提交后重开页面会看到 5 条一模一样的值（演示站实测：
    `#wh-f-title` … `#wh-f-title-5` 都是同一条记录），人以为已经存了 5 条，
    再点一次提交就又多一条。所以只有第 1 行带预填，第 2 行起一律空。
    """
    field = _state().fields_by_key.get(field_key) or field_of(field_key)
    if field is None:
        return Markup("")
    value = _value_for(field.get("key")) if prefill else None
    return _input_html(field, value, textarea=textarea, labelled=labelled, row=row)


def static_for(source: Any) -> Markup:
    """Label + value pair, no widget (used for readonly table cells)."""
    field = field_of(source)
    if field is None:
        return Markup('<span class="wh-field-value">&mdash;</span>')
    raw = _value_for(source)
    shown = _display_value(field, raw)
    return Markup(f'<span class="wh-field-value">{shown}</span>')


# --- aggregates -------------------------------------------------------------

def aggregate_raw(metric_key: Any) -> Any:
    if not metric_key:
        return None
    return _state().aggregates.get(str(metric_key))


def aggregate(metric_key: Any, with_unit: bool = True) -> str:
    """Formatted aggregate value for display modules.

    格式化统一走 metric_format.format_metric，页面与看板不会对同一个数给出两种写法。
    """
    raw = aggregate_raw(metric_key)
    if raw is None or raw == "":
        return EMPTY
    if _real_format_metric is not None and metric_key and with_unit:
        try:
            return str(_real_format_metric(str(metric_key), raw,
                                           metric_meta(metric_key).get("unit", "")))
        except Exception:
            pass
    return format_number(raw, metric_meta(metric_key).get("unit", ""), with_unit=with_unit)


def metric_name(metric_key: Any) -> str:
    return metric_meta(metric_key).get("name") or ("" if not metric_key else str(metric_key))


def metric_unit(metric_key: Any) -> str:
    """Unit label for the small suffix element; empty when the number carries it."""
    unit = metric_meta(metric_key).get("unit", "")
    return "" if unit in ("%", "元") else unit


def sample_data() -> bool:
    """预览用的是样例数，真页面按条目统计——模板据此标一句「示例」。

    两种视图共用同一套模板，只有 mode 不同（见模块 docstring），所以这里读 mode，
    不另开一个开关；否则总有一天两边不一致。
    """
    return _state().mode == "preview"


def status_counts() -> list[dict]:
    """Status distribution from aggregates; tolerates either key shape."""
    aggregates = _state().aggregates
    rows = []
    seen = set()
    for word in status_options():
        standard = str((_state().descriptor.get("status_map") or {}).get(word, ""))
        # 先认部门自己的词：两个词可能映到同一个标准态（等配件 / 等厂商都是 blocked），
        # 只读标准态会把两条各算一遍、加起来比条目总数还多。
        raw = aggregates.get(f"status.{word}")
        if raw is None and standard:
            raw = aggregates.get(f"status.{standard}")
        if raw is None:
            raw = 0
        rows.append({"label": str(word), "standard": standard,
                     "value": float(raw or 0)})
        seen.add(word)
    # Aggregates may key the spread by the department's own words or by the
    # standard status names (a caller can supply both); count each status once.
    state_map = _state().descriptor.get("status_map") or {}
    mapped = {str(standard) for standard in state_map.values() if standard}
    extra = [(k, v) for k, v in aggregates.items()
             if isinstance(k, str) and k.startswith("status.")
             and k.split(".", 1)[1] not in seen and k.split(".", 1)[1] not in mapped]
    for key, value in extra:
        try:
            rows.append({"label": key.split(".", 1)[1], "standard": "", "value": float(value or 0)})
        except (TypeError, ValueError):
            continue
    return rows


def rank_rows(metric_key: Any) -> list[dict]:
    """Ranked rows for rank_list: aggregates keys shaped rank.<metric>.<label>."""
    key = str(metric_key or "")
    if not key:
        return []
    prefix = f"rank.{key}."
    rows = []
    for agg_key, agg_value in _state().aggregates.items():
        if not isinstance(agg_key, str) or not agg_key.startswith(prefix):
            continue
        try:
            rows.append({"label": agg_key[len(prefix):], "value": float(agg_value or 0)})
        except (TypeError, ValueError):
            continue
    rows.sort(key=lambda row: row["value"], reverse=True)
    unit = metric_meta(key).get("unit", "")
    return [dict(row, display=format_number(row["value"], unit)) for row in rows]


#: 嵌入系统的 iframe 最小高度：写得更小就夹到这一档，别把内容区压成一条缝。
EMBED_MIN_HEIGHT = 320
#: iframe 的 sandbox 白名单：能跑脚本/表单、能读自己的同源存储、能弹窗、能下载；
#: 不给 top-navigation（否则它能把整个页面导航走）、modal、pointer-lock。
EMBED_SANDBOX = ("allow-scripts allow-forms allow-same-origin allow-popups "
                 "allow-downloads")
#: 探活的硬超时（秒）。页面渲染时最多等第三方这么久，超时按「打不开」算。
EMBED_PROBE_TIMEOUT = 3.0
#: 探活打不开时画的那一句：不画 iframe、不画骨架，只剩这句话与那颗图标按钮。
EMBED_UNREACHABLE = "这个地址打不开，可以单独打开查看"


def embed_address_problem(raw: Any) -> str:
    """嵌入地址只收 https 完整网址；返回中文原因，空串表示可以嵌。

    `javascript:` / `data:` / 以 `//` 开头的协议相对地址 / `http://` 一律不收——
    前三种是脚本注入，第四种在 https 页面里会被浏览器当混合内容拦掉，作者只会看到
    一片空白。发布期（`descriptor._check_embeds`）与渲染期都走这一份判据。
    """
    if not isinstance(raw, str) or not raw.strip():
        return "嵌入地址要以 https:// 开头"
    url = raw.strip()
    if any(ch.isspace() or ord(ch) < 0x20 for ch in url):
        return "嵌入地址里不能有空格或换行"
    try:
        parts = urlsplit(url)
    except ValueError:
        return "嵌入地址要以 https:// 开头"
    if parts.scheme.lower() != "https" or not parts.netloc or parts.username or parts.password:
        return "嵌入地址要以 https:// 开头"
    return ""


def _origin_of(request: Any) -> tuple[str, str, int] | None:
    """请求自己的 (scheme, host, port)；没有请求上下文时返回 None。"""
    url = getattr(request, "url", None)
    if url is None:
        return None
    raw_scheme = str(getattr(url, "scheme", "") or "").lower()
    host = str(getattr(url, "hostname", "") or "").lower()
    if not raw_scheme or not host:
        return None
    port = getattr(url, "port", None)
    if port is None:
        port = 443 if raw_scheme == "https" else 80
    return raw_scheme, host, int(port)


def _same_origin(url: str, request: Any) -> bool:
    """这份地址是不是本站自己（scheme+host+port 都一致）。

    同源 iframe 加上 `allow-same-origin` + `allow-scripts` 可以爬到外层页面改 DOM、
    读会话——所以本站页面不许这样嵌，宁可让作者改用「单独打开」。
    """
    origin = _origin_of(request)
    if origin is None:
        return False
    parts = urlsplit(url)
    scheme = parts.scheme.lower()
    host = (parts.hostname or "").lower()
    port = parts.port if parts.port is not None else (443 if scheme == "https" else 80)
    return (scheme, host, port) == origin


def embed_targets(descriptor: Any, tab: str = "", request: Any = None) -> list[str]:
    """这一页要探活的嵌入地址（去重，按出现顺序）。

    `probe: false` 的块不探（作者知道那个地址只在浏览器里可用）；地址本身不合规、
    或就是本站自己（渲染期会用别的原因拦住）也不探——探了只是白等一次。渲染层
    不做网络：真正发请求的是 web.py，把结果放进 `_RenderState.embeds`。
    """
    urls: list[str] = []
    seen: set[str] = set()
    stack = list(reversed(visible_modules(descriptor, tab)))
    while stack:
        node = stack.pop()
        if not isinstance(node, dict):
            continue
        if node.get("type") == "embed_frame":
            params = params_of(node)
            if params.get("probe") is False:
                continue
            raw = params.get("url")
            if not isinstance(raw, str) or embed_address_problem(raw):
                continue
            url = raw.strip()
            if not _same_origin(url, request) and url not in seen:
                seen.add(url)
                urls.append(url)
        for child in reversed(children_of(node)):
            stack.append(child)
    return urls


def embed_state(module: Any) -> dict:
    """嵌入块要画什么：地址、页头名字、高度、以及不能嵌的原因。

    三种「不能嵌」：地址不是 https 完整网址、地址就是本站自己、以及服务端探活
    打不开（`web.py` 探好放进 `_RenderState.embeds`）。都不给 iframe，给一句话——
    比画一块空白好，读者至少知道该点那颗图标按钮。height 小于 EMBED_MIN_HEIGHT
    夹到这一档；不写（或写 0）交给 CSS 撑满内容区。
    """
    params = params_of(module)
    raw_url = params.get("url")
    raw_title = params.get("title")
    title = str(raw_title).strip() if isinstance(raw_title, str) else ""
    if not title:
        title = str(_state().descriptor.get("name") or "").strip()
    url = ""
    open_href = ""
    problem = ""
    reason = embed_address_problem(raw_url)
    if reason:
        problem = reason
    else:
        candidate = str(raw_url).strip()
        # 「单独打开」用的是同一份地址：同源被拦时它仍然有用（人自己点开看那页）。
        open_href = candidate
        if _same_origin(candidate, _state().request):
            problem = "本站页面不能这样嵌入，请直接打开"
        else:
            url = candidate
    probed = _state().embeds
    if url and probed is not None and probed.get(url) is False:
        # 探活没打开：别画一块空白等浏览器转圈，直接说打不开，留那颗图标按钮。
        problem = EMBED_UNREACHABLE
        url = ""
    height = 0
    raw_height = params.get("height")
    if isinstance(raw_height, int) and not isinstance(raw_height, bool) and raw_height > 0:
        height = max(EMBED_MIN_HEIGHT, raw_height)
    return {"url": url, "open_href": open_href, "title": title, "height": height,
            "problem": problem, "sandbox": EMBED_SANDBOX}


def steps_items(labels: Any, current: Any) -> list[dict]:
    """Steps bar items: one `{label, state}` per declared step.

    `current` is 1-based; anything that is not a whole number falls back to the
    first step, and a number outside the bar is clamped into it. A wrong value is
    caught at publish time (`descriptor._check_steps`), so this clamp only keeps
    a descriptor that slipped through from failing the whole page.
    """
    if not isinstance(labels, (list, tuple)):
        return []
    labels = [str(label) for label in labels]
    total = len(labels)
    if not total:
        return []
    position = current if isinstance(current, int) and not isinstance(current, bool) else 1
    position = max(1, min(position, total))
    items = []
    for index, label in enumerate(labels, start=1):
        state = "done" if index < position else ("current" if index == position else "todo")
        items.append({"label": label, "state": state})
    return items


def activity_items(limit: Any) -> list[dict]:
    """Recent activity rows when the caller supplies them under aggregates['activity']."""
    raw = _state().aggregates.get("activity")
    if not isinstance(raw, (list, tuple)):
        return []
    try:
        count = int(limit)
    except (TypeError, ValueError):
        count = 10
    rows = []
    for item in list(raw)[: max(0, count)]:
        if isinstance(item, dict):
            rows.append({"when": str(item.get("when") or ""), "what": str(item.get("what") or ""),
                         "who": str(item.get("who") or "")})
        else:
            rows.append({"when": "", "what": str(item), "who": ""})
    return rows


_GAP_TOKENS = ("none", "sm", "md", "lg")


def gap_of(module: Any, default: str = "md") -> str:
    """Gap token from params, clamped to the four sizes the stylesheet knows."""
    value = str(params_of(module).get("gap") or default)
    return value if value in _GAP_TOKENS else default


def children_of(module: Any) -> list:
    """Real child modules of a container (anything malformed is ignored)."""
    if not isinstance(module, dict):
        return []
    return [child for child in _as_list(module.get("children")) if isinstance(child, dict)]


def rendered_children(module: Any) -> list:
    """Real children, already rendered, with the ones that draw nothing dropped.

    A container whose children all draw nothing is itself empty (B1): the caller
    checks this list and skips the wrapper, instead of leaving a titled card with
    an empty body or a grey box that says nothing.
    """
    return [(child, html) for child, html in
            ((child, render_module(child)) for child in children_of(module))
            if str(html).strip()]


def layout_children(module: Any) -> list:
    """``rendered_children`` minus leading/trailing spacers (B1).

    The container already leaves its gap above the first child and below the
    last, so an edge spacer only adds an unexplained empty band. Interior
    spacers stay: there the author is separating two things on purpose.
    """
    pairs = rendered_children(module)
    while pairs and str((pairs[0][0] or {}).get("type") or "") == "spacer":
        pairs = pairs[1:]
    while pairs and str((pairs[-1][0] or {}).get("type") or "") == "spacer":
        pairs = pairs[:-1]
    return pairs


def tab_labels(module: Any) -> list:
    """每个子页的标题：作者写的 `labels`，一个字都不猜。"""
    return [str(item) for item in _as_list(params_of(module).get("labels"))]


def tab_keys(module: Any) -> list:
    """每个子页在地址里的名字：作者给了 `keys` 就用它，没给就是序号（1 起）。

    key 只用来记「现在在哪一页」（`?tab=<key>`）。作者不写，旧描述符一行都不用改，
    地址里就是 `?tab=1`、`?tab=2`。
    """
    labels = tab_labels(module)
    given = [str(item).strip() for item in _as_list(params_of(module).get("keys"))]
    keys: list[str] = []
    for index in range(len(labels)):
        named = given[index] if index < len(given) else ""
        keys.append(named or str(index + 1))
    return keys


def tab_of(request: Any) -> str:
    """整页地址里的 `?tab=`；没有请求（预览、只读视角）就是空串。"""
    query = getattr(request, "query_params", None)
    if query is None:
        return ""
    return str(query.get("tab") or "").strip()


def requested_tab() -> str:
    """当前渲染用的整页请求里的 `?tab=`。"""
    state = _STATE.get()
    return tab_of(state.request if state is not None else None)


def tab_index(module: Any, wanted: str = "") -> int:
    """当前子页的序号（0 起）：`?tab=` 认 key，也认 1 起的序号；写错回第 1 页。"""
    keys = tab_keys(module)
    if not keys:
        return 0
    asked = str(wanted).strip()
    if asked:
        if asked in keys:
            return keys.index(asked)
        if asked.isdigit() and 1 <= int(asked) <= len(keys):
            return int(asked) - 1
    return 0


def tab_panes(module: Any = None) -> list:
    """子页列表：每页一条 {index, key, label, active, html}，只画当前那一页。

    以前一次把每一页都渲出来、靠 CSS 藏起别的页；现在切换是整页 GET，没被切到
    的那几页不该出现在 HTML 里——否则它们的输入框会被当成「这一页画到的字段」，
    只读的子页也会带着录入块。
    """
    if not isinstance(module, dict):
        stack = _TABS_STACK.get()
        module = stack[-1] if stack else None
    if not isinstance(module, dict):
        return []
    labels = tab_labels(module)
    keys = tab_keys(module)
    kids = children_of(module)
    active = tab_index(module, requested_tab())
    panes = []
    for index, label in enumerate(labels):
        child = kids[index] if index < len(kids) else None
        html = render_module(child) if (child is not None and index == active) else ""
        panes.append({"index": index, "key": keys[index], "label": label,
                      "html": html, "active": index == active})
    return panes


def _tab_href(key: str, *, first: bool = False) -> str:
    """切到某一页的整页地址：只带 `?tab=`，不带页码、筛选与详情。

    换子页就该回到那一页的干净开头——带着上一个子页的 `page=2`、`record=<id>`
    过去，人会落在一个不属于这一页的页码或详情上。

    第 1 页是裸地址（`?tab=` 省掉就是第 1 页）：跟记录列表「默认值不写进地址」
    同一条口径，也让「这一页的正常地址」只有一种写法。
    """
    state = _STATE.get()
    request = state.request if state is not None else None
    path = getattr(getattr(request, "url", None), "path", "") or ""
    if not path or not key:
        return ""
    if first:
        return path
    return f"{path}?{urlencode({'tab': key})}"


def tabs_state(module: Any = None) -> dict:
    """切换条的数据：{tabs: [{key, title, href, active}], current}。

    模板里直接调 `tabs_state()` 就是正在画的那一组子页（渲染器记着这一组，所以
    不用把 module 传进来）。没有整页请求时（预览、只读视角）href 是空串，模板
    画成纯文字即可。
    """
    if not isinstance(module, dict):
        stack = _TABS_STACK.get()
        module = stack[-1] if stack else None
    if not isinstance(module, dict) or not children_of(module):
        # 一个子页都没挂：连切换条都不画（B1）——一排点进去什么也没有的按钮，
        # 比什么都没有更让人以为页面坏了。
        return {"tabs": [], "current": ""}
    labels = tab_labels(module)
    keys = tab_keys(module)
    active = tab_index(module, requested_tab())
    tabs = [{"key": keys[index], "title": labels[index],
             "href": _tab_href(keys[index], first=index == 0),
             "active": index == active} for index in range(len(labels))]
    return {"tabs": tabs, "current": keys[active] if active < len(keys) else ""}


def tab_orphan_labels(module: Any) -> list:
    """Labels with no pane behind them: they draw as greyed chips (B1)."""
    labels = [str(item) for item in _as_list(params_of(module).get("labels"))]
    return labels[len(children_of(module)):]


def table_has_values(module: Any) -> bool:
    """True when at least one declared table cell has a value.

    Read-only tables use this to tell "this page records nothing yet" apart
    from "this table has no columns at all" (a definition error, which the
    reader must not be shown at all): a grid of dashes reads as breakage.
    """
    for column in _as_columns(params_of(module).get("columns")):
        key = str(column.get("key") or "")
        if not key:
            continue
        raw = _value_for(key)
        if raw is not None and str(raw).strip():
            return True
    return False


def bucket(value: Any, total: Any) -> str:
    """Quantised share for CSS bars: p10..p100 (no inline styles anywhere)."""
    try:
        part, whole = float(value or 0), float(total or 0)
    except (TypeError, ValueError):
        return "p0"
    if whole <= 0 or part <= 0:
        return "p0"
    # Half-up on purpose: Python's round() is banker's rounding, so 65% would
    # quantise to 60 and a bar would sit visibly short of its number.
    step = int(min(1.0, part / whole) * 10 + 0.5) * 10
    return f"p{max(0, min(100, step))}"


def lookup_result() -> Markup:
    """What a lookup box's result area holds right now.

    On a full page opened with ``?lookup=<单号>`` the answer is already known and
    web.py hands it in; otherwise the box shows its own prompt. The markup is built
    by web.py (the only place that may read entries) and passed through as text, so
    the two paths cannot disagree about what a query produces.
    """
    state = _STATE.get()
    prefill = state.lookup if state is not None else ""
    if prefill:
        return Markup(prefill)
    return Markup('<p class="wh-empty">输入单号后在这里看结果。</p>')


# --- 只读列表与详情 ---------------------------------------------------------
#
# 数据是 web.py 按整页口径查好、按本页字段拍平的：渲染层不认识数据库，只负责把
# 已经算好的行画出来，分页与筛选的链接也由 web.py 那边定好的参数拼回来。三条都
# 走 jinja globals（与 static_for 一路），不进模板上下文——契约 §6 那五个键是
# 固定的，模板需要什么就从这里拿，免得每次加一屏就往上下文里塞一个键。

#: 页面上显示时间用的时区：库里存 UTC，给中国人看的一律换成北京时间。
DISPLAY_TZ = ZoneInfo("Asia/Shanghai")


def display_time(value: Any, fmt: str = "%m-%d %H:%M") -> str:
    """把一个时间排成人看的样子；已经是排好的文字就原样给出。

    表格与列表里的「上报时间」要的是这一行，而不是让模板自己去碰时区：模块层
    没有过滤器也没有逻辑，给它 datetime 等于把排版的活推给模板作者。web.py 的
    ``dt`` 过滤器也走这一份，同一屏上的两个时间不会用一种写法、一种时区。
    """
    if value is None:
        return "—"
    if isinstance(value, str):
        return value
    if isinstance(value, datetime):
        stamped = value if value.tzinfo is not None else value.replace(tzinfo=timezone.utc)
        return stamped.astimezone(DISPLAY_TZ).strftime(fmt)
    return str(value)


def sub_list_state(module: dict | None = None) -> dict | None:
    """Return the fixed sub-list shape for input and readonly rendering."""
    state = _STATE.get()
    if state is None:
        return None
    node = module if isinstance(module, dict) and module.get("type") == "sub_list" else None
    if node is None:
        for candidate in _iter_render_modules(state.descriptor.get("modules") or []):
            if candidate.get("type") == "sub_list":
                node = candidate
                break
    if node is None:
        return None
    params = params_of(node)
    fields = [dict(field) for field in (params.get("fields") or []) if isinstance(field, dict)]
    max_rows = int(params.get("max_rows") or 20)
    columns = params.get("columns")
    if columns is None:
        columns = max(2, min(6, len(fields)))
    raw = state.values.get(str(params.get("store_key") or ""))
    if isinstance(raw, str):
        try:
            raw = json.loads(raw)
        except (TypeError, ValueError):
            raw = []
    rows = [dict(row) for row in raw if isinstance(row, dict)] if isinstance(raw, list) else []
    if state.mode in INLINE_MODES and not rows:
        rows = [{}]
    return {"store_key": str(params.get("store_key") or ""), "fields": fields,
            "rows": rows[:max_rows], "max_rows": max_rows, "columns": columns}


def _iter_render_modules(nodes):
    for node in nodes if isinstance(nodes, list) else []:
        if not isinstance(node, dict):
            continue
        yield node
        yield from _iter_render_modules(node.get("children"))


def page_records() -> dict | None:
    """这一页的记录数据；没有记录列表/详情的页面是 None。"""
    state = _STATE.get()
    return state.records if state is not None else None


def board_state() -> dict | None:
    """看板数据：列与卡片；这一页没有看板模块时是 None。

    数据由 web.py 按整页口径查好（与记录列表同一处取数、同一条行级策略），这里只补
    一样模板造不出来的东西——每张卡片点开详情的那条整页地址：它要带上当前的
    `?tab=`，`record_href()` 才知道怎么拼。预览/只读视角没有整页请求，地址是空串，
    模板画成纯文字即可。
    """
    state = _STATE.get()
    if state is None:
        return None
    records = state.records
    board = (records or {}).get("board") if isinstance(records, dict) else None
    if not board:
        # 没有整页记录数据（预览、只读视角、还没上线过的页面）：列照样画出来，只是都
        # 是空列——预览要看的是「这一页长什么样」，画一块空白让人以为看板块没配。
        columns = _board_columns(state)
        if not columns:
            return None
        return {"columns": columns, "fields": [], "shown": 0, "total": 0,
                "limit": 0, "truncated": False}
    columns = []
    for column in board.get("columns") or []:
        cards = []
        for card in column.get("cards") or []:
            item = dict(card)
            item["href"] = record_href(card.get("entry_id"))
            cards.append(item)
        columns.append({**column, "cards": cards})
    return {**board, "columns": columns}


def notice_state(module: dict | None = None) -> dict | None:
    """条件提醒的数据：条件满足才返回 `{count, text, items}`，否则 None（整块不画）。

    数据由 web.py 按整页口径算好（与记录列表同一处取数、同一个当前子页、同一套
    行级策略），这里只补两样模板造不出来的东西：每条提醒指向的整页地址（`?record=`
    要带上当前 `?tab=`），以及「这一页有几条」这件事本身。

    没有整页记录数据时（编辑、预览、只读视角），条件算不出来——这时画一条形状、
    条数写「若干」，让作者看得见这块在哪、文字长什么样；真实页面上条数为 0 时整块
    不画，那才是它的正常状态。
    """
    state = _STATE.get()
    if state is None:
        return None
    records = state.records
    if isinstance(records, dict) and "notices" in records:
        # 有整页记录数据：条数为 0 就是条件不满足，整块不画——这是它的正常状态。
        notices = records.get("notices") or []
        notice = _pick_notice(notices, module) if notices else None
        if notice is None:
            return None
        items = []
        for item in notice.get("items") or []:
            copy = dict(item)
            copy["href"] = record_href(item.get("entry_id"))
            items.append(copy)
        return {**notice, "items": items}
    node = _notice_node(state.descriptor.get("modules") or [], module)
    if node is None:
        return None
    text = str(params_of(node).get("text") or "")
    if "{count}" not in text:
        return None
    return {"count": None, "text": text.replace("{count}", "若干"), "items": []}


def _notice_node(modules, module: dict | None) -> dict | None:
    """这一块对应的节点：给了 module 就按它的 key 找，没给就取第一个条件提醒。"""
    if isinstance(module, dict) and module.get("type") == "notice_rule":
        return module
    wanted = module.get("key") if isinstance(module, dict) else None
    pending = list(modules) if isinstance(modules, list) else []
    while pending:
        node = pending.pop(0)
        if not isinstance(node, dict):
            continue
        if node.get("type") == "notice_rule" and (wanted is None or node.get("key") == wanted):
            return node
        children = node.get("children")
        if isinstance(children, list):
            pending.extend(children)
    return None


def _pick_notice(notices: list[dict], module: dict | None) -> dict | None:
    """同一页有几块提醒时按 key 取自己那一块；只有一块时不用给 module。"""
    wanted = module.get("key") if isinstance(module, dict) else None
    if wanted is None:
        return notices[0]
    for notice in notices:
        if notice.get("key") == wanted:
            return notice
    return None


def _first_board_node(modules) -> dict | None:
    """模块树里第一个看板块（容器里装着也算：作者把它放进 card 也能预览出来）。"""
    if not isinstance(modules, list):
        return None
    for module in modules:
        if not isinstance(module, dict):
            continue
        if module.get("type") == "board":
            return module
        found = _first_board_node(module.get("children"))
        if found is not None:
            return found
    return None


def _board_columns(state: "_RenderState") -> list[dict]:
    """看板的列（不带卡片）：从这一页的字段声明与状态词算出来，供预览与空页用。

    与 web.py `_board_context` 同一套列口径（状态按字段 `options` 的顺序、枚举按
    `options`），只是这里没有库可查——所以只出声明过的列，不补「其他 / 未填写」
    两个桶（那是记录来了才有的东西）。
    """
    node = _first_board_node(state.descriptor.get("modules") or [])
    if node is None:
        return []
    params = params_of(node)
    field = state.fields_by_key.get(str(params.get("group_by") or ""))
    if field is None:
        return []
    if str(field.get("map_to") or "") == "status":
        words = [str(option) for option in (field.get("options") or [])
                 if str(option).strip()]
        mapped = [str(word) for word in (state.descriptor.get("status_map") or {})]
        ordered = words + [word for word in mapped if word not in words]
    else:
        ordered = [str(option) for option in (field.get("options") or [])
                   if str(option).strip()]
    return [{"key": word, "label": word, "count": 0, "cards": []} for word in ordered]


def _records_href(**extra: Any) -> str:
    """按当前筛选（页码、排序、只看本人）拼一条整页地址。"""
    state = _STATE.get()
    records = state.records if state is not None else None
    request = state.request if state is not None else None
    path = getattr(getattr(request, "url", None), "path", "") or ""
    if not records or not path:
        # 预览、只读视角没有整页请求：不给链接，模板画成纯文字即可。
        return ""
    query: dict[str, str] = {}
    # 子页跟着走：记录列表放在多页容器的第二个子页里时，翻页/点详情/切「只看我
    # 提交的」都不能退回第 1 页（其余无关参数照旧不带）。
    tab = tab_of(request)
    if tab:
        query["tab"] = tab
    # 跟这一页声明的默认排序比：省掉 sort 时回到作者写的那个，只有不一样才写进地址。
    declared_sort = str(records.get("sort_default") or "reported_at_desc")
    sort = records.get("sort") or declared_sort
    if sort != declared_sort:
        query["sort"] = str(sort)
    # 「只看本人」：跟这一页声明的默认值比，只有不一样才写进地址——参数省掉时
    # 回到作者声明的口径，所以「看全部」在默认只看本人的页面上必须写成 0。
    declared = bool(records.get("show_mine_default"))
    mine = bool(records.get("show_mine"))
    named_mine = extra.pop("show_mine", None)
    if named_mine is not None:
        mine = bool(named_mine)
    if mine != declared:
        query["show_mine"] = "1" if mine else "0"
    # 搜索词与筛选跟着走：筛着「已取」翻页、点详情时不能把条件丢掉，
    # 否则翻过去看到的是一整批，读的人会以为筛选没生效。
    text = str(records.get("q") or "")
    if text:
        query["q"] = text
    for name, value in (records.get("filters") or {}).items():
        query[f"f_{name}"] = str(value)
    # 页码：调用方点名就跟它走（翻到第 1 页要把 page 去掉），没点名就留在当前页。
    wanted = extra.pop("page", None)
    page = int(records.get("page") or 1) if wanted is None else int(wanted)
    if page != 1:
        query["page"] = str(page)
    query.update({key: str(value) for key, value in extra.items()})
    return f"{path}?{urlencode(query)}" if query else path


def record_href(entry_id: Any) -> str:
    """点一行看详情：带着当前页码与筛选打开同一条记录（整页，不靠脚本）。"""
    if entry_id is None or str(entry_id) == "":
        return ""
    return _records_href(record=str(entry_id))


def records_page_href(page: Any) -> str:
    """翻页：页码换掉，排序与「只看本人」照旧。"""
    try:
        number = int(page)
    except (TypeError, ValueError):
        return ""
    if number < 1:
        return ""
    return _records_href(page=number)


def records_mine_href() -> str:
    """「只看我提交的」开关：同一页把 show_mine 取反，页码回到第 1 页。

    开关本身是普通链接（没有脚本也能点），所以取反要在服务端算好；查谁提交的
    仍归 web.py，这里只翻参数。
    """
    state = _STATE.get()
    records = state.records if state is not None else None
    if not records:
        return ""
    return _records_href(show_mine=not records.get("show_mine"), page=1)


def records_form_action() -> str:
    """搜索框与筛选条提交到哪：当前 path + ``?tab=``（没有 tab 就裸 path）。

    表单只带自己的参数（``q``、``f_<字段>``）——页码回到第 1 页由服务端算；tab 必须
    跟着走，否则在第 2 个子页上搜一下会退回第 1 页。
    """
    state = _STATE.get()
    request = state.request if state is not None else None
    path = getattr(getattr(request, "url", None), "path", "") or ""
    if not path:
        return ""
    tab = tab_of(request)
    return f"{path}?{urlencode({'tab': tab})}" if tab else path


def record_action_href(entry_id: Any) -> str:
    """行上动作按钮提交到哪：transition 地址 + ``next=`` 当前整页地址（含筛选与页码）。

    前缀由 web.py 算好（``records["action_base"]``），这里只补「我原来在哪」：
    动作做完成功失败都回原地，不会把 tab、页码、筛选丢掉。
    """
    state = _STATE.get()
    records = state.records if state is not None else None
    request = state.request if state is not None else None
    url = getattr(request, "url", None)
    if not records or url is None or entry_id is None or str(entry_id) == "":
        return ""
    base = str(records.get("action_base") or "")
    if not base:
        return ""
    here = url.path + (f"?{url.query}" if url.query else "")
    return f"{base}/entries/{entry_id}/transition?{urlencode({'next': here})}"


def private_note(module: Any, spec: Any = None) -> Markup:
    """Inline honesty note in the department view for never-aggregated modules."""
    if _state().mode != "edit":
        return Markup("")
    spec = spec or resolve_spec(module.get("type") if isinstance(module, dict) else None)
    # 查件框不参与汇总是因为它不是数据来源，不是因为它只给本部门看：那句话挂在
    # 它下面会把「查询工具」读成「一份不进汇总的数据」。2026-11-01 拍板跳过。
    if str(getattr(spec, "key", "")) == "lookup_box":
        return Markup("")
    if _aggregatable(module if isinstance(module, dict) else {}, spec) is False:
        return Markup('<p class="wh-meta">本部门可见，不参与公司汇总</p>')
    return Markup("")


def status_tone(words: Any) -> str:
    """Tone class for a status word (blocked / done / progress / planned / plain)."""
    descriptor = _state().descriptor
    standard = (descriptor.get("status_map") or {}).get(str(words), "")
    return {"blocked": "blocked", "done": "done", "in_progress": "progress",
            "planned": "planned"}.get(str(standard), "plain")


# ---------------------------------------------------------------------------
# The environment
# ---------------------------------------------------------------------------

_ENV = Environment(
    loader=FileSystemLoader(str(MODULE_TEMPLATE_DIR)),
    autoescape=True,  # the safety floor: every {{ }} in every template is escaped
    undefined=StrictUndefined,
    trim_blocks=True,
    lstrip_blocks=True,
    keep_trailing_newline=False,
)

_ENV.filters["dt"] = display_time

_ENV.globals.update({
    "params_of": params_of,
    "field_of": field_of,
    "value_of": value_of,
    "text_of": text_of,
    "safe_url": safe_url,
    "safe_image_url": safe_image_url,
    "image_src": image_src,
    "image_state": image_state,
    "input_for": input_for,
    "input_for_key": input_for_key,
    "static_for": static_for,
    "status_options": status_options,
    "status_word": status_word,
    "status_badge": status_badge,
    "steps_items": steps_items,
    "embed_state": embed_state,
    "progress_percent": progress_percent,
    "progress_text": progress_text,
    "tabs_uid": tabs_uid,
    "uid_for": uid_for,
    "lookup_result": lookup_result,
    "requested_tab": requested_tab,
    "external_result": lambda module: (_state().records or {}).get("external", {}).get(
        module.get("key"), {"state": "preview", "query": ""}),
    "display_time": display_time,
    "page_records": page_records,
    "sub_list_state": sub_list_state,
    "board_state": board_state,
    "notice_state": notice_state,
    "record_href": record_href,
    "records_page_href": records_page_href,
    "records_mine_href": records_mine_href,
    "records_form_action": records_form_action,
    "record_action_href": record_action_href,
    "inline_widgets": inline_widgets,
    "aggregate": aggregate,
    "aggregate_raw": aggregate_raw,
    "metric_name": metric_name,
    "metric_unit": metric_unit,
    "status_counts": status_counts,
    "sample_data": sample_data,
    "rank_rows": rank_rows,
    "activity_items": activity_items,
    "as_int": _as_int,
    "as_list": _as_list,
    "as_columns": _as_columns,
    "table_has_values": table_has_values,
    "gap_of": gap_of,
    "children_of": children_of,
    "rendered_children": rendered_children,
    "layout_children": layout_children,
    "tab_panes": tab_panes,
    "tabs_state": tabs_state,
    "tab_orphan_labels": tab_orphan_labels,
    "bucket": bucket,
    "private_note": private_note,
    "status_tone": status_tone,
    "format_number": format_number,
})


def template_name(key: str) -> str:
    return f"{key}.html"


def has_template(key: str) -> bool:
    try:
        _ENV.get_template(template_name(key))
    except TemplateError:
        return False
    return True


def render_module(module: Any) -> Markup:
    """Render one module node (recursion entry point used by container templates)."""
    state = _state()
    if not isinstance(module, dict):
        raise RenderError("modules: 每个模块必须是对象")
    key = str(module.get("type") or "")
    spec = resolve_spec(key)
    if spec is None:
        raise RenderError(f"MODULE_NOT_WHITELISTED modules[{key or '?'}]: 未注册的模块类型")
    if not has_template(key):
        raise RenderError(f"MODULE_NOT_WHITELISTED modules[{key}]: 缺少模板 {template_name(key)}")

    depth = _DEPTH.get() + 1
    if depth > MAX_RENDER_DEPTH:
        raise RenderError(f"LAYOUT_TOO_DEEP modules[{key}]: 嵌套超过 {MAX_RENDER_DEPTH} 层")
    if any(id(node) == id(module) for node in _STACK.get()):
        raise RenderError(f"LAYOUT_TOO_DEEP modules[{key}]: 模块树存在循环引用")

    if state.mode == "readonly" and _hidden_in_readonly(module, spec):
        return Markup("")

    token_depth = _DEPTH.set(depth)
    token_stack = _STACK.set(_STACK.get() + (module,))
    token_tabs = _TABS_STACK.set(_TABS_STACK.get() + (module,)) if key == "tabs" else None
    try:
        template = _ENV.get_template(template_name(key))
        # 上下文就是契约 §6 那五个键，别往里加：模板要什么数据走 helper（jinja
        # global），这样模板契约不会被某一次改动悄悄撑大。
        return Markup(template.render(module=module, spec=spec, values=state.values,
                                      aggregates=state.aggregates, mode=state.mode))
    except TemplateError as exc:  # a template bug must not 500 the page silently
        raise RenderError(f"RENDER_FAILED modules[{key}]: {exc}") from exc
    finally:
        _DEPTH.reset(token_depth)
        _STACK.reset(token_stack)
        if token_tabs is not None:
            _TABS_STACK.reset(token_tabs)


def _aggregatable(module: dict, spec: Any) -> Any:
    flag = module.get("aggregatable")
    if isinstance(flag, bool):
        return flag
    return getattr(spec, "aggregatable", None)


def _hidden_in_readonly(module: dict, spec: Any = None) -> bool:
    """Readonly drops containers left empty; evidence keeps showing as text.

    证据区（evidence_gallery）虽然不进公司汇总，只读视角照旧给看：看别人部门
    的页面时也得能点开那份凭证，只是不能改。它没有数字可汇总，藏掉只会让人
    以为这页没有凭证（老大 2026-11-10 定）。
    """
    spec = spec or resolve_spec(module.get("type"))
    # 证据区与图片块都不进汇总，但只读视角照旧要看得见：看别人部门那一页时，
    # 一张图、一份凭证正是「这一页到底做了什么」的证据，藏掉只会让人以为这页没图。
    if str(module.get("type")) in ("evidence_gallery", "image_block"):
        return False
    if spec is not None and getattr(spec, "layer", "") == "container":
        children = [c for c in _as_list(module.get("children")) if isinstance(c, dict)]
        if not children:
            return False
        return all(_hidden_in_readonly(child) for child in children)
    return _aggregatable(module, spec) is False


_ENV.globals["render_module"] = render_module


# ---------------------------------------------------------------------------
# Entry points
# ---------------------------------------------------------------------------

def _structural_problems(descriptor: Any) -> list[str]:
    """Only the checks the painter itself needs; semantics belong to descriptor.py."""
    problems: list[str] = []
    if not isinstance(descriptor, dict):
        return ["descriptor: 必须是 JSON 对象"]
    for key in ("interface_id", "name", "org_unit_code", "modules"):
        if not descriptor.get(key) and key != "modules":
            problems.append(f"{key}: 必填项缺失")
    if "modules" not in descriptor:
        problems.append("modules: 必填项缺失")
        return problems
    modules = descriptor.get("modules")
    if not isinstance(modules, list) or not modules:
        problems.append("modules: 至少要有一个模块")
        return problems
    for index, module in enumerate(modules):
        if not isinstance(module, dict):
            problems.append(f"modules[{index}]: 必须是对象")
            continue
        key = module.get("type")
        if not key:
            problems.append(f"modules[{index}]: type 必填")
            continue
        if resolve_spec(str(key)) is None:
            problems.append(f"MODULE_NOT_WHITELISTED modules[{index}]: 未注册的模块类型 {key!r}")
            continue
        if not has_template(str(key)):
            problems.append(f"modules[{index}]: 模块 {key!r} 没有模板")
        _walk_modules(module, f"modules[{index}]", 1, problems)
    return problems


def _walk_modules(module: dict, path: str, depth: int, problems: list[str]) -> None:
    spec = resolve_spec(module.get("type"))
    can_nest = bool(getattr(spec, "can_nest", False))
    children = module.get("children")
    if children in (None, []):
        return
    if not can_nest:
        problems.append(
            f"MODULE_CANNOT_NEST {path}.children: 模块 {module.get('type')!r} 不是容器，不能有子模块")
        return
    if not isinstance(children, list):
        problems.append(f"MODULE_TREE_INVALID {path}.children: 必须是数组")
        return
    if depth + 1 > MAX_RENDER_DEPTH:
        problems.append(f"LAYOUT_TOO_DEEP {path}.children: 嵌套超过 {MAX_RENDER_DEPTH} 层")
        return
    for index, child in enumerate(children):
        child_path = f"{path}.children[{index}]"
        if not isinstance(child, dict):
            problems.append(f"{child_path}: 必须是对象")
            continue
        if resolve_spec(child.get("type")) is None:
            problems.append(f"MODULE_NOT_WHITELISTED {child_path}: 未注册的模块类型 {child.get('type')!r}")
            continue
        _walk_modules(child, child_path, depth + 1, problems)


def _descriptor_fields(descriptor: dict) -> tuple[dict, dict]:
    fields: dict[str, dict] = {}
    key_by_standard: dict[str, str] = {}
    for field in descriptor.get("fields") or []:
        if not isinstance(field, dict) or not field.get("key"):
            continue
        key = str(field["key"])
        fields[key] = field
        map_to = field.get("map_to")
        if isinstance(map_to, str) and map_to and map_to != "display_only":
            key_by_standard.setdefault(map_to, key)
    return fields, key_by_standard


def _sorted_modules(descriptor: dict) -> list[dict]:
    modules = [m for m in (descriptor.get("modules") or []) if isinstance(m, dict)]
    return sorted(modules, key=lambda m: (m.get("order", 0) or 0))


def entry_modules(descriptor: dict) -> list[dict]:
    """本页所有「要人填一条」的模块：录入层且有产物的那些，容器里的也算。

    `image_block` 是录入层但产物为空——它贴的是某条记录上的图，自己不产出一条
    记录，所以不算；只有查看块（记录列表/详情、指标卡、说明块……）的页面一个都
    不算。填报入口画不画、补位字段给不给输入框，都看这个答案：一页没有录入块时
    画一张表单，人点「提交」只会被必填拦回来，页面上根本没有那个输入框。
    """
    found: list[dict] = []

    def walk(nodes: Any) -> None:
        if not isinstance(nodes, list):
            return
        for node in nodes:
            if not isinstance(node, dict):
                continue
            spec = resolve_spec(node.get("type"))
            if spec is not None and spec.layer == "input" and spec.produces:
                found.append(node)
            walk(node.get("children"))

    walk(nodes_of(descriptor))
    return found


def nodes_of(descriptor: Any) -> list:
    """顶层模块列表（传列表进来就原样当列表）。"""
    if isinstance(descriptor, dict):
        return _as_list(descriptor.get("modules"))
    return _as_list(descriptor)


def listed_record_modules(descriptor: Any, tab: str = "") -> list[dict]:
    """当前子页里画**记录清单**的模块。

    只认 `record_list`：`record_detail` 单独放一页时，那条详情要有人点进来才看得
    到，入口就是外壳那份「最近汇报记录」；把它也算进来会让这一页连入口都没有。
    两个都在一页时 `record_list` 已经触发收起，行为不变。
    """
    found: list[dict] = []

    def walk(nodes: Any) -> None:
        if not isinstance(nodes, list):
            return
        for node in nodes:
            if not isinstance(node, dict):
                continue
            if node.get("type") == "record_list":
                found.append(node)
            walk(node.get("children"))

    walk(visible_modules(descriptor, tab))
    return found


def has_record_modules(descriptor: Any, tab: str = "") -> bool:
    """这一页自己画了记录清单吗：画了就别让外壳再列一遍（同一屏两套动作按钮）。"""
    return bool(listed_record_modules(descriptor, tab))


def visible_modules(descriptor: Any, wanted: str = "") -> list:
    """当前子页那一棵子树：顶层第一个 `tabs` 的第 N 个 child；没有 tabs 就是整页。

    「当前」由整页地址的 `?tab=` 决定，跟渲染用的是同一个判据；写错或没写就是
    第 1 页。外壳要画的录入表单、补位输入框都按这棵子树算——否则作者把「清单」
    和「登记」分到两个子页，切到清单时页面顶上还挂着一张表单。
    """
    modules = nodes_of(descriptor)
    for node in modules:
        if not isinstance(node, dict) or node.get("type") != "tabs":
            continue
        kids = children_of(node)
        index = tab_index(node, wanted if wanted else requested_tab())
        return [kids[index]] if index < len(kids) else []
    return modules


def has_entry_modules(descriptor: Any, tab: str = "") -> bool:
    """当前子页有没有录入型模块；没有就是「只用来查看」。

    只算当前子页那一棵子树：整页都算的话，切到清单子页时外壳还画着录入表单。
    """
    return bool(entry_modules(visible_modules(descriptor, tab)))


def bare_page(descriptor: Any, tab: str = "") -> bool:
    """这一页（当前子页）只摆了一块嵌入系统：内容区整块让给对方，外壳不再垫白卡。

    判据只写在这一处，模板不要自己去数模块：当前子页正好一块模块、且是
    `embed_frame`，同时没有录入型模块。多摆一块（说明、清单、表格）就还是普通
    页面——那时白卡的边与内距正是把两块分开的东西。
    """
    shown = visible_modules(descriptor, tab)
    if len(shown) != 1:
        return False
    only = shown[0]
    if not isinstance(only, dict) or only.get("type") != "embed_frame":
        return False
    return not entry_modules(shown)


#: 嵌入页可声明的那几档底色：白 / 浅灰 / 深色。外壳（顶栏）与内容区同一个色。
PAGE_TINTS = ("light", "subtle", "dark")
#: 三档关键字解析成的实际色值（外壳与模块层都用同一份令牌值，不另起颜色）：
#: light＝白、subtle＝模块层的浅灰 `--oams-fill`、dark＝深色 `--oams-ink`。
PAGE_TINT_COLORS = {"light": "#ffffff", "subtle": "#f5f5f5", "dark": "#0a0a0a"}
#: 浅底上写深字、深底上写白字：按背景亮度挑，界面直接用，不让前端再算一遍。
PAGE_TINT_INK = "#0a0a0a"
PAGE_TINT_INK_ON_DARK = "#ffffff"
PAGE_TINT_DEFAULT = PAGE_TINT_COLORS["light"]
_HEX_TINT = re.compile(r"^#[0-9A-Fa-f]{6}$")


def tint_color(raw: Any) -> str:
    """作者写的 tint → 一个 CSS 颜色；认不出就回空串（调用方落回缺省）。

    只认三档关键字与 `#rrggbb`：这是要写进 CSS 的值，不接 `rgb()`、`var()`、三位/
    八位十六进制——校验期（`descriptor._check_embeds`）用同一份判据报中文错。
    """
    if not isinstance(raw, str):
        return ""
    text = raw.strip()
    if text in PAGE_TINT_COLORS:
        return PAGE_TINT_COLORS[text]
    if _HEX_TINT.match(text):
        return text.lower()
    return ""


def tint_ink(color: str) -> str:
    """这个底色上该写什么颜色的字：按相对亮度挑深字或白字。"""
    text = (color or "").lstrip("#")
    if len(text) != 6:
        return PAGE_TINT_INK
    try:
        red, green, blue = (int(text[index:index + 2], 16) / 255.0 for index in (0, 2, 4))
    except ValueError:
        return PAGE_TINT_INK
    def channel(value: float) -> float:
        return value / 12.92 if value <= 0.03928 else ((value + 0.055) / 1.055) ** 2.4
    luminance = 0.2126 * channel(red) + 0.7152 * channel(green) + 0.0722 * channel(blue)
    return PAGE_TINT_INK if luminance > 0.5 else PAGE_TINT_INK_ON_DARK


def _page_tint_raw(descriptor: Any, tab: str) -> str:
    if not bare_page(descriptor, tab):
        return ""
    for node in visible_modules(descriptor, tab):
        if not isinstance(node, dict) or node.get("type") != "embed_frame":
            continue
        raw = params_of(node).get("tint")
        return tint_color(raw)
    return ""


def page_tint(descriptor: Any, tab: str = "") -> str:
    """这一页的底色（实际色值），非铺满页永远是白。

    跨域读不到对方系统的颜色，只能由作者在嵌入块里写 `tint`；而且只在「这一页就是
    一块嵌入系统」时生效——别的页面外壳不该跟着某个块变色。写错了在发布期就报
    （`descriptor._check_embeds`），这里再把非法值落回缺省，别让旧数据把整页染错。
    """
    return _page_tint_raw(descriptor, tab) or PAGE_TINT_DEFAULT


def page_tint_ink(descriptor: Any, tab: str = "") -> str:
    """与 `page_tint` 配套的字色：浅底给深字、深底给白字。"""
    return tint_ink(page_tint(descriptor, tab))


def _unshown_fields_block(state: "_RenderState", mode: str) -> str:
    """页面上没有任何模块画到的字段，按当前视角补一处。

    模块只画自己 ``source_fields`` / ``columns`` 点到的字段。于是「descriptor 声明了工单号、
    值也存下来了（没有标准列的字段一律落在 ``extra[字段key]``），但整页一次都不出现」——
    2026-11-02 IT 报修页实测 0 次，只有查件框能从 extra 查回来。这里不猜字段用途，只按
    descriptor 里人写的 ``label`` 补。

    **填报态补成输入框**：作者声明了 6 个字段、录入块只画 3 列，另外 3 个字段页面上一个输入框
    都没有，人看不出「这里该填个日期」，只能靠脚本 POST（2026-11-19 验收撞出）。所以填报态把
    没被任何模块画到的字段补成能填的控件，作者不必把每个字段都塞进 columns 也能填全；空值也
    照样画，否则人仍然看不出该填什么。

    补输入框的前提是**本页真有录入型模块**：只有查看块（记录列表/详情）的页面不画输入框——
    它本来就不收数据，补几个框出来只会让人以为这页能填。

    查看态与只读态保持原来的口径：只补**有值**的那些，空值不占位。
    ``preview`` 视角不加：审核看的是这页的定义，不是某一版的真实数据。
    """
    if mode == "preview":
        return ""
    if mode == "edit" and state.has_entry_modules:
        widgets = [str(_input_html(field, state.values.get(key)))
                   for key, field in state.fields_by_key.items()
                   if key not in state.seen_fields]
        if not widgets:
            return ""
        return ('<section class="wh-m wh-input wh-unshown-fields">'
                '<div class="wh-card-body">%s</div></section>' % "".join(widgets))
    rows: list[str] = []
    for key, field in state.fields_by_key.items():
        if key in state.seen_fields:
            continue
        value = state.values.get(key)
        if value is None or not str(value).strip():
            continue
        # 状态这一格存的是标准态（planned）；部门自己的词若留着会先被取到，
        # 取不到就用标准态的显示名，绝不把 planned 原样印到页面上。
        if field.get("map_to") == "status" and isinstance(value, str):
            value = STATUS_TEXT.get(value, value)
        rows.append(
            '<div class="wh-lookup-line"><dt>%s</dt><dd>%s</dd></div>'
            % (_text(field.get("label") or key), _display_value(field, value)))
    if not rows:
        return ""
    return ('<section class="wh-m wh-display"><dl class="wh-lookup-fields">%s</dl></section>'
            % "".join(rows))


# 页面标题旁那枚「别人开给你的页」标记。几何照抄 Lucide `share-2`（24 网格、描边 2、
# 圆头圆角），不手画；颜色走模块层的 --oams-muted。整句说明放在 title / aria-label
# 里：界面上只占一枚 16 见方的小图标，鼠标停上去才出这句话，正文不再占一整行。
_SHARED_ICON = (
    '<svg class="wh-icon wh-icon-shared" viewBox="0 0 24 24" fill="none" stroke="currentColor"'
    ' stroke-width="2" stroke-linecap="round" stroke-linejoin="round" role="img"'
    ' aria-label="{note}"><title>{note}</title>'
    '<circle cx="18" cy="5" r="3"/><circle cx="6" cy="12" r="3"/>'
    '<circle cx="18" cy="19" r="3"/>'
    '<line x1="8.59" x2="15.42" y1="13.51" y2="17.49"/>'
    '<line x1="15.41" x2="8.59" y1="6.51" y2="10.49"/></svg>'
)


def _render(descriptor: dict, values: dict | None, aggregates: dict | None,
            mode: str, lookup: str = "", include_unbound: bool = False,
            title_note: str = "", records: dict | None = None,
            request: object | None = None,
            choices: dict | None = None,
            embeds: dict | None = None) -> str:
    if mode not in MODES:
        raise RenderError(f"mode: 未知视角 {mode!r}")
    if not nodes_of(descriptor.get("modules") or []):
        return ""
    problems = _structural_problems(descriptor)
    if problems:
        raise RenderError("; ".join(problems))
    fields, key_by_standard = _descriptor_fields(descriptor)
    status_words = tuple((descriptor.get("status_map") or {}).keys())
    state = _RenderState(descriptor=descriptor, values=dict(values or {}),
                         aggregates=dict(aggregates or {}), mode=mode,
                         fields_by_key=fields, key_by_standard=key_by_standard,
                         status_words=status_words, seen_fields={}, uid_seq=0,
                         lookup=lookup, records=records, request=request,
                         has_entry_modules=has_entry_modules(descriptor, tab_of(request)),
                         choices=dict(choices or {}), embeds=embeds)
    token_state = _STATE.set(state)
    token_depth = _DEPTH.set(0)
    token_stack = _STACK.set(())
    try:
        blocks = "".join(str(render_module(module)) for module in _sorted_modules(descriptor))
        if include_unbound:
            blocks += _unshown_fields_block(state, mode)
    finally:
        _STACK.reset(token_stack)
        _DEPTH.reset(token_depth)
        _STATE.reset(token_state)
    hint = ('' if mode != "preview" else
            '<p class="wh-preview-hint">预览：控件能点、能填、能选，方便先试一遍；'
            '填的东西不会保存。</p>')
    return (f'<div class="wh-interface wh-interface-{mode}" '
            f'data-interface="{_text(descriptor.get("interface_id"))}" '
            f'data-org="{_text(descriptor.get("org_unit_code"))}" data-mode="{mode}">'
            f'<h2 class="wh-interface-title">{_text(descriptor.get("name"))}'
            + (_SHARED_ICON.format(note=_text(title_note)) if title_note else "")
            + '</h2>' + hint +
            f'<div class="wh-interface-body">{blocks}</div></div>')


def _filter_module_tree(nodes: list, mode: str | None) -> list:
    """Keep input or display modules while preserving their container tree."""
    if mode not in ("input", "display"):
        return list(nodes)
    kept = []
    for node in nodes:
        if not isinstance(node, dict):
            continue
        children = node.get("children")
        if isinstance(children, list):
            child_nodes = _filter_module_tree(children, mode)
            if not child_nodes:
                continue
            copy = dict(node)
            copy["children"] = child_nodes
            kept.append(copy)
            continue
        key = str(node.get("type") or "")
        spec = resolve_spec(key)
        is_input = bool(spec is not None and spec.layer == "input" and spec.produces)
        if mode == "input":
            # 记录列表/详情只读模块必须离开录入 POST；其它展示块保留，
            # 因为它们可能承载页面动作或为录入模块提供上下文。
            if is_input or key not in {"record_list", "record_detail", "external_lookup"}:
                kept.append(node)
        elif not is_input:
            kept.append(node)
    return kept


def render_interface(descriptor: dict, values: dict | None = None,
                     aggregates: dict[str, float] | None = None,
                     lookup: str = "",
                     include_unbound: bool = False,
                     title_note: str = "",
                     records: dict | None = None,
                     request: object | None = None,
                     choices: dict | None = None,
                     embeds: dict | None = None,
                     module_filter: str | None = None) -> str:
    """Department viewpoint: input modules render widgets, display modules real numbers.

    ``lookup`` is the already-rendered result block a lookup box should show on a
    full page (the same fragment the htmx partial returns). Empty means "nobody
    has asked yet", which is the box's own prompt -- so the renderer never talks to
    the database and never decides what a query means.
    """
    selected = descriptor
    if module_filter in ("input", "display"):
        selected = dict(descriptor)
        selected["modules"] = _filter_module_tree(nodes_of(descriptor), module_filter)
    return _render(selected, values, aggregates, mode="edit", lookup=lookup,
                   include_unbound=include_unbound, title_note=title_note,
                   records=records, request=request, choices=choices, embeds=embeds)


def render_read_only(descriptor: dict, values: dict | None = None,
                     aggregates: dict[str, float] | None = None,
                     choices: dict | None = None,
                     embeds: dict | None = None) -> str:
    """Manager viewpoint: no input anywhere, department-private modules skipped."""
    return _render(descriptor, values, aggregates, mode="readonly", choices=choices,
                   embeds=embeds)


def render_preview(descriptor: dict, sample: bool = True,
                   choices: dict | None = None,
                   request: object | None = None) -> str:
    """Preview viewpoint: sample data, widgets live but writing nowhere.

    审的是这页的定义（字段、密度、空态），也是部门启用前亲手试一遍的地方：
    控件真能填，但这一页没有表单动作、不写库，顶上横幅写着「填写不会保存」
    （老大 2026-11-10 定）。机器可读的汇总口径走 MCP 的 `preview_descriptor`
    → `aggregates_preview`（mcp/tools.py）。
    """
    if not isinstance(descriptor, dict):
        raise RenderError("descriptor: 必须是 JSON 对象")
    values = _sample_values(descriptor) if sample else {}
    aggregates = _sample_aggregates(descriptor) if sample else {}
    return _render(descriptor, values, aggregates, mode="preview", choices=choices,
                   request=request)


# ---------------------------------------------------------------------------
# Preview sample data
# ---------------------------------------------------------------------------

_SAMPLE_BY_FIELD: dict[str, str] = {
    "title": "AW26-001 羊毛混纺外套",
    "status": "",
    "progress_value": "65",
    "note": "面料已到仓，等待二次确认",
    "evidence": "SY-2610",
    "evidence_url": "https://example.com/sample-sheet.pdf",
    "due_at": "2026-11-05",
    "blocked_reason": "等面料检测报告",
    "metric_value": "128",
}


def _sample_values(descriptor: dict) -> dict:
    """Plausible fake values keyed by descriptor field key (never from user data)."""
    values: dict[str, str] = {}
    status_words = list((descriptor.get("status_map") or {}).keys())
    for field in descriptor.get("fields") or []:
        if not isinstance(field, dict) or not field.get("key"):
            continue
        key = str(field["key"])
        map_to = str(field.get("map_to") or "")
        if map_to == "status" and status_words:
            values[key] = status_words[min(1, len(status_words) - 1)]
        elif field.get("options"):
            values[key] = str(field["options"][0])
        elif field.get("example"):
            # 页面自己写的例子优先：预览是给这一页的作者和审核人看的，衣服款号
            # 那种通用样本放在请假页上只会让人以为页写错了。通用样本只给没写
            # example 的字段兜底。
            values[key] = str(field["example"])
        elif map_to in _SAMPLE_BY_FIELD and _SAMPLE_BY_FIELD[map_to]:
            values[key] = _SAMPLE_BY_FIELD[map_to]
        else:
            values[key] = "示例内容"
    return values


def _sample_aggregates(descriptor: dict) -> dict:
    """Preview numbers for the metrics **this page declares**, plus a status spread.

    以前这里伪造的是平台漏斗（已出样 128、下单金额 1745.87 万、ROI 5.1751）和
    抖音/天猫/拼多多的排名——那是商品数据中心那套的演示数据，随它一起下线。
    现在只给本页自己 emit 的部门指标一个中性数（件/单/元都说得通的 128），
    再加四态分布与活动流；页面没声明指标，就不出现指标格。
    """
    aggregates: dict[str, Any] = {}
    bindings = descriptor.get("metrics") or []
    if isinstance(bindings, list):
        for binding in bindings:
            if not isinstance(binding, dict) or binding.get("mode") != "emit":
                continue
            key = binding.get("metric_key")
            if isinstance(key, str) and key.strip():
                aggregates[key.strip()] = 128
    for index, (word, standard) in enumerate((descriptor.get("status_map") or {}).items()):
        aggregates[f"status.{word}"] = 12 + index * 7
        aggregates[f"status.{standard}"] = 12 + index * 7
    aggregates["activity"] = [
        {"when": "今天 09:12", "what": "补充了打样单号 SY-2610", "who": "设计部"},
        {"when": "昨天 16:40", "what": "把 3 款从待打样推进到打样中", "who": "设计部"},
        {"when": "昨天 10:05", "what": "登记了一条阻塞：等面料检测报告", "who": "设计部"},
    ]
    return aggregates
