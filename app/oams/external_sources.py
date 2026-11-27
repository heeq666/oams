"""只读外部查询。页面只能引用运维登记的来源，不能控制连接参数。"""

import asyncio
import json
import threading
from urllib.parse import urlsplit

from mcp import ClientSession
from mcp.client.streamable_http import streamable_http_client
from pydantic import BaseModel, ConfigDict, Field, field_validator


class Column(BaseModel):
    model_config = ConfigDict(extra="forbid")
    key: str
    label: str
    kind: str = Field(default="text", pattern="^(text|number)$")


class Section(BaseModel):
    model_config = ConfigDict(extra="forbid")
    label: str
    columns: list[Column] = Field(min_length=1, max_length=12)


class Source(BaseModel):
    model_config = ConfigDict(extra="forbid")
    endpoint: str
    tool: str
    pages: set[str] = Field(min_length=1)
    query_arg: str = "q"
    arguments: dict[str, str | int | bool] = Field(default_factory=dict)
    items_key: str = "items"
    title_key: str
    identifier_key: str
    sections: dict[str, Section] = Field(min_length=1, max_length=6)

    @field_validator("endpoint")
    @classmethod
    def validate_endpoint(cls, value: str) -> str:
        url = urlsplit(value)
        if url.scheme not in {"http", "https"} or not url.hostname or url.username \
                or url.password or url.fragment or url.query:
            raise ValueError("外部数据源必须使用运维配置的 HTTP(S) 服务地址")
        return value


_slots = threading.BoundedSemaphore(8)


async def _call(source: Source, query: str):
    async with asyncio.timeout(5):
        async with streamable_http_client(source.endpoint) as (incoming, outgoing):
            async with ClientSession(incoming, outgoing) as session:
                await session.initialize()
                result = await session.call_tool(source.tool, {**source.arguments, source.query_arg: query})
                if result.is_error:
                    raise ValueError("外部查询失败")
                payload = result.structured_content
                if payload is None and len(result.content) == 1 and result.content[0].type == "text":
                    payload = json.loads(result.content[0].text)
                if isinstance(payload, dict) and set(payload) == {"result"}:
                    payload = payload["result"]
                return json.loads(payload) if isinstance(payload, str) else payload


def _value(value, kind: str):
    if type(value) not in {str, int, float} or not str(value).strip():
        return None
    if kind == "number":
        from decimal import Decimal, InvalidOperation
        try:
            number = Decimal(str(value))
            if not number.is_finite():
                return None
            if number == 0:
                return "0"
        except InvalidOperation:
            return None
    return str(value)[:240]


def search(source: Source, query: str, section_keys: list[str]) -> dict:
    query = query.strip()
    if not query:
        return {"state": "idle"}
    if len(query) > 100:
        return {"state": "invalid"}
    if not _slots.acquire(blocking=False):
        return {"state": "unavailable"}
    try:
        payload = asyncio.run(_call(source, query))
        items = payload[source.items_key]
        if not isinstance(items, list) or any(not isinstance(row, dict) for row in items[:12]):
            raise ValueError("外部查询响应格式不符")
        rows = []
        for row in items[:12]:
            title = _value(row.get(source.title_key), "text")
            code = _value(row.get(source.identifier_key), "text")
            if not title and not code:
                raise ValueError("外部查询结果缺少名称和编号")
            sections = []
            for key in section_keys:
                section = source.sections[key]
                sections.append({"label": section.label, "fields": [
                    {"label": col.label, "value": _value(row.get(col.key), col.kind), "kind": col.kind}
                    for col in section.columns
                ]})
            rows.append({"title": title or code, "code": code, "sections": sections})
        return {"state": "ready" if rows else "empty", "rows": rows}
    except Exception:
        return {"state": "unavailable"}
    finally:
        _slots.release()
