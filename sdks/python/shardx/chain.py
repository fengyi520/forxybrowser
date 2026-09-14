"""Local SOCKS5 cascade bridge — the SDK-side counterpart of the desktop
launcher's `chain.rs` loopback forwarder.

A *chained* proxy sends traffic browser -> hop1 -> hop2 -> target. SOCKS5 has
no native "connect me to another proxy" verb, so the bridge fronts a loopback
SOCKS5 endpoint and, for every client connection, does the cascade itself:

  • connect to hop1 over SOCKS5, CONNECT to hop2:port  (tunnel #1)
  • inside that tunnel, run a second SOCKS5 handshake against hop2 and
    CONNECT to the client's real target           (tunnel #2)
  • relay bytes both ways between the client and tunnel #2

The engine only ever sees `--proxy-server=127.0.0.1:<bridge_port>`, so the
whole chain behaves like one local proxy. UDP relay is intentionally not
implemented: `probe_udp` against the bridge returns None, which makes the
launcher-side policy conservative (disable QUIC, force `tcp_only` WebRTC) —
the same fallback the launcher uses when its chain forwarder cannot do UDP.
"""
from __future__ import annotations

import socket
import threading
from dataclasses import dataclass
from typing import Optional

from .proxy import ParsedProxy

_CHUNK = 65536


class SocksError(OSError):
    pass


def _recv_exact(sock: socket.socket, n: int) -> bytes:
    buf = b""
    while len(buf) < n:
        chunk = sock.recv(n - len(buf))
        if not chunk:
            raise SocksError("connection closed during handshake")
        buf += chunk
    return buf


def _read_socks_addr(sock: socket.socket, atyp: int) -> tuple[str, int]:
    """Read an SOCKS5 address (addr + port) for a given ATYP off an
    already-buffered stream. The 4-byte VER/CMD/RSV/ATYP header must already
    have been consumed by the caller. Returns (host, port)."""
    if atyp == 0x01:      # IPv4
        raw = _recv_exact(sock, 4)
        host = socket.inet_ntoa(raw)
    elif atyp == 0x03:    # domain
        ln = _recv_exact(sock, 1)[0]
        host = _recv_exact(sock, ln).decode("utf-8", "replace")
    elif atyp == 0x04:    # IPv6
        raw = _recv_exact(sock, 16)
        host = socket.inet_ntop(socket.AF_INET6, raw)
    else:
        raise SocksError(f"unsupported ATYP 0x{atyp:02x}")
    port = int.from_bytes(_recv_exact(sock, 2), "big")
    return host, port


def socks_handshake_connect(
    proxy: ParsedProxy,
    host: str,
    port: int,
    timeout: float = 10.0,
) -> socket.socket:
    """Open a TCP socket, speak SOCKS5 to `proxy`, and CONNECT to (host, port).
    Returns the connected socket. Used for hop1."""
    sock = socket.create_connection((proxy.host, proxy.port), timeout=timeout)
    sock.settimeout(timeout)
    try:
        socks_connect_on(sock, proxy, host, port, timeout)
        return sock
    except BaseException:
        sock.close()
        raise


def socks_connect_on(
    sock: socket.socket,
    proxy: ParsedProxy,
    host: str,
    port: int,
    timeout: float = 10.0,
) -> None:
    """Perform a SOCKS5 CONNECT handshake on an already-connected socket.
    `sock` must already point at `proxy` (either a fresh TCP connection or a
    tunnel open to the proxy's listening port — which is exactly what a
    cascade needs for hop2: the far end of tunnel #1 *is* hop2's SOCKS5
    entry)."""
    sock.settimeout(timeout)
    try:
        sock.sendall(bytes([0x05, 0x02, 0x00, 0x02]))
        method = _recv_exact(sock, 2)[1]
        if method == 0x02:
            if not (proxy.username or proxy.password):
                raise SocksError(f"{proxy.host}:{proxy.port} requires auth but none given")
            u = (proxy.username or "").encode()
            p = (proxy.password or "").encode()
            sock.sendall(bytes([0x01, len(u)]) + u + bytes([len(p)]) + p)
            if _recv_exact(sock, 2)[1] != 0x00:
                raise SocksError(f"{proxy.host}:{proxy.port} auth rejected")
        elif method != 0x00:
            raise SocksError(f"{proxy.host}:{proxy.port} offered method 0x{method:02x}")

        host_b = host.encode("idna") if "\x00" not in host else host.encode()
        if len(host_b) > 255:
            raise SocksError("target hostname too long")
        req = bytes([0x05, 0x01, 0x00, 0x03, len(host_b)]) + host_b + port.to_bytes(2, "big")
        sock.sendall(req)
        rep = _recv_exact(sock, 4)
        if rep[1] != 0x00:
            raise SocksError(f"{proxy.host}:{proxy.port} CONNECT refused (rep 0x{rep[1]:02x})")
        # Skip the reply address (ATYP + addr + port) so the stream is clean.
        atyp = rep[3]
        if atyp == 0x01:
            _recv_exact(sock, 4 + 2)
        elif atyp == 0x03:
            ln = _recv_exact(sock, 1)[0]
            _recv_exact(sock, ln + 2)
        elif atyp == 0x04:
            _recv_exact(sock, 16 + 2)
        return
    except BaseException:
        sock.close()
        raise



def _relay(a: socket.socket, b: socket.socket) -> None:
    try:
        while True:
            chunk = a.recv(_CHUNK)
            if not chunk:
                break
            b.sendall(chunk)
    except OSError:
        pass
    finally:
        try:
            b.shutdown(socket.SHUT_WR)
        except OSError:
            pass


def _handle(client: socket.socket, hop1: ParsedProxy, hop2: ParsedProxy) -> None:
    try:
        client.settimeout(15.0)
        ver, nmethods = _recv_exact(client, 2)
        if ver != 0x05:
            raise SocksError("client is not speaking SOCKS5")
        _recv_exact(client, nmethods)
        # We accept no-auth only; auth is performed per-hop by
        # socks_handshake_connect.
        client.sendall(bytes([0x05, 0x00]))

        head = _recv_exact(client, 4)   # VER/CMD/RSV/ATYP
        if head[1] != 0x01:
            raise SocksError(f"unsupported CMD 0x{head[1]:02x}")
        target_host, target_port = _read_socks_addr(client, head[3])

        # Tunnel 1: client -> hop1 -> hop2:port
        t1 = socks_handshake_connect(hop1, hop2.host, hop2.port)
        try:
            # Tunnel 2: inside t1, hop2 itself CONNECTs to the target. The far
            # end of t1 is hop2's SOCKS5 listener, so the second handshake is
            # written onto the same socket — that is what makes it a cascade.
            socks_connect_on(t1, hop2, target_host, target_port, 10.0)
        except BaseException:
            t1.close()
            raise
        client.sendall(bytes([0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0]))

        # Bidirectional relay; t1 is the client-facing tunnel now.
        t1.settimeout(None)
        client.settimeout(None)
        t1r = threading.Thread(target=_relay, args=(client, t1), daemon=True)
        t2r = threading.Thread(target=_relay, args=(t1, client), daemon=True)
        t1r.start()
        t2r.start()
        t1r.join()
        t2r.join()
    except (OSError, SocksError):
        pass
    finally:
        try:
            client.close()
        except OSError:
            pass


@dataclass
class ChainBridge:
    """A running loopback SOCKS5 cascade (hop1 -> hop2). Close it with
    `close()`; the engine points --proxy-server at `127.0.0.1:port`."""
    hop1: ParsedProxy
    hop2: ParsedProxy
    port: int
    _listener: socket.socket

    @property
    def loopback_url(self) -> str:
        """Proxy URL the engine should use (`--proxy-server`)."""
        return f"socks5://127.0.0.1:{self.port}"

    def close(self) -> None:
        try:
            self._listener.close()
        except OSError:
            pass


def start_chain_bridge(
    hop1: ParsedProxy,
    hop2: ParsedProxy,
    bind_host: str = "127.0.0.1",
    port: int = 0,
) -> ChainBridge:
    """Bind a loopback cascade and start accepting, returning the bridge."""
    listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind((bind_host, port))
    listener.listen(16)
    actual = listener.getsockname()[1]
    bridge = ChainBridge(hop1=hop1, hop2=hop2, port=actual, _listener=listener)

    def _accept_loop() -> None:
        while True:
            try:
                client, _ = listener.accept()
            except OSError:
                return
            threading.Thread(
                target=_handle,
                args=(client, hop1, hop2),
                daemon=True,
            ).start()

    threading.Thread(target=_accept_loop, daemon=True).start()
    return bridge
