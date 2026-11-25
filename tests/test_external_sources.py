from contextlib import asynccontextmanager
from types import SimpleNamespace

import pytest

import oams.api  # Web 路由由 API 入口装载。
from oams import external_sources, web
from oams.render import render_interface
from test_render_modules import page


@pytest.fixture
def source(monkeypatch):
    source = external_sources.Source(
        endpoint="https://example.invalid/mcp", tool="catalog_search", pages={"DESIGN/catalog"},
        title_key="name", identifier_key="code",
        sections={"stock": {"label": "库存", "columns": [
            {"key": "available", "label": "可用", "kind": "number"},
            {"key": "locked", "label": "锁定", "kind": "number"},
        ]}},
    )
    monkeypatch.setattr(web.settings, "external_sources", {"catalog": source})
    return source


MODULE = {"key": "lookup", "type": "external_lookup", "params": {
    "source": "catalog", "sections": ["stock"], "label": "关键词",
}}


def test_external_lookup_projects_and_renders_only_configured_columns(source, monkeypatch):
    async def call(config, query):
        assert config is source
        assert query == "A123"
        return {"items": [{"code": "A123", "name": "<商品>", "available": "0.000",
                           "private_column": "不要展示"}]}

    monkeypatch.setattr(external_sources, "_call", call)
    descriptor = page(MODULE)
    request = SimpleNamespace(query_params={"source_block": "lookup", "source_q": " A123 "})
    result = web._external_queries(request, descriptor, {"status": "active", "slug": "catalog"},
                                  {"org_code": "DESIGN"}, True)
    assert [f["value"] for f in result["lookup"]["rows"][0]["sections"][0]["fields"]] == ["0", None]
    html = render_interface(descriptor, records={"external": result})
    assert "&lt;商品&gt;" in html and "暂无数据" in html and "不要展示" not in html
    assert 'method="get"' in html and 'name="source_q"' in html
    assert 'name="source_q"' not in render_interface(descriptor, module_filter="input")


@pytest.mark.parametrize("status, org, slug, owned", [
    ("draft", "DESIGN", "catalog", True),
    ("active", "SALES", "catalog", True),
    ("active", "DESIGN", "other", True),
    ("active", "DESIGN", "catalog", False),
])
def test_external_lookup_requires_active_configured_department_page(source, monkeypatch, status, org, slug, owned):
    def unexpected(*args):
        pytest.fail("未授权的页面不能查询外部服务")

    monkeypatch.setattr(external_sources, "search", unexpected)
    result = web._external_queries(SimpleNamespace(query_params={"source_block": "lookup", "source_q": "A123"}),
                                  page(MODULE), {"status": status, "slug": slug}, {"org_code": org}, owned)
    assert result["lookup"]["state"] == "disabled"


def test_transport_handles_sdk_pair_and_json_wrapped_result(source, monkeypatch):
    @asynccontextmanager
    async def transport(endpoint):
        assert endpoint == source.endpoint
        yield "incoming", "outgoing"

    class Session:
        def __init__(self, incoming, outgoing):
            assert (incoming, outgoing) == ("incoming", "outgoing")

        async def __aenter__(self):
            return self

        async def __aexit__(self, *exc):
            return None

        async def initialize(self):
            self.initialized = True

        async def call_tool(self, tool, arguments):
            assert self.initialized and tool == source.tool and arguments == {"q": "A123"}
            return SimpleNamespace(is_error=False, structured_content={
                "result": '{"items": [{"code": "A123", "name": "样例"}]}',
            })

    monkeypatch.setattr(external_sources, "streamable_http_client", transport)
    monkeypatch.setattr(external_sources, "ClientSession", Session)
    result = external_sources.search(source, "A123", ["stock"])
    assert result["state"] == "ready" and result["rows"][0]["code"] == "A123"


def test_empty_and_failed_external_queries_have_different_states(source, monkeypatch):
    async def call(config, query):
        if query == "失败":
            raise TimeoutError
        return {"items": []}

    monkeypatch.setattr(external_sources, "_call", call)
    assert external_sources.search(source, "无匹配", ["stock"])["state"] == "empty"
    assert external_sources.search(source, "失败", ["stock"])["state"] == "unavailable"
    assert external_sources.search(source, "a" * 101, ["stock"])["state"] == "invalid"
