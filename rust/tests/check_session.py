"""启动独立 PostgreSQL，验证 Rust 网页会话和退出审计。"""

import base64
import asyncio
import csv
import io
import hashlib
import hmac
import http.client
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import os
import re
import secrets
import queue
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import uuid
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from pathlib import Path
from unittest.mock import patch
from urllib.parse import parse_qs, unquote, urlencode, urlparse

import psycopg

ROOT = Path(__file__).resolve().parents[2]


class MockMcp:
    """本地模拟一个 streamable HTTP 的 MCP 来源，只回答初始化与一次工具调用。"""

    def __init__(self):
        body = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_POST(self):
                length = int(self.headers.get("Content-Length") or 0)
                payload = json.loads(self.rfile.read(length) or b"{}")
                method = payload.get("method")
                if method == "initialize":
                    self.reply({
                        "jsonrpc": "2.0", "id": payload.get("id"),
                        "result": {"protocolVersion": "2025-06-18", "capabilities": {},
                                   "serverInfo": {"name": "mock", "version": "1"}},
                    })
                elif method == "notifications/initialized":
                    self.send_response(204)
                    self.end_headers()
                elif method == "tools/call":
                    arguments = payload.get("params", {}).get("arguments", {})
                    query = arguments.get("q", "")
                    items = ([{"title": "命中A", "code": "A1", "sales": 1280}]
                             if query == "abc" else [])
                    self.reply({
                        "jsonrpc": "2.0", "id": payload.get("id"),
                        "result": {"structuredContent": {"items": items},
                                   "content": [{"type": "text",
                                                "text": json.dumps({"items": items})}]},
                    })
                else:
                    self.reply({"jsonrpc": "2.0", "id": payload.get("id"),
                                "error": {"code": -32601, "message": "no such method"}})

            def reply(self, body):
                data = json.dumps(body).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}/mcp"

    def close(self):
        self.server.shutdown()


def request(address, method, path, *, form=None, cookie=None, fetch_site=None, bearer=None, payload=None, image=None, accept=None, hx=False):
    connection = http.client.HTTPConnection(address, timeout=5)
    try:
        headers = {"Cookie": cookie} if cookie else {}
        if accept:
            headers["Accept"] = accept
        if hx:
            headers["HX-Request"] = "true"
        if bearer is not None:
            headers["Authorization"] = f"Bearer {bearer}"
        if fetch_site is not None:
            headers["Sec-Fetch-Site"] = fetch_site
        if form is not None:
            headers["Content-Type"] = "application/x-www-form-urlencoded"
        body = urlencode(form) if form is not None else None
        if image is not None:
            boundary = uuid.uuid4().hex
            headers["Content-Type"] = f"multipart/form-data; boundary={boundary}"
            body = b"".join(
                f'--{boundary}\r\nContent-Disposition: form-data; name="{key}"\r\n\r\n{value}\r\n'.encode()
                for key, value in form.items()
            ) + (f'--{boundary}\r\nContent-Disposition: form-data; name="image"; filename="browser.png"\r\n'
                 f'Content-Type: image/png\r\n\r\n').encode() + image + f"\r\n--{boundary}--\r\n".encode()
        if payload is not None:
            headers["Content-Type"] = "application/json"
            body = json.dumps(payload)
        connection.request(method, path, body, headers)
        response = connection.getresponse()
        return response.status, dict(response.getheaders()), response.read()
    finally:
        connection.close()



# ---- 本地 mock 身份提供商（OIDC） -----------------------------------------
# 固定测试 RSA 密钥（只用于演练，不用于任何真实环境）。
N = 0xc7e4e50b6c74147d09d43b9a7aa753f39cfa61ab1baa8062fa73e3914ef064ce2189e79b7a30c3a940f7b6a2e030ca778a3f01344547d610c0b79fa48f610761e2ea59737ffe70da3c22a8dfd507aad16f82ae331704c87159ba06fc85c57027b6b595e97331fa2bbc41e34606e4a9dcbdaa6d59ec1024a35821bb01cc58668d7269c33937f8c5b260f42f95d2a639d60209e5821c3e7f63a842a8e03483f8d8348af290bd3d73d46bc01c73340a7247705cd4e409b249537ec2f73cd944a65a7b04e9c887dece16d4f2c5025c84bcfb4159adb53ad39c61d403c31d8cec580a25184bf5ff6cee2b6b9df90e596bbf16ba24000343a652219549906fcd50c0ab
E = 65537
D = 0x1b33c881a5f82403a20f4a2f2b0ad34f5f28e99aa5f0ad790ab9339a46224bad8b7ddf5156af052966c86f07ba37998debf7c7fbab83eb9b2b06b2086c6499631644aaf89f4dea60a0775d00dcd626c64a84ff9cbf40ace054040f485511f9c1c5c8ef462e217a78722d8b36afe075472f5e5e7432be3da626ebac2dc1f7b3b8c513d5636a19c0415df4429e08088cfe128b093c28317e1e03388e26a736598c0d6d2a2930f84d036849ca92c1832746eee9d47be51ebf41d0fb41467382e243ff0cd94661e41ea9bfc683b5c310bd144e5472cb475bc88eeed2ae8efc99027f5af51573d07b05bb3b5509481dc031490f13245cced858d5c36007e664271061

TEST_RSA_N = N
TEST_RSA_E = E
TEST_RSA_D = D
_DIGEST_INFO_SHA256 = bytes.fromhex("3031300d060960864801650304020105000420")


def _b64u(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def _rsa_sign(message: bytes) -> str:
    digest = hashlib.sha256(message).digest()
    size = (TEST_RSA_N.bit_length() + 7) // 8
    padding = b"\xff" * (size - 3 - len(_DIGEST_INFO_SHA256) - len(digest))
    em = b"\x00\x01" + padding + b"\x00" + _DIGEST_INFO_SHA256 + digest
    signature = pow(int.from_bytes(em, "big"), TEST_RSA_D, TEST_RSA_N).to_bytes(size, "big")
    return _b64u(signature)


def _jwt(claims: dict) -> str:
    head = _b64u(json.dumps({"alg": "RS256", "typ": "JWT", "kid": "test-key"}, separators=(",", ":")).encode())
    body = _b64u(json.dumps(claims, separators=(",", ":")).encode())
    return f"{head}.{body}.{_rsa_sign(f'{head}.{body}'.encode())}"


class MockIdp:
    """最小 OIDC：发现文档、JWKS、令牌端点。授权页由测试直接登记 code。"""

    def __init__(self):
        outer = self
        self.codes: dict[str, tuple[str, str, str, str]] = {}
        self.client_id = "oams-test-client"
        self.client_secret = "test-client-secret"

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def reply(self, payload, status=200):
                body = json.dumps(payload).encode()
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self):
                if self.path.startswith("/.well-known/openid-configuration"):
                    issuer = outer.url
                    self.reply({
                        "issuer": issuer,
                        "authorization_endpoint": issuer + "/authorize",
                        "token_endpoint": issuer + "/token",
                        "jwks_uri": issuer + "/jwks",
                    })
                    return
                if self.path == "/jwks":
                    size = (TEST_RSA_N.bit_length() + 7) // 8
                    self.reply({"keys": [{
                        "kty": "RSA", "kid": "test-key", "alg": "RS256", "use": "sig",
                        "n": _b64u(TEST_RSA_N.to_bytes(size, "big")),
                        "e": _b64u(TEST_RSA_E.to_bytes(3, "big")),
                    }]})
                    return
                self.reply({"error": "not_found"}, 404)

            def do_POST(self):
                length = int(self.headers.get("Content-Length") or 0)
                form = parse_qs(self.rfile.read(length).decode())
                if self.path != "/token":
                    self.reply({"error": "not_found"}, 404)
                    return
                code = form.get("code", [""])[0]
                secret = form.get("client_secret", [""])[0]
                if secret != outer.client_secret or code not in outer.codes:
                    self.reply({"error": "invalid_grant"}, 400)
                    return
                nonce, subject, employee, name = outer.codes.pop(code)
                claims = {
                    "iss": outer.url, "aud": outer.client_id,
                    "exp": int(time.time()) + 300, "iat": int(time.time()),
                    "nonce": nonce, "sub": subject,
                    "employee_number": employee, "name": name,
                }
                self.reply({"access_token": "test-access-token", "token_type": "Bearer",
                            "id_token": _jwt(claims)})

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()


def _csrf_from(html: bytes) -> str:
    match = re.search(rb'name="csrf" value="([^"]+)"', html)
    assert match, html[:500]
    return match.group(1).decode()


def verify_identity(db, address, member):
    """SSO 验收：设置页、测试连接、启用、登录、未绑定、强制与应急、停用。"""
    mock = MockIdp()
    try:
        token = secrets.token_urlsafe(40)
        db.execute(
            """INSERT INTO oams.workforce_sessions
               (member_id, token_digest, token_version, expires_at, auth_provider)
               VALUES (%s, %s, 1, now() + interval '1 hour', 'administrator-issued')""",
            (member, hashlib.sha256(token.encode()).digest()),
        )
        cookie = f"oams_session={token}"
        status, _, page = request(address, "GET", "/settings/identity", cookie=cookie)
        assert status == 200 and "新建身份提供商".encode() in page
        status, _, new_page = request(address, "GET", "/settings/identity/new", cookie=cookie)
        assert status == 200 and "回调地址".encode() in new_page

        form = {
            "csrf": _csrf_from(new_page), "name": "测试统一登录", "issuer": mock.url,
            "client_id": mock.client_id, "client_secret": mock.client_secret,
            "scopes": "openid profile", "tenant_id": "", "claim_subject": "sub",
            "claim_employee": "employee_number", "claim_name": "name",
            "claim_department": "", "link_policy": "existing_member", "logout_url": "",
        }
        status, headers, _ = request(address, "POST", "/settings/identity", cookie=cookie, form=form)
        assert status == 303, (status, headers)
        provider_id = headers["location"].rsplit("/", 1)[1]
        status, _, edit = request(address, "GET", f"/settings/identity/{provider_id}", cookie=cookie)
        assert status == 200 and "已保存".encode() in edit and mock.client_secret.encode() not in edit
        csrf = _csrf_from(edit)

        status, _, tested = request(address, "POST", f"/settings/identity/{provider_id}/test",
                                    cookie=cookie, form={"csrf": csrf})
        assert status == 200 and "都取到了".encode() in tested, tested[:500]
        status, headers, _ = request(address, "POST", f"/settings/identity/{provider_id}/activate",
                                     cookie=cookie, form={"csrf": csrf})
        assert status == 303, headers

        status, _, login = request(address, "GET", "/login")
        assert status == 200 and "测试统一登录".encode() in login

        status, headers, _ = request(address, "GET", f"/auth/login/{provider_id}?next=/departments")
        assert status in (302, 303), headers
        query = parse_qs(urlparse(headers["location"]).query)
        nonce, state = query["nonce"][0], query["state"][0]
        mock.codes["code-1"] = (nonce, "subject-1", "ADMIN001", "示例管理员")
        status, headers, _ = request(address, "GET",
                                     f"/auth/callback/{provider_id}?code=code-1&state={state}")
        assert status == 302 and headers["location"] == "/departments", headers
        sso_cookie = headers["set-cookie"].split(";", 1)[0]
        assert request(address, "GET", "/departments", cookie=sso_cookie)[0] == 200
        # state 只能使用一次
        assert request(address, "GET", f"/auth/callback/{provider_id}?code=code-1&state={state}")[0] >= 400

        # 未知工号不建会话
        status, headers, _ = request(address, "GET", f"/auth/login/{provider_id}")
        nonce = parse_qs(urlparse(headers["location"]).query)["nonce"][0]
        state = parse_qs(urlparse(headers["location"]).query)["state"][0]
        mock.codes["code-2"] = (nonce, "subject-2", "NOT-EXIST", "陌生人")
        status, headers, _ = request(address, "GET",
                                     f"/auth/callback/{provider_id}?code=code-2&state={state}")
        assert status == 403 and "set-cookie" not in headers, (status, headers)

        # 强制统一登录：令牌登录要挡下，应急入口放行并写审计
        csrf = _csrf_from(request(address, "GET", "/settings/identity", cookie=cookie)[2])
        status, _, _ = request(address, "POST", f"/settings/identity/{provider_id}/enforce",
                               cookie=cookie, form={"csrf": csrf})
        assert status == 303
        assert request(address, "POST", "/login", form={"token": token})[0] == 403
        assert request(address, "GET", "/login?bg=1")[2].count(b'name="token"') == 1
        status, headers, _ = request(address, "POST", "/login", form={"token": token, "bg": "1"})
        assert status == 302, headers
        assert db.execute(
            "SELECT count(*) FROM oams.workforce_audit_events WHERE event_type = 'session.break_glass'"
        ).fetchone()[0] == 1

        # 停用：SSO 会话立刻失效，令牌登录恢复
        status, _, _ = request(address, "POST", f"/settings/identity/{provider_id}/disable",
                               cookie=cookie, form={"csrf": csrf})
        assert status == 303
        assert request(address, "GET", "/departments", cookie=sso_cookie)[1]["location"].startswith("/login")
        assert b'name="password"' in request(address, "GET", "/login")[2]
        assert db.execute(
            "SELECT status, enforced FROM oams.identity_providers WHERE provider_id = %s",
            (provider_id,),
        ).fetchone() == ("disabled", False)
    finally:
        mock.server.shutdown()
        mock.server.server_close()

def verify(db, address, member, uploads):
    def issue(*, expires="1 hour", revoked=False, version=1, provider="administrator-issued", for_member=member):
        token = secrets.token_urlsafe(40)
        session = db.execute(
            """INSERT INTO oams.workforce_sessions
               (member_id, token_digest, token_version, issued_at, expires_at, revoked_at, auth_provider)
               VALUES (%s, %s, %s, now() - interval '2 days', now() + %s::interval,
                       CASE WHEN %s THEN now() ELSE NULL END, %s) RETURNING session_id""",
            (for_member, hashlib.sha256(token.encode()).digest(), version, expires, revoked, provider),
        ).fetchone()[0]
        return token, session

    assert request(address, "GET", "/login")[0] == 200
    assert request(address, "GET", "/session")[0] == 401
    token, session = issue()
    status, headers, _ = request(address, "POST", "/login", form={"token": token})
    assert status == 302 and headers["location"] == "/departments"
    assert headers["cache-control"] == "no-store"
    assert "HttpOnly" in headers["set-cookie"] and "SameSite=Lax" in headers["set-cookie"]
    cookie = headers["set-cookie"].split(";", 1)[0]
    status, _, body = request(address, "GET", "/session", cookie=cookie)
    assert status == 200 and json.loads(body) == {"display_name": "示例管理员"}
    assert request(address, "POST", "/logout", cookie=cookie, fetch_site="cross-site")[0] == 403
    assert request(address, "GET", "/session", cookie=cookie)[0] == 200
    org = db.execute("SELECT org_unit_id FROM oams.org_units WHERE org_code = 'DEMO'").fetchone()[0]
    page = db.execute(
        """INSERT INTO oams.interfaces (org_unit_id, slug, name, status, schema_version, descriptor)
           VALUES (%s, 'example', '<示例页面>', 'active', '0.2', %s) RETURNING interface_id""",
        (org, psycopg.types.json.Jsonb({
            "schema_version": "0.2",
            "interface_id": str(uuid.uuid4()), "name": "示例页面", "org_unit_code": "DEMO",
            "modules": [{"key": "progress", "type": "progress_row"}],
            "fields": [
                {"key": "title", "map_to": "title", "type": "text"},
                {"key": "status", "map_to": "status", "type": "enum", "options": ["待办", "完成"]},
                {"key": "evidence", "map_to": "evidence", "type": "text"},
            ],
            "status_map": {"待办": "planned", "完成": "done"},
        })),
    ).fetchone()[0]
    page_path = f"/departments/{org}/{page}"
    stable_path = "/pages/DEMO/example"
    status, headers, _ = request(address, "GET", stable_path)
    assert status == 303
    assert f'value="{stable_path}"'.encode() in request(address, "GET", headers["location"])[2]
    assert request(address, "POST", "/login", form={"token": token, "next": stable_path})[1]["location"] == stable_path
    assert request(address, "GET", stable_path, cookie=cookie)[1]["location"] == page_path
    assert request(address, "POST", "/login", form={"token": token, "next": "/pages/%2e./other"})[1]["location"] == "/departments"
    status, headers, _ = request(address, "GET", page_path)
    assert status == 303 and headers["location"] == f"/login?next={page_path}"
    status, _, login = request(address, "GET", headers["location"])
    assert status == 200 and f'name="next" value="{page_path}"'.encode() in login
    status, headers, _ = request(address, "POST", "/login", form={"token": token, "next": page_path})
    assert status == 302 and headers["location"] == page_path
    assert request(address, "POST", "/login", form={"token": token, "next": "//example.com"})[1]["location"] == "/departments"
    assert request(address, "GET", "/departments")[1]["location"] == "/login?next=/departments"
    status, headers, _ = request(address, "GET", "/departments", cookie=cookie)
    assert status == 303 and headers["location"].startswith(f"/departments/{org}")
    status, _, body = request(address, "GET", page_path, cookie=cookie)
    assert status == 200 and "&lt;示例页面&gt;" in body.decode()
    csrf = hmac.digest(cookie.split("=", 1)[1].encode(), b'oams:interface-form:v1', 'sha256').hex()
    form = {"csrf": csrf, "title": "样品确认", "status": "完成", "evidence": "示例依据"}
    assert request(address, "POST", page_path, cookie=cookie, form={**form, "csrf": "invalid"})[0] == 403
    assert request(address, "POST", page_path, cookie=cookie, form={**form, "status": "未定义"})[0] == 400
    status, headers, _ = request(address, "POST", page_path, cookie=cookie, form=form)
    assert status == 303 and headers["location"] == f"{page_path}?saved=1"
    status, _, saved_html = request(address, "GET", headers["location"], cookie=cookie)
    assert status == 200 and 'role="status">已保存 1 条记录' in saved_html.decode()
    entry = db.execute(
        "SELECT entry_id, title, status, evidence, reported_by, extra FROM oams.interface_entries WHERE interface_id = %s", (page,),
    ).fetchall()
    assert len(entry) == 1 and entry[0][1:] == ("样品确认", "done", "示例依据", member, {"status": "完成"})
    status, _, page_html = request(address, "GET", page_path, cookie=cookie)
    shell_html = page_html.decode()
    assert status == 200 and "<td>样品确认</td><td>完成</td><td>示例依据</td>" in shell_html
    # 外壳契约（docs/design/app-shell.md）：开始面板默认展开、悬停胶囊在、条目只放当前栏目；
    # 底栏右侧只有花名册，「使用文档」不占底栏。
    assert "oams.start.open" in shell_html and "rail-tip" in shell_html
    assert "<span class=\"label\">花名册</span>" in shell_html
    assert "<span class=\"label\">使用文档</span>" not in shell_html
    shell_panel = shell_html.split('class="start-panel"', 1)[1].split("</nav>", 1)[0]
    assert "/departments" in shell_panel and "/admin/audit" not in shell_panel
    assert "/progress" in shell_panel and "/reviews" not in shell_panel
    submit_app = db.execute("INSERT INTO oams.connected_apps(name) VALUES ('填报示例') RETURNING app_id").fetchone()[0]
    submit_token, _ = issue(provider=f"connected-app:{submit_app}")
    db.execute("INSERT INTO oams.app_authorizations(app_id,member_id,scopes,valid_until,approved_by) VALUES (%s,%s,ARRAY['entries:write','entries:read:dept'],now()+interval '1 hour',%s)", (submit_app,member,member))
    submitted_entry = request(address, "POST", f"/v1/interfaces/{page}/entries", bearer=submit_token,
        payload={"values":{"title":"AI创建记录","status":"待办","evidence":"MCP依据"}})
    assert submitted_entry[0] == 201, submitted_entry
    created = json.loads(submitted_entry[2])
    assert created["entry_mode"] == "live" and created["status"] == "planned"
    assert db.execute("SELECT submitted_via,status_entry FROM oams.interface_entries WHERE entry_id=%s", (created["entry_id"],)).fetchone() == ("agent","active")
    assert request(address, "POST", f"/v1/interfaces/{page}/entries", bearer=submit_token,
        payload={"values":{"title":"阻塞缺因","status":"阻塞","evidence":"MCP依据"}})[0] == 422
    blocked_page = db.execute(
        """INSERT INTO oams.interfaces (org_unit_id, slug, name, status, schema_version, descriptor)
           SELECT org_unit_id, 'blocked-example', '阻塞填报示例', 'active', schema_version,
                  descriptor || jsonb_build_object(
                      'modules', jsonb_build_array(jsonb_build_object('key', 'wrap', 'type', 'card',
                          'params', jsonb_build_object('title', '进度'), 'children',
                          jsonb_build_array(jsonb_build_object('type', 'note_block', 'params', jsonb_build_object('text', '<说明>'))) || (descriptor->'modules'))),
                      'fields', jsonb_set(jsonb_set(descriptor->'fields', '{1,key}', '"stage"'), '{1,options}', '["待办","完成","卡住"]')
                          || '[{"key":"blocked_reason","map_to":"blocked_reason","type":"text"},{"key":"progress_value","map_to":"progress_value","type":"percent"},{"key":"memo","map_to":"note","type":"text"}]'::jsonb,
                      'status_map', (descriptor->'status_map') || '{"卡住":"blocked"}'::jsonb)
           FROM oams.interfaces WHERE interface_id = %s RETURNING interface_id""", (page,),
    ).fetchone()[0]
    blocked_path = f"/departments/{org}/{blocked_page}"
    db.execute(
        """UPDATE oams.interfaces SET descriptor = jsonb_set(descriptor, '{modules}',
            jsonb_build_array(jsonb_build_object('type', 'tabs',
                'params', '{"labels":["概览","填报"],"keys":["overview","report"]}'::jsonb,
                'children', jsonb_build_array(jsonb_build_object('type', 'note_block',
                'params', jsonb_build_object('text', '概览说明'))) || (descriptor->'modules'))))
            WHERE interface_id = %s""", (blocked_page,),
    )
    status, _, overview = request(address, "GET", blocked_path, cookie=cookie)
    # 外壳顶栏自带一个退出的 <form>：判「这一屏有没有录入表单」要看 csrf 隐藏域。
    ov = overview.decode()
    assert status == 200 and "概览说明" in ov and 'name="blocked_reason"' not in ov, (status, "概览说明" in ov)
    assert f'href="{blocked_path}?tab=report"' in ov
    status, _, tab = request(address, "GET", blocked_path + "?tab=2", cookie=cookie)
    assert status == 200 and b'name="blocked_reason"' in tab and "概览说明" not in tab.decode()
    blocked_path += "?tab=report"
    status, _, blocked_html = request(address, "GET", blocked_path, cookie=cookie)
    assert status == 200 and b'name="blocked_reason"' in blocked_html
    assert '<h3 class="wh-card-title">进度</h3>' in blocked_html.decode()
    assert "<说明>" not in blocked_html.decode()
    assert "&lt;说明&gt;" in blocked_html.decode()
    assert request(address, "GET", "/static/oams-modules.css")[1]["content-type"].startswith("text/css")
    assert b'name="progress_value"' in blocked_html
    assert b'name="stage"' in blocked_html
    assert re.findall(r"<option>(.*?)</option>", blocked_html.decode()) == ["待办", "完成", "卡住"]
    blocked_form = {**form, "stage": "卡住"}
    assert request(address, "POST", blocked_path, cookie=cookie, form=blocked_form)[0] == 400
    with_reason = {**blocked_form, "blocked_reason": "等待样品"}
    assert request(address, "POST", blocked_path, cookie=cookie,
                   form={**with_reason, "progress_value": "101"})[0] == 400
    status, headers, _ = request(address, "POST", blocked_path, cookie=cookie,
                                 form={**with_reason, "progress_value": "45", "memo": "<复核中>"})
    assert status == 303 and headers["location"] == blocked_path.replace("?tab=", "?saved=1&tab=")
    assert db.execute(
        "SELECT status, blocked_reason, progress_value, extra FROM oams.interface_entries WHERE interface_id = %s", (blocked_page,),
    ).fetchall() == [("blocked", "等待样品", 45, {"stage": "卡住"})]
    status, _, blocked_html = request(address, "GET", blocked_path, cookie=cookie)
    assert status == 200 and "阻塞原因：等待样品" in blocked_html.decode()
    assert "完成进度：45%" in blocked_html.decode()
    db.execute(
        "UPDATE oams.interfaces SET descriptor = descriptor || %s WHERE interface_id = %s",
        (psycopg.types.json.Jsonb({"metrics": [
            {"metric_key": f"dept.DEMO.progress_{agg}", "mode": "emit", "agg": agg,
             "from_field": "progress_value", "label": label}
            for agg, label in (("sum", "进度合计"), ("avg", "平均进度"))
        ]}), blocked_page),
    )
    status, _, summary = request(address, "GET", blocked_path, cookie=cookie)
    assert status == 200
    assert "<dt>进度合计</dt><dd>45</dd>" in summary.decode()
    assert "<dt>平均进度</dt><dd>45</dd>" in summary.decode()
    assert "备注：&lt;复核中&gt;" in blocked_html.decode()
    assert db.execute(
        """SELECT a.after_state->>'note' FROM oams.workforce_audit_events a
           JOIN oams.interface_entries e ON e.entry_id = a.subject_id
           WHERE e.interface_id = %s AND a.event_type = 'interface_entry.created'""", (blocked_page,),
    ).fetchall() == [("<复核中>",)]
    assert "<td>卡住<br>" in blocked_html.decode()
    assert db.execute(
        "SELECT actor_member_id FROM oams.workforce_audit_events WHERE subject_id = %s AND event_type = 'interface_entry.created'",
        (entry[0][0],),
    ).fetchall() == [(member,)]
    department = db.execute(
        "INSERT INTO oams.org_units (org_code, name, parent_org_unit_id) VALUES ('OTHER', '其他部门', %s) RETURNING org_unit_id",
        (org,),
    ).fetchone()[0]
    position = db.execute(
        "INSERT INTO oams.positions (position_code, title, org_unit_id) VALUES ('OTHER_LEAD', '部门负责人', %s) RETURNING position_id",
        (department,),
    ).fetchone()[0]
    outsider = db.execute(
        "INSERT INTO oams.workforce_members (employee_code, display_name, employment_status) VALUES ('OTHER001', '其他部门成员', 'active') RETURNING member_id",
    ).fetchone()[0]
    db.execute(
        "INSERT INTO oams.position_assignments (member_id, position_id, assignment_type, status, starts_at, reason) VALUES (%s, %s, 'primary', 'active', now(), '迁移验证')",
        (outsider, position),
    )
    db.execute(
        """INSERT INTO oams.permission_grants (subject_type, position_id, resource, action, scope_type, reason)
           SELECT 'position', %s, 'workforce.reports', action, 'all', '迁移验证'
           FROM unnest(ARRAY['read', 'submit']) AS action""",
        (position,),
    )
    outsider_token, _ = issue(for_member=outsider)
    outsider_cookie = f"oams_session={outsider_token}"
    action_page = db.execute(
        """INSERT INTO oams.interfaces (org_unit_id,slug,name,status,schema_version,descriptor)
           VALUES (%s,'actions-example','动作示例','active','0.2',%s) RETURNING interface_id""",
        (org, psycopg.types.json.Jsonb({
            "schema_version": "0.2", "name": "动作示例", "org_unit_code": "DEMO",
            "modules": [{"key": "fill", "type": "form", "params": {"title": "填报示例"}}],
            "fields": [{"key": "title", "map_to": "title", "type": "text"},
                       {"key": "stage", "map_to": "status", "type": "enum", "options": ["待办", "处理中", "卡住"]}],
            "status_map": {"待办": "planned", "处理中": "in_progress", "卡住": "blocked"},
            "actions": [{"key": "accept", "label": "接手", "from": ["待办"], "to": "处理中"},
                        {"key": "reject", "label": "驳回", "from": ["处理中"], "to": "卡住", "note": True},
                        {"key": "resume", "label": "继续", "from": ["卡住"], "to": "处理中"}],
        })),
    ).fetchone()[0]
    action_entry = db.execute(
        """INSERT INTO oams.interface_entries (interface_id,title,status,reported_by,entry_mode,extra)
           VALUES (%s,'动作记录','planned',%s,'live','{"stage":"待办"}'::jsonb) RETURNING entry_id""",
        (action_page, member),
    ).fetchone()[0]
    action_url = f"/v1/interfaces/{action_page}/entries/{action_entry}/actions"
    def act(body, bearer=submit_token, url=action_url):
        return request(address, "POST", url, bearer=bearer, payload=body)

    undeclared = act({"action": "nope"})
    assert undeclared[0] == 409, undeclared
    assert act({"action": "reject", "note": "先补材料"})[0] == 409
    assert act({"action": "accept"}, url=f"/v1/interfaces/{blocked_page}/entries/not-a-uuid/actions")[0] == 422
    accepted = json.loads(act({"action": "accept"})[2])
    assert (accepted["from_word"], accepted["to_word"], accepted["status"]) == ("待办", "处理中", "in_progress")
    assert accepted["url"] == f"/departments/{org}/{action_page}" and accepted["changed"]

    # 网页行上的那颗按钮：令牌与地址由页面给出，点了走同一份判据，做完回原地。
    cookie = f"oams_session={token}"
    page_html = request(address, "GET", f"/departments/{org}/{action_page}", cookie=cookie)[2].decode()
    assert "驳回" in page_html and f"/entries/{action_entry}/transition?next=" in page_html
    action_token = hmac.digest(token.encode(), b'oams:entry-action:v1', 'sha256').hex()
    transition_path = (f"/departments/{org}/{action_page}/entries/{action_entry}/transition"
                       f"?next=/departments/{org}/{action_page}?tab=fill")
    transitioned = request(address, "POST", transition_path,
        form={"csrf": action_token, "action": "reject", "note": "网页驳回"}, cookie=cookie)
    assert transitioned[0] == 303, transitioned[:2]
    assert transitioned[1]["location"].startswith(f"/departments/{org}/{action_page}?tab=fill") and "saved=transitioned" in transitioned[1]["location"]
    moved = db.execute("SELECT status, blocked_reason FROM oams.interface_entries WHERE entry_id=%s",
        (action_entry,)).fetchone()
    assert moved == ("blocked", "网页驳回")
    assert request(address, "POST", transition_path, form={"csrf": "forged", "action": "resume", "note": "x"},
        cookie=cookie)[0] == 403
    assert request(address, "POST", transition_path, form={"csrf": action_token, "action": "resume", "note": "x"},
        cookie=f"oams_session={outsider_token}")[0] == 403
    offside = request(address, "POST", f"/departments/{org}/{action_page}/entries/{action_entry}/transition?next=https://evil",
        form={"csrf": action_token, "action": "resume", "note": "x"}, cookie=cookie)
    assert offside[0] == 303 and offside[1]["location"] == f"/departments/{org}/{action_page}?saved=transitioned"

    # 记录清单模块：筛选、只看本人、搜索与翻页都走整页口径，链接保住当前条件。
    list_page = db.execute(
        """INSERT INTO oams.interfaces (org_unit_id,slug,name,status,schema_version,descriptor)
           VALUES (%s,'list-example','清单示例','active','0.2',%s) RETURNING interface_id""",
        (org, psycopg.types.json.Jsonb({
            "schema_version": "0.2", "name": "清单示例", "org_unit_code": "DEMO",
            "modules": [{"key": "list", "type": "record_list", "params": {
                "title": "记录清单", "fields": ["title", "stage"], "filter": ["stage"],
                "search": True, "page_size": 5, "sort": "reported_at_desc"}}],
            "fields": [{"key": "title", "map_to": "title", "type": "text"},
                       {"key": "stage", "map_to": "status", "type": "enum", "options": ["待办", "处理中"]}],
            "status_map": {"待办": "planned", "处理中": "in_progress"},
            "meta": {"visibility": "department"},
        })),
    ).fetchone()[0]
    list_path = f"/departments/{org}/{list_page}"
    list_ids = []
    for index in range(12):
        list_ids.append(db.execute(
            """INSERT INTO oams.interface_entries (interface_id,title,status,reported_by,entry_mode,extra,reported_at)
               VALUES (%s,%s,%s,%s,'live',%s::jsonb, now() + %s * interval '1 minute') RETURNING entry_id""",
            (list_page, f"列表记录{index:02d}", "planned" if index % 3 else "in_progress",
             outsider if index >= 10 else member,
             json.dumps({"stage": "处理中" if index % 3 else "待办"}), index),
        ).fetchone()[0])
    listed = request(address, "GET", list_path, cookie=cookie)[2].decode()
    assert "记录清单" in listed and "共 12 条" in listed and "列表记录11" in listed
    def rows_of(html):
        start = html.index("wh-record-rows")
        found = re.findall(r"列表记录\d+", html[start:html.index("</ul>", start)])
        # 行内编辑表单里也带着同一个标题，去重只看每行的第一次出现。
        return [title for index, title in enumerate(found) if index == 0 or title != found[index - 1]]
    assert rows_of(listed) == ["列表记录11", "列表记录10", "列表记录09", "列表记录08", "列表记录07"]
    assert "第 1 / 3 页" in listed
    assert 'name="f_stage"' in listed and 'name="q"' in listed
    second = request(address, "GET", list_path + "?page=2", cookie=cookie)[2].decode()
    assert "第 2 / 3 页" in second and rows_of(second) == ["列表记录06", "列表记录05", "列表记录04", "列表记录03", "列表记录02"]
    last = request(address, "GET", list_path + "?page=9", cookie=cookie)[2].decode()
    assert "第 3 / 3 页" in last and rows_of(last) == ["列表记录01", "列表记录00"]
    mine = request(address, "GET", list_path + "?show_mine=1", cookie=cookie)[2].decode()
    assert "共 10 条" in mine and "列表记录10" not in rows_of(mine) and 'aria-checked="true"' in mine
    filtered = request(address, "GET", list_path + "?f_stage=%E5%A4%84%E7%90%86%E4%B8%AD", cookie=cookie)[2].decode()
    assert "共 8 条" in filtered and rows_of(filtered) == ["列表记录11", "列表记录10", "列表记录08", "列表记录07", "列表记录05"]
    searched = request(address, "GET", list_path + "?q=%E5%88%97%E8%A1%A8%E8%AE%B0%E5%BD%9511", cookie=cookie)[2].decode()
    assert "共 1 条" in searched and rows_of(searched) == ["列表记录11"]
    kept = request(address, "GET", list_path + "?f_stage=%E5%A4%84%E7%90%86%E4%B8%AD&page=2", cookie=cookie)[2].decode()
    kept_link = list_path + "?f_stage=%E5%A4%84%E7%90%86%E4%B8%AD"
    assert f'href="{kept_link}&page=1&show_mine=0"' in kept and f'href="{kept_link}&page=3"' not in kept
    assert rows_of(kept) == ["列表记录04", "列表记录02", "列表记录01"] and "第 2 / 2 页" in kept
    first = request(address, "GET", list_path + "?f_stage=%E5%A4%84%E7%90%86%E4%B8%AD&page=0", cookie=cookie)[2].decode()
    assert first.count("第 1 / 2 页") == 1 and f'href="{kept_link}&page=2&show_mine=0"' in first

    # 看板与记录详情：列序照声明、卡片点得进详情、金额与开关按展示口径念。
    board_page = db.execute(
        """INSERT INTO oams.interfaces (org_unit_id,slug,name,status,schema_version,descriptor)
           VALUES (%s,'board-example','看板示例','active','0.2',%s) RETURNING interface_id""",
        (org, psycopg.types.json.Jsonb({
            "schema_version": "0.2", "name": "看板示例", "org_unit_code": "DEMO",
            "modules": [
                {"key": "board", "type": "board", "params": {
                    "title": "进度看板", "group_by": "stage", "fields": ["amount", "urgent"]}},
                {"key": "list", "type": "record_list", "params": {
                    "title": "记录清单", "fields": ["title", "stage"]}},
                {"key": "detail", "type": "record_detail", "params": {
                    "title": "记录详情", "fields": ["title", "stage", "amount", "urgent", "owner"]}},
            ],
            "fields": [
                {"key": "title", "map_to": "title", "type": "text"},
                {"key": "stage", "map_to": "status", "type": "enum",
                 "options": ["待办", "处理中", "已完成"]},
                {"key": "amount", "type": "money", "params": {"currency": "CNY"}},
                {"key": "urgent", "type": "bool"},
                {"key": "owner", "type": "member"},
            ],
            "status_map": {"待办": "planned", "处理中": "in_progress", "已完成": "done"},
            "meta": {"visibility": "department"},
        })),
    ).fetchone()[0]
    board_path = f"/departments/{org}/{board_page}"
    board_entries = [
        ("看板甲", "planned", {"stage": "待办", "amount": "1234.5", "urgent": "true",
                              "owner": str(member)}),
        ("看板乙", "planned", {"stage": "待办"}),
        ("看板丙", "planned", {"stage": "待办"}),
        ("看板丁", "in_progress", {"stage": "处理中"}),
        ("看板戊", "in_progress", {"stage": "处理中"}),
        ("看板己", "done", {"stage": "已完成"}),
        ("看板庚", "planned", {}),
        ("看板辛", "planned", {"stage": "未配置词"}),
    ]
    board_ids = []
    for index, (title, standard, extra) in enumerate(board_entries):
        board_ids.append(db.execute(
            """INSERT INTO oams.interface_entries (interface_id,title,status,reported_by,entry_mode,extra,reported_at)
               VALUES (%s,%s,%s,%s,'live',%s::jsonb, now() + %s * interval '1 minute') RETURNING entry_id""",
            (board_page, title, standard, member, json.dumps(extra), index),
        ).fetchone()[0])
    board_html = request(address, "GET", board_path, cookie=cookie)[2].decode()
    columns = re.findall(r'data-state="([^"]+)".*?wh-board-col-count">(\d+)<', board_html, re.S)
    # 状态字段空值时回填的是标准态，「看板庚」按 planned 反查回「待办」。
    assert columns == [("待办", "4"), ("处理中", "2"), ("已完成", "1"), ("其他", "1")], columns
    assert f'href="{board_path}?record={board_ids[0]}"' in board_html
    assert "记录清单" in board_html and f'record={board_ids[0]}' in board_html
    detail_html = request(address, "GET", f"{board_path}?record={board_ids[0]}", cookie=cookie)[2].decode()
    assert "记录详情" in detail_html and "看板甲" in detail_html
    assert "示例管理员" in detail_html, detail_html
    assert "¥1,234.50" in detail_html, detail_html
    assert "<dd>是</dd>" in detail_html, detail_html
    assert "<dd>待办</dd>" in detail_html, detail_html
    picked = request(address, "GET", f"{board_path}?record={uuid.uuid4()}", cookie=cookie)[2].decode()
    assert "从列表点一条记录" in picked
    empty_page = db.execute(
        """INSERT INTO oams.interfaces (org_unit_id,slug,name,status,schema_version,descriptor)
           SELECT org_unit_id,'detail-empty','空详情','active',schema_version,
                  jsonb_build_object('schema_version',schema_version,'name','空详情','org_unit_code','DEMO',
                      'fields',descriptor->'fields',
                      'modules',jsonb_build_array(jsonb_build_object('type','record_detail',
                          'params',jsonb_build_object('title','记录详情'))))
           FROM oams.interfaces WHERE interface_id = %s RETURNING interface_id""",
        (board_page,),
    ).fetchone()[0]
    empty_html = request(address, "GET", f"/departments/{org}/{empty_page}", cookie=cookie)[2].decode()
    assert "这一页还没有记录。" in empty_html

    # 条件提醒、子表、明细表、时间线、图片、凭证、嵌入与排行：都按整页口径画出来。
    blocks_page = db.execute(
        """INSERT INTO oams.interfaces (org_unit_id,slug,name,status,schema_version,descriptor)
           VALUES (%s,'blocks-example','块示例','active','0.2',%s) RETURNING interface_id""",
        (org, psycopg.types.json.Jsonb({
            "schema_version": "0.2", "name": "块示例", "org_unit_code": "DEMO",
            "modules": [
                {"key": "n1", "type": "notice_rule", "params": {
                    "field": "amount", "op": "gt", "value": 1000, "tone": "warn",
                    "text": "有 {count} 条金额超标", "limit": 2}},
                {"key": "n2", "type": "notice_rule", "params": {
                    "field": "due", "op": "lt", "value": 0, "text": "{count} 条已过期"}},
                {"key": "n3", "type": "notice_rule", "params": {
                    "age_hours": 1, "status_in": ["待办"], "text": "{count} 条压了一小时"}},
                {"key": "items", "type": "sub_list", "params": {
                    "store_key": "items", "fields": [
                        {"key": "name", "label": "名称", "type": "text"},
                        {"key": "qty", "label": "数量", "type": "number"}]}},
                {"key": "detail", "type": "table", "params": {
                    "title": "明细", "columns": [
                        {"key": "amount", "label": "金额"}, {"key": "note", "label": "备注"}]}},
                {"key": "steps", "type": "timeline", "params": {
                    "title": "里程碑",
                    "items": [{"text": "立项", "status": "done", "due": "12-01"}]}},
                {"key": "pic", "type": "image_block", "params": {
                    "src": "https://example.com/pic.png", "caption": "示意图"}},
                {"key": "pic-bad", "type": "image_block", "params": {"src": "javascript:alert(1)"}},
                {"key": "proof", "type": "evidence_gallery", "params": {"title": "凭证"}},
                {"key": "embed", "type": "embed_frame", "params": {
                    "url": "https://example.com/embed", "title": "外部系统", "height": 200}},
                {"key": "embed-bad", "type": "embed_frame", "params": {
                    "url": "http://example.com/embed"}},
                {"key": "rank", "type": "rank_list", "params": {"metric_key": "amount"}},
                {"key": "count", "type": "metric_card", "params": {"metric_key": "demo.count"}},
                {"key": "chart", "type": "status_chart"},
                {"key": "lookup", "type": "lookup_box", "params": {
                    "key_field": "order_no", "label": "单号"}},
                {"key": "ext", "type": "external_lookup", "params": {
                    "source": "demo", "label": "关键词", "sections": ["main"]}},
                {"key": "feed", "type": "activity_feed", "params": {"limit": 5}},
                {"key": "blockers", "type": "blocker_list", "params": {"title": "阻塞"}},
                {"key": "metric", "type": "metric_input", "params": {
                    "title": "金额录入", "unit": "元"}},
            ],
            "metrics": [{"metric_key": "demo.count", "mode": "emit", "agg": "count",
                         "from_field": "title", "unit": "条"}],
            "fields": [
                {"key": "title", "map_to": "title", "type": "text"},
                {"key": "status", "map_to": "status", "type": "enum",
                 "options": ["待办", "处理中"]},
                {"key": "amount", "type": "money"},
                {"key": "due", "type": "date"},
                {"key": "image_url", "type": "text"},
                {"key": "evidence_url", "type": "text"},
                {"key": "note", "map_to": "note", "type": "text"},
                {"key": "items", "map_to": "display_only", "type": "text"},
                {"key": "order_no", "map_to": "order_no", "type": "text"},
                {"key": "blocked_reason", "map_to": "blocked_reason", "type": "text"},
                {"key": "needs_decision", "type": "bool"},
                {"key": "metric_value", "map_to": "metric_value", "type": "number"},
            ],
            "status_map": {"待办": "planned", "处理中": "in_progress"},
            "meta": {"visibility": "department"},
        })),
    ).fetchone()[0]
    blocks_path = f"/departments/{org}/{blocks_page}"
    db.execute(
        """INSERT INTO oams.interface_entries (interface_id,title,status,reported_by,entry_mode,note,extra)
           VALUES (%s,'块示例','planned',%s,'live','备注一',%s::jsonb)""",
        (blocks_page, member, json.dumps({
            "status": "待办", "amount": "1500", "due": "2020-01-01", "order_no": "A-100",
            "image_url": "https://example.com/record.png",
            "evidence_url": "https://example.com/proof.pdf",
            "items": json.dumps([{"name": "螺丝", "qty": "3"}]),
        }, ensure_ascii=False)),
    )
    blocks_status, _, blocks_body = request(address, "GET", blocks_path, cookie=cookie)
    blocks_html = blocks_body.decode()
    assert blocks_status == 200, (blocks_status, blocks_html[:2000])
    assert "有 1 条金额超标" in blocks_html and "is-warn" in blocks_html, blocks_html[:4000]
    assert "1 条已过期" in blocks_html
    assert "条压了一小时" not in blocks_html
    # 这一页有会产出记录的模块，所以是通用填报表单：格子按名字画，值为最新一条记录。
    assert '<form method="post"' in blocks_html
    assert 'name="items.0.name"' in blocks_html and 'value="螺丝"' in blocks_html
    assert 'name="amount@0"' in blocks_html and 'value="1500"' in blocks_html
    assert "立项" in blocks_html and "wh-dot-done" in blocks_html
    assert 'name="source_q"' in blocks_html
    assert "还没有动态。" in blocks_html
    assert 'name="blocked_reason"' in blocks_html and 'name="needs_decision"' in blocks_html
    assert 'name="metric_value"' in blocks_html
    assert "https://example.com/pic.png" in blocks_html and "示意图" in blocks_html
    assert "图片暂时取不到。" in blocks_html
    assert "https://example.com/proof.pdf" in blocks_html and "还没有贴凭证。" not in blocks_html
    assert 'class="wh-embed-frame" src="https://example.com/embed"' in blocks_html
    assert "外部系统" in blocks_html and "嵌入地址要以 https:// 开头" in blocks_html
    assert "还没有排行数据。" in blocks_html
    hit = request(address, "GET", blocks_path + "?source_block=ext&source_q=abc", cookie=cookie)[2].decode()
    assert "命中A" in hit and "1280" in hit and "销售额" in hit
    long_q = "x" * 101
    invalid = request(address, "GET", blocks_path + "?source_block=ext&source_q=" + long_q,
                      cookie=cookie)[2].decode()
    assert "请输入不超过 100 字的关键词。" in invalid
    assert '<span class="wh-metric-value">1</span>' in blocks_html
    hit_html = request(address, "GET", blocks_path + "?lookup=A-100", cookie=cookie)[2].decode()
    assert "A-100" in hit_html and "1500" in hit_html
    miss_html = request(address, "GET", blocks_path + "?lookup=Z-999", cookie=cookie)[2].decode()
    assert "本页没有该单号。此查询仅限当前页面。" in miss_html
    status, _, fragment = request(address, "GET", blocks_path + "?lookup=A-100", cookie=cookie, hx=True)
    fragment = fragment.decode()
    assert status == 200 and "A-100" in fragment and "class=\"topbar\"" not in fragment, (status, fragment[:300])
    assert fragment.startswith("<div class=\"wh-lookup-hit\"")
    # 换成第二版：同一个页面重新发布后，指标与状态分布要把上一版的记录一起算。
    db.execute("UPDATE oams.interfaces SET status = 'archived' WHERE interface_id = %s", (blocks_page,))
    blocks_v2 = db.execute(
        """INSERT INTO oams.interfaces (org_unit_id,slug,name,status,schema_version,version_no,descriptor)
           SELECT org_unit_id,slug,name,'active',schema_version,2,descriptor
           FROM oams.interfaces WHERE interface_id = %s RETURNING interface_id""",
        (blocks_page,),
    ).fetchone()[0]
    db.execute(
        """INSERT INTO oams.interface_entries (interface_id,title,status,reported_by,entry_mode,extra)
           VALUES (%s,'第二版记录','planned',%s,'live','{"status":"待办","amount":"50"}'::jsonb)""",
        (blocks_v2, member),
    )
    v2_html = request(address, "GET", f"/departments/{org}/{blocks_v2}", cookie=cookie)[2].decode()
    assert '<span class="wh-metric-value">2</span>' in v2_html
    assert 'wh-status-value">2<' in v2_html
    assert "1 条已过期" in v2_html

    # 通用填报：明细表一行一条记录，子表挂在每条上，写库与审计同一事务。
    fill_page = db.execute(
        """INSERT INTO oams.interfaces (org_unit_id,slug,name,status,schema_version,descriptor)
           VALUES (%s,'fill-example','通用填报','active','0.2',%s) RETURNING interface_id""",
        (org, psycopg.types.json.Jsonb({
            "schema_version": "0.2", "name": "通用填报", "org_unit_code": "DEMO",
            "modules": [
                {"key": "rows", "type": "table", "params": {
                    "title": "明细", "rows": 2, "columns": [
                        {"key": "title", "label": "事项"},
                        {"key": "amount", "label": "金额"}]}},
                {"key": "items", "type": "sub_list", "params": {
                    "store_key": "items", "fields": [
                        {"key": "name", "label": "名称", "type": "text"},
                        {"key": "qty", "label": "数量", "type": "number"}]}},
                {"key": "steps", "type": "timeline", "params": {
                    "title": "里程碑", "items": []}},
                {"key": "feed", "type": "activity_feed", "params": {"limit": 5}},
            ],
            "fields": [
                {"key": "title", "map_to": "title", "type": "text", "required": True},
                {"key": "stage", "map_to": "status", "type": "enum",
                 "options": ["待办", "处理中"]},
                {"key": "amount", "type": "money"},
                {"key": "note", "map_to": "note", "type": "text"},
                {"key": "items", "map_to": "display_only", "type": "text"},
            ],
            "status_map": {"待办": "planned", "处理中": "in_progress"},
            "meta": {"visibility": "department"},
        })),
    ).fetchone()[0]
    fill_path = f"/departments/{org}/{fill_page}"
    fill_html = request(address, "GET", fill_path, cookie=cookie)[2].decode()
    assert 'name="title@0"' in fill_html and 'name="items.0.name"' in fill_html
    fill_csrf = hmac.digest(cookie.split("=", 1)[1].encode(), b'oams:interface-form:v1', 'sha256').hex()
    posted = {
        "csrf": fill_csrf,
        "title@0": "表格甲", "amount@0": "10",
        "title@1": "表格乙", "amount@1": "20",
        "stage": "待办", "note": "一句备注",
        "items.0.name": "螺丝", "items.0.qty": "2",
    }
    saved = request(address, "POST", fill_path, cookie=cookie, form=posted)
    assert saved[0] == 303 and "saved=2" in saved[1]["location"], saved
    made = db.execute(
        """SELECT title, status, note, extra FROM oams.interface_entries
           WHERE interface_id = %s ORDER BY title""", (fill_page,)).fetchall()
    assert [row[0] for row in made] == ["表格乙", "表格甲"]
    assert all(row[1] == "planned" and row[2] == "一句备注" for row in made)
    first_extra, second_extra = sorted((row[3] for row in made), key=lambda extra: extra["amount"])
    assert first_extra["amount"] == "10" and second_extra["amount"] == "20"
    assert first_extra["items"] == [{"name": "螺丝", "qty": "2"}]
    assert db.execute(
        """SELECT count(*) FROM oams.workforce_audit_events
           WHERE subject_type = 'interface_entry' AND subject_id IN
             (SELECT entry_id FROM oams.interface_entries WHERE interface_id = %s)""",
        (fill_page,)).fetchone()[0] == 2
    feed_html = request(address, "GET", fill_path, cookie=cookie)[2].decode()
    assert feed_html.count("填写了页面条目") == 2
    # 子表填了字却漏了列：整次不落库，并说清是哪一列。
    before = db.execute("SELECT count(*) FROM oams.interface_entries WHERE interface_id = %s",
                        (fill_page,)).fetchone()[0]
    refused = request(address, "POST", fill_path, cookie=cookie,
                      form={**posted, "items.0.qty": "abc"})
    assert refused[0] == 400 and "要写成数字" in refused[2].decode(), (refused[0], refused[2][:600])
    missing = request(address, "POST", fill_path, cookie=cookie,
                      form={**posted, "items.0.qty": ""})
    assert missing[0] == 400 and "「数量」必填" in missing[2].decode(), (missing[0], missing[2][:600])
    assert request(address, "POST", fill_path, cookie=cookie,
                   form={"csrf": fill_csrf})[0] == 400
    assert db.execute("SELECT count(*) FROM oams.interface_entries WHERE interface_id = %s",
                      (fill_page,)).fetchone()[0] == before

    # 嵌入探活：地址打不开就不画 iframe；写了 probe: false 的块照常画。
    probe_page = db.execute(
        """INSERT INTO oams.interfaces (org_unit_id,slug,name,status,schema_version,descriptor)
           SELECT org_unit_id,'probe-example','探活示例','active',schema_version,
                  jsonb_build_object('schema_version',schema_version,'name','探活示例','org_unit_code','DEMO',
                      'fields','[]'::jsonb,
                      'modules',jsonb_build_array(
                          jsonb_build_object('type','embed_frame','params',jsonb_build_object(
                              'url','https://nonexistent-oams.invalid/e')),
                          jsonb_build_object('type','embed_frame','params',jsonb_build_object(
                              'url','https://nonexistent-oams.invalid/skip','probe',false))))
           FROM oams.interfaces WHERE interface_id = %s RETURNING interface_id""",
        (blocks_page,),
    ).fetchone()[0]
    probe_html = request(address, "GET", f"/departments/{org}/{probe_page}", cookie=cookie)[2].decode()
    assert "这个地址打不开，可以单独打开查看" in probe_html
    assert 'src="https://nonexistent-oams.invalid/skip"' in probe_html

    # 应用连接与签发：码认不了人，认人发生在人点允许那一刻，票不会活过人点那一下。
    from oams.mcp.live import LiveConfig, OamsLive
    all_scopes = ["entries:read:dept", "interfaces:draft", "entries:write", "interfaces:review",
                  "work_items:read:dept", "reports:submit", "collab:read", "collab:post", "queries:execute"]
    issued = json.loads(request(address, "POST", "/api/apps/codes",
        payload={"name": "签发演练", "scopes": all_scopes, "purpose": "连接 AI"})[2])
    code = issued["code"]
    assert len(code) == 6 and code.isdigit() and issued["scope_labels"]["collab:post"] == "代为发言"
    assert request(address, "POST", "/api/apps/codes",
        payload={"name": "签发演练", "scopes": ["nope"]})[0] == 422
    assert request(address, "POST", "/api/apps/codes", payload={"name": " ", "scopes": all_scopes})[0] == 422
    assert request(address, "POST", "/api/apps/token", payload={"code": "000000"})[0] == 404
    assert request(address, "POST", "/api/apps/token", payload={"code": code})[0] == 409
    assert request(address, "GET", f"/connect/{code}")[0] in (302, 303)
    connect_html = request(address, "GET", f"/connect/{code}", cookie=cookie)[2].decode()
    assert "签发演练" in connect_html and "代为发言" in connect_html and 'name="csrf"' in connect_html
    connect_token = re.search(r'name="csrf" value="([^"]+)"', connect_html).group(1)
    assert request(address, "POST", f"/connect/{code}",
        form={"csrf": "forged", "approve_all": "true"}, cookie=cookie)[0] == 403
    approved = request(address, "POST", f"/connect/{code}",
        form={"csrf": connect_token, "approve_all": "true", "days": "7"}, cookie=cookie)
    assert approved[0] == 303 and "saved=1" in approved[1]["location"]
    authorization = db.execute(
        "SELECT a.authorization_id, a.scopes, a.member_id, a.valid_until > now(), c.approved_member_id "
        "FROM oams.app_codes c JOIN oams.app_authorizations a ON a.authorization_id = c.authorization_id "
        "WHERE c.code = %s", (code,)).fetchone()
    assert len(authorization[1]) == 9 and authorization[3] and str(authorization[4]) == str(member)
    ticket = json.loads(request(address, "POST", "/api/apps/token", payload={"code": code})[2])
    assert ticket["authorization_id"] == str(authorization[0]) and len(ticket["token"]) == 72
    assert request(address, "POST", "/api/apps/token", payload={"code": code})[0] == 409
    live = OamsLive(LiveConfig(f"http://{address}", ticket["token"], uploads / "unused.json"))
    identity = live.me()
    assert identity["app"]["app_name"] == "签发演练"
    pages = live.department_pages("demo")
    assert pages["org_unit_code"] == "DEMO" and any(page["slug"] == "example" for page in pages["pages"])
    session_row = db.execute(
        "SELECT auth_provider, expires_at > now() FROM oams.workforce_sessions "
        "WHERE token_digest = %s", (hashlib.sha256(ticket["token"].encode()).digest(),)).fetchone()
    assert session_row[0].startswith("connected-app:") and session_row[1]
    severed = json.loads(request(address, "POST", f"/api/apps/authorizations/{authorization[0]}/revoke",
        payload={"reason": "演练断开"}, bearer=ticket["token"])[2])
    assert severed["revoked"] and severed["sessions_revoked"] >= 1
    assert request(address, "POST", "/api/apps/token", payload={"code": code})[0] == 409
    assert request(address, "GET", "/v1/me", bearer=ticket["token"])[0] == 401
    assert db.execute("SELECT revoked_at IS NOT NULL, revoke_reason FROM oams.app_authorizations "
        "WHERE authorization_id = %s", (authorization[0],)).fetchone() == (True, "演练断开")

    # 「连接 AI」页：指令、连接码入口、我的授权与断开。
    apps_html = request(address, "GET", "/apps", cookie=cookie)[2].decode()
    assert "连接 AI" in apps_html and "/connect-guide" in apps_html and "签发演练" not in apps_html
    apps_token = re.search(r'name="csrf" value="([^"]+)"', apps_html).group(1)
    assert request(address, "POST", "/apps/connect", form={"csrf": "forged", "code": "123456"}, cookie=cookie)[0] == 403
    typed = request(address, "POST", "/apps/connect", form={"csrf": apps_token, "code": "123456"}, cookie=cookie)
    assert typed[0] in (302, 303) and typed[1]["location"] == "/connect/123456"
    assert request(address, "POST", "/apps/connect", form={"csrf": apps_token, "code": "12"}, cookie=cookie)[1]["location"] == "/apps?invalid_code=1"
    second = json.loads(request(address, "POST", "/api/apps/codes",
        payload={"name": "页面断开演练", "scopes": all_scopes})[2])
    second_html = request(address, "GET", f"/connect/{second['code']}", cookie=cookie)[2].decode()
    second_csrf = re.search(r'name="csrf" value="([^"]+)"', second_html).group(1)
    request(address, "POST", f"/connect/{second['code']}",
        form={"csrf": second_csrf, "approve_all": "true"}, cookie=cookie)
    second_ticket = json.loads(request(address, "POST", "/api/apps/token", payload={"code": second["code"]})[2])
    listed = request(address, "GET", "/apps", cookie=cookie)[2].decode()
    open_count = db.execute("SELECT count(*) FROM oams.app_authorizations a JOIN oams.connected_apps p USING (app_id) "
        "WHERE a.member_id = %s AND a.revoked_at IS NULL AND a.valid_until > now()", (member,)).fetchone()[0]
    assert "页面断开演练" in listed and "断开连接" in listed and f"我的授权（{open_count} 项）" in listed
    severed_page = json.loads(request(address, "POST",
        f"/apps/{second_ticket['authorization_id']}/revoke", form={"csrf": apps_token}, cookie=cookie)[2])
    assert severed_page["revoked"] and severed_page["sessions_revoked"] >= 1
    assert request(address, "GET", "/v1/me", bearer=second_ticket["token"])[0] == 401
    after = request(address, "GET", "/apps", cookie=cookie)[2].decode()
    after_count = db.execute("SELECT count(*) FROM oams.app_authorizations a JOIN oams.connected_apps p USING (app_id) "
        "WHERE a.member_id = %s AND a.revoked_at IS NULL AND a.valid_until > now()", (member,)).fetchone()[0]
    assert "页面断开演练" not in after and f"我的授权（{after_count} 项）" in after
    other = json.loads(request(address, "POST", "/api/apps/codes",
        payload={"name": "断开他人演练", "scopes": all_scopes})[2])
    other_code = other["code"]
    other_html = request(address, "GET", f"/connect/{other_code}", cookie=cookie)[2].decode()
    other_token = re.search(r'name="csrf" value="([^"]+)"', other_html).group(1)
    request(address, "POST", f"/connect/{other_code}",
        form={"csrf": other_token, "approve_all": "true"}, cookie=cookie)
    other_ticket = json.loads(request(address, "POST", "/api/apps/token", payload={"code": other_code})[2])
    stranger_ticket = json.loads(request(address, "POST", "/api/apps/codes",
        payload={"name": "断开他人演练", "scopes": all_scopes})[2])
    stranger_code = stranger_ticket["code"]
    stranger_html = request(address, "GET", f"/connect/{stranger_code}", cookie=f"oams_session={outsider_token}")[2].decode()
    stranger_csrf = re.search(r'name="csrf" value="([^"]+)"', stranger_html).group(1)
    request(address, "POST", f"/connect/{stranger_code}",
        form={"csrf": stranger_csrf, "approve_all": "true"}, cookie=f"oams_session={outsider_token}")
    stranger_token_issued = json.loads(request(address, "POST", "/api/apps/token", payload={"code": stranger_code})[2])
    foreign = db.execute("SELECT authorization_id FROM oams.app_codes WHERE code = %s",
        (stranger_code,)).fetchone()[0]
    refused = request(address, "POST", f"/api/apps/authorizations/{foreign}/revoke",
        payload={"reason": "越权断开"}, bearer=other_ticket["token"])
    assert refused[0] == 403 and "自身授权" in json.loads(refused[2])["detail"]
    assert db.execute(
        "SELECT status, extra, blocked_reason FROM oams.interface_entries WHERE entry_id = %s", (action_entry,),
    ).fetchone() == ("in_progress", {"stage": "处理中"}, None)
    assert db.execute(
        "SELECT reason, after_state, metadata FROM oams.workforce_audit_events WHERE subject_id = %s AND event_type = 'interface_entry.transitioned'",
        (action_entry,),
    ).fetchone() == (
        "把「动作记录」从「待办」改成「处理中」",
        {"from": "待办", "to": "处理中", "action": "accept", "changed_fields": ["status", "stage"]},
        {"interface_id": str(action_page), "changed_fields": ["status", "stage"]},
    )
    assert act({"action": "reject"})[0] == 409
    rejected = json.loads(act({"action": "reject", "note": "样品未确认"})[2])
    assert (rejected["status"], rejected["note"]) == ("blocked", "样品未确认")
    assert db.execute("SELECT blocked_reason FROM oams.interface_entries WHERE entry_id = %s", (action_entry,)).fetchone() == ("样品未确认",)
    assert act({"action": "accept"})[0] == 409
    assert json.loads(act({"action": "resume"})[2])["status"] == "in_progress"
    assert db.execute("SELECT blocked_reason FROM oams.interface_entries WHERE entry_id = %s", (action_entry,)).fetchone() == (None,)
    assert act({"action": "accept"}, bearer=outsider_token)[0] == 403
    read_only_app = db.execute("INSERT INTO oams.connected_apps(name) VALUES ('只读动作示例') RETURNING app_id").fetchone()[0]
    read_only_token, _ = issue(provider=f"connected-app:{read_only_app}")
    db.execute("INSERT INTO oams.app_authorizations(app_id,member_id,scopes,valid_until,approved_by) VALUES (%s,%s,ARRAY['entries:read:dept'],now()+interval '1 hour',%s)",
               (read_only_app, member, member))
    assert act({"action": "accept"}, bearer=read_only_token)[0] == 403
    archived_page = db.execute(
        """INSERT INTO oams.interfaces (org_unit_id,slug,name,status,schema_version,descriptor)
           SELECT org_unit_id,'archived-actions','归档动作','archived',schema_version,descriptor
           FROM oams.interfaces WHERE interface_id = %s RETURNING interface_id""", (action_page,),
    ).fetchone()[0]
    archived_entry = db.execute(
        """INSERT INTO oams.interface_entries (interface_id,title,status,reported_by,entry_mode,extra)
           VALUES (%s,'归档记录','planned',%s,'live','{"stage":"待办"}'::jsonb) RETURNING entry_id""",
        (archived_page, member),
    ).fetchone()[0]
    assert act({"action": "accept"}, url=f"/v1/interfaces/{archived_page}/entries/{archived_entry}/actions")[0] == 409
    assert act({"action": "accept"}, url=f"/v1/interfaces/{page}/entries/{action_entry}/actions")[0] == 404
    db.execute("REVOKE INSERT ON oams.workforce_audit_events FROM oams_rust_verify")
    try:
        assert act({"action": "reject", "note": "审计失败"})[0] == 503
        assert db.execute(
            "SELECT status, blocked_reason FROM oams.interface_entries WHERE entry_id = %s", (action_entry,),
        ).fetchone() == ("in_progress", None)
    finally:
        db.execute("GRANT INSERT ON oams.workforce_audit_events TO oams_rust_verify")
    demo_position = db.execute(
        "SELECT position_code FROM oams.positions WHERE org_unit_id = %s AND status = 'active' LIMIT 1", (org,),
    ).fetchone()[0]
    descriptor = {
        "schema_version": "0.2",
        "interface_id": str(uuid.uuid4()),
        "name": "接口建页示例",
        "org_unit_code": "DEMO",
        "position_codes": [demo_position],
        "modules": [{"key": "fill", "type": "progress_row", "params": {"title": "填报"}}],
        "fields": [{"key": "title", "map_to": "title", "type": "text", "label": "标题",
                    "aggregatable": True, "example": "样品"},
                   {"key": "status", "map_to": "status", "type": "enum", "options": ["待办"],
                    "label": "状态", "aggregatable": True, "example": "待办"},
                   {"key": "evidence", "map_to": "evidence", "type": "text", "label": "依据",
                    "aggregatable": True, "example": "照片"}],
        "status_map": {"待办": "planned"},
        "rules": [],
        "meta": {"visibility": "department"},
    }
    db.execute("UPDATE oams.app_authorizations SET scopes=array_append(scopes,'interfaces:draft') WHERE app_id=%s AND member_id=%s",
               (submit_app, member))
    def create(body, bearer=submit_token):
        return request(address, "POST", "/v1/interfaces", bearer=bearer, payload=body)

    base = {"slug": "api-draft", "name": "接口建页示例", "descriptor": descriptor}
    assert create({"name": "接口建页示例", "descriptor": descriptor})[0] == 422
    assert create({"slug": "api-draft", "descriptor": descriptor})[0] == 422
    assert create({**base, "descriptor": "not json"})[0] == 422
    assert create({**base, "descriptor": [1]})[0] == 422
    assert create({**base, "position_id": "nope"})[0] == 422
    no_org = {key: value for key, value in descriptor.items() if key != "org_unit_code"}
    assert create({**base, "descriptor": no_org})[0] == 422
    assert create({**base, "descriptor": {**no_org, "org_unit_code": "ABSENT"}})[0] == 422
    assert create(base, bearer=outsider_token)[0] == 403
    assert create(base, bearer=read_only_token)[0] == 403
    probe = create(base)
    assert probe[0] == 201, probe[2].decode()
    created = json.loads(probe[2])
    assert (created["status"], created["version_no"], created["slug"]) == ("draft", 1, "api-draft")
    assert created["url"] == f"/departments/{org}/{created['interface_id']}"
    assert db.execute(
        "SELECT status, visibility, version_no, created_by, schema_version FROM oams.interfaces WHERE interface_id = %s",
        (created["interface_id"],),
    ).fetchone() == ("draft", "department", 1, member, "0.2")
    assert db.execute(
        "SELECT reason, after_state, metadata FROM oams.workforce_audit_events WHERE subject_id = %s AND event_type = 'interface.created'",
        (created["interface_id"],),
    ).fetchone() == (
        "通过 填报示例 代表 示例管理员 新建了页面草稿「接口建页示例」",
        {"slug": "api-draft", "version_no": 1, "app_id": str(submit_app)},
        {"app_id": str(submit_app), "slug": "api-draft"},
    )
    assert json.loads(create({**base, "slug": "api-draft-string", "descriptor": json.dumps(descriptor)})[2])["status"] == "draft"
    duplicate = create(base)
    assert duplicate[0] == 409, duplicate[2].decode()
    duplicate = json.loads(duplicate[2])
    assert duplicate["error"] == "该页面已有一版在修改或待审核" and duplicate["interface_id"] == created["interface_id"], (duplicate, created)
    bad = json.loads(create({**base, "slug": "api-bad", "descriptor": {**descriptor, "status_map": {}}})[2])
    assert bad["error"] == "描述符没通过校验" and any("status_map" in json.dumps(problem) for problem in bad["problems"])
    db.execute("REVOKE INSERT ON oams.workforce_audit_events FROM oams_rust_verify")
    try:
        assert create({**base, "slug": "api-audit", "name": "审计失败页"})[0] == 503
        assert db.execute("SELECT count(*) FROM oams.interfaces WHERE slug = 'api-audit'").fetchone() == (0,)
    finally:
        db.execute("GRANT INSERT ON oams.workforce_audit_events TO oams_rust_verify")
    page_id = created["interface_id"]
    def submit(bearer=submit_token, target=page_id):
        return request(address, "POST", f"/v1/interfaces/{target}/submit", bearer=bearer)
    def review(body, bearer=submit_token, target=page_id):
        return request(address, "POST", f"/v1/interfaces/{target}/review", bearer=bearer, payload=body)

    assert submit(bearer=read_only_token)[0] == 403
    assert submit(bearer=outsider_token)[0] == 403
    assert submit(bearer=submit_token, target="not-a-uuid")[0] == 404
    submitted = json.loads(submit()[2])
    assert (submitted["status"], submitted["review_stage"], submitted["url"]) == (
        "pending", "department", f"/reviews/{page_id}/preview")
    assert submitted["page_url"] == f"/departments/{org}/{submitted['slug']}"
    assert submitted["author_member_id"] == str(member), (submitted["author_member_id"], member)
    assert db.execute(
        "SELECT status, review_stage, review_note FROM oams.interfaces WHERE interface_id = %s", (page_id,),
    ).fetchone() == ("pending", "department", None)
    assert db.execute(
        "SELECT reason, after_state, metadata FROM oams.workforce_audit_events WHERE subject_id = %s AND event_type = 'interface.review_requested'",
        (page_id,),
    ).fetchone() == (
        "通过 填报示例 代表 示例管理员 提交了页面送审，等公司审",
        {"from": "draft", "to": "pending"},
        {"app_id": str(submit_app), "slug": "api-draft"},
    )
    assert json.loads(submit()[2])["error"] == "该页面已提交，正在等待审核"
    foreign = db.execute(
        """INSERT INTO oams.interfaces (org_unit_id,slug,name,status,schema_version,descriptor,created_by)
           VALUES (%s,'api-foreign','他人草稿','draft','0.2','{}',%s) RETURNING interface_id""",
        (org, outsider),
    ).fetchone()[0]
    assert json.loads(submit(bearer=submit_token, target=foreign)[2])["error"] == "该页面非本人创建，不可代为提交审核：须由作者提交。"
    db.execute("UPDATE oams.app_authorizations SET scopes=array_append(scopes,'interfaces:review') WHERE app_id=%s AND member_id=%s",
               (submit_app, member))
    assert json.loads(review({"decision": "maybe"})[2])["error"] == "decision 只能是 approve 或 reject"
    assert json.loads(review({"decision": "reject", "note": ""})[2])["error"] == "退回必须写明原因"
    assert json.loads(review({"decision": "reject", "note": "依据不足", "reason_code": "NOPE"})[2])["error"] == "未知的退回原因类型"
    assert review({"decision": "approve"}, bearer=read_only_token)[0] == 403
    assert json.loads(review({"decision": "approve"}, bearer=outsider_token)[2])["error"] == "初审需要 workforce.interfaces/review 权限"
    verdict = review({"decision": "approve", "note": "部门可用"})
    assert verdict[0] == 200, verdict[2].decode()
    approved = json.loads(verdict[2])
    assert (approved["saved"], approved["status"], approved["acting"]) == ("approved", "active", "department"), approved
    assert db.execute(
        "SELECT status, review_note, reviewed_by FROM oams.interfaces WHERE interface_id = %s", (page_id,),
    ).fetchone() == ("active", "部门可用", member)
    assert db.execute(
        "SELECT event_type, after_state FROM oams.workforce_audit_events WHERE subject_id = %s AND event_type = 'interface.approved'",
        (page_id,),
    ).fetchone() == ("interface.approved", {"to": "active", "version_no": 1, "stage": "department", "acting": "department", "changes": 0})
    def remove(bearer=submit_token, target=None):
        return request(address, "DELETE", f"/v1/interfaces/{target}", bearer=bearer)
    doomed = json.loads(create({**base, "slug": "api-delete", "name": "待删草稿"})[2])
    doomed_id = doomed["interface_id"]
    assert remove(target="not-a-uuid")[0] == 404
    assert remove(bearer=None, target=doomed_id)[0] == 401
    assert remove(bearer=outsider_token, target=doomed_id)[0] == 403
    assert json.loads(remove(bearer=outsider_token, target=doomed_id)[2])["error"] == "只能删除自己创建的页面"
    assert json.loads(remove(bearer=read_only_token, target=doomed_id)[2])["error"] == "删除草稿需要 workforce.reports 读写权限"
    active = remove(target=page_id)
    assert active[0] == 409, active[2].decode()
    assert json.loads(active[2])["error"] == "只有草稿或待审核的页面可以删除，当前状态为 已启用"
    missing = remove(target=str(uuid.uuid4()))
    assert missing[0] == 404
    gone = remove(target=doomed_id)
    assert gone[0] == 200, gone[2].decode()
    assert json.loads(gone[2]) == {
        "interface_id": doomed_id, "slug": "api-delete", "name": "待删草稿", "status": "archived"}
    assert db.execute(
        "SELECT status FROM oams.interfaces WHERE interface_id = %s", (doomed_id,),
    ).fetchone() == ("archived",)
    assert db.execute(
        "SELECT reason, after_state, metadata FROM oams.workforce_audit_events WHERE subject_id = %s AND event_type = 'interface.archived'",
        (doomed_id,),
    ).fetchone() == (
        "通过 API 删除了页面草稿「待删草稿」",
        {"slug": "api-delete", "from": "draft", "to": "archived"},
        {"app_id": str(submit_app), "slug": "api-delete"},
    )
    assert json.loads(remove(target=doomed_id)[2])["error"] == "只有草稿或待审核的页面可以删除，当前状态为 已归档"
    second = json.loads(create({**base, "descriptor": {**descriptor, "name": "接口建页示例"}})[2])
    assert second["version_no"] == 2
    assert json.loads(submit(bearer=submit_token, target=second["interface_id"])[2])["status"] == "pending"
    doomed_pending = json.loads(create({**base, "slug": "api-pending-del", "name": "待审撤回删除"})[2])
    submit(bearer=submit_token, target=doomed_pending["interface_id"])
    removed_pending = remove(target=doomed_pending["interface_id"])
    assert removed_pending[0] == 200, removed_pending[2].decode()
    assert json.loads(removed_pending[2])["status"] == "archived"
    assert db.execute(
        "SELECT status FROM oams.interfaces WHERE interface_id = %s", (doomed_pending["interface_id"],),
    ).fetchone() == ("archived",)
    rejected = json.loads(review({"decision": "reject", "note": "字段口径不清", "reason_code": "DATA_RULE_VIOLATION"},
                                 target=second["interface_id"])[2])
    assert (rejected["saved"], rejected["status"], rejected["review_stage"]) == (None, "draft", "department")
    assert db.execute(
        "SELECT review_note, review_code, status FROM oams.interfaces WHERE interface_id = %s", (second["interface_id"],),
    ).fetchone() == ("字段口径不清", "DATA_RULE_VIOLATION", "draft")
    assert json.loads(review({"decision": "approve"}, target=second["interface_id"])[2])["error"] == "该页面不在待审核状态"
    assert json.loads(submit(bearer=submit_token, target=page_id)[2]) == {
        "error": f"该页面已启用，无须再次提交。要改版请先 POST /v1/interfaces/{page_id}/revisions，再对返回的新版本 id 提交"}
    third = json.loads(create({**base, "descriptor": {**descriptor, "name": "接口建页示例"}})[2])
    submit(bearer=submit_token, target=third["interface_id"])
    review({"decision": "approve"}, target=third["interface_id"])
    archived = json.loads(submit(bearer=submit_token, target=page_id)[2])
    assert archived["error"] == "这一版已归档，不能送审。要改就改现在的版本。" and archived["current_interface_id"] == third["interface_id"]

    def revise(target, body=None, bearer=submit_token):
        return request(address, "POST", f"/v1/interfaces/{target}/revisions", bearer=bearer,
                       payload=body or {"descriptor": descriptor, "name": "改版草稿"})
    def withdraw(target, bearer=submit_token):
        return request(address, "POST", f"/v1/interfaces/{target}/withdraw", bearer=bearer)

    assert revise(page_id)[0] == 409
    assert revise(str(uuid.uuid4()))[0] == 404
    assert revise(third["interface_id"], bearer=outsider_token)[0] == 403
    revision = revise(third["interface_id"])
    assert revision[0] == 201, revision[2].decode()
    revision_body = json.loads(revision[2])
    assert (revision_body["status"], revision_body["version_no"], revision_body["based_on"]) == (
        "draft", 4, third["interface_id"])
    revision_id = revision_body["interface_id"]
    assert json.loads(revise(revision_id)[2])["error"] == "只有已启用的页面可以改版，当前状态为 草稿"
    assert withdraw(revision_id)[0] == 409
    assert json.loads(submit(bearer=submit_token, target=revision_id)[2])["status"] == "pending"
    withdrawn = withdraw(revision_id)
    assert withdrawn[0] == 200, withdrawn[2].decode()
    assert json.loads(withdrawn[2])["status"] == "draft"
    assert json.loads(withdraw(revision_id)[2])["error"] == "只有待审核的页面可以撤回"
    assert db.execute(
        "SELECT status FROM oams.interfaces WHERE interface_id = %s", (revision_id,),
    ).fetchone() == ("draft",)
    assert remove(target=revision_id)[0] == 200
    db.execute("""UPDATE oams.interfaces SET descriptor = jsonb_set(descriptor, '{modules}',
                   (descriptor->'modules') || %s::jsonb) WHERE interface_id = %s""",
               (psycopg.types.json.Jsonb([{"key": "list", "type": "record_list",
                    "params": {"search": True, "filter": ["stage"], "sort": "reported_at_desc",
                               "page_size": 10, "fields": ["title", "stage"]}}]), action_page))
    def declared(body, bearer=submit_token, url=f"/v1/interfaces/{action_page}/queries/list"):
        return request(address, "POST", url, bearer=bearer, payload=body)

    assert declared({}, bearer=outsider_token)[0] == 403
    assert declared({"page_size": 20})[0] == 422
    assert declared({"sort": "title_asc"})[0] == 422
    assert declared({"extra": 1})[0] == 422
    assert declared({"query": "x" * 201})[0] == 422
    assert declared({"filters": [1]})[0] == 422
    assert declared({}, url=f"/v1/interfaces/{page}/queries/absent")[0] == 404
    listed = json.loads(declared({})[2])
    assert (listed["query_type"], listed["state"], listed["page_size"], listed["sort"]) == (
        "entries", "ready", 10, "reported_at_desc")
    titles = [entry["title"] for entry in listed["entries"]]
    assert titles and all(set(entry["values"]) == {"title", "stage"} for entry in listed["entries"])
    filtered = json.loads(declared({"filters": {"stage": "卡住"}})[2])
    assert filtered["filters"] == {"stage": "卡住"}
    assert all(entry["values"]["stage"] == "卡住" for entry in filtered["entries"])
    searched = json.loads(declared({"query": "动作"})[2])
    assert [entry["title"] for entry in searched["entries"]] == ["动作记录"]
    paged = json.loads(declared({"page_size": 2, "page": 2})[2])
    active_rows = db.execute(
        "SELECT count(*) FROM oams.interface_entries WHERE interface_id = %s AND status_entry = 'active' AND entry_mode = 'live'",
        (action_page,),
    ).fetchone()[0]
    size = max(5, 2)
    assert (paged["page_size"], paged["pages"], paged["total"]) == (size, max(1, (active_rows + size - 1) // size), active_rows), (paged, active_rows)
    assert len(paged["entries"]) == active_rows - (paged["pages"] - 1) * size
    png = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/lqkAAAAASUVORK5CYII=")
    png64 = base64.b64encode(png).decode()
    pdf64 = base64.b64encode(b"%PDF-1.4\n").decode()
    attach_url = f"/v1/interfaces/{action_page}/entries/{action_entry}/files"
    def attach(body, bearer=submit_token, url=attach_url):
        return request(address, "POST", url, bearer=bearer, payload=body)

    assert attach({"filename": "发票.png", "content_base64": ""})[0] == 422
    assert attach({"filename": "x.txt", "content_base64": base64.b64encode(b"not an image").decode()})[0] == 422
    assert attach({"filename": "发票.png", "content_base64": base64.b64encode(png + b"x" * 8_388_608).decode()})[0] == 422
    probe = attach({"filename": "folder/../发票.png", "content_base64": png64})
    assert probe[0] == 201, probe
    attached = json.loads(probe[2])
    assert (attached["content_type"], attached["byte_size"], attached["filename"]) == ("image/png", len(png), "发票.png")
    assert attached["url"] == f"/files/{attached['file_id']}"
    assert attached["sha256"] == hashlib.sha256(png).hexdigest()
    assert (uploads / attached["file_id"]).read_bytes() == png
    assert db.execute(
        "SELECT filename, content_type, byte_size, sha256, uploaded_by, uploaded_via FROM oams.entry_files WHERE file_id = %s",
        (attached["file_id"],),
    ).fetchone() == ("发票.png", "image/png", len(png), attached["sha256"], member, "agent")
    assert db.execute(
        "SELECT reason, after_state, metadata FROM oams.workforce_audit_events WHERE event_type = 'interface_entry.file_attached' AND subject_id = %s",
        (action_entry,),
    ).fetchone() == (
        "通过 填报示例 给「动作记录」挂了一份凭证「发票.png」",
        {"file_id": attached["file_id"], "filename": "发票.png", "content_type": "image/png",
         "byte_size": len(png), "sha256": attached["sha256"]},
        {"app_id": str(submit_app)},
    )
    pdf = json.loads(attach({"filename": "a\x00b.pdf", "content_base64": pdf64})[2])
    assert (pdf["content_type"], pdf["filename"]) == ("application/pdf", "ab.pdf")
    generic = json.loads(attach({"filename": "../", "content_base64": pdf64})[2])
    assert generic["filename"] == "凭证.pdf"
    assert attach({"filename": "发票.png", "content_base64": png64}, bearer=outsider_token)[0] == 403
    assert attach({"filename": "发票.png", "content_base64": png64}, bearer=read_only_token)[0] == 403
    assert attach({"filename": "发票.png", "content_base64": png64},
                  url=f"/v1/interfaces/{page}/entries/{action_entry}/files")[0] == 404
    assert attach({"filename": "发票.png", "content_base64": png64},
                  url=f"/v1/interfaces/{archived_page}/entries/{archived_entry}/files")[0] == 409
    db.execute("REVOKE INSERT ON oams.workforce_audit_events FROM oams_rust_verify")
    try:
        before = sorted(path.name for path in uploads.iterdir())
        assert attach({"filename": "审计失败.png", "content_base64": png64})[0] == 503
        assert sorted(path.name for path in uploads.iterdir()) == before
        assert db.execute("SELECT count(*) FROM oams.entry_files WHERE filename = '审计失败.png'").fetchone() == (0,)
    finally:
        db.execute("GRANT INSERT ON oams.workforce_audit_events TO oams_rust_verify")
    company_position = db.execute(
        "SELECT position_id FROM oams.positions WHERE org_unit_id = %s", (org,),
    ).fetchone()[0]
    db.execute(
        """INSERT INTO oams.work_items (org_unit_id, position_id, title, status, blocked_reason, needs_decision)
           VALUES (%s, %s, '公司待办', 'planned', NULL, false),
                  (%s, %s, '部门阻塞', 'blocked', '等待样品', true),
                  (%s, %s, '部门已完成', 'done', NULL, false)""",
        (org, company_position, department, position, department, position),
    )
    assert request(address, "GET", "/progress", cookie=outsider_cookie)[0] == 403
    db.execute(
        """INSERT INTO oams.permission_grants (subject_type, position_id, resource, action, scope_type, reason)
           VALUES ('position', %s, 'workforce.work_items', 'read', 'all', '迁移验证')""",
        (position,),
    )
    status, _, html = request(address, "GET", "/progress", cookie=outsider_cookie)
    assert status == 200
    assert '<th scope="row">全公司</th><td>2</td><td>1</td><td>1</td><td>2</td><td>1</td>' in html.decode()
    assert f'<a href="/progress/{department}">其他部门</a></th><td>1</td><td>1</td><td>1</td><td>1</td><td>1</td>' in html.decode()
    assert f'/progress/{org}' not in html.decode()
    status, _, detail = request(address, "GET", f"/progress/{department}", cookie=outsider_cookie)
    assert status == 200 and "部门阻塞" in detail.decode() and "等待样品" in detail.decode()
    assert "部门已完成" not in detail.decode()
    assert request(address, "GET", f"/progress/{org}", cookie=outsider_cookie)[0] == 404
    status, _, detail = request(address, "GET", f"/progress/{org}", cookie=cookie)
    assert status == 200 and "公司待办" in detail.decode()
    assert request(address, "GET", "/progress?stale_days=0", cookie=cookie)[0] == 422
    thread = db.execute(
        "INSERT INTO oams.collab_threads (kind, member_a, member_b) VALUES ('dm', %s, %s) RETURNING thread_id",
        tuple(sorted((member, outsider))),
    ).fetchone()[0]
    messages_path = f"/experimental/collab/dm/{thread}/messages"
    assert json.loads(request(address, "GET", messages_path, cookie=cookie)[2]) == []
    db.execute(
        "INSERT INTO oams.collab_messages (thread_id, seq, author_id, body) VALUES (%s, 1, %s, '示例消息')",
        (thread, outsider),
    )
    png = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/lqkAAAAASUVORK5CYII=")
    from oams.files import save_collab

    message_id = db.execute("SELECT message_id FROM oams.collab_messages WHERE thread_id=%s AND seq=1",
                            (thread,)).fetchone()[0]
    with patch.dict(os.environ, {"OAMS_UPLOAD_DIR": str(uploads)}):
        with psycopg.connect(db.info.dsn, row_factory=psycopg.rows.dict_row) as writer:
            file_id = save_collab(writer, message_id=message_id, filename="test.png", data=png)["file_id"]
    image_path = f"/experimental/collab/dm/{thread}/images/{file_id}"
    status, headers, image = request(address, "GET", image_path, cookie=cookie)
    assert status == 200 and image == png and headers["content-type"] == "image/png"
    assert headers["x-content-type-options"] == "nosniff"
    legacy_image = f"/collab/images/{file_id}"
    assert request(address, "GET", legacy_image, cookie=cookie)[2] == png
    assert request(address, "GET", legacy_image)[0] == 401
    status, _, body = request(address, "GET", messages_path, cookie=outsider_cookie)
    assert status == 200 and [item["body"] for item in json.loads(body)] == ["示例消息"]
    assert json.loads(body)[0]["attachments"][0]["url"] == image_path
    browser_path = f"/collab/threads/{thread}"
    assert json.loads(request(address, "GET", "/collab/unread.json")[2]) == {"total": 0}
    assert json.loads(request(address, "GET", "/collab/unread.json", cookie=cookie)[2]) == {"total": 1}
    status, _, rooms_page = request(address, "GET", "/collab", cookie=cookie)
    assert status == 200 and browser_path.encode() in rooms_page
    status, _, thread_page = request(address, "GET", browser_path, cookie=cookie)
    assert json.loads(request(address, "GET", "/collab/unread.json", cookie=cookie)[2]) == {"total": 0}
    assert db.execute(
        "SELECT last_seq FROM oams.collab_reads WHERE thread_id=%s AND member_id=%s", (thread, member),
    ).fetchone() == (1,)
    assert status == 200 and "示例消息" in thread_page.decode() and legacy_image.encode() in thread_page
    browser_csrf = re.search(rb'name="csrf" value="([a-f0-9]+)"', thread_page).group(1).decode()
    assert json.loads(request(address, "GET", messages_path + "?before_seq=1", cookie=cookie)[2]) == []
    stranger = db.execute(
        "INSERT INTO oams.workforce_members (employee_code, display_name, employment_status) VALUES ('OTHER002', '非会话成员', 'active') RETURNING member_id",
    ).fetchone()[0]
    stranger_token, _ = issue(for_member=stranger)
    assert json.loads(request(address, "GET", "/collab/unread.json", cookie=f"oams_session={stranger_token}")[2]) == {"total": 0}
    assert request(address, "GET", browser_path, cookie=f"oams_session={stranger_token}")[0] == 404
    assert request(address, "GET", legacy_image, cookie=f"oams_session={stranger_token}")[0] == 404
    assert request(address, "GET", image_path, cookie=f"oams_session={stranger_token}")[0] == 404
    assert request(address, "GET", messages_path, cookie=f"oams_session={stranger_token}")[0] == 404
    purpose = b"oams:collab-form:v1"
    def message_form(ticket):
        return {"csrf": hmac.digest(ticket.encode(), purpose, "sha256").hex(),
                "body": "示例回复", "client_msg_id": "example-retry"}

    groups = {}
    db.execute("UPDATE oams.interfaces SET position_id=%s WHERE interface_id=%s", (position, page))
    for kind, owner in (("manage", department), ("fill", page)):
        group = db.execute(
            """INSERT INTO oams.collab_threads (kind, org_unit_id, interface_id)
               VALUES (%s, %s, %s) RETURNING thread_id""",
            (kind, owner if kind == "manage" else None, owner if kind == "fill" else None),
        ).fetchone()[0]
        group_path = groups[kind] = f"/experimental/collab/{kind}/{group}/messages"
        assert request(address, "GET", group_path, cookie=cookie)[0] == 200
        assert request(address, "GET", group_path, cookie=f"oams_session={stranger_token}")[0] == 404
        assert request(address, "GET", f"/experimental/collab/dm/{group}/messages", cookie=cookie)[0] == 404
        assert request(address, "POST", group_path, cookie=cookie, form=message_form(token))[0] == 201
        assert request(address, "POST", group_path, cookie=f"oams_session={stranger_token}", form=message_form(stranger_token))[0] == 404
    assert request(address, "GET", groups["fill"], cookie=outsider_cookie)[0] == 200
    browser_form = {**message_form(token), "client_msg_id": "browser-image", "body": ""}
    assert request(address, "POST", groups["fill"], cookie=cookie,
                   form={**browser_form, "csrf": "invalid"}, image=png)[0] == 403
    assert request(address, "POST", groups["fill"], cookie=cookie, form=browser_form, image=b"invalid")[0] == 400
    assert request(address, "POST", groups["fill"], cookie=cookie, form=browser_form, image=png)[0] == 201
    assert request(address, "POST", groups["fill"], cookie=cookie, form=browser_form, image=png)[0] == 200
    fill_browser = f'/collab/threads/{groups["fill"].split("/")[-2]}'
    status, headers, _ = request(address, "POST", fill_browser, cookie=cookie,
                                  form={"csrf": browser_csrf, "body": "网页发送示例"})
    assert status == 303 and headers["location"] == fill_browser
    assert "网页发送示例" in request(address, "GET", fill_browser, cookie=cookie)[2].decode()
    status, _, batch = request(address, "GET", groups["fill"], cookie=cookie)
    attachment, = (attachment for message in json.loads(batch)
                   for attachment in message["attachments"] if attachment["filename"] == "browser.png")
    assert status == 200 and attachment["filename"] == "browser.png"
    assert request(address, "GET", attachment["url"], cookie=cookie)[2] == png
    wrong_thread_image = groups["fill"].removesuffix("/messages") + f"/images/{file_id}"
    assert request(address, "GET", wrong_thread_image, cookie=cookie)[0] == 404
    assert request(address, "GET", groups["manage"], cookie=outsider_cookie)[0] == 404
    db.execute(
        """INSERT INTO oams.permission_grants (subject_type, position_id, resource, action, scope_type, reason)
           VALUES ('position', %s, 'workforce.work_items', 'manage', 'all', '迁移验证')""", (position,),
    )
    assert request(address, "GET", groups["manage"], cookie=outsider_cookie)[0] == 200
    denied_grant = db.execute(
        """INSERT INTO oams.permission_grants (subject_type, position_id, resource, action, scope_type, effect, reason)
           VALUES ('position', %s, 'workforce.work_items', 'manage', 'all', 'deny', '迁移验证')
           RETURNING grant_id""", (position,),
    ).fetchone()[0]
    try:
        assert request(address, "GET", groups["manage"], cookie=outsider_cookie)[0] == 404
        assert request(address, "GET", groups["fill"], cookie=outsider_cookie)[0] == 200
    finally:
        db.execute("UPDATE oams.permission_grants SET revoked_at=now() WHERE grant_id=%s", (denied_grant,))

    assert request(address, "POST", messages_path, cookie=f"oams_session={stranger_token}", form=message_form(stranger_token))[0] == 404
    other_thread = groups["manage"].split("/")[-2]
    db.execute(
        "INSERT INTO oams.collab_messages (thread_id, seq, author_id, body) VALUES (%s, 999, %s, '另一会话的示例消息')",
        (other_thread, member),
    )
    assert request(address, "POST", messages_path, cookie=cookie,
                   form={**message_form(token), "reply_to_seq": 999})[0] == 400
    status, _, body = request(address, "POST", messages_path, cookie=cookie,
                              form={**message_form(token), "reply_to_seq": 1})
    assert status == 201 and json.loads(body) == {"seq": 2}
    status, _, body = request(address, "POST", messages_path, cookie=cookie, form=message_form(token))
    assert status == 200 and json.loads(body) == {"seq": 2}
    assert request(address, "POST", messages_path, cookie=outsider_cookie, form=message_form(outsider_token))[0] == 409
    assert db.execute("SELECT count(*) FROM oams.collab_messages WHERE thread_id = %s", (thread,)).fetchone() == (2,)
    concurrent_form = {**message_form(token), "client_msg_id": "concurrent-retry"}
    with ThreadPoolExecutor(max_workers=2) as workers:
        attempts = [workers.submit(request, address, "POST", messages_path,
                                   cookie=cookie, form=concurrent_form) for _ in range(2)]
        responses = [attempt.result() for attempt in attempts]
    assert sorted(response[0] for response in responses) == [200, 201]
    assert all(json.loads(response[2]) == {"seq": 3} for response in responses)
    assert db.execute("SELECT count(*) FROM oams.collab_messages WHERE thread_id = %s", (thread,)).fetchone() == (3,)
    ai_path = f"/experimental/ai/collab/dm/{thread}/messages"
    ai_app = db.execute("INSERT INTO oams.connected_apps (name) VALUES ('私聊读取示例') RETURNING app_id").fetchone()[0]
    ai_token, _ = issue(provider=f"connected-app:{ai_app}")
    stranger_ai, _ = issue(for_member=stranger, provider=f"connected-app:{ai_app}")
    assert request(address, "GET", ai_path)[0] == 401
    assert request(address, "GET", ai_path, bearer=token)[0] == 404
    for target in (member, stranger):
        db.execute("""INSERT INTO oams.app_authorizations (app_id, member_id, scopes, valid_until, approved_by)
                      VALUES (%s, %s, ARRAY['collab:post'], now() + interval '1 hour', %s)""", (ai_app, target, target))
    assert request(address, "GET", ai_path, bearer=ai_token)[0] == 404
    payload = {"body": "示例 AI 代发", "agent_model": "oams-test", "client_msg_id": "ai-retry",
               "mentions": ["OTHER001", "ADMIN001", str(outsider), " "]}
    ai_groups = [path.replace('/experimental/collab/', '/experimental/ai/collab/')
                 for path in groups.values()]
    for group_path in ai_groups:
        assert request(address, "POST", group_path, bearer=ai_token, payload=payload)[0] == 201
        assert request(address, "POST", group_path, bearer=stranger_ai, payload=payload)[0] == 404
    image_send = {"agent_model": "oams-test", "client_msg_id": "image-retry",
                  "image": {"filename": "folder/sent.png", "content_base64": base64.b64encode(png).decode()}}
    assert request(address, "POST", ai_groups[0], bearer=stranger_ai, payload=image_send)[0] == 404
    invalid_image = {**image_send, "image": {**image_send["image"], "content_base64": "invalid!"}}
    assert request(address, "POST", ai_groups[0], bearer=ai_token, payload=invalid_image)[0] == 400
    parked_uploads = uploads.with_name("uploads-parked")
    uploads.rename(parked_uploads)
    try:
        uploads.touch()
        assert request(address, "POST", ai_groups[0], bearer=ai_token, payload=image_send)[0] == 503
        assert db.execute(
            "SELECT count(*) FROM oams.collab_messages WHERE thread_id=%s AND client_msg_id='image-retry'",
            (ai_groups[0].split('/')[-2],),
        ).fetchone() == (0,)
    finally:
        uploads.unlink(missing_ok=True)
        parked_uploads.rename(uploads)
    for expected in (201, 200):
        assert request(address, "POST", ai_groups[0], bearer=ai_token, payload=image_send)[0] == expected
    sent = db.execute(
        """SELECT f.file_id::text, f.filename, f.sha256 FROM oams.collab_message_files f
           JOIN oams.collab_messages m USING (message_id) WHERE m.thread_id = %s AND m.client_msg_id = 'image-retry'""",
        (ai_groups[0].split('/')[-2],),
    ).fetchall()
    assert len(sent) == 1 and sent[0][1:] == ("sent.png", hashlib.sha256(png).hexdigest())
    sent_id = sent[0][0]
    assert request(address, "POST", ai_path, bearer=ai_token, payload={**payload, "agent_model": " "})[0] == 400
    assert request(address, "POST", ai_path, bearer=stranger_ai, payload=payload)[0] == 404
    assert request(address, "POST", ai_path, bearer=ai_token,
                   payload={**payload, "mentions": ["INVALID999"]})[0] == 400
    assert request(address, "POST", ai_path, bearer=ai_token, payload={**payload, "reply_to_seq": 999})[0] == 400
    for expected in (201, 200):
        status, _, body = request(address, "POST", ai_path, bearer=ai_token,
                                  payload={**payload, "reply_to_seq": 2})
        assert status == expected and json.loads(body) == {"seq": 4}
    assert db.execute(
        "SELECT author_id, author_kind, agent_model FROM oams.collab_messages WHERE thread_id=%s AND seq=4",
        (thread,),
    ).fetchone() == (member, "agent", "oams-test")
    db.execute("UPDATE oams.app_authorizations SET scopes=ARRAY['collab:read'] WHERE app_id=%s", (ai_app,))
    assert request(address, "GET", ai_path, bearer=stranger_ai)[0] == 404
    for group_path in ai_groups:
        assert request(address, "GET", group_path, bearer=ai_token)[0] == 200
        assert request(address, "GET", group_path, bearer=stranger_ai)[0] == 404
    status, _, body = request(address, "GET", ai_path, bearer=ai_token)
    assert status == 200 and [item["seq"] for item in json.loads(body)] == [1, 2, 3, 4]
    assert [item["reply_to_seq"] for item in json.loads(body)] == [None, 1, None, 2]
    from oams.mcp.live import LiveConfig, OamsLive

    current_client = OamsLive(LiveConfig(f"http://{address}", ai_token, uploads / "unused.json"))
    empty_group = db.execute(
        "INSERT INTO oams.org_units (org_code, name, parent_org_unit_id) VALUES ('EMPTY', '未发言部门', %s) RETURNING org_unit_id",
        (org,),
    ).fetchone()[0]
    count_before = db.execute("SELECT count(*) FROM oams.collab_threads").fetchone()
    rooms = current_client.collab_threads()
    assert {room["kind"] for room in rooms} == {"dm", "manage", "fill"}
    assert any(room["thread_id"] is None and room["target"] == {
        "kind": "manage", "org_unit_id": str(empty_group),
    } for room in rooms)
    dm = next(room for room in rooms if room["thread_id"] == str(thread))
    assert dm["target"] == {"kind": "dm", "peer_member_id": str(outsider)} and dm["unread"] == 0
    assert db.execute("SELECT count(*) FROM oams.collab_threads").fetchone() == count_before
    browser_group = db.execute(
        "INSERT INTO oams.org_units (org_code, name, parent_org_unit_id) VALUES ('BROWSER_TEST', '网页示例部门', %s) RETURNING org_unit_id",
        (org,),
    ).fetchone()[0]
    start_path = f"/collab/start/manage/{browser_group}"
    status, _, room_list = request(address, "GET", "/collab", cookie=cookie)
    assert status == 200 and start_path.encode() in room_list
    assert request(address, "GET", start_path, cookie=outsider_cookie)[0] == 404
    status, _, composer = request(address, "GET", start_path, cookie=cookie)
    assert status == 200 and "网页示例部门" in composer.decode()
    first_csrf = re.search(rb'name="csrf" value="([a-f0-9]+)"', composer).group(1).decode()
    assert db.execute("SELECT count(*) FROM oams.collab_threads WHERE org_unit_id=%s", (browser_group,)).fetchone() == (0,)
    assert request(address, "POST", start_path, cookie=cookie, form={"csrf": first_csrf, "body": " "})[0] == 400
    status, headers, _ = request(address, "POST", start_path, cookie=cookie,
                                  form={"csrf": first_csrf, "body": "网页首条消息"})
    assert status == 303
    status, _, first_message = request(address, "GET", headers["location"], cookie=cookie)
    assert status == 200 and "网页首条消息" in first_message.decode()
    assert db.execute("SELECT count(*) FROM oams.collab_threads WHERE org_unit_id=%s", (browser_group,)).fetchone() == (1,)
    assert not OamsLive(LiveConfig(f"http://{address}", stranger_ai, uploads / "unused.json")).collab_threads()
    batch = current_client.collab_messages(str(thread), after_seq=1, limit=2)
    assert request(address, "GET", browser_path + "?before_seq=4", cookie=cookie)[0] == 200
    assert db.execute(
        "SELECT last_seq FROM oams.collab_reads WHERE thread_id=%s AND member_id=%s", (thread, member),
    ).fetchone() == (1,)
    assert batch["thread"] == {"thread_id": str(thread), "kind": "dm", "kind_label": "私聊",
                               "title": "其他部门成员", "subtitle": "", "member_count": None}
    assert [item["seq"] for item in batch["messages"]] == [2, 3]
    assert batch["messages"][0]["author_id"] == str(member)
    for kind, title, subtitle, count in (("manage", "其他部门", "", 1),
                                         ("fill", "<示例页面>", "示例组织", 0)):
        group = groups[kind].split("/")[-2]
        batch = current_client.collab_messages(group, limit=1)
        assert batch["thread"]["kind"] == kind
        assert (batch["thread"]["title"], batch["thread"]["subtitle"],
                batch["thread"]["member_count"]) == (title, subtitle, count)
        assert len(batch["messages"]) == 1
    compat_path = f"/v1/collab/threads/{thread}/messages"
    assert request(address, "GET", compat_path + "?after_seq=-1", bearer=ai_token)[0] == 422
    assert request(address, "GET", compat_path, bearer=stranger_ai)[0] == 404
    assert json.loads(body)[-1]["mentions"] == [str(outsider), str(member)]
    for cursor, expected in (("after_seq=1&limit=2", [2, 3]), ("after_seq=3&limit=2", [4]),
                             ("before_seq=4&limit=2", [2, 3]), ("limit=2", [3, 4])):
        status, _, batch = request(address, "GET", ai_path + "?" + cursor, bearer=ai_token)
        assert status == 200 and [item["seq"] for item in json.loads(batch)] == expected
    assert request(address, "GET", ai_path + "?before_seq=4&after_seq=1", bearer=ai_token)[0] == 400
    assert request(address, "GET", ai_path + "?after_seq=-1", bearer=ai_token)[0] == 400
    assert request(address, "GET", ai_path + "?wait_seconds=1", bearer=ai_token)[0] == 400
    assert request(address, "GET", ai_path + "?after_seq=4&wait_seconds=11", bearer=ai_token)[0] == 400
    status, _, batch = request(address, "GET", ai_path + "?after_seq=4&wait_seconds=1", bearer=ai_token)
    assert status == 200 and json.loads(batch) == []
    with ThreadPoolExecutor(max_workers=1) as worker:
        waiting = worker.submit(request, address, "GET", ai_path + "?after_seq=4&wait_seconds=3", bearer=ai_token)
        time.sleep(0.2)
        assert not waiting.done()
        db.execute("UPDATE oams.app_authorizations SET revoked_at=now() WHERE app_id=%s AND member_id=%s",
                   (ai_app, member))
        assert waiting.result(timeout=4)[0] == 404
    db.execute("UPDATE oams.app_authorizations SET revoked_at=NULL WHERE app_id=%s AND member_id=%s",
               (ai_app, member))
    ai_image_path = image_path.replace("/experimental/", "/experimental/ai/", 1)
    assert json.loads(body)[0]["attachments"][0]["url"] == ai_image_path
    assert request(address, "GET", ai_image_path, bearer=ai_token)[2] == png
    assert request(address, "GET", ai_image_path, bearer=stranger_ai)[0] == 404
    (uploads / str(file_id)).write_bytes(b"x" * len(png))
    assert request(address, "GET", image_path, cookie=cookie)[0] == 404
    (uploads / str(file_id)).write_bytes(png)
    assert request(address, "POST", ai_path, bearer=ai_token, payload=payload)[0] == 404
    db.execute("UPDATE oams.connected_apps SET status='disabled' WHERE app_id=%s", (ai_app,))
    assert request(address, "GET", ai_path, bearer=ai_token)[0] == 404
    db.execute("UPDATE oams.app_authorizations SET scopes=ARRAY['collab:post'] WHERE app_id=%s AND member_id=%s", (ai_app, member))
    assert request(address, "POST", ai_path, bearer=ai_token, payload=payload)[0] == 404
    db.execute("UPDATE oams.connected_apps SET status='active' WHERE app_id=%s", (ai_app,))
    assert request(address, "POST", compat_path, bearer=stranger_ai, payload=payload)[0] == 404
    compat_group = groups["manage"].split("/")[-2]
    original = current_client.collab_post(compat_group, "兼容接口示例", agent_model="oams-test",
                                          client_msg_id="compat-retry", reply_to_seq=1,
                                          image=image_send["image"], mentions=["OTHER001"])
    replay = current_client.collab_post(compat_group, "兼容接口示例", agent_model="oams-test",
                                        client_msg_id="compat-retry", reply_to_seq=1,
                                        image=image_send["image"], mentions=["OTHER001"])
    assert original == replay
    original = original["message"]
    assert original["thread_id"] == compat_group
    assert original["author_kind"] == "agent" and original["author_id"] == str(member)
    assert original["reply_to_seq"] == 1 and original["mentions"] == [str(outsider)]
    assert original["attachments"][0]["filename"] == "sent.png"
    target = {"kind": "manage", "org_unit_id": str(empty_group)}
    assert request(address, "POST", "/v1/collab/messages", bearer=ai_token, payload={
        "target": target, "agent_model": "oams-test", "body": "首次发送", "mentions": ["UNKNOWN999"],
    })[0] == 400
    assert db.execute("SELECT count(*) FROM oams.collab_threads WHERE org_unit_id=%s", (empty_group,)).fetchone() == (0,)
    first = current_client.collab_send(target, "首次发送", agent_model="oams-test", client_msg_id="first-send")
    retry = current_client.collab_send(target, "首次发送", agent_model="oams-test", client_msg_id="first-send")
    assert first == retry and first["message"]["seq"] == 1
    assert request(address, "GET", "/v1/pages?org_code=DEMO", bearer=ai_token)[0] == 403
    mine_path = "/v1/work-items?mine=true&open_only=true"
    assert request(address, "GET", mine_path, bearer=ai_token)[0] == 403
    status, _, mine = request(address, "GET", mine_path, bearer=outsider_token)
    assert status == 200 and [row["title"] for row in json.loads(mine)] == ["部门阻塞"]
    assert request(address, "GET", f"/v1/work-items?org_unit_id={org}", bearer=outsider_token)[0] == 403
    db.execute("UPDATE oams.app_authorizations SET scopes=ARRAY['collab:read','collab:post','entries:read:dept',"
               "'entries:write','work_items:read:dept','reports:submit'] WHERE app_id=%s AND member_id=%s", (ai_app, member))
    work_item, = db.execute("SELECT work_item_id FROM oams.work_items WHERE org_unit_id=%s AND title='公司待办'", (org,)).fetchone()
    report_path = f"/v1/work-items/{work_item}/reports"
    assert request(address, "POST", report_path, bearer=outsider_token, payload={"evidence": "范围验证"})[0] == 403
    assert request(address, "GET", report_path, bearer=outsider_token)[0] == 403
    db.execute("REVOKE INSERT ON oams.workforce_audit_events FROM oams_rust_verify")
    try:
        assert request(address, "POST", report_path, bearer=ai_token, payload={"evidence": "审计失败"})[0] == 503
        assert db.execute("SELECT count(*) FROM oams.work_item_reports WHERE work_item_id=%s", (work_item,)).fetchone() == (0,)
    finally:
        db.execute("GRANT INSERT ON oams.workforce_audit_events TO oams_rust_verify")
    assert request(address, "GET", "/v1/pages?org_code=DEMO", bearer=outsider_token)[0] == 403
    assert request(address, "GET", "/v1/pages?org_code=ABSENT", bearer=ai_token)[0] == 422
    mcp_group = db.execute(
        "INSERT INTO oams.org_units (org_code, name, parent_org_unit_id) VALUES ('MCP_TEST', 'MCP 示例部门', %s) RETURNING org_unit_id",
        (org,),
    ).fetchone()[0]
    mcp_target = {"kind": "manage", "org_unit_id": str(mcp_group)}
    db.execute("UPDATE oams.app_authorizations SET scopes=scopes || ARRAY['interfaces:draft','interfaces:review'] WHERE app_id=%s AND member_id=%s",
               (ai_app, member))
    asyncio.run(verify_mcp(address, ai_token, uploads.parent, mcp_target, first["message"]["thread_id"],
                            action_page, action_entry, descriptor))
    assert db.execute("SELECT status FROM oams.work_items WHERE work_item_id=%s", (work_item,)).fetchone() == ("planned",)
    db.execute("UPDATE oams.app_authorizations SET scopes=array_remove(scopes, 'work_items:read:dept') WHERE app_id=%s AND member_id=%s", (ai_app, member))
    assert request(address, "GET", mine_path, bearer=ai_token)[0] == 403
    assert db.execute(
        """SELECT m.seq, m.body FROM oams.collab_messages m JOIN oams.collab_threads t USING (thread_id)
           WHERE t.kind = 'manage' AND t.org_unit_id = %s""", (mcp_group,),
    ).fetchall() == [(1, "MCP 示例消息")]
    db.execute("UPDATE oams.app_authorizations SET revoked_at=now() WHERE app_id=%s AND member_id=%s", (ai_app, member))
    assert request(address, "GET", ai_path, bearer=ai_token)[0] == 404
    assert request(address, "POST", ai_path, bearer=ai_token, payload=payload)[0] == 404
    assert db.execute("SELECT count(*) FROM oams.collab_messages WHERE thread_id=%s", (thread,)).fetchone() == (4,)
    assert request(address, "GET", browser_path, cookie=cookie)[0] == 200
    assert request(address, "GET", browser_path + "?before_seq=3", cookie=cookie)[0] == 200
    assert db.execute(
        "SELECT last_seq FROM oams.collab_reads WHERE thread_id=%s AND member_id=%s", (thread, member),
    ).fetchone() == (4,)
    db.execute("UPDATE oams.collab_threads SET status = 'closed' WHERE thread_id = %s", (thread,))
    assert request(address, "GET", messages_path, cookie=cookie)[0] == 404
    assert request(address, "POST", messages_path, cookie=cookie, form=message_form(token))[0] == 404
    assert request(address, "GET", page_path, cookie=outsider_cookie)[0] == 404
    assert page_path.encode() not in request(address, "GET", "/departments", cookie=outsider_cookie)[2]
    definition_path = f"/v1/interfaces/{page}"
    assert request(address, "GET", definition_path, bearer=outsider_token)[0] == 403
    db.execute(
        "INSERT INTO oams.interface_access (owner_org_unit_id, slug, org_unit_id, can_read, can_base) VALUES (%s, 'example', %s, false, true)",
        (org, department),
    )
    status, _, definition = request(address, "GET", definition_path, bearer=outsider_token)
    assert status == 200
    definition = json.loads(definition)
    assert definition["can_base"] and not definition["can_read"]
    status, _, profile = request(address, "GET", "/v1/me", bearer=outsider_token)
    assert status == 200
    profile = json.loads(profile)
    assert [unit["org_code"] for unit in profile["writable_org_units"]] == ["OTHER"]
    reference = next(row for row in profile["reference_pages"] if row["interface_id"] == str(page))
    assert reference["can_base"] and not reference["can_read"]
    assert request(address, "GET", page_path, cookie=outsider_cookie)[0] == 404
    db.execute(
        "UPDATE oams.interface_access SET can_read = true WHERE owner_org_unit_id = %s AND slug = 'example' AND org_unit_id = %s",
        (org, department),
    )
    assert request(address, "GET", page_path, cookie=outsider_cookie)[0] == 200
    status, _, directory = request(address, "GET", "/departments", cookie=outsider_cookie)
    assert status == 200 and page_path.encode() in directory
    outsider_csrf = hmac.digest(outsider_token.encode(), b"oams:interface-form:v1", "sha256").hex()
    assert request(address, "POST", page_path, cookie=outsider_cookie, form={**form, "csrf": outsider_csrf})[0] == 403
    assert db.execute("SELECT count(*) FROM oams.interface_entries WHERE interface_id = %s", (page,)).fetchone()[0] == 2
    # 故意让审计写入失败，验证记录不会单独落库。
    db.execute("REVOKE INSERT ON oams.workforce_audit_events FROM oams_rust_verify")
    try:
        assert request(address, "POST", page_path, cookie=cookie, form=form)[0] == 503, request(address, "POST", page_path, cookie=cookie, form=form)
        assert db.execute(
            "SELECT count(*) FROM oams.interface_entries WHERE interface_id = %s", (page,),
        ).fetchone()[0] == 2
    finally:
        db.execute("GRANT INSERT ON oams.workforce_audit_events TO oams_rust_verify")
    pending = db.execute(
        """INSERT INTO oams.interfaces (org_unit_id, slug, name, status, schema_version, descriptor, review_stage)
           VALUES (%s, 'pending-example', '待审示例', 'pending', '0.2', '{}', 'company') RETURNING interface_id""",
        (org,),
    ).fetchone()[0]
    review_path = f"/reviews/{pending}/reject"
    review_purpose = b"oams:review-form:v1"
    review_form = {"csrf": hmac.digest(token.encode(), review_purpose, "sha256").hex(),
                   "note": "补充处理依据", "reason_code": "DATA_RULE_VIOLATION"}
    outside_review = {**review_form, "csrf": hmac.digest(outsider_token.encode(), review_purpose, "sha256").hex()}
    assert request(address, "POST", review_path, cookie=outsider_cookie, form=outside_review)[0] == 404
    assert request(address, "POST", review_path, cookie=cookie, form={**review_form, "csrf": csrf})[0] == 403
    status, headers, _ = request(address, "POST", review_path, cookie=cookie, form=review_form)
    assert status == 303 and headers["location"] == "/reviews?saved=rejected"
    assert request(address, "POST", review_path, cookie=cookie, form=review_form)[0] == 404
    assert db.execute("SELECT status, review_stage, reviewed_by FROM oams.interfaces WHERE interface_id = %s", (pending,)).fetchone() == ("draft", "department", member)
    assert db.execute("SELECT after_state FROM oams.workforce_audit_events WHERE subject_id = %s AND event_type = 'interface.rejected'", (pending,)).fetchall() == [({"to": "draft", "review_code": "DATA_RULE_VIOLATION", "from_stage": "company", "acting": "company"},)]
    db.execute(
        """INSERT INTO oams.permission_grants (subject_type, position_id, resource, action, scope_type, reason)
           VALUES ('position', %s, 'workforce.interfaces', 'review', 'all', '迁移验证')""",
        (position,),
    )
    own_pending = db.execute(
        """INSERT INTO oams.interfaces (org_unit_id, slug, name, status, schema_version, descriptor)
           VALUES (%s, 'department-review', '部门待审示例', 'pending', '0.2', '{}') RETURNING interface_id""",
        (department,),
    ).fetchone()[0]
    own_review_path = f"/reviews/{own_pending}/reject"
    db.execute("REVOKE INSERT ON oams.workforce_audit_events FROM oams_rust_verify")
    try:
        assert request(address, "POST", own_review_path, cookie=outsider_cookie, form=outside_review)[0] == 503
        assert db.execute("SELECT status FROM oams.interfaces WHERE interface_id = %s", (own_pending,)).fetchone() == ("pending",)
    finally:
        db.execute("GRANT INSERT ON oams.workforce_audit_events TO oams_rust_verify")
    assert request(address, "POST", own_review_path, cookie=outsider_cookie, form=outside_review)[0] == 303
    assert db.execute(
        "SELECT actor_member_id, after_state->>'acting' FROM oams.workforce_audit_events WHERE subject_id = %s AND event_type = 'interface.rejected'",
        (own_pending,),
    ).fetchall() == [(outsider, "department")]
    public_first = db.execute(
        """INSERT INTO oams.interfaces (org_unit_id, slug, name, status, schema_version, descriptor, review_stage)
           VALUES (%s, 'rust-final', 'Rust 终审', 'pending', '0.2', '{"meta":{"visibility":"public"}}', 'company')
           RETURNING interface_id""", (department,),
    ).fetchone()[0]
    public_path = f"/reviews/{public_first}/approve"
    assert request(address, "GET", "/reviews")[1]["location"] == "/login?next=/reviews"
    assert request(address, "GET", "/reviews", cookie=f"oams_session={stranger_token}")[0] == 403
    status, _, queue = request(address, "GET", "/reviews", cookie=outsider_cookie)
    assert status == 200 and str(public_first).encode() not in queue
    status, _, queue = request(address, "GET", "/reviews", cookie=cookie)
    assert status == 200 and str(public_first).encode() in queue
    preview = f"/reviews/{public_first}/preview"
    assert preview.encode() in queue
    assert request(address, "GET", preview, cookie=outsider_cookie)[0] == 404
    status, _, review_page = request(address, "GET", preview, cookie=cookie)
    assert status == 200 and public_path.encode() in review_page
    assert f"/reviews/{public_first}/reject".encode() in review_page
    review_form["csrf"] = re.search(rb'name="csrf" value="([a-f0-9]+)"', review_page).group(1).decode()
    status, _, preview_html = request(address, "GET", f"/reviews/{page}/preview", cookie=cookie)
    assert status == 200 and "字段预览" in preview_html.decode()
    assert "样品确认" not in preview_html.decode()
    assert b'action="/reviews/' not in preview_html
    preview_path = f"/reviews/{blocked_page}/preview"
    status, _, overview_preview = request(address, "GET", preview_path, cookie=cookie)
    assert status == 200 and "概览说明" in overview_preview.decode()
    assert f'href="{preview_path}?tab=report"' in overview_preview.decode()
    status, _, report_preview = request(address, "GET", preview_path + "?tab=report", cookie=cookie)
    assert status == 200 and "&lt;说明&gt;" in report_preview.decode()
    assert "<fieldset disabled><legend>填报示例</legend>" in report_preview.decode()
    assert b'<input type="number" min="0" max="100" value="45">' in report_preview
    assert b'name="csrf"' not in report_preview and "等待样品" not in report_preview.decode()
    assert request(address, "POST", public_path, cookie=outsider_cookie, form=outside_review)[0] == 404
    status, headers, _ = request(address, "POST", public_path, cookie=cookie, form=review_form)
    assert status == 303 and headers["location"] == "/reviews?saved=approved"
    assert db.execute(
        "SELECT status, visibility, review_stage, reviewed_by FROM oams.interfaces WHERE interface_id=%s", (public_first,),
    ).fetchone() == ("active", "public", "company", member)
    escalated = db.execute(
        """INSERT INTO oams.interfaces (org_unit_id, slug, name, status, schema_version, descriptor)
           VALUES (%s, 'escalate-example', '终审示例', 'pending', '0.2',
                   '{"meta":{"visibility":"public"}}') RETURNING interface_id""",
        (department,),
    ).fetchone()[0]
    escalate_path = f"/reviews/{escalated}/approve"
    db.execute("UPDATE oams.interfaces SET created_by=%s WHERE interface_id=%s", (outsider, own_pending))
    submission = f"/departments/{department}/{own_pending}/submit-review"
    purpose = b"oams:page-form:v1"
    submit_form = {"review_csrf": hmac.digest(outsider_token.encode(), purpose, "sha256").hex()}
    admin_form = {"review_csrf": hmac.digest(token.encode(), purpose, "sha256").hex()}
    assert request(address, "POST", submission, cookie=cookie, form=admin_form)[0] == 404
    assert request(address, "POST", submission, cookie=outsider_cookie,
                   form={"review_csrf": outside_review["csrf"]})[0] == 403
    status, _, body = request(address, "POST", submission, cookie=outsider_cookie, form=submit_form)
    assert status == 422 and json.loads(body)["problems"]
    assert db.execute("SELECT status FROM oams.interfaces WHERE interface_id=%s", (own_pending,)).fetchone() == ("draft",)
    assert db.execute("SELECT count(*) FROM oams.workforce_audit_events WHERE subject_id=%s AND event_type='interface.review_requested'", (own_pending,)).fetchone() == (0,)
    definition = {
        "schema_version": "0.2", "interface_id": str(own_pending), "name": "待审示例",
        "org_unit_code": "OTHER", "position_codes": ["OTHER_LEAD"],
        "modules": [{"key": "progress", "type": "progress_row"}],
        "fields": [{"key": name, "label": name, "type": kind, "map_to": name,
                    "aggregatable": True, "example": example, **extra}
                   for name, kind, example, extra in (
                       ("title", "text", "样品", {}), ("status", "enum", "待办", {"options": ["待办"]}),
                       ("evidence", "text", "依据", {}))],
        "status_map": {"待办": "planned"}, "rules": {}, "meta": {"visibility": "department"},
    }
    create_path = f"/departments/{org}/new"
    create_form = {"csrf": admin_form["review_csrf"], "slug": "example", "name": "新版草稿",
                   "descriptor_text": json.dumps({**definition, "org_unit_code": "DEMO"})}
    reference_path = f"/departments/{department}/new"
    reference_form = {"csrf": submit_form["review_csrf"], "slug": "reference-example",
                      "name": "参考草稿", "descriptor_text": json.dumps(definition), "based_on": str(page)}
    db.execute("UPDATE oams.interface_access SET can_base=false WHERE owner_org_unit_id=%s AND slug='example' AND org_unit_id=%s",
               (org, department))
    assert request(address, "GET", page_path, cookie=outsider_cookie)[0] == 200
    assert request(address, "POST", reference_path, cookie=outsider_cookie, form=reference_form)[0] == 404
    db.execute("UPDATE oams.interface_access SET can_read=false, can_base=true WHERE owner_org_unit_id=%s AND slug='example' AND org_unit_id=%s",
               (org, department))
    assert request(address, "GET", page_path, cookie=outsider_cookie)[0] == 404
    status, _, body = request(address, "POST", reference_path, cookie=outsider_cookie, form=reference_form)
    assert status == 201
    reference_draft = json.loads(body)["interface_id"]
    assert db.execute("SELECT based_on, status FROM oams.interfaces WHERE interface_id=%s",
                      (reference_draft,)).fetchone() == (page, "draft")
    db.execute("UPDATE oams.interface_access SET can_read=true WHERE owner_org_unit_id=%s AND slug='example' AND org_unit_id=%s",
               (org, department))
    assert request(address, "POST", create_path, cookie=outsider_cookie,
                   form={**create_form, "csrf": submit_form["review_csrf"]})[0] == 404
    assert request(address, "POST", create_path, cookie=cookie,
                   form={**create_form, "descriptor_text": "{}"})[0] == 422
    db.execute("REVOKE INSERT ON oams.workforce_audit_events FROM oams_rust_verify")
    try:
        assert request(address, "POST", create_path, cookie=cookie, form=create_form)[0] == 503
        assert db.execute(
            "SELECT count(*) FROM oams.interfaces WHERE org_unit_id=%s AND slug='example' AND status='draft'",
            (org,),
        ).fetchone() == (0,)
    finally:
        db.execute("GRANT INSERT ON oams.workforce_audit_events TO oams_rust_verify")
    status, _, form_html = request(address, "GET", create_path, cookie=cookie)
    assert status == 200 and b'name="descriptor_text"' in form_html
    assert request(address, "GET", create_path, cookie=outsider_cookie)[0] == 404
    create_form["csrf"] = re.search(rb'name="csrf" value="([a-f0-9]+)"', form_html).group(1).decode()
    status, headers, _ = request(address, "POST", create_path, cookie=cookie, form=create_form, accept="text/html")
    assert status == 303
    draft_path = headers["location"]
    draft_id = draft_path.split('/')[-2]
    status, _, draft_html = request(address, "GET", draft_path, cookie=cookie)
    assert status == 200 and b'/submit-review' in draft_html
    assert request(address, "GET", draft_path, cookie=outsider_cookie)[0] == 404
    status, _, directory = request(address, "GET", "/departments", cookie=cookie)
    assert status == 200 and draft_path.encode() in directory and create_path.encode() in directory
    status, _, directory = request(address, "GET", "/departments", cookie=outsider_cookie)
    assert status == 200 and draft_path.encode() not in directory and create_path.encode() not in directory
    assert request(address, "POST", create_path, cookie=cookie, form=create_form)[0] == 409
    assert db.execute("SELECT status, version_no, based_on FROM oams.interfaces WHERE interface_id=%s",
                      (draft_id,)).fetchone() == ("draft", 2, page)
    assert db.execute("SELECT status FROM oams.interfaces WHERE interface_id=%s", (page,)).fetchone() == ("active",)
    assert db.execute("SELECT actor_member_id FROM oams.workforce_audit_events WHERE subject_id=%s AND event_type='interface.created'",
                      (draft_id,)).fetchall() == [(member,)]
    draft_csrf = re.search(rb'name="review_csrf" value="([a-f0-9]+)"', draft_html).group(1).decode()
    status, headers, _ = request(address, "POST", draft_path.removesuffix('/draft') + '/submit-review',
                                  cookie=cookie, form={"review_csrf": draft_csrf})
    assert status == 303 and headers["location"] == draft_path
    status, _, pending_html = request(address, "GET", draft_path, cookie=cookie)
    assert status == 200 and b'/withdraw-review' in pending_html
    withdrawal_csrf = re.search(rb'name="review_csrf" value="([a-f0-9]+)"', pending_html).group(1).decode()
    status, headers, _ = request(address, "POST", draft_path.removesuffix('/draft') + '/withdraw-review',
                                  cookie=cookie, form={"review_csrf": withdrawal_csrf})
    assert status == 303 and headers["location"] == draft_path
    assert b'/submit-review' in request(address, "GET", draft_path, cookie=cookie)[2]
    assert request(address, "GET", page_path, cookie=cookie)[0] == 200
    related = {**definition, "fields": [*definition["fields"], {
        "key": "link", "label": "关联记录", "type": "relation", "map_to": "parent_ref",
        "aggregatable": False, "example": "示例记录", "params": {"target": "example"},
    }]}
    db.execute("UPDATE oams.interfaces SET descriptor=%s WHERE interface_id=%s",
               (psycopg.types.json.Jsonb(related), own_pending))
    status, _, body = request(address, "POST", submission, cookie=outsider_cookie, form=submit_form)
    assert status == 422 and ["DATA_RULE_VIOLATION", "fields[link]"] in json.loads(body)["problems"]
    assert db.execute("SELECT count(*) FROM oams.workforce_audit_events WHERE subject_id=%s AND event_type='interface.review_requested'", (own_pending,)).fetchone() == (0,)
    db.execute("UPDATE oams.interfaces SET descriptor=%s WHERE interface_id=%s",
               (psycopg.types.json.Jsonb(definition), own_pending))
    db.execute("REVOKE INSERT ON oams.workforce_audit_events FROM oams_rust_verify")
    try:
        assert request(address, "POST", submission, cookie=outsider_cookie, form=submit_form)[0] == 503
        assert db.execute("SELECT status FROM oams.interfaces WHERE interface_id=%s", (own_pending,)).fetchone() == ("draft",)
    finally:
        db.execute("GRANT INSERT ON oams.workforce_audit_events TO oams_rust_verify")
    assert request(address, "POST", submission, cookie=outsider_cookie, form=submit_form)[0] == 303
    assert request(address, "POST", submission, cookie=outsider_cookie, form=submit_form)[0] == 404
    assert db.execute(
        "SELECT actor_member_id, after_state FROM oams.workforce_audit_events WHERE subject_id=%s AND event_type='interface.review_requested'",
        (own_pending,),
    ).fetchall() == [(outsider, {"from": "draft", "to": "pending"})]
    withdrawal = submission.replace("submit-review", "withdraw-review")
    # 这份草稿保留了上一轮的退回意见，重新送审后仍不能撤回。
    assert request(address, "POST", withdrawal, cookie=outsider_cookie, form=submit_form)[0] == 404
    new_draft = db.execute(
        """INSERT INTO oams.interfaces (org_unit_id, slug, name, schema_version, descriptor, created_by)
           VALUES (%s, 'withdraw-example', '撤回示例', '0.2', %s, %s) RETURNING interface_id""",
        (department, psycopg.types.json.Jsonb({**definition, "interface_id": str(uuid.uuid4())}), outsider),
    ).fetchone()[0]
    new_path = f"/departments/{department}/{new_draft}"
    assert request(address, "POST", new_path + "/submit-review", cookie=outsider_cookie, form=submit_form)[0] == 303
    status, headers, _ = request(address, "POST", new_path + "/withdraw-review", cookie=outsider_cookie, form=submit_form)
    assert status == 303 and headers["location"] == new_path + "/draft"
    assert request(address, "POST", new_path + "/withdraw-review", cookie=outsider_cookie, form=submit_form)[0] == 404
    assert db.execute("SELECT status, review_stage FROM oams.interfaces WHERE interface_id=%s", (new_draft,)).fetchone() == ("draft", "department")
    assert db.execute("SELECT after_state FROM oams.workforce_audit_events WHERE subject_id=%s AND event_type='interface.review_withdrawn'", (new_draft,)).fetchall() == [({"from": "pending", "to": "draft"},)]
    db.execute("REVOKE INSERT ON oams.workforce_audit_events FROM oams_rust_verify")
    try:
        assert request(address, "POST", escalate_path, cookie=outsider_cookie, form=outside_review)[0] == 503
        assert db.execute("SELECT review_stage FROM oams.interfaces WHERE interface_id=%s", (escalated,)).fetchone() == ("department",)
    finally:
        db.execute("GRANT INSERT ON oams.workforce_audit_events TO oams_rust_verify")
    status, headers, _ = request(address, "POST", f"/reviews/{escalated}/approve",
                                  cookie=outsider_cookie, form=outside_review)
    assert status == 303 and headers["location"] == "/reviews?saved=passed"
    assert request(address, "POST", escalate_path, cookie=outsider_cookie, form=outside_review)[0] == 404
    assert db.execute(
        "SELECT status, review_stage, reviewed_by FROM oams.interfaces WHERE interface_id=%s", (escalated,),
    ).fetchone() == ("pending", "company", None)
    first = db.execute(
        """INSERT INTO oams.interfaces (org_unit_id, slug, name, status, schema_version, descriptor)
           SELECT %s, 'first-approval', '首版示例', 'pending', schema_version, descriptor
           FROM oams.interfaces WHERE interface_id = %s RETURNING interface_id""",
        (department, page),
    ).fetchone()[0]
    approve_path = f"/reviews/{first}/approve"
    assert request(address, "POST", approve_path, cookie=f"oams_session={stranger_token}",
                   form={**review_form, "csrf": hmac.digest(stranger_token.encode(), review_purpose, "sha256").hex()})[0] == 404
    db.execute("REVOKE INSERT ON oams.workforce_audit_events FROM oams_rust_verify")
    try:
        assert request(address, "POST", approve_path, cookie=outsider_cookie, form=outside_review)[0] == 503
        assert db.execute("SELECT status FROM oams.interfaces WHERE interface_id=%s", (first,)).fetchone() == ("pending",)
    finally:
        db.execute("GRANT INSERT ON oams.workforce_audit_events TO oams_rust_verify")
    assert request(address, "POST", approve_path, cookie=outsider_cookie, form=outside_review)[0] == 303
    assert request(address, "POST", approve_path, cookie=outsider_cookie, form=outside_review)[0] == 404
    assert db.execute(
        """SELECT status, reviewed_by, descriptor->'meta'->'review'->>'reviewed_by'
           FROM oams.interfaces WHERE interface_id=%s""", (first,),
    ).fetchone() == ("active", outsider, "OTHER001")
    assert db.execute(
        "SELECT actor_member_id, after_state->>'acting' FROM oams.workforce_audit_events WHERE subject_id=%s AND event_type='interface.approved'",
        (first,),
    ).fetchall() == [(outsider, "department")]
    replacement = db.execute(
        """INSERT INTO oams.interfaces (org_unit_id, slug, name, status, schema_version, descriptor, version_no)
           SELECT org_unit_id, slug, name, 'pending', schema_version, descriptor, version_no + 1
           FROM oams.interfaces WHERE interface_id = %s RETURNING interface_id""", (first,),
    ).fetchone()[0]
    revision_path = f"/reviews/{replacement}/approve"
    db.execute("REVOKE INSERT ON oams.workforce_audit_events FROM oams_rust_verify")
    try:
        assert request(address, "POST", revision_path, cookie=outsider_cookie, form=outside_review)[0] == 503
        assert db.execute("SELECT status FROM oams.interfaces WHERE interface_id=%s", (first,)).fetchone() == ("active",)
        assert db.execute("SELECT status FROM oams.interfaces WHERE interface_id=%s", (replacement,)).fetchone() == ("pending",)
    finally:
        db.execute("GRANT INSERT ON oams.workforce_audit_events TO oams_rust_verify")
    assert request(address, "POST", revision_path, cookie=outsider_cookie, form=outside_review)[0] == 303
    assert db.execute("SELECT status FROM oams.interfaces WHERE interface_id=%s", (first,)).fetchone() == ("archived",)
    assert db.execute("SELECT status FROM oams.interfaces WHERE interface_id=%s", (replacement,)).fetchone() == ("active",)
    old_link = f"/departments/{department}/{first}"
    slug = db.execute("SELECT slug FROM oams.interfaces WHERE interface_id=%s", (replacement,)).fetchone()[0]
    stable_link = f"/pages/OTHER/{slug}"
    status, headers, _ = request(address, "GET", stable_link, cookie=outsider_cookie)
    assert status == 303 and headers["location"] == f"/departments/{department}/{replacement}"
    assert request(address, "GET", stable_link, cookie=f"oams_session={stranger_token}")[0] == 404
    status, headers, _ = request(address, "GET", old_link, cookie=outsider_cookie)
    assert status == 303 and headers["location"] == f"/departments/{department}/{replacement}?archived=1"
    assert request(address, "GET", headers["location"], cookie=outsider_cookie)[0] == 200
    status, headers, _ = request(address, "GET", old_link, cookie=f"oams_session={stranger_token}")
    assert status == 404 and "location" not in headers
    assert request(address, "POST", old_link, cookie=outsider_cookie,
                   form={**form, "csrf": outsider_csrf})[0] == 404
    assert db.execute(
        "SELECT count(*) FROM oams.interface_entries WHERE interface_id IN (%s, %s)",
        (first, replacement),
    ).fetchone() == (0,)
    assert db.execute(
        "SELECT after_state FROM oams.workforce_audit_events WHERE subject_id=%s AND event_type='interface.approved'",
        (replacement,),
    ).fetchall() == [({"to": "active", "version_no": 2, "stage": "department", "acting": "department", "changes": 0},)]
    changed = db.execute(
        """INSERT INTO oams.interfaces (org_unit_id, slug, name, status, schema_version, descriptor, version_no)
           SELECT org_unit_id, slug, '改版示例', 'pending', schema_version,
                  descriptor || '{"name":"改版示例"}'::jsonb, version_no + 1
           FROM oams.interfaces WHERE interface_id = %s RETURNING interface_id""", (replacement,),
    ).fetchone()[0]
    status, _, summary_html = request(address, "GET", f"/reviews/{changed}/preview", cookie=outsider_cookie)
    assert status == 200 and "1 处提示级变化" in summary_html.decode()
    status, headers, _ = request(address, "POST", f"/reviews/{changed}/approve",
                                  cookie=outsider_cookie, form=outside_review)
    assert status == 303 and headers["location"] == "/reviews?saved=approved"
    assert db.execute("SELECT status FROM oams.interfaces WHERE interface_id=%s", (replacement,)).fetchone() == ("archived",)
    assert db.execute("SELECT status FROM oams.interfaces WHERE interface_id=%s", (changed,)).fetchone() == ("active",)
    assert db.execute(
        "SELECT after_state->>'changes', reason FROM oams.workforce_audit_events WHERE subject_id=%s AND event_type='interface.approved'",
        (changed,),
    ).fetchall() == [("1", "补充处理依据｜1 处提示级变化（叫法、顺序之类）")]
    from_reference = db.execute(
        """INSERT INTO oams.interfaces (org_unit_id, slug, name, status, schema_version, descriptor, version_no, based_on)
           SELECT current.org_unit_id, current.slug, reference.name, 'pending', reference.schema_version,
                  reference.descriptor, current.version_no + 1, reference.interface_id
           FROM oams.interfaces current CROSS JOIN oams.interfaces reference
           WHERE current.interface_id = %s AND reference.interface_id = %s RETURNING interface_id""",
        (changed, first),
    ).fetchone()[0]
    status, headers, _ = request(address, "POST", f"/reviews/{from_reference}/approve",
                                  cookie=outsider_cookie, form=outside_review)
    assert status == 303 and headers["location"] == "/reviews?saved=approved"
    assert db.execute("SELECT status FROM oams.interfaces WHERE interface_id=%s", (changed,)).fetchone() == ("archived",)
    assert db.execute("SELECT status FROM oams.interfaces WHERE interface_id=%s", (from_reference,)).fetchone() == ("active",)
    assert db.execute(
        "SELECT after_state->>'changes', reason FROM oams.workforce_audit_events WHERE subject_id=%s AND event_type='interface.approved'",
        (from_reference,),
    ).fetchall() == [("0", "补充处理依据｜这一版与在线版本没有差异")]
    assert db.execute(
        "SELECT after_state FROM oams.workforce_audit_events WHERE subject_id=%s AND event_type='interface.review_stage_passed'",
        (escalated,),
    ).fetchall() == [({"from": "department", "to": "company", "stage": "department",
                     "version_no": 1, "acting": "department"},)]
    db.execute("UPDATE oams.interfaces SET status = 'archived' WHERE interface_id = %s", (page,))
    assert request(address, "GET", page_path, cookie=cookie)[0] == 404
    assert request(address, "GET", groups["fill"], cookie=cookie)[0] == 404
    for _ in range(2):
        status, headers, _ = request(address, "POST", "/logout", cookie=cookie)
        assert status == 302 and "Max-Age=0" in headers["set-cookie"]
    assert request(address, "GET", "/session", cookie=cookie)[0] == 401
    status, headers, _ = request(address, "GET", "/departments", cookie=cookie)
    assert status == 303 and headers["location"] == "/login?next=/departments"
    assert db.execute(
        "SELECT actor_member_id FROM oams.workforce_audit_events WHERE event_type = 'session.revoked' AND subject_id = %s",
        (session,),
    ).fetchall() == [(member,)]

    app = db.execute("INSERT INTO oams.connected_apps (name) VALUES ('示例应用') RETURNING app_id").fetchone()[0]
    app_token, _ = issue(provider=f"connected-app:{app}")
    assert request(address, "GET", "/login?" + urlencode({"token": app_token}))[0] == 302
    db.execute("UPDATE oams.connected_apps SET status='disabled' WHERE app_id = %s", (app,))
    expired, _ = issue(expires="-1 hour")
    revoked, _ = issue(revoked=True)
    rotated, _ = issue(version=2)
    for invalid in (secrets.token_urlsafe(40), expired, revoked, rotated, app_token):
        status, headers, body = request(address, "POST", "/login", form={"token": invalid})
        assert status == 200 and "set-cookie" not in headers
        assert "令牌无效" in body.decode() and invalid.encode() not in body
    db.execute("UPDATE oams.interfaces SET status = 'active' WHERE interface_id = %s", (page,))
    db.execute(
        """INSERT INTO oams.interface_entries (interface_id, title, reported_by, entry_mode)
           VALUES (%s, '草稿不显示', %s, 'draft')""", (page, member),
    )
    db.execute(
        """INSERT INTO oams.interface_entries (interface_id, title, reported_by, status_entry, retracted_by, retracted_at)
           VALUES (%s, '撤回不显示', %s, 'retracted', %s, now())""", (page, member, member),
    )
    visible_entry, = db.execute("INSERT INTO oams.interface_entries (interface_id,title,status,reported_by,entry_mode) VALUES (%s,'接口读取验证','done',%s,'live') RETURNING entry_id", (page, member)).fetchone()
    reading_token = issue()[0]
    status, _, visible_entries = request(address, "GET", f"/v1/interfaces/{page}/entries", bearer=reading_token)
    assert status == 200
    visible_entries = json.loads(visible_entries)
    assert visible_entries["count"] == 4, visible_entries
    assert {row["values"]["title"] for row in visible_entries["entries"]} == {"接口读取验证", "样品确认", "草稿不显示", "AI创建记录"}
    assert "reported_by" not in visible_entries["entries"][0]
    assert request(address, "GET", f"/v1/interfaces/{page}/entries", bearer=ai_token)[0] == 403
    db.execute("DELETE FROM oams.interface_entries WHERE entry_id=%s", (visible_entry,))
    for owner, slug, title, version in ((org, "example", "旧版正式记录", 0),
                                        (department, "example", "其他部门记录", 1)):
        db.execute(
            """WITH old_page AS (
                 INSERT INTO oams.interfaces (org_unit_id, slug, name, status, schema_version, descriptor, version_no)
                 VALUES (%s, %s, '历史测试页', 'archived', '0.2', '{}', %s) RETURNING interface_id
               ) INSERT INTO oams.interface_entries (interface_id, title, reported_by)
               SELECT interface_id, %s, %s FROM old_page""",
            (owner, slug, version, title, member),
        )
    definition = db.execute("SELECT descriptor FROM oams.interfaces WHERE interface_id=%s", (page,)).fetchone()[0]
    definition["metrics"] = [
        {"metric_key": "dept.DEMO.total", "mode": "emit", "agg": "count",
         "from_field": "title", "label": "正式条数", "unit": "条"},
        {"metric_key": "dept.DEMO.done", "mode": "emit", "agg": "count",
         "from_field": "title", "where_status": "done", "label": "已完成条数"},
        {"metric_key": "dept.DEMO.blocked", "mode": "emit", "agg": "count",
         "from_field": "title", "where_status": "blocked", "label": "阻塞条数"},
        {"metric_key": "dept.DEMO.distinct", "mode": "emit", "agg": "count_distinct",
         "from_field": "title", "label": "不同标题数"},
        {"metric_key": "dept.DEMO.empty", "mode": "emit", "agg": "sum",
         "from_field": "title", "label": "无有效数值"},
    ]
    definition["modules"].extend([
        {"type": "metric_card", "params": {"metric_key": "dept.DEMO.total"}},
        {"type": "metric_grid", "params": {"metric_keys": ["dept.DEMO.done", "dept.DEMO.empty"]}},
        {"type": "status_chart", "params": {"title": "记录状态"}},
        {"type": "flow_strip", "params": {"labels": ["已登记", "待复核"], "metrics": ["dept.DEMO.total"]}},
    ])
    db.execute("UPDATE oams.interfaces SET descriptor=%s WHERE interface_id=%s",
               (psycopg.types.json.Jsonb(definition), page))
    status, _, page_html = request(address, "GET", page_path, cookie=f"oams_session={reading_token}")
    assert status == 200 and "样品确认" in page_html.decode()
    assert "草稿不显示" not in page_html.decode() and "撤回不显示" not in page_html.decode()
    assert "旧版正式记录" in page_html.decode() and "其他部门记录" not in page_html.decode()
    assert "<dt>正式记录</dt><dd>3</dd><dt>其中未关联工作项</dt><dd>3</dd>" in page_html.decode()
    assert "<dt>草稿</dt><dd>1</dd><dt>已撤回</dt><dd>1</dd>" in page_html.decode()
    assert "<dt>正式条数</dt><dd>3 条</dd>" in page_html.decode()
    assert "<dt>已完成条数</dt><dd>1</dd>" in page_html.decode()
    assert "<dt>阻塞条数</dt><dd>0</dd>" in page_html.decode()
    assert "<dt>不同标题数</dt><dd>3</dd>" in page_html.decode()
    assert "<dt>无有效数值</dt><dd>—</dd>" in page_html.decode()
    assert 'data-type="metric_card" data-metric="dept.DEMO.total"' in page_html.decode()
    assert re.findall(r'<span class="wh-metric-value">([^<]*)</span>', page_html.decode()) == ["3", "1", "—"]
    assert re.findall(r'<span class="wh-status-value">([^<]*)</span>', page_html.decode()) == ["1", "1"], page_html.decode()
    assert re.findall(r'<span class="wh-stage-value">([^<]*)</span>', page_html.decode()) == ["3 条", "—"]
    status, _, sample = request(address, "GET", f"/reviews/{page}/preview", cookie=f"oams_session={reading_token}")
    assert status == 200
    assert re.findall(r'<span class="wh-metric-value">([^<]*)</span>', sample.decode()) == ["128"] * 3
    assert re.findall(r'<span class="wh-status-value">([^<]*)</span>', sample.decode()) == ["12", "19"]
    assert re.findall(r'<span class="wh-stage-value">([^<]*)</span>', sample.decode()) == ["128 条", "—"]
    assert "样品确认" not in sample.decode()
    export_path = "/departments/DEMO/pages/example/export"
    assert request(address, "GET", export_path, cookie=outsider_cookie)[0] == 403
    status, headers, csv_body = request(address, "GET", export_path, cookie=f"oams_session={reading_token}")
    assert status == 200 and headers["content-type"] == "text/csv; charset=utf-8"
    disposition = headers["content-disposition"]
    assert disposition.startswith('attachment; filename="oams-export.csv"; filename*=UTF-8\'\'')
    export_name = db.execute(
        "SELECT name || '-' || to_char(now() AT TIME ZONE 'Asia/Shanghai', 'YYYYMMDD') || '.csv' "
        "FROM oams.interfaces WHERE interface_id=%s", (page,),
    ).fetchone()[0]
    assert unquote(disposition.split("UTF-8''", 1)[1]) == export_name
    exported = list(csv.reader(io.StringIO(csv_body.decode("utf-8-sig"))))
    assert exported[0] == ["title", "status", "evidence", "上报时间", "填报方式", "记录编号"]
    assert {row[0] for row in exported[1:]} == {"样品确认", "AI创建记录", "旧版正式记录", "草稿不显示"}
    assert next(row for row in exported[1:] if row[0] == "样品确认")[1:3] == ["完成", "示例依据"]
    assert db.execute(
        "SELECT after_state->>'rows' FROM oams.workforce_audit_events WHERE subject_id=%s AND event_type='interface.entries_exported'",
        (page,),
    ).fetchall() == [("4",)]
    db.execute("REVOKE INSERT ON oams.workforce_audit_events FROM oams_rust_verify")
    try:
        status, headers, _ = request(address, "GET", export_path, cookie=f"oams_session={reading_token}")
        assert status == 503 and "content-disposition" not in headers
    finally:
        db.execute("GRANT INSERT ON oams.workforce_audit_events TO oams_rust_verify")
    guarded_key = db.execute(
        "SELECT field_key FROM oams.sensitive_field_registry WHERE requires_explicit_grant ORDER BY field_key LIMIT 1",
    ).fetchone()[0]
    original_definition = db.execute("SELECT descriptor FROM oams.interfaces WHERE interface_id=%s", (page,)).fetchone()[0]
    guarded_definition = {**original_definition, "fields": [*original_definition["fields"],
        {"key": guarded_key + "_test", "label": "示例保密列", "map_to": "display_only"}]}
    try:
        db.execute("UPDATE oams.interfaces SET descriptor=%s WHERE interface_id=%s",
                   (psycopg.types.json.Jsonb(guarded_definition), page))
        assert request(address, "GET", export_path, cookie=f"oams_session={reading_token}")[0] == 403
    finally:
        db.execute("UPDATE oams.interfaces SET descriptor=%s WHERE interface_id=%s",
                   (psycopg.types.json.Jsonb(original_definition), page))
    db.execute("UPDATE oams.collab_threads SET status = 'active' WHERE thread_id = %s", (thread,))
    return (page_path, reading_token, str(page), str(escalated), str(thread), file_id,
            sent_id, hashlib.sha256(png).hexdigest(), blocked_path, str(blocked_page))


async def verify_mcp(address, token, directory, target, thread, action_page, action_entry, descriptor):
    from mcp import ClientSession, StdioServerParameters
    from mcp.client.stdio import stdio_client

    ticket = directory / "mcp-test-token.json"
    ticket_fd = os.open(ticket, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(ticket_fd, "w", encoding="utf-8") as stream:
        json.dump({"token": token, "scopes": ["collab:read", "collab:post", "entries:read:dept",
                     "entries:write", "work_items:read:dept", "reports:submit",
                     "interfaces:draft", "interfaces:review"]}, stream)
    server = StdioServerParameters(command=sys.executable, args=["-m", "oams.mcp.server"], cwd=ROOT,
        env={"OAMS_BASE_URL": f"http://{address}", "OAMS_TOKEN_FILE": str(ticket),
             "PYTHONDONTWRITEBYTECODE": "1", "PYTHONPATH": str(ROOT / "app")})
    try:
        async with stdio_client(server) as (reader, writer):
            async with ClientSession(reader, writer) as client:
                await client.initialize()

                async def call(name, args):
                    result = await client.call_tool(name, args, read_timeout_seconds=8)
                    assert not result.is_error, result.content[0].text
                    payload = json.loads(result.content[0].text)
                    assert payload["ok"], payload.get("error")
                    return payload

                await call("oams_collab_threads", {})
                departments = await call("oams_departments", {})
                items = await call("oams_my_work_items", {})
                assert [item["title"] for item in items["work_items"]] == ["公司待办"]
                report = await call("oams_submit_progress", {"work_item_id": items["work_items"][0]["work_item_id"],
                                    "evidence": "测试回读依据", "progress_value": 40})
                assert report["verified"] and report["submitted_via"] == "agent" and report["progress_value"] == 40
                assert any(unit["org_code"] == "DEMO" for unit in departments["org_units"])
                assert departments["app"]["scope_labels"]["entries:read:dept"] == "读本部门的填报条目"
                pages = await call("oams_department_pages", {"org_code": "demo"})
                assert pages["org_unit_code"] == "DEMO"
                example = next(page for page in pages["pages"] if page["slug"] == "example")
                assert example["status"] == "active"
                definition = await call("oams_page_definition", {"interface_id": example["interface_id"]})
                assert definition["can_read"] and definition["descriptor"]["org_unit_code"] == "DEMO"
                entry_read = await call("oams_read_entries", {"interface_id": example["interface_id"]})
                assert "样品确认" in json.dumps(entry_read, ensure_ascii=False)
                record_action = await call("oams_record_action", {"interface_id": str(action_page),
                    "entry_id": str(action_entry), "action": "reject", "note": "MCP 驳回"})
                assert (record_action["from_word"], record_action["to_word"], record_action["status"]) == ("处理中", "卡住", "blocked")
                assert record_action["changed"] and "oams_read_entries" in record_action["summary"]
                evidence = Path(directory, "mcp-evidence.png")
                evidence.write_bytes(base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/lqkAAAAASUVORK5CYII="))
                attached = await call("oams_attach_evidence", {"interface_id": str(action_page),
                    "entry_id": str(action_entry), "path": str(evidence), "filename": "MCP 凭证.png"})
                assert (attached["content_type"], attached["filename"]) == ("image/png", "MCP 凭证.png")
                assert attached["url"] == f"/files/{attached['file_id']}"
                built = await call("oams_submit_page", {"slug": "mcp-page", "name": "MCP 建页示例",
                    "descriptor": descriptor})
                assert (built["status"], built["verified_status"], built["slug"]) == ("pending", "pending", "mcp-page")
                assert built["created"] and built["url"].endswith(built["interface_id"])
                signed = await call("oams_review_page", {"interface_id": built["interface_id"], "decision": "approve"})
                assert (signed["status"], signed["review_stage"], signed["acting"]) == ("active", "department", "department")
                queried = await call("oams_execute_declared_query", {"interface_id": str(action_page),
                    "module_key": "list", "query": "动作"})
                assert [entry["title"] for entry in queried["rows"]] == ["动作记录"]
                assert queried["query_type"] == "entries" and queried["state"] == "ready"
                await call("oams_collab_read", {"thread_id": thread})
                await call("oams_collab_post", {"target": target, "body": "MCP 示例消息",
                    "agent_model": "test-mcp", "client_msg_id": "mcp-smoke"})
    finally:
        ticket.unlink()


def server_address(server):
    lines = queue.Queue()
    threading.Thread(target=lambda: lines.put(server.stderr.readline()), daemon=True).start()
    try:
        line = lines.get(timeout=10).strip()
    except queue.Empty as error:
        raise AssertionError("Rust 服务启动超时") from error
    prefix = "OAMS Rust 正在监听 "
    assert line.startswith(prefix), f"Rust 服务未启动：{line}"
    return line.removeprefix(prefix)


@contextmanager
def rehearsal_directory():
    if os.name != "nt":
        with tempfile.TemporaryDirectory(prefix="oams-rust-session-") as folder:
            yield Path(folder)
        return
    # initdb runs postgres with a restricted Windows token, incompatible with
    # the owner-only ACL that Python applies to TemporaryDirectory on Windows.
    directory = Path(tempfile.gettempdir()) / f"oams-rust-session-{uuid.uuid4()}"
    directory.mkdir(mode=0o777)
    try:
        yield directory
    finally:
        if not os.environ.get("OAMS_KEEP_REHEARSAL"):
            shutil.rmtree(directory)


def verify_passwords(db, address, member):
    """本地账号密码：管理员设置、密码登录、改密、失败限流与审计。"""
    token = secrets.token_urlsafe(40)
    db.execute(
        """INSERT INTO oams.workforce_sessions
           (member_id, token_digest, token_version, expires_at, auth_provider)
           VALUES (%s, %s, 1, now() + interval '1 hour', 'administrator-issued')""",
        (member, hashlib.sha256(token.encode()).digest()),
    )
    cookie = f"oams_session={token}"

    status, _, members = request(address, "GET", "/admin/members", cookie=cookie)
    assert status == 200 and "设置登录密码".encode() in members
    csrf = _csrf_from(members)
    status, _, _ = request(address, "POST", "/admin/members/password", cookie=cookie,
                           form={"csrf": csrf, "member_id": member, "password": "Test-Pass-1234"})
    assert status == 200

    status, _, issued = request(address, "POST", "/admin/members/token", cookie=cookie,
                               form={"csrf": csrf, "member_id": member})
    assert status == 200 and "已签发应急登录令牌".encode() in issued

    status, headers, _ = request(address, "POST", "/login",
                                 form={"employee_code": "ADMIN001", "password": "Test-Pass-1234"})
    assert status == 302, headers
    pcookie = headers["set-cookie"].split(";", 1)[0]
    assert request(address, "GET", "/departments", cookie=pcookie)[0] == 200
    assert db.execute(
        "SELECT count(*) FROM oams.workforce_audit_events WHERE event_type = 'session.password_login'"
    ).fetchone()[0] >= 1

    status, _, wrong = request(address, "POST", "/login",
                               form={"employee_code": "ADMIN001", "password": "wrong-password"})
    assert status == 200 and "工号或密码不正确".encode() in wrong

    status, _, account = request(address, "GET", "/account/password", cookie=pcookie)
    assert status == 200 and "当前密码".encode() in account
    account_csrf = _csrf_from(account)
    status, _, changed = request(address, "POST", "/account/password", cookie=pcookie,
                                 form={"csrf": account_csrf, "current": "Test-Pass-1234",
                                       "new": "New-Pass-5678", "confirm": "New-Pass-5678"})
    assert status == 200 and "密码已更新".encode() in changed
    assert request(address, "POST", "/login",
                   form={"employee_code": "ADMIN001", "password": "Test-Pass-1234"})[0] == 200
    assert request(address, "POST", "/login",
                   form={"employee_code": "ADMIN001", "password": "New-Pass-5678"})[0] == 302

    blocked = False
    for _ in range(12):
        status, _, body = request(address, "POST", "/login",
                                  form={"employee_code": "ADMIN001", "password": "still-wrong"})
        if "尝试次数过多".encode() in body:
            blocked = True
            break
    assert blocked

def verify_invite(db, address, member):
    """团队邀请：生成链接、受邀注册、一次性、撤销与审计。"""
    token = secrets.token_urlsafe(40)
    db.execute(
        """INSERT INTO oams.workforce_sessions
           (member_id, token_digest, token_version, expires_at, auth_provider)
           VALUES (%s, %s, 1, now() + interval '1 hour', 'administrator-issued')""",
        (member, hashlib.sha256(token.encode()).digest()),
    )
    cookie = f"oams_session={token}"
    status, _, members_page = request(address, "GET", "/admin/members", cookie=cookie)
    assert status == 200 and "邀请成员".encode() in members_page
    csrf = _csrf_from(members_page)
    position = db.execute(
        """INSERT INTO oams.positions (position_code, title, org_unit_id)
           SELECT 'INV_SEAT', '邀请测试岗位', org_unit_id FROM oams.org_units WHERE org_code = 'DEMO'
           RETURNING position_id"""
    ).fetchone()[0]
    status, _, created = request(address, "POST", "/admin/invitations", cookie=cookie,
                                 form={"csrf": csrf, "position_id": str(position), "days": "7",
                                       "note": "演练邀请"})
    assert status == 200 and "邀请码".encode() in created
    match = re.search(rb"/join/([A-Za-z0-9]+)", created)
    assert match, created[:500]
    code = match.group(1).decode()

    status, _, join_page = request(address, "GET", f"/join/{code}")
    assert status == 200 and "加入".encode() in join_page
    join_csrf = _csrf_from(join_page)
    form = {"csrf": join_csrf, "employee_code": "INV001", "display_name": "受邀成员",
            "password": "Invite-Pass-123", "confirm": "Invite-Pass-123"}
    status, headers, _ = request(address, "POST", f"/join/{code}", form=form)
    assert status == 302 and headers.get("location") == "/departments", (status, headers)
    joined = headers["set-cookie"].split(";", 1)[0]
    assert request(address, "GET", "/departments", cookie=joined)[0] == 200
    row = db.execute(
        """SELECT m.member_id, m.employment_status, (m.password_hash IS NOT NULL),
                  a.position_id, i.used_by = m.member_id
             FROM oams.workforce_members m
             JOIN oams.position_assignments a ON a.member_id = m.member_id
             JOIN oams.member_invitations i ON i.used_by = m.member_id
            WHERE m.employee_code = 'INV001'"""
    ).fetchone()
    assert row is not None and row[1] == "active" and row[2] is True and row[3] == position and row[4] is True
    assert db.execute(
        "SELECT count(*) FROM oams.workforce_audit_events WHERE event_type = 'member.joined_via_invite'"
    ).fetchone()[0] == 1
    # 同一个邀请不能再用
    assert request(address, "GET", f"/join/{code}")[0] == 410
    assert request(address, "POST", f"/join/{code}", form=form)[0] == 410

    # 撤销后立即失效（换一个空缺岗位，因为上一个座位已经有人了）
    seat2 = db.execute(
        """INSERT INTO oams.positions (position_code, title, org_unit_id)
           SELECT 'INV_SEAT2', '邀请测试岗位二', org_unit_id FROM oams.org_units WHERE org_code = 'DEMO'
           RETURNING position_id"""
    ).fetchone()[0]
    status, _, again = request(address, "POST", "/admin/invitations", cookie=cookie,
                               form={"csrf": csrf, "position_id": str(seat2), "days": "7",
                                     "note": "待撤销"})
    code2 = re.search(rb"/join/([A-Za-z0-9]+)", again).group(1).decode()
    invitation = db.execute(
        "SELECT invitation_id FROM oams.member_invitations ORDER BY created_at DESC LIMIT 1"
    ).fetchone()[0]
    status, _, _ = request(address, "POST", f"/admin/invitations/{invitation}/revoke",
                           cookie=cookie, form={"csrf": csrf})
    assert status == 303
    assert request(address, "GET", f"/join/{code2}")[0] == 410

def main(pg_bin, server_path, legacy_schema=None):
    with rehearsal_directory() as directory:
        uploads = directory / "uploads"
        uploads.mkdir()
        data = directory / "data"
        data.mkdir()
        with socket.socket() as port_socket:
            port_socket.bind(("127.0.0.1", 0))
            port = port_socket.getsockname()[1]
        db_url = f"postgresql://postgres@127.0.0.1:{port}/postgres"
        mock = MockMcp()
        env = os.environ | {"OAMS_DATABASE_URL": db_url, "OAMS_RUNTIME_DATABASE_URL": "",
                            "OAMS_RUST_BIND": "127.0.0.1:0", "OAMS_DEV_AUTOLOGIN": "",
                            "OAMS_UPLOAD_DIR": str(uploads),
                            "OAMS_SECRET_KEY": "rehearsal-secret-key",
                            "OAMS_BASE_URL": "http://127.0.0.1:19999",
                            "OAMS_EXTERNAL_SOURCES": json.dumps({
                                "demo": {
                                    "endpoint": mock.url,
                                    "tool": "lookup",
                                    "pages": ["DEMO/blocks-example"],
                                    "title_key": "title",
                                    "identifier_key": "code",
                                    "sections": {"main": {
                                        "label": "指标",
                                        "columns": [{"key": "sales", "label": "销售额"}]}},
                                }
                            })}
        cli = [sys.executable, "-m", "oams.cli"]
        pg_options = f"-h 127.0.0.1 -p {port}"
        if os.name != "nt" and sys.platform != "darwin":
            pg_options += " -k ''"

        def run(args):
            subprocess.run(args, cwd=ROOT, env=env, check=True, stdout=subprocess.DEVNULL)

        run([pg_bin / "initdb", "-D", data, "-U", "postgres", "-A", "trust", "--no-locale", "-E", "UTF8"])
        run([pg_bin / "pg_ctl", "-D", data, "-l", directory / "postgres.log",
             "-o", pg_options, "-w", "start"])
        running_data = data
        try:
            if legacy_schema is None:
                run([*cli, "db", "init"])
            else:
                with psycopg.connect(db_url) as db:
                    db.execute(legacy_schema.read_text(encoding="utf-8"))
                    assert db.execute("SELECT to_regclass('oams.collab_message_files')").fetchone() == (None,)
            run([*cli, "bootstrap-admin", "--employee-code", "ADMIN001", "--name", "示例管理员",
                 "--org-code", "DEMO", "--org-name", "示例组织"])
            with psycopg.connect(db_url, autocommit=True) as db:
                for migration in sorted((ROOT / "rust" / "migrations").glob("*.sql")):
                    db.execute(migration.read_text(encoding="utf-8"))
            with psycopg.connect(db_url) as db:
                original = db.execute("SELECT member_id FROM oams.workforce_members WHERE employee_code = 'ADMIN001'").fetchone()[0]
                if legacy_schema is None:
                    db.execute("ALTER TABLE oams.interface_access DROP COLUMN can_base")
                old_entry = db.execute(
                    """WITH page AS (
                         INSERT INTO oams.interfaces (org_unit_id, slug, name, schema_version, descriptor)
                         SELECT org_unit_id, 'legacy-entry', '旧页面', '0.2', '{}'::jsonb
                         FROM oams.org_units WHERE org_code = 'DEMO' RETURNING interface_id
                       ) INSERT INTO oams.interface_entries (interface_id, title, reported_by)
                       SELECT interface_id, '升级前记录', %s FROM page RETURNING entry_id""",
                    (original,),
                ).fetchone()[0]
            run([*cli, "db", "init"])
            run([*cli, "db", "init"])
            with psycopg.connect(db_url) as db:
                assert db.execute("SELECT member_id FROM oams.workforce_members WHERE employee_code = 'ADMIN001'").fetchone()[0] == original
                db.execute("SELECT can_base FROM oams.interface_access LIMIT 0")
                assert db.execute(
                    "SELECT title, reported_by, revision FROM oams.interface_entries WHERE entry_id = %s",
                    (old_entry,),
                ).fetchone() == ("升级前记录", original, 1)
                db.execute("SELECT file_id FROM oams.collab_message_files LIMIT 0")
            env["OAMS_RUNTIME_PASSWORD"] = secrets.token_urlsafe(32)
            run([*cli, "db", "runtime-role", "--role", "oams_rust_verify"])
            env.pop("OAMS_RUNTIME_PASSWORD")
            env["OAMS_RUNTIME_DATABASE_URL"] = f"postgresql://oams_rust_verify@127.0.0.1:{port}/postgres"
            rust_log = directory / "rust-server.log"
            with rust_log.open("w+", encoding="utf-8") as server_stderr:
              with subprocess.Popen([server_path], env=env, stderr=server_stderr, encoding="utf-8") as server:
                try:
                    # The server announces its ephemeral address on stderr; wait for it without
                    # using platform-specific select on a subprocess pipe.
                    deadline = time.monotonic() + 10
                    while True:
                        server_stderr.flush()
                        server_stderr.seek(0)
                        startup = server_stderr.readline()
                        server_stderr.seek(0, os.SEEK_END)
                        if startup:
                            prefix = "OAMS Rust 正在监听 "
                            if not startup.startswith(prefix):
                                raise AssertionError(startup)
                            address = startup.removeprefix(prefix).strip()
                            break
                        if time.monotonic() > deadline:
                            raise AssertionError("Rust 服务启动超时")
                        time.sleep(0.05)
                    with psycopg.connect(db_url, autocommit=True) as db:
                        member = db.execute("SELECT member_id FROM oams.workforce_members WHERE employee_code = 'ADMIN001'").fetchone()[0]
                        rollback = verify(db, address, member, uploads)
                        verify_identity(db, address, member)
                        verify_passwords(db, address, member)
                        verify_invite(db, address, member)
                except Exception as failure:  # noqa: BLE001 - 连不上时也要看到服务端说了什么
                    raise AssertionError(f"{failure}\n{server_stderr.read()}") from failure
                finally:
                    server.terminate()
                    server.wait(timeout=5)
            # 停止写入后备份数据库及附件，再从备份恢复到两个新目录。
            run([pg_bin / "pg_ctl", "-D", data, "-m", "fast", "-w", "stop"])
            running_data = None
            backup = directory / "backup"
            shutil.copytree(data, backup / "data", symlinks=True)
            shutil.copytree(uploads, backup / "uploads")
            restored_data = directory / "restored-data"
            restored_uploads = directory / "restored-uploads"
            shutil.copytree(backup / "data", restored_data, symlinks=True)
            shutil.copytree(backup / "uploads", restored_uploads)
            env["OAMS_UPLOAD_DIR"] = str(restored_uploads)
            run([pg_bin / "pg_ctl", "-D", restored_data, "-l", directory / "restored-postgres.log",
                 "-o", pg_options, "-w", "start"])
            running_data = restored_data
            with subprocess.Popen([server_path], env=env, stderr=subprocess.PIPE, encoding="utf-8") as restored_server:
                try:
                    restored_address = server_address(restored_server)
                    page_path, token, _, _, thread, file_id, _, image_digest, blocked_path, _ = rollback
                    cookie = f"oams_session={token}"
                    assert request(restored_address, "GET", page_path, cookie=cookie)[0] == 200
                    status, _, body = request(restored_address, "GET", blocked_path, cookie=cookie)
                    assert status == 200 and "完成进度：45%" in body.decode()
                    assert "备注：&lt;复核中&gt;" in body.decode()
                    status, _, image = request(
                        restored_address, "GET", f"/experimental/collab/dm/{thread}/images/{file_id}", cookie=cookie,
                    )
                    assert status == 200 and hashlib.sha256(image).hexdigest() == image_digest
                finally:
                    restored_server.terminate()
                    restored_server.wait(timeout=5)
            script = """
import csv, hashlib, hmac, io, json, sys
from fastapi.testclient import TestClient
from oams.api import app, build_board, entry_state_counts, rollup_entries
from oams.db import connection

path, token, page, escalated, thread, file_id, sent_id, image_digest, blocked_path, blocked_page = json.load(sys.stdin)
client = TestClient(app, follow_redirects=False)
response = client.post('/login', data={'token': token, 'next': path})
assert response.status_code == 302 and response.headers['location'] == path
assert client.get(path).status_code == 200
assert client.get(blocked_path).status_code == 200
profile = client.get('/v1/me', headers={'Authorization': f'Bearer {token}'})
assert profile.status_code == 200
assert any(unit['org_code'] == 'DEMO' for unit in profile.json()['writable_org_units'])
items = client.get('/v1/work-items', params={'mine': 'true', 'open_only': 'true'}, headers={'Authorization': f'Bearer {token}'})
assert items.status_code == 200 and [row['title'] for row in items.json()] == ['公司待办']
item_id = items.json()[0]['work_item_id']
reports = client.get(f'/v1/work-items/{item_id}/reports', headers={'Authorization': f'Bearer {token}'})
assert reports.status_code == 200 and [(row['submitted_via'], row['progress_value']) for row in reports.json()] == [('agent', 40)]
pages = client.get('/v1/pages', params={'org_code': 'demo'})
assert pages.status_code == 200 and pages.json()['org_unit_code'] == 'DEMO'
listed = next(row for row in pages.json()['pages'] if row['slug'] == 'example')
assert listed['interface_id'] == page and listed['status'] == 'active'
definition = client.get(f'/v1/interfaces/{page}')
assert definition.status_code == 200
assert definition.json()['can_read'] and definition.json()['can_base']
assert definition.json()['descriptor']['org_unit_code'] == 'DEMO'
export = client.get('/departments/DEMO/pages/example/export')
assert export.status_code == 200
exported = list(csv.reader(io.StringIO(export.content.decode('utf-8-sig'))))
assert exported[0] == ['title', 'status', 'evidence', '上报时间', '填报方式', '记录编号']
assert {row[0] for row in exported[1:]} == {'样品确认', 'AI创建记录', '旧版正式记录', '草稿不显示'}
assert next(row for row in exported[1:] if row[0] == '样品确认')[1:3] == ['完成', '示例依据']
assert next(row for row in exported[1:] if row[0] == 'AI创建记录')[1:3] == ['待办', 'MCP依据']
image = client.get(f'/collab/images/{file_id}')
assert image.status_code == 200 and image.headers['content-type'] == 'image/png'
assert hashlib.sha256(image.content).hexdigest() == image_digest
sent = client.get(f'/collab/images/{sent_id}')
assert sent.status_code == 200 and hashlib.sha256(sent.content).hexdigest() == image_digest
messages = client.get(f'/v1/collab/threads/{thread}/messages', headers={'Authorization': f'Bearer {token}'})
assert messages.status_code == 200
assert [(row['seq'], row['reply_to_seq']) for row in messages.json()['messages']] == [(1, None), (2, 1), (3, None), (4, 2)]
assert len(messages.json()['messages'][-1]['mentions']) == 2
review_csrf = hmac.digest(token.encode(), b'oams:review-form:v1', 'sha256').hex()
decision = client.post(f'/reviews/{escalated}/approve', data={'csrf': review_csrf, 'note': '同意发布'})
assert decision.status_code == 303 and decision.headers['location'] == '/reviews?saved=approved'
with connection() as db:
    keys = ('open_items', 'blocked', 'needs_decision', 'never_reported', 'overdue')
    boards = {row['org_code']: build_board(db, row['org_unit_id'])['summary']
              for row in db.execute("SELECT org_unit_id, org_code FROM oams.org_units WHERE org_code IN ('DEMO', 'OTHER')")}
    assert [boards['OTHER'][key] for key in keys] == [1, 1, 1, 1, 1]
    assert [sum(board[key] for board in boards.values()) for key in keys] == [2, 1, 1, 1, 1]
    assert entry_state_counts(db, page) == {'counted': 0, 'counted_unlinked': 3, 'draft': 1, 'retracted': 1}
    assert rollup_entries(db, page, 'dept.DEMO.total', company=False)['value'] == 3
    assert rollup_entries(db, page, 'dept.DEMO.done', company=False)['value'] == 1
    assert rollup_entries(db, page, 'dept.DEMO.blocked', company=False)['value'] == 0
    assert rollup_entries(db, page, 'dept.DEMO.distinct', company=False)['value'] == 3
    assert rollup_entries(db, page, 'dept.DEMO.empty', company=False)['value'] is None
    blocked = db.execute('''SELECT status, blocked_reason, progress_value, note, extra
        FROM oams.interface_entries WHERE interface_id = %s''', (blocked_page,)).fetchone()
    assert blocked == {'status': 'blocked', 'blocked_reason': '等待样品', 'progress_value': 45,
                       'note': '<复核中>', 'extra': {'stage': '卡住'}}
    for agg in ('sum', 'avg'):
        assert rollup_entries(db, blocked_page, f'dept.DEMO.progress_{agg}', company=False)['value'] == 45
    activated = db.execute('''SELECT status, visibility, review_stage, descriptor->'meta'->'review'->>'reviewed_by' AS signer
        FROM oams.interfaces WHERE interface_id = %s''', (escalated,)).fetchone()
    assert activated == {'status': 'active', 'visibility': 'public', 'review_stage': 'company', 'signer': 'ADMIN001'}
    audits = db.execute('''SELECT event_type FROM oams.workforce_audit_events WHERE subject_id = %s
        ORDER BY occurred_at''', (escalated,)).fetchall()
    assert [row['event_type'] for row in audits] == ['interface.review_stage_passed', 'interface.approved']
    rows = db.execute("SELECT title, status, evidence, extra FROM oams.interface_entries WHERE interface_id = %s AND entry_mode = 'live' AND status_entry = 'active'", (page,)).fetchall()
    assert sorted((row['title'], row['status'], row['evidence'], json.dumps(row['extra'], sort_keys=True))
                  for row in rows) == [
        ('AI创建记录', 'planned', 'MCP依据', json.dumps({'status': '待办'}, sort_keys=True)),
        ('样品确认', 'done', '示例依据', json.dumps({'status': '完成'}, sort_keys=True))]
csrf = hmac.digest(token.encode(), b'oams:interface-form:v1', 'sha256').hex()
assert client.post(path, data={'csrf': csrf, 'title': '回退后填报', 'status': '待办', 'evidence': '回退依据'}).status_code == 303
with connection() as db:
    row = db.execute('''SELECT e.status, e.extra, a.actor_member_id = e.reported_by AS audited
        FROM oams.interface_entries e JOIN oams.workforce_audit_events a ON a.subject_id = e.entry_id
        WHERE e.interface_id = %s AND e.title = %s AND a.event_type = 'interface_entry.created' ''',
        (page, '回退后填报')).fetchone()
    assert row == {'status': 'planned', 'extra': {'status': '待办'}, 'audited': True}
"""
            subprocess.run([sys.executable, "-c", script], cwd=ROOT, env=env,
                           input=json.dumps(rollback), text=True, check=True)
        finally:
            if running_data is not None:
                run([pg_bin / "pg_ctl", "-D", running_data, "-m", "fast", "-w", "stop"])
    print("Rust 登录、发布页读写、审批、协作、旧库升级、数据库及附件恢复、Python 回退读写通过")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve(),
         Path(sys.argv[3]).resolve() if len(sys.argv) > 3 else None)
