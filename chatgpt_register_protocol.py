# -*- coding: utf-8 -*-
"""
ChatGPT 注册协议客户端 —— 从抓包（packets-e50078b2-...jsonl）还原的纯 HTTP 注册链路。

流程（与抓包一一对应）：
  A. 会话准备   chatgpt.com  : providers -> session -> csrf
  B. 发起登录   chatgpt.com  : signin/openai -> authorize(302, 拿 auth.openai.com cookie)
  C. 注册       auth.openai.com : user/register -> email-otp/send -> email-otp/validate -> create_account
  D. 回跳       chatgpt.com  : callback/openai?code=...&state=...  (完成登录)
  E. 2FA 设置   chatgpt.com  : mfa/enroll (拿 TOTP secret) -> mfa/user/activate_enrollment
  F. 2FA 登录   auth.openai.com : authorize/continue -> password/verify -> mfa/issue_challenge -> mfa/verify

硬门槛（务必阅读）：
  1. sentinel token：auth.openai.com 的每个请求都要带 `openai-sentinel-token`（部分还要
     `openai-sentinel-so-token`）。它由浏览器里的 sentinel SDK 生成，无法凭空伪造。
     本脚本用 `sentinel_provider` 回调注入：返回 (sentinel_token, sentinel_so_token)。
     不带也能试，但很可能被 403 / fraud_guard 拦截。
  2. 邮箱验证码：`otp_getter` 回调，收到邮件后返回 6 位验证码（脚本不接邮箱）。
  3. TOTP：mfa/enroll 返回 base32 secret，脚本用 pyotp 生成激活码并保存 otpauth URL。
  4. 合规提示：自动化注册违反 OpenAI 服务条款，账号有被风控/封禁风险，仅用于你自有账号
     与合规测试场景。

依赖：pip install httpx pyotp
"""

from __future__ import annotations

import json
import uuid
import urllib.parse
from typing import Callable, Optional

import httpx
import pyotp

CHATGPT = "https://chatgpt.com"
AUTH = "https://auth.openai.com"

# 从抓包提取的真实客户端指纹（保持一致可降低风控异动概率）
CLIENT_BUILD = "11018478"
CLIENT_VERSION = "prod-51404fa88033510cc879b69b6499ac2cf384ae62"
CLIENT_ID = "app_X8zY6vW2pQ9tR3dE7nK1jL5gH"  # chatgpt.com 的 oauth client_id
UA = ("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 "
      "(KHTML, like Gecko) Chrome/152.0.0.0 Safari/537.36")

# sentinel 回调：() -> (sentinel_token: str|None, sentinel_so_token: str|None)
SentinelProvider = Callable[[], tuple[Optional[str], Optional[str]]]


class RegisterError(RuntimeError):
    pass


class ChatGPTRegisterClient:
    def __init__(
        self,
        device_id: Optional[str] = None,
        proxy: Optional[str] = None,
        sentinel_provider: Optional[SentinelProvider] = None,
        headers: Optional[dict] = None,
    ) -> None:
        self.device_id = device_id or uuid.uuid4().hex
        self.session_id = uuid.uuid4().hex
        self.sentinel_provider = sentinel_provider or (lambda: (None, None))
        transport = httpx.HTTPTransport(proxy=proxy) if proxy else None
        self.http = httpx.Client(
            transport=transport,
            timeout=30.0,
            follow_redirects=False,  # 302 自己处理，方便观察
        )
        self.base_headers = {
            "user-agent": UA,
            "accept-language": "vi-VN,vi;q=0.9,en-US;q=0.8,en;q=0.7",
            "sec-ch-ua": '"Chromium";v="152", "Google Chrome";v="152", "Not?A_Brand";v="24"',
            "sec-ch-ua-mobile": "?0",
            "sec-ch-ua-platform": '"Linux"',
            "oai-client-build-number": CLIENT_BUILD,
            "oai-client-version": CLIENT_VERSION,
            "oai-device-id": self.device_id,
            "oai-language": "vi-VN",
            "oai-session-id": self.session_id,
        }
        if headers:
            self.base_headers.update(headers)

    # ---- 工具 ----
    def _auth_headers(self, referer: str, extra: Optional[dict] = None) -> dict:
        """auth.openai.com 请求头：带上 sentinel 风控令牌。"""
        h = {
            **self.base_headers,
            "origin": AUTH,
            "referer": referer,
            "accept": "application/json",
            "x-openai-document-navigation-id": uuid.uuid4().hex,
            "x-access-flow-invocation-id": uuid.uuid4().hex,
            "x-datadog-origin": "rum",
        }
        st, so = self.sentinel_provider()
        if st:
            h["openai-sentinel-token"] = st
        if so:
            h["openai-sentinel-so-token"] = so
        if extra:
            h.update(extra)
        return h

    def _chat_headers(self, referer: str, extra: Optional[dict] = None) -> dict:
        h = {
            **self.base_headers,
            "origin": CHATGPT,
            "referer": referer,
            "x-openai-target-route": "",
            "x-openai-web-frontend": "core_web",
        }
        if extra:
            h.update(extra)
        return h

    @staticmethod
    def _json(resp: httpx.Response, what: str) -> dict:
        try:
            return resp.json()
        except Exception:
            raise RegisterError(f"{what} 非 JSON 响应: {resp.status_code} {resp.text[:300]}")

    # ---- A. 会话准备 ----
    def prepare_session(self) -> dict:
        """providers + session + csrf，返回 {csrf_token}。"""
        r = self.http.get(f"{CHATGPT}/api/auth/providers",
                          headers=self._chat_headers("https://chatgpt.com/auth/login"))
        r.raise_for_status()
        r = self.http.get(f"{CHATGPT}/api/auth/session",
                          headers=self._chat_headers("https://chatgpt.com/auth/login"))
        r.raise_for_status()
        r = self.http.get(f"{CHATGPT}/api/auth/csrf",
                          headers=self._chat_headers("https://chatgpt.com/auth/login"))
        csrf = self._json(r, "csrf").get("csrfToken")
        if not csrf:
            raise RegisterError("获取 csrfToken 失败")
        return {"csrf_token": csrf}

    # ---- B. 发起登录（signin/openai -> authorize 302） ----
    def start_signin(self, email: str, csrf_token: str, prompt: str = "login") -> httpx.Response:
        """返回 authorize 的 302 响应（Location 为 auth.openai.com 授权页）。
        跟随后 Set-Cookie 会写入 auth.openai.com 的会话 cookie。"""
        auth_log_id = uuid.uuid4().hex
        qs = urllib.parse.urlencode({
            "prompt": prompt,
            "ext-oai-did": self.device_id,
            "auth_session_logging_id": auth_log_id,
            "screen_hint": "login_or_signup",
            "login_hint": email,
        })
        body = urllib.parse.urlencode({
            "callbackUrl": "/",
            "csrfToken": csrf_token,
            "json": "true",
        })
        r = self.http.post(
            f"{CHATGPT}/api/auth/signin/openai?{qs}",
            headers=self._chat_headers("https://chatgpt.com/auth/login",
                                       {"content-type": "application/x-www-form-urlencoded"}),
            content=body,
        )
        if r.status_code != 200:
            raise RegisterError(f"signin/openai 失败: {r.status_code} {r.text[:300]}")
        data = self._json(r, "signin")
        auth_url = data.get("url")
        if not auth_url:
            raise RegisterError(f"signin 未返回授权 URL: {data}")
        # 跟随 authorize 302（会把 cookie 种进 auth.openai.com）
        ar = self.http.get(auth_url, headers=self._auth_headers(f"{CHATGPT}/auth/login"))
        if ar.status_code not in (200, 302):
            raise RegisterError(f"authorize 失败: {ar.status_code} {ar.text[:200]}")
        return ar

    # ---- C. 注册 ----
    def register(self, email: str, password: str) -> dict:
        """POST /api/accounts/user/register，返回 next 阶段信息。"""
        r = self.http.post(
            f"{AUTH}/api/accounts/user/register",
            headers=self._auth_headers(f"{AUTH}/create-account/password",
                                       {"content-type": "application/json"}),
            json={"username": email, "password": password},
        )
        if r.status_code != 200:
            raise RegisterError(f"user/register 失败: {r.status_code} {r.text[:300]}")
        return self._json(r, "register")

    def send_email_otp(self) -> None:
        """GET /api/accounts/email-otp/send（302 触发邮件）。"""
        r = self.http.get(f"{AUTH}/api/accounts/email-otp/send",
                          headers=self._auth_headers(f"{AUTH}/create-account/password"))
        if r.status_code not in (200, 302):
            raise RegisterError(f"email-otp/send 失败: {r.status_code} {r.text[:200]}")

    def validate_otp(self, code: str) -> dict:
        """POST /api/accounts/email-otp/validate，返回 about-you 阶段信息。"""
        r = self.http.post(
            f"{AUTH}/api/accounts/email-otp/validate",
            headers=self._auth_headers(f"{AUTH}/email-verification",
                                       {"content-type": "application/json"}),
            json={"code": code},
        )
        if r.status_code != 200:
            raise RegisterError(f"email-otp/validate 失败: {r.status_code} {r.text[:300]}")
        return self._json(r, "otp_validate")

    def create_account(self, name: str, birthdate: str) -> dict:
        """POST /api/accounts/create_account，返回含 OAuth code 的回跳 URL。"""
        r = self.http.post(
            f"{AUTH}/api/accounts/create_account",
            headers=self._auth_headers(f"{AUTH}/about-you",
                                       {"content-type": "application/json"}),
            json={"name": name, "birthdate": birthdate},
        )
        if r.status_code != 200:
            raise RegisterError(f"create_account 失败: {r.status_code} {r.text[:300]}")
        return self._json(r, "create_account")

    # ---- D. 回跳完成登录 ----
    def finish_callback(self, continue_url: str) -> httpx.Response:
        """GET chatgpt.com/api/auth/callback/openai?code=...&state=...（302 完成登录）。"""
        r = self.http.get(continue_url,
                          headers=self._chat_headers(f"{AUTH}/about-you"))
        if r.status_code not in (200, 302):
            raise RegisterError(f"callback 失败: {r.status_code} {r.text[:200]}")
        return r

    # ---- E. 2FA 设置 ----
    def enroll_totp(self) -> dict:
        """POST /backend-api/accounts/mfa/enroll，返回 {secret, factor, session_id}。"""
        r = self.http.post(
            f"{CHATGPT}/backend-api/accounts/mfa/enroll",
            headers=self._chat_headers(f"{CHATGPT}/chat",
                                       {"content-type": "application/json"}),
            json={"factor_type": "totp"},
        )
        if r.status_code != 200:
            raise RegisterError(f"mfa/enroll 失败: {r.status_code} {r.text[:300]}")
        return self._json(r, "enroll")

    def activate_totp(self, code: str, session_id: str, factor_type: str = "totp") -> dict:
        """POST /backend-api/accounts/mfa/user/activate_enrollment。"""
        r = self.http.post(
            f"{CHATGPT}/backend-api/accounts/mfa/user/activate_enrollment",
            headers=self._chat_headers(f"{CHATGPT}/chat",
                                       {"content-type": "application/json"}),
            json={"code": code, "factor_type": factor_type, "session_id": session_id},
        )
        if r.status_code != 200:
            raise RegisterError(f"mfa/activate 失败: {r.status_code} {r.text[:300]}")
        return self._json(r, "activate")

    # ---- F. 2FA 登录（供后续登录复用） ----
    def login_password(self, email: str, password: str) -> dict:
        """authorize/continue -> password/verify，返回 mfa challenge 阶段。"""
        r = self.http.post(
            f"{AUTH}/api/accounts/authorize/continue",
            headers=self._auth_headers(f"{AUTH}/log-in"),
            json={"username": {"kind": "email", "value": email}},
        )
        if r.status_code != 200:
            raise RegisterError(f"authorize/continue 失败: {r.status_code} {r.text[:300]}")
        r = self.http.post(
            f"{AUTH}/api/accounts/password/verify",
            headers=self._auth_headers(f"{AUTH}/log-in/password"),
            json={"password": password},
        )
        if r.status_code != 200:
            raise RegisterError(f"password/verify 失败: {r.status_code} {r.text[:300]}")
        return self._json(r, "password_verify")

    def mfa_verify(self, factor_id: str, totp: str) -> dict:
        """issue_challenge + mfa/verify，返回继续 URL。"""
        r = self.http.post(
            f"{AUTH}/api/accounts/mfa/issue_challenge",
            headers=self._auth_headers(f"{AUTH}/mfa-challenge/{factor_id}"),
            json={"id": factor_id, "type": "totp", "force_fresh_challenge": False},
        )
        r.raise_for_status()
        r = self.http.post(
            f"{AUTH}/api/accounts/mfa/verify",
            headers=self._auth_headers(f"{AUTH}/mfa-challenge/{factor_id}"),
            json={"id": factor_id, "type": "totp", "code": totp},
        )
        if r.status_code != 200:
            raise RegisterError(f"mfa/verify 失败: {r.status_code} {r.text[:300]}")
        return self._json(r, "mfa_verify")

    # ---- 一键注册 ----
    def register_account(
        self,
        email: str,
        password: str,
        name: str,
        birthdate: str,          # "YYYY-MM-DD"
        otp_getter: Callable[[], str],   # 收到邮件后返回 6 位验证码
        activate: bool = True,          # 是否设置并激活 TOTP
    ) -> dict:
        """执行完整注册：建号 + 密码 + TOTP。返回结果与 2FA 密钥。"""
        self.prepare_session()
        # B 阶段需要 csrf：prepare 里已请求 csrf，但为了顺序清晰这里重新取
        csrf = self.http.get(f"{CHATGPT}/api/auth/csrf",
                             headers=self._chat_headers("https://chatgpt.com/auth/login"))
        csrf_token = self._json(csrf, "csrf").get("csrfToken")
        self.start_signin(email, csrf_token)

        self.register(email, password)
        self.send_email_otp()
        code = otp_getter()
        self.validate_otp(code)
        ca = self.create_account(name, birthdate)

        continue_url = ca.get("continue_url")
        if not continue_url:
            raise RegisterError(f"create_account 未返回回跳 URL: {ca}")
        self.finish_callback(continue_url)

        result = {"email": email, "password": password, "name": name, "totp": None}
        if activate:
            en = self.enroll_totp()
            secret = en.get("secret")
            session_id = en.get("session_id")
            factor_id = (en.get("factor") or {}).get("id")
            if not secret or not session_id:
                raise RegisterError(f"mfa/enroll 缺 secret/session: {en}")
            otpauth = pyotp.TOTP(secret).provisioning_uri(email, issuer_name="OpenAI")
            totp_now = pyotp.TOTP(secret).now()
            self.activate_totp(totp_now, session_id)
            result["totp"] = {
                "secret": secret,
                "otpauth_url": otpauth,
                "factor_id": factor_id,
            }
        return result


# ---------------- 使用示例 ----------------
if __name__ == "__main__":
    import sys

    email = input("email: ").strip()
    password = input("password: ").strip()
    name = input("name (e.g. Zhang San): ").strip()
    birthdate = input("birthdate (YYYY-MM-DD): ").strip()

    def sentinel_provider():
        # TODO: 从真实浏览器提取 openai-sentinel-token（见 README 说明）。
        # 未接入时返回 (None, None)，可能被风控拦截。
        return None, None

    def otp_getter():
        return input("邮箱验证码（6位）: ").strip()

    client = ChatGPTRegisterClient(
        device_id=None,
        proxy="http://127.0.0.1:10809",  # 走你的本地代理链路（可选）
        sentinel_provider=sentinel_provider,
    )
    result = client.register_account(email, password, name, birthdate, otp_getter, activate=True)
    print("\n===== 注册成功 =====")
    print(json.dumps(result, ensure_ascii=False, indent=2))
    if result["totp"]:
        print(f"\nTOTP 密钥: {result['totp']['secret']}")
        print(f"认证器 URI: {result['totp']['otpauth_url']}")
