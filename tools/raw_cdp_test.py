#!/usr/bin/env python3
"""对照实验：绕过 patchright，纯 CDP 驱动，验证页面 inline JS 是否执行。
定位 JS 被禁是 patchright 层还是引擎层。
"""
import asyncio
import base64
import hashlib
import hmac
import json
import threading
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, HTTPServer

from websockets.sync.client import connect

BASE = "http://127.0.0.1:40326"
SECRET = json.load(open(r"C:\Users\Administrator\AppData\Roaming\shardx-launcher\settings.json"))["api_secret"]

HTML = """<!doctype html><html><head><title>rawcdp</title></head><body>
<h1 id="title">hello raw</h1>
<script>window.__inline_ran = true;</script>
</body></html>"""

class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/t.html":
            body = HTML.encode()
            self.send_response(200); self.send_header("Content-Type", "text/html"); self.end_headers()
            self.wfile.write(body)
        else:
            self.send_response(404); self.end_headers()
    def log_message(self, *a): pass

srv = HTTPServer(("127.0.0.1", 8901), Handler)
threading.Thread(target=srv.serve_forever, daemon=True).start()

def b64(d): return base64.urlsafe_b64encode(d).rstrip(b"=").decode()
h = b64(json.dumps({"alg": "HS256", "typ": "JWT"}).encode()); now = int(time.time())
p = b64(json.dumps({"sub": "shardx-api", "iat": now, "exp": now + 3600}).encode())
TOKEN = f"{h}.{p}." + b64(hmac.new(SECRET.encode(), f"{h}.{p}".encode(), hashlib.sha256).digest())

def call(m, path, body=None):
    req = urllib.request.Request(BASE + path, method=m,
        data=json.dumps(body).encode() if body else None,
        headers={"Authorization": f"Bearer {TOKEN}", "Content-Type": "application/json"})
    return json.loads(urllib.request.urlopen(req, timeout=90).read().decode() or "null")

class CDP:
    def __init__(self, ws_url):
        self.ws = connect(ws_url, max_size=50 * 1024 * 1024)
        self.mid = 0
    def cmd(self, method, **params):
        self.mid += 1
        self.ws.send(json.dumps({"id": self.mid, "method": method, "params": params}))
        while True:
            msg = json.loads(self.ws.recv(timeout=30))
            if msg.get("id") == self.mid:
                return msg

prof = call("POST", "/profiles", {"name": "raw-cdp-test",
    "fingerprint": call("GET", "/fingerprint/new")})
pid = prof["id"]
s = call("POST", f"/profiles/{pid}/start?cdp=true")
http_ep = s["cdp"]["http_url"]
print(f"[1] started, http endpoint: {http_ep}")

# 开新 tab（Chrome 111+ 要求 PUT）
req = urllib.request.Request(f"{http_ep}/json/new?http://127.0.0.1:8901/t.html", method="PUT")
new_tab = json.loads(urllib.request.urlopen(req, timeout=10).read())
ws_url = new_tab["webSocketDebuggerUrl"]
print(f"[2] tab opened: {new_tab['id']}, ws={ws_url[:50]}")

time.sleep(2)  # 等页面加载

cdp = CDP(ws_url)
r = cdp.cmd("Runtime.evaluate", expression="window.__inline_ran === true ? 'PAGE_JS_OK' : 'PAGE_JS_NOT_RAN', document.title", returnByValue=True)
print(f"[3] Runtime.evaluate: {r.get('result', {}).get('result')}")

r2 = cdp.cmd("Runtime.evaluate", expression="JSON.stringify({inline: !!window.__inline_ran, probe: (window.__x=1, window.__x)})", returnByValue=True)
print(f"[4] detail: {r2.get('result', {}).get('result', {}).get('value')}")

call("POST", f"/profiles/{pid}/stop")
call("DELETE", f"/profiles/{pid}")
print("[5] cleaned")
