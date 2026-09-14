"""Launcher HTTP client for the forxybrowser / ShardX desktop automation API.

Unlike :class:`shardx.ShardX`, this client does **not** download or spawn its
own engine. It drives profiles owned by a running desktop launcher over
``http://127.0.0.1:<api_port>`` (default 40326), so ``open``/``close``/
``delete`` semantics are shared with the GUI and every other automation
client.

Authentication accepts either the launcher master JWT (Settings -> API) or a
scoped API key. Read-only keys may call the list methods; opening, closing,
deleting and batch calls require a write-capable key.
"""
from __future__ import annotations

from dataclasses import dataclass, field
from typing import Any, Optional, Sequence

import httpx


class LauncherApiError(RuntimeError):
    """Raised when the launcher answers with a non-2xx status."""

    def __init__(self, status: int, body: Any) -> None:
        detail = body if isinstance(body, str) else repr(body)
        super().__init__(f"launcher API {status}: {detail}" if detail else f"launcher API {status}")
        self.status = status
        self.body = body


@dataclass
class CdpEndpoint:
    port: int
    http_url: str
    web_socket_debugger_url: str
    raw: dict = field(default_factory=dict)


@dataclass
class RunningProfile:
    profile_id: str
    name: str
    pid: int
    cdp: Optional[CdpEndpoint]
    uptime_ms: int
    robot_running: bool
    folder: str
    proxy: Optional[str]
    chain_port: Optional[int]
    project_id: Optional[str]
    engine_id: Optional[str]
    raw: dict = field(default_factory=dict)


@dataclass
class ProfileSummary:
    id: str
    name: str
    folder: str
    proxy_id: Optional[str]
    project_id: Optional[str]
    running: bool
    cdp: Optional[CdpEndpoint]
    raw: dict = field(default_factory=dict)


@dataclass
class OpenResult:
    profile_id: str
    pid: int
    headless: bool
    cdp: Optional[CdpEndpoint]
    raw: dict = field(default_factory=dict)


@dataclass
class BatchStartItem:
    profile_id: str
    pid: int
    headless: bool
    cdp: Optional[CdpEndpoint]
    attempts: int
    raw: dict = field(default_factory=dict)


@dataclass
class BatchStartFailure:
    profile_id: str
    error: str
    attempts: int
    stage: str  # "preflight" | "launch"
    raw: dict = field(default_factory=dict)


@dataclass
class BatchStartResult:
    started: list[BatchStartItem]
    failed: list[BatchStartFailure]
    preflight_failed: list[BatchStartFailure]
    requested_count: int
    concurrency: int
    stagger_ms: int
    retries: int
    preflight: bool
    raw: dict = field(default_factory=dict)


@dataclass
class CloseResult:
    profile_id: str
    stopped: bool
    raw: dict = field(default_factory=dict)


@dataclass
class BatchStopItem:
    profile_id: str
    stopped: bool
    error: Optional[str] = None
    raw: dict = field(default_factory=dict)


@dataclass
class BatchStopResult:
    stopped: list[BatchStopItem]
    not_running: list[str]
    raw: dict = field(default_factory=dict)


@dataclass
class DeleteResult:
    id: str
    deleted: bool
    already_gone: bool
    trashed: bool
    raw: dict = field(default_factory=dict)


def _as_dict(value: Any) -> dict:
    return value if isinstance(value, dict) else {}


def _cdp(value: Any) -> Optional[CdpEndpoint]:
    raw = _as_dict(value)
    if not raw:
        return None
    return CdpEndpoint(
        port=int(raw.get("port") or 0),
        http_url=str(raw.get("http_url") or ""),
        web_socket_debugger_url=str(raw.get("web_socket_debugger_url") or ""),
        raw=raw,
    )


def _nullable_str(value: Any) -> Optional[str]:
    return value if isinstance(value, str) and value else None


def _nullable_int(value: Any) -> Optional[int]:
    return int(value) if isinstance(value, (int, float)) else None


class LauncherClient:
    """Thin, typed wrapper over the desktop launcher's HTTP API.

    Example:
        >>> client = LauncherClient(token=os.environ["FORXY_API_TOKEN"])
        >>> opened = client.open("profile-id")
        >>> print(opened.cdp.web_socket_debugger_url)
        >>> client.close("profile-id")
        >>> client.delete("profile-id")

    Call :meth:`shutdown` (or use the object as a context manager) to close the
    underlying HTTP connection pool.
    """

    def __init__(
        self,
        token: str,
        *,
        host: str = "127.0.0.1",
        port: int = 40326,
        base_url: Optional[str] = None,
        timeout: float = 30.0,
        client: Optional[httpx.Client] = None,
    ) -> None:
        if not token or not token.strip():
            raise ValueError(
                "LauncherClient requires a token from Settings -> API (or a scoped API key)"
            )
        self.base_url = (base_url or f"http://{host}:{port}").rstrip("/")
        self.token = token
        self._owns_client = client is None
        self._client = client or httpx.Client(timeout=timeout)

    # ---- lifecycle of this HTTP client ----

    def __enter__(self) -> "LauncherClient":
        return self

    def __exit__(self, *exc_info: object) -> None:
        self.shutdown()

    def shutdown(self) -> None:
        """Close the underlying HTTP connection pool (does not close profiles)."""
        if self._owns_client:
            self._client.close()

    # ---- reads ----

    def list_running(self) -> list[RunningProfile]:
        """GET /running — profiles that are open now, with CDP and uptime."""
        body = self._request("GET", "/running")
        if not isinstance(body, list):
            return []
        out: list[RunningProfile] = []
        for item in body:
            raw = _as_dict(item)
            out.append(
                RunningProfile(
                    profile_id=str(raw.get("profile_id") or ""),
                    name=str(raw.get("name") or ""),
                    pid=int(raw.get("pid") or 0),
                    cdp=_cdp(raw.get("cdp")),
                    uptime_ms=int(raw.get("uptime_ms") or 0),
                    robot_running=raw.get("robot_running") is True,
                    folder=str(raw.get("folder") or ""),
                    proxy=_nullable_str(raw.get("proxy")),
                    chain_port=_nullable_int(raw.get("chain_port")),
                    project_id=_nullable_str(raw.get("project_id")),
                    engine_id=_nullable_str(raw.get("engine_id")),
                    raw=raw,
                )
            )
        return out

    def list_profiles(self) -> list[ProfileSummary]:
        """GET /profiles — stored profiles plus their live running state."""
        body = self._request("GET", "/profiles")
        if not isinstance(body, list):
            return []
        out: list[ProfileSummary] = []
        for item in body:
            raw = _as_dict(item)
            out.append(
                ProfileSummary(
                    id=str(raw.get("id") or ""),
                    name=str(raw.get("name") or ""),
                    folder=str(raw.get("folder") or ""),
                    proxy_id=_nullable_str(raw.get("proxy_id")),
                    project_id=_nullable_str(raw.get("project_id")),
                    running=raw.get("running") is True,
                    cdp=_cdp(raw.get("cdp")),
                    raw=raw,
                )
            )
        return out

    # ---- lifecycle ----

    def open(
        self,
        profile_id: str,
        *,
        headless: bool = False,
        first_screen: Optional[bool] = None,
    ) -> OpenResult:
        """POST /profiles/:id/start — open a stored profile and expose CDP."""
        payload: dict = {"headless": headless}
        if first_screen is not None:
            payload["first_screen"] = first_screen
        raw = _as_dict(self._request("POST", f"/profiles/{profile_id}/start", payload))
        return OpenResult(
            profile_id=str(raw.get("profile_id") or profile_id),
            pid=int(raw.get("pid") or 0),
            headless=raw.get("headless") is True,
            cdp=_cdp(raw.get("cdp")),
            raw=raw,
        )

    def close(self, profile_id: str) -> CloseResult:
        """POST /profiles/:id/stop — close the profile's engine."""
        raw = _as_dict(self._request("POST", f"/profiles/{profile_id}/stop"))
        return CloseResult(
            profile_id=str(raw.get("profile_id") or profile_id),
            stopped=raw.get("stopped") is True,
            raw=raw,
        )

    def delete(self, profile_id: str) -> DeleteResult:
        """DELETE /profiles/:id — move a stored profile to the launcher trash."""
        raw = _as_dict(self._request("DELETE", f"/profiles/{profile_id}"))
        return DeleteResult(
            id=str(raw.get("id") or profile_id),
            deleted=raw.get("deleted") is True,
            already_gone=raw.get("already_gone") is True,
            trashed=raw.get("trashed") is True,
            raw=raw,
        )

    delete_profile = delete

    def batch_start(
        self,
        profile_ids: Sequence[str],
        *,
        headless: bool = False,
        concurrency: Optional[int] = None,
        stagger_ms: Optional[int] = None,
        retries: Optional[int] = None,
        preflight: Optional[bool] = None,
    ) -> BatchStartResult:
        """POST /profiles/batch/start — open several profiles in one request.

        The launcher validates every profile first (``preflight``), limits
        parallel launches (``concurrency``), spaces slots (``stagger_ms``) and
        retries individual failures without aborting the batch. Every started
        item carries its own CDP endpoint for patchright/Playwright.
        """
        ids = list(profile_ids)
        if not ids:
            raise ValueError("batch_start requires at least one profile id")
        payload: dict = {"profile_ids": ids, "headless": headless}
        if concurrency is not None:
            payload["concurrency"] = concurrency
        if stagger_ms is not None:
            payload["stagger_ms"] = stagger_ms
        if retries is not None:
            payload["retries"] = retries
        if preflight is not None:
            payload["preflight"] = preflight
        raw = _as_dict(self._request("POST", "/profiles/batch/start", payload))

        started = [
            BatchStartItem(
                profile_id=str(_as_dict(item).get("profile_id") or ""),
                pid=int(_as_dict(item).get("pid") or 0),
                headless=_as_dict(item).get("headless") is True,
                cdp=_cdp(_as_dict(item).get("cdp")),
                attempts=int(_as_dict(item).get("attempts") or 0),
                raw=_as_dict(item),
            )
            for item in (raw.get("started") if isinstance(raw.get("started"), list) else [])
        ]
        failed = [
            BatchStartFailure(
                profile_id=str(_as_dict(item).get("profile_id") or ""),
                error=str(_as_dict(item).get("error") or ""),
                attempts=int(_as_dict(item).get("attempts") or 0),
                stage="launch",
                raw=_as_dict(item),
            )
            for item in (raw.get("failed") if isinstance(raw.get("failed"), list) else [])
        ]
        preflight_failed = [
            BatchStartFailure(
                profile_id=str(_as_dict(item).get("profile_id") or ""),
                error=str(_as_dict(item).get("error") or ""),
                attempts=0,
                stage="preflight",
                raw=_as_dict(item),
            )
            for item in (
                raw.get("preflight_failed") if isinstance(raw.get("preflight_failed"), list) else []
            )
        ]
        return BatchStartResult(
            started=started,
            failed=failed,
            preflight_failed=preflight_failed,
            requested_count=int(raw.get("requested_count") or 0),
            concurrency=int(raw.get("concurrency") or 0),
            stagger_ms=int(raw.get("stagger_ms") or 0),
            retries=int(raw.get("retries") or 0),
            preflight=raw.get("preflight") is True,
            raw=raw,
        )

    def batch_stop(self, profile_ids: Sequence[str]) -> BatchStopResult:
        """POST /profiles/batch/stop — close several profiles in one request."""
        ids = list(profile_ids)
        if not ids:
            raise ValueError("batch_stop requires at least one profile id")
        raw = _as_dict(
            self._request("POST", "/profiles/batch/stop", {"profile_ids": ids})
        )
        stopped = [
            BatchStopItem(
                profile_id=str(_as_dict(item).get("profile_id") or ""),
                stopped=_as_dict(item).get("stopped") is True,
                error=_nullable_str(_as_dict(item).get("error")),
                raw=_as_dict(item),
            )
            for item in (raw.get("stopped") if isinstance(raw.get("stopped"), list) else [])
        ]
        not_running = [
            str(_as_dict(item).get("profile_id") or "")
            for item in (raw.get("not_running") if isinstance(raw.get("not_running"), list) else [])
            if _as_dict(item).get("profile_id")
        ]
        return BatchStopResult(stopped=stopped, not_running=not_running, raw=raw)

    # ---- transport ----

    def _request(self, method: str, path: str, body: Optional[dict] = None) -> Any:
        try:
            response = self._client.request(
                method,
                f"{self.base_url}{path}",
                headers={
                    "Authorization": f"Bearer {self.token}",
                    "Accept": "application/json",
                },
                json=body,
            )
        except httpx.HTTPError as exc:
            raise RuntimeError(f"launcher request failed: {method} {path}: {exc}") from exc
        payload: Any = None
        if response.content:
            try:
                payload = response.json()
            except ValueError:
                payload = response.text
        if response.status_code < 200 or response.status_code >= 300:
            raise LauncherApiError(response.status_code, payload)
        return payload


__all__ = [
    "LauncherClient",
    "LauncherApiError",
    "CdpEndpoint",
    "RunningProfile",
    "ProfileSummary",
    "OpenResult",
    "BatchStartItem",
    "BatchStartFailure",
    "BatchStartResult",
    "CloseResult",
    "BatchStopItem",
    "BatchStopResult",
    "DeleteResult",
]