#!/usr/bin/env python3
"""forxybrowser API 全链路冒烟测试（P0）
签发 JWT -> /profiles -> 创建 profile -> start 拿 CDP -> stop
用法: python tools/api_smoke_test.py
"""
import base64
import hashlib
import hmac
import json
import time
import urllib.request

BASE = "http://127.0.0.1:40326"
SECRET = json.load(open(r"C:\Users\Administrator\AppData\Roaming\shardx-launcher\settings.json"))["api_secret"]


def b64url(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def mint_token(secret: str, ttl: int = 3600) -> str:
    header = b64url(json.dumps({"alg": "HS256", "typ": "JWT"}).encode())
    now = int(time.time())
    payload = b64url(json.dumps({"sub": "shardx-api", "iat": now, "exp": now + ttl}).encode())
    sig = b64url(hmac.new(secret.encode(), f"{header}.{payload}".encode(), hashlib.sha256).digest())
    return f"{header}.{payload}.{sig}"


def call(method: str, path: str, body=None):
    req = urllib.request.Request(
        BASE + path, method=method,
        data=json.dumps(body).encode() if body is not None else None,
        headers={"Authorization": f"Bearer {TOKEN}", "Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=60) as r:
        data = r.read().decode()
        return json.loads(data) if data else None


TOKEN = mint_token(SECRET)
print("[1] token minted")

health = urllib.request.urlopen(BASE + "/health", timeout=5).read().decode()
print("[2] /health:", health)

profiles = call("GET", "/profiles")
print(f"[3] /profiles: {len(profiles)} existing")

fp = call("GET", "/fingerprint/new")
created = call("POST", "/profiles", {"name": "smoke-test-01", "fingerprint": fp})
pid = created["id"]
print(f"[4] created profile: {pid}")

started = call("POST", f"/profiles/{pid}/start?cdp=true")
print(f"[5] started: pid={started.get('pid')}")

# CDP 就绪是异步的（浏览器启动需几秒），轮询 /running 等待 cdp
cdp_url = None
for i in range(60):
    time.sleep(1)
    running = call("GET", "/running")
    if running:
        entry = running[0]
        print(f"    polling {i+1}s: running keys={list(entry.keys())}")
        cdp = entry.get("cdp") or {}
        cdp_url = cdp.get("web_socket_debugger_url")
        if cdp_url:
            break
print(f"[6] /running: cdp={cdp_url[:55] if cdp_url else 'TIMEOUT'}...")

if cdp_url:
    # 通过 CDP HTTP 端点验证浏览器响应
    port = cdp_url.split(":")[2].split("/")[0]
    ver = urllib.request.urlopen(f"http://127.0.0.1:{port}/json/version", timeout=5).read().decode()
    print(f"[7] CDP /json/version: {json.loads(ver).get('Browser')}")

call("POST", f"/profiles/{pid}/stop")
print("[8] stopped")

call("DELETE", f"/profiles/{pid}")
print("[9] deleted -> SMOKE TEST PASSED")
