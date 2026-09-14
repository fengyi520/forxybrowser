// Local SOCKS5 cascade bridge — the Node counterpart of `shardx/chain.py`
// and the desktop launcher's `chain.rs` loopback forwarder.
//
// A *chained* proxy sends traffic browser -> hop1 -> hop2 -> target. SOCKS5
// has no native "connect me to another proxy" verb, so the bridge fronts a
// loopback SOCKS5 endpoint and, for every client connection, does the cascade
// itself:
//
//   • connect to hop1 over SOCKS5, CONNECT to hop2:port (tunnel #1)
//   • inside that tunnel, run a second SOCKS5 handshake against hop2 and
//     CONNECT to the client's real target (tunnel #2)
//   • relay bytes both ways between the client and tunnel #2
//
// The engine only ever sees `--proxy-server=127.0.0.1:<bridge_port>`.
// UDP relay is intentionally not implemented, so the launcher-side policy
// stays conservative (disable QUIC, force `tcp_only` WebRTC) — the same
// fallback the desktop launcher uses when its chain forwarder cannot do UDP.
import { createConnection, createServer, type AddressInfo, type Socket } from "node:net";

import type { ParsedProxy } from "./proxy.js";

const CHUNK = 65536;

export class SocksError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "SocksError";
  }
}

/** Sequential byte reader for one socket. A single `data` listener feeds an
 *  internal buffer; `read(n)` resolves once n bytes are available, keeping any
 *  surplus for the next read. This avoids the multi-listener duplication a
 *  naive `recvExact` would hit with Node's broadcast `data` events. */
class BufReader {
  private buf = Buffer.alloc(0);
  private waiters: Array<{
    n: number;
    resolve: (b: Buffer) => void;
    reject: (e: Error) => void;
  }> = [];
  private closed = false;
  private failErr: Error | null = null;
  private readonly onData = (chunk: Buffer): void => this.push(chunk);

  constructor(private readonly sock: Socket) {
    sock.on("data", this.onData);
    sock.on("error", (err) => this.fail(err));
    sock.on("close", () => {
      this.closed = true;
      this.drain();
    });
  }

  /** Remove our listeners — call once the handshake is over and the socket
   *  switches to raw relay mode. */
  detach(): void {
    this.sock.off("data", this.onData);
    this.buf = Buffer.alloc(0);
  }

  read(n: number): Promise<Buffer> {
    if (this.buf.length >= n) {
      const out = this.buf.subarray(0, n);
      this.buf = this.buf.subarray(n);
      return Promise.resolve(Buffer.from(out));
    }
    if (this.closed || this.failErr) {
      return Promise.reject(this.failErr ?? new SocksError("connection closed during handshake"));
    }
    return new Promise((resolve, reject) => {
      this.waiters.push({ n, resolve, reject });
      this.drain();
    });
  }

  private push(chunk: Buffer): void {
    this.buf = Buffer.concat([this.buf, chunk]);
    this.drain();
  }

  private drain(): void {
    while (this.waiters.length && this.buf.length >= this.waiters[0].n) {
      const w = this.waiters.shift()!;
      const out = this.buf.subarray(0, w.n);
      this.buf = this.buf.subarray(w.n);
      w.resolve(Buffer.from(out));
    }
    if (this.closed) {
      while (this.waiters.length) {
        const w = this.waiters.shift()!;
        w.reject(new SocksError("connection closed during handshake"));
      }
    }
  }

  private fail(err: Error): void {
    this.failErr = err;
    this.drain();
  }
}

/** Read (host, port) for an ATYP that must already have been consumed from the
 * 4-byte VER/CMD/RSV/ATYP header by the caller. */
async function readSocksAddr(reader: BufReader, atyp: number): Promise<[string, number]> {
  let host: string;
  if (atyp === 0x01) {
    const raw = await reader.read(4);
    host = `${raw[0]}.${raw[1]}.${raw[2]}.${raw[3]}`;
  } else if (atyp === 0x03) {
    const len = (await reader.read(1))[0];
    host = (await reader.read(len)).toString("utf8");
  } else if (atyp === 0x04) {
    const raw = await reader.read(16);
    const parts: string[] = [];
    for (let i = 0; i < 16; i += 2) {
      parts.push(((raw[i] << 8) | raw[i + 1]).toString(16));
    }
    host = parts.join(":");
  } else {
    throw new SocksError(`unsupported ATYP 0x${atyp.toString(16)}`);
  }
  const portRaw = await reader.read(2);
  const port = (portRaw[0] << 8) | portRaw[1];
  return [host, port];
}

/** Perform a SOCKS5 CONNECT handshake on an already-connected socket.
 *  `sock` must already point at `proxy` — a fresh TCP connection, or a tunnel
 *  open to the proxy's listening port, which is exactly what a cascade needs
 *  for hop2 (the far end of tunnel #1 *is* hop2's SOCKS5 entry). */
export function socksConnectOn(
  sock: Socket,
  proxy: ParsedProxy,
  host: string,
  port: number,
  timeoutMs = 10000,
): Promise<void> {
  return new Promise((resolve, reject) => {
    const reader = new BufReader(sock);
    sock.setTimeout(timeoutMs);
    const onTimeout = () => {
      cleanup();
      reject(new SocksError(`timeout talking to ${proxy.host}:${proxy.port}`));
    };
    sock.on("timeout", onTimeout);
    const cleanup = (): void => {
      sock.setTimeout(0);
      sock.off("timeout", onTimeout);
      reader.detach();
    };

    (async () => {
      try {
        sock.write(Buffer.from([0x05, 0x02, 0x00, 0x02]));
        const method = (await reader.read(2))[1];
        if (method === 0x02) {
          if (!proxy.username) {
            throw new SocksError(`${proxy.host}:${proxy.port} requires auth but none given`);
          }
          const u = Buffer.from(proxy.username, "utf8");
          const p = Buffer.from(proxy.password ?? "", "utf8");
          sock.write(Buffer.concat([
            Buffer.from([0x01, u.length]), u,
            Buffer.from([p.length]), p,
          ]));
          const auth = await reader.read(2);
          if (auth[1] !== 0x00) {
            throw new SocksError(`${proxy.host}:${proxy.port} auth rejected`);
          }
        } else if (method !== 0x00) {
          throw new SocksError(`${proxy.host}:${proxy.port} offered method 0x${method.toString(16)}`);
        }

        const hostBuf = Buffer.from(host, "utf8");
        if (hostBuf.length > 255) {
          throw new SocksError("target hostname too long");
        }
        sock.write(Buffer.concat([
          Buffer.from([0x05, 0x01, 0x00, 0x03, hostBuf.length]),
          hostBuf,
          Buffer.from([(port >> 8) & 0xff, port & 0xff]),
        ]));
        const rep = await reader.read(4);
        if (rep[1] !== 0x00) {
          throw new SocksError(
            `${proxy.host}:${proxy.port} CONNECT refused (rep 0x${rep[1].toString(16)})`,
          );
        }
        const atyp = rep[3];
        if (atyp === 0x01) {
          await reader.read(4 + 2);
        } else if (atyp === 0x03) {
          const len = (await reader.read(1))[0];
          await reader.read(len + 2);
        } else if (atyp === 0x04) {
          await reader.read(16 + 2);
        }
        cleanup();
        resolve();
      } catch (err) {
        cleanup();
        sock.destroy();
        reject(err instanceof Error ? err : new SocksError(String(err)));
      }
    })();
  });
}

/** Open a TCP socket, speak SOCKS5 to `proxy`, and CONNECT to (host, port).
 *  Resolves with the connected socket. Used for hop1. */
export function socksHandshakeConnect(
  proxy: ParsedProxy,
  host: string,
  port: number,
  timeoutMs = 10000,
): Promise<Socket> {
  return new Promise((resolve, reject) => {
    const sock = createConnection({ host: proxy.host, port: proxy.port });
    sock.once("error", reject);
    sock.once("connect", () => {
      sock.off("error", reject);
      socksConnectOn(sock, proxy, host, port, timeoutMs)
        .then(() => resolve(sock))
        .catch((err) => {
          sock.destroy();
          reject(err instanceof Error ? err : new SocksError(String(err)));
        });
    });
  });
}

/** One-way relay a -> b; closes b when a ends, mirrors errors. */
function relay(a: Socket, b: Socket): void {
  const onData = (chunk: Buffer): void => {
    if (!b.destroyed && !b.writableEnded) b.write(chunk);
  };
  const onEnd = (): void => {
    try {
      b.end();
    } catch {
      /* ignore */
    }
  };
  const onError = (): void => {
    try {
      a.destroy();
    } catch {
      /* ignore */
    }
    try {
      b.destroy();
    } catch {
      /* ignore */
    }
  };
  const onClose = (): void => {
    a.off("data", onData);
    a.off("end", onEnd);
    a.off("error", onError);
    a.off("close", onClose);
    try {
      b.end();
    } catch {
      /* ignore */
    }
  };
  a.on("data", onData);
  a.on("end", onEnd);
  a.on("error", onError);
  a.on("close", onClose);
}

async function handleAConnection(client: Socket, hop1: ParsedProxy, hop2: ParsedProxy): Promise<void> {
  const reader = new BufReader(client);
  try {
    client.setTimeout(15000);
    client.on("timeout", () => client.destroy());

    const greet = await reader.read(2);
    if (greet[0] !== 0x05) {
      throw new SocksError("client is not speaking SOCKS5");
    }
    await reader.read(greet[1]);
    // We accept no-auth only; auth is performed per-hop by socksConnectOn.
    client.write(Buffer.from([0x05, 0x00]));

    const head = await reader.read(4); // VER/CMD/RSV/ATYP
    if (head[1] !== 0x01) {
      throw new SocksError(`unsupported CMD 0x${head[1].toString(16)}`);
    }
    const [targetHost, targetPort] = await readSocksAddr(reader, head[3]);

    // Tunnel 1: client -> hop1 -> hop2:port.
    const t1 = await socksHandshakeConnect(hop1, hop2.host, hop2.port);
    try {
      // Tunnel 2: inside t1, hop2 itself CONNECTs to the target.
      await socksConnectOn(t1, hop2, targetHost, targetPort, 10000);
    } catch (err) {
      t1.destroy();
      throw err;
    }
    client.write(Buffer.from([0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0]));

    // Bidirectional relay; t1 is the client-facing tunnel now.
    reader.detach();
    client.setTimeout(0);
    t1.setTimeout(0);
    relay(client, t1);
    relay(t1, client);
  } catch {
    // Handshake failures just close the client connection.
    client.destroy();
  }
}

/** A running loopback SOCKS5 cascade (hop1 -> hop2). Close it with `close()`;
 *  the engine points `--proxy-server` at `127.0.0.1:port`. */
export interface ChainBridge {
  hop1: ParsedProxy;
  hop2: ParsedProxy;
  port: number;
  /** Proxy URL the engine should use (`--proxy-server`). */
  readonly loopbackUrl: string;
  close(): void;
}

/** Bind a loopback cascade and start accepting, resolving once listening. */
export function startChainBridge(
  hop1: ParsedProxy,
  hop2: ParsedProxy,
  bindHost = "127.0.0.1",
  port = 0,
): Promise<ChainBridge> {
  return new Promise((resolve, reject) => {
    const server = createServer((client) => {
      handleAConnection(client, hop1, hop2).catch(() => client.destroy());
    });
    server.once("error", reject);
    server.listen(port, bindHost, () => {
      server.off("error", reject);
      const addr = server.address() as AddressInfo;
      let closed = false;
      resolve({
        hop1,
        hop2,
        port: addr.port,
        get loopbackUrl() {
          return `socks5://127.0.0.1:${addr.port}`;
        },
        close() {
          if (!closed) {
            closed = true;
            server.close();
          }
        },
      });
    });
  });
}