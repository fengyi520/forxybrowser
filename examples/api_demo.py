# -*- coding: utf-8 -*-
"""forxybrowser 自动化 API + CDP 操控 示例脚本

通过本地 HTTP API（127.0.0.1:40326）用脚本完成完整链路：
  生成指纹 -> 创建带代理的环境 -> 启动（拿到 CDP 地址）-> 操控浏览器 -> 关闭 -> 清理

鉴权：Bearer token，10 年有效，在 设置 -> 自动化 API 设置 页面复制。
依赖：
  - API 部分：零依赖（urllib）
  - 操控部分：优先 patchright，其次 playwright（二选一即可，connect_over_cdp 同款接口），
    都没有时退回 websockets 演示最小 CDP 调用（pip install websockets）
用法：
  python examples/api_demo.py
  API_TOKEN=xxxx python examples/api_demo.py     # 或改下面的 API_TOKEN
"""
import base64
import json
import sys
import urllib.request
import urllib.error

# ---------- 配置 ----------
BASE = "http://127.0.0.1:40326"
API_TOKEN = ""          # 留空则从环境变量 FORXY_TOKEN 读
HEADLESS = True         # True=无头（指纹引擎原生支持，无头/有头指纹一致）
PROXY = "socks5://127.0.0.1:10809"   # 可选：绑定到环境的代理；置 None 则走 设置->网络 里的前置代理
PROFILE_NAME = "api-demo"
KEEP_PROFILE = False    # True=演示完保留环境

opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))  # 本机 API 不走系统代理


def call(method: str, path: str, body: dict | None = None):
    req = urllib.request.Request(
        BASE + path,
        data=json.dumps(body).encode() if body is not None else None,
        headers={"Authorization": f"Bearer {API_TOKEN}", "Content-Type": "application/json"},
        method=method,
    )
    try:
        r = opener.open(req, timeout=120)
        return json.loads(r.read() or b"{}")
    except urllib.error.HTTPError as e:
        raise SystemExit(f"[API] {method} {path} -> {e.code}: {e.read().decode()[:300]}")


def step(msg: str):
    print(f"\n=== {msg} ===")


# ---------- 第 1 步：生成一个随机指纹 ----------
def new_fingerprint(platform: str | None = None) -> dict:
    step("生成随机指纹 /fingerprint/new")
    path = f"/fingerprint/new/{platform}" if platform else "/fingerprint/new"
    fp = call("GET", path)["fingerprint"]
    ua = (fp.get("navigator") or {}).get("user_agent") or fp.get("user_agent") or "?"
    print("UA:", str(ua)[:80], "| timezone:", fp.get("timezone"))
    return fp


# ---------- 第 2 步：创建环境（可带代理）----------
def create_profile(name: str, fingerprint: dict, proxy: str | None = None) -> str:
    step(f"创建环境 POST /profiles (proxy={proxy})")
    body = {"name": name, "fingerprint": fingerprint}
    if proxy:
        # 代理字符串格式: [socks5://|http://|https://]host:port[:user:pass]
        # 服务端自动入库 + 测速(best-effort, 失败不阻塞) + 绑定到环境
        body["proxy"] = proxy
    created = call("POST", "/profiles", body)
    pid = created["id"]
    print("profile id:", pid, "| proxy_id:", created.get("_meta", {}).get("proxy_id") or created.get("proxy_id"))
    return pid


# ---------- 第 3 步：启动，拿 CDP WebSocket 地址 ----------
def start_profile(pid: str) -> str:
    step("启动环境 POST /profiles/:id/start")
    out = call("POST", f"/profiles/{pid}/start", {"headless": HEADLESS})
    cdp = (out.get("cdp") or {}).get("web_socket_debugger_url", "")
    print("pid:", out.get("pid"), "| CDP:", cdp[:60] + "...")
    if not cdp:
        raise SystemExit("启动成功但没拿到 CDP 地址（检查引擎 runtime 是否就绪）")
    return cdp


# ---------- 第 4 步：操控（三种方式任选其一）----------
def drive_with_patchright(cdp: str):
    """与 turb 项目的 Roxy 自动化同款用法，推荐。"""
    from patchright.sync_api import sync_playwright
    with sync_playwright() as p:
        browser = p.chromium.connect_over_cdp(cdp)
        ctx = browser.contexts[0]
        page = ctx.pages[0] if ctx.pages else ctx.new_page()
        page.goto("https://api.ipify.org", timeout=60000)  # 看出口 IP（验证代理生效）
        print("出口 IP:", page.inner_text("body"))
        page.screenshot(path="api_demo_screenshot.png")
        print("截图: api_demo_screenshot.png")
        browser.close()  # 只断开 CDP，不关浏览器进程


def drive_with_playwright(cdp: str):
    from playwright.sync_api import sync_playwright
    with sync_playwright() as p:
        browser = p.chromium.connect_over_cdp(cdp)
        ctx = browser.contexts[0]
        page = ctx.pages[0] if ctx.pages else ctx.new_page()
        page.goto("https://api.ipify.org", timeout=60000)  # 看出口 IP（验证代理生效）
        print("出口 IP:", page.content().split("<body>")[1].split("</body>")[0])
        page.screenshot(path="api_demo_screenshot.png")
        browser.close()


def drive_with_websockets(cdp: str):
    """零重依赖兜底：直接说 CDP 协议。"""
    import asyncio
    try:
        import websockets
    except ImportError:
        raise SystemExit("pip install websockets （或装 patchright/playwright 获得完整操控能力）")

    async def main():
        import urllib.parse
        async with websockets.connect(cdp, max_size=50 * 1024 * 1024) as ws:
            mid = 0

            async def cdp(method, params=None, sid=None):
                nonlocal mid
                mid += 1
                msg = {"id": mid, "method": method, "params": params or {}}
                if sid:
                    msg["sessionId"] = sid
                await ws.send(json.dumps(msg))
                while True:
                    data = json.loads(await ws.recv())
                    if data.get("id") == mid:
                        if "error" in data:
                            raise RuntimeError(data["error"])
                        return data.get("result", {})

            # 浏览器级：列出 targets，attach 第一个 page
            targets = (await cdp("Target.getTargets"))["targetInfos"]
            page_t = next(t for t in targets if t["type"] == "page")
            sid = (await cdp("Target.attachToTarget", {"targetId": page_t["targetId"], "flatten": True}))["sessionId"]
            # 在页面里跑 JS（指纹由引擎伪装，JS 看到的就是环境身份）
            ua = (await cdp("Runtime.evaluate", {"expression": "navigator.userAgent", "returnByValue": True}, sid))["result"]["value"]
            print("navigator.userAgent:", ua)
            await cdp("Page.navigate", {"url": "https://api.ipify.org"}, sid)
            await asyncio.sleep(4)  # 等加载
            ip = (await cdp("Runtime.evaluate", {"expression": "document.body.innerText", "returnByValue": True}, sid))["result"]["value"]
            print("出口 IP:", ip)

    asyncio.run(main())


# ---------- 第 5/6 步：关闭与清理 ----------
def stop_profile(pid: str):
    step("关闭环境 POST /profiles/:id/stop")
    print(call("POST", f"/profiles/{pid}/stop"))


def delete_profile(pid: str):
    step("清理环境 DELETE /profiles/:id")
    print(call("DELETE", f"/profiles/{pid}"))


def main():
    global API_TOKEN
    import os
    API_TOKEN = API_TOKEN or os.environ.get("FORXY_TOKEN", "")
    if not API_TOKEN:
        raise SystemExit("请设置 API_TOKEN（设置->自动化 API 设置 里复制）或环境变量 FORXY_TOKEN")

    fp = new_fingerprint()                       # 1. 指纹（可传 platform: "windows"/"macos"/"linux"）
    pid = create_profile(PROFILE_NAME, fp, PROXY)  # 2. 建环境（带代理）
    try:
        cdp = start_profile(pid)                 # 3. 启动
        drivers = []
        try:
            import patchright.sync_api  # noqa
            drivers.append(("patchright", drive_with_patchright))
        except ImportError:
            pass
        try:
            import playwright.sync_api  # noqa
            drivers.append(("playwright", drive_with_playwright))
        except ImportError:
            pass
        if drivers:
            step(f"用 {drivers[0][0]} 操控浏览器")
            drivers[0][1](cdp)
        else:
            step("用原生 CDP(websockets) 操控浏览器")
            drive_with_websockets(cdp)
    finally:
        stop_profile(pid)                        # 5. 关闭
        if not KEEP_PROFILE:
            delete_profile(pid)                  # 6. 清理


if __name__ == "__main__":
    main()
