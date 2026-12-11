//! End-to-end test of the loopback SOCKS5→Shadowsocks relay against an
//! in-process, protocol-correct SS echo server. This exercises the handshake
//! plumbing and the bidirectional stream splice that the crypto unit tests do
//! not: a full SOCKS5 CONNECT from a client, tunnelled through SS, echoed back.

use forxybrowser_lib::ss;

async fn roundtrip(method: &str) {
    let password = "correct horse battery staple";
    let port = ss::selftest::spawn_ss_echo_server(method, password).await;

    let server = ss::SsServer {
        host: "127.0.0.1".into(),
        port,
        cipher: ss::Cipher::from_method(method).unwrap(),
        password: password.into(),
    };
    let relay_port = ss::start_or_reuse(&server).await.expect("start relay");

    // Act as Chromium: SOCKS5 greeting + CONNECT to any host (server echoes).
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    let mut c = TcpStream::connect(("127.0.0.1", relay_port)).await.unwrap();
    // greeting: version 5, 1 method, no-auth
    c.write_all(&[5, 1, 0]).await.unwrap();
    let mut sel = [0u8; 2];
    c.read_exact(&mut sel).await.unwrap();
    assert_eq!(sel, [5, 0], "{method}: socks method selection");
    // CONNECT 1.2.3.4:80 (ipv4)
    c.write_all(&[5, 1, 0, 1, 1, 2, 3, 4, 0, 80]).await.unwrap();
    let mut rep = [0u8; 10];
    c.read_exact(&mut rep).await.unwrap();
    assert_eq!(rep[1], 0, "{method}: CONNECT reply code (got {:#x})", rep[1]);

    // Send a payload; the SS server echoes it back through the tunnel.
    let msg = b"PING through shadowsocks";
    c.write_all(msg).await.unwrap();
    let mut got = vec![0u8; msg.len()];
    c.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, msg, "{method}: echoed payload mismatch");
}

#[tokio::test]
async fn relay_roundtrips_through_ss_server() {
    for method in ["aes-128-gcm", "aes-256-gcm", "chacha20-ietf-poly1305"] {
        roundtrip(method).await;
    }
}
