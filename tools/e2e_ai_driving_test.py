#!/usr/bin/env python3
"""forxybrowser E2E：外部 AI 驱动浏览器全能力验证（P0）
覆盖：点击 / 加载状态 / 页面分析 / 资源拦截 / JS 注入
前置：forxybrowser 桌面端已启动（API 127.0.0.1:40326）
"""
import base64
import hashlib
import hmac
import json
import threading
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, HTTPServer

BASE = "http://127.0.0.1:40326"
SECRET = json.load(open(r"C:\Users\Administrator\AppData\Roaming\shardx-launcher\settings.json"))["api_secret"]

# ---------- 测试页面（本地起服务，不依赖外网） ----------
INTERCEPT_ME = "/should-be-blocked.js"
HTML = f"""<!doctype html><html><head><title>forxy-e2e</title></head><body>
<h1 id="title">hello forxy</h1>
<button id="btn" onclick="document.getElementById('title').innerText='clicked!'">click me</button>
<script>window.__inline_ran = true;</script>
<script src="{INTERCEPT_ME}"></script>
<script>window.__injected_marker = (window.__forxy_injected === 'yes') ? 'injection-ok' : 'no-injection';</script>
</body></html>"""

class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == INTERCEPT_ME:
            self.send_response(200); self.send_header("Content-Type", "text/javascript"); self.end_headers()
            self.wfile.write(b"window.__blocked_script_ran = true;")
        elif self.path == "/test.html":
            body = HTML.encode()
            self.send_response(200); self.send_header("Content-Type", "text/html"); self.end_headers()
            self.wfile.write(body)
        else:
            self.send_response(404); self.end_headers()
    def log_message(self, *a): pass

server = HTTPServer(("127.0.0.1", 8899), Handler)
threading.Thread(target=server.serve_forever, daemon=True).start()
print("[0] test page at http://127.0.0.1:8899/test.html")

# ---------- API 工具 ----------
def b64(d): return base64.urlsafe_b64encode(d).rstrip(b"=").decode()
h = b64(json.dumps({"alg": "HS256", "typ": "JWT"}).encode()); now = int(time.time())
p = b64(json.dumps({"sub": "shardx-api", "iat": now, "exp": now + 3600}).encode())
TOKEN = f"{h}.{p}." + b64(hmac.new(SECRET.encode(), f"{h}.{p}".encode(), hashlib.sha256).digest())

def call(m, path, body=None):
    req = urllib.request.Request(BASE + path, method=m,
        data=json.dumps(body).encode() if body else None,
        headers={"Authorization": f"Bearer {TOKEN}", "Content-Type": "application/json"})
    r = urllib.request.urlopen(req, timeout=90)
    d = r.read().decode()
    return json.loads(d) if d else None

# ---------- 1. API 建 profile + start ----------
fp = call("GET", "/fingerprint/new")
prof = call("POST", "/profiles", {"name": "e2e-ai-test", "fingerprint": fp})
pid = prof["id"]
print(f"[1] profile created: {pid}")

s = call("POST", f"/profiles/{pid}/start?cdp=true")
ws = s["cdp"]["web_socket_debugger_url"]
print(f"[2] started pid={s['pid']}, CDP: {ws[:60]}...")

# ---------- 2. patchright 连 CDP 走全能力 ----------
import asyncio
from playwright.async_api import async_playwright

async def drive():
    async with async_playwright() as pw:
        browser = await pw.chromium.connect_over_cdp(ws)
        ctx = browser.contexts[0]

        # 拦截：阻断 should-be-blocked.js（context 级 route 对接管页有效）
        import os as _os
        if _os.environ.get("E2E_NO_ROUTE"):
            print("[4] route intercept SKIPPED (E2E_NO_ROUTE)")
        else:
            async def block(route):
                await route.abort()
            await ctx.route(f"**{INTERCEPT_ME}", block)
            print("[4] route intercept armed")

        # 注入：接管已有 context 上 add_init_script 不生效，开新页 + page 级注入
        page = await ctx.new_page()
        if _os.environ.get("E2E_NO_INIT"):
            print("[3] init-script SKIPPED (E2E_NO_INIT)")
        else:
            await page.add_init_script("window.__forxy_injected = 'yes';")
            print("[3] init-script injected (page-level, fresh page)")

        # 加载状态等待
        await page.goto("http://127.0.0.1:8899/test.html", wait_until="networkidle")
        print(f"[5] loaded, title={await page.title()}, state=networkidle OK")

        # 分析：evaluate 读页面 JS 环境
        analysis = await page.evaluate("""() => ({
            inline_ran: window.__inline_ran ?? false,
            forxy_injected: window.__forxy_injected ?? null,
            marker: window.__injected_marker ?? null,
            probe: (window.__probe = 1, window.__probe),
            title_text: document.getElementById('title')?.innerText ?? null,
            blocked_script_ran: window.__blocked_script_ran ?? false,
            ua: navigator.userAgent.slice(0, 60),
            webdriver: navigator.webdriver,
        })""")
        print(f"[6] analysis: {json.dumps(analysis)}")
        assert analysis["inline_ran"] is True, "页面 inline JS 未执行（JS 被禁？）"
        assert analysis["marker"] == "injection-ok", "init-script 注入失败"
        assert analysis["blocked_script_ran"] is False, "拦截失败，被拦脚本竟然执行了"

        # 点击
        await page.click("#btn")
        text = await page.text_content("#title")
        print(f"[7] click -> title text: {text}")
        assert text == "clicked!", "点击未生效"

        print("[E2E] ALL CAPABILITIES VERIFIED: inject / intercept / load-state / analyze / click")

asyncio.run(drive())

# ---------- 3. 清理 ----------
call("POST", f"/profiles/{pid}/stop")
call("DELETE", f"/profiles/{pid}")
print("[8] profile cleaned -> E2E PASSED")
