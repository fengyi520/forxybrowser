//! Shadowsocks crypto + `ss://` parser tests.
//!
//! Kept as an integration target (not in-lib) because the lib unit-test harness
//! is disabled on Windows. Exercises the AEAD chunk framing, the EVP_BytesToKey
//! stretch, tamper rejection, and the share-link parser.

use forxybrowser_lib::proxy::ProxyKind;
use forxybrowser_lib::proxy_sub::{self as sub, SubFormat};
use forxybrowser_lib::ss::{self, Cipher};

/// EVP_BytesToKey's first digest is MD5(password). For password "test",
/// MD5("test") = 098f6bcd4621d373cade4e832627b4f6 — the first 16 bytes of every
/// key regardless of cipher. This anchors the derivation against a value we can
/// verify by hand.
#[test]
fn evp_bytes_to_key_first_block_is_md5_of_password() {
    let key = ss::selftest::derive_key("test", "aes-256-gcm").expect("key");
    assert_eq!(key.len(), 32);
    assert_eq!(
        hex(&key[..16]),
        "098f6bcd4621d373cade4e832627b4f6",
        "first 16 key bytes must be MD5(password)"
    );
}

#[test]
fn cipher_key_and_salt_sizes_match_spec() {
    assert_eq!(Cipher::from_method("aes-128-gcm").unwrap().key_len(), 16);
    assert_eq!(Cipher::from_method("aes-256-gcm").unwrap().key_len(), 32);
    assert_eq!(
        Cipher::from_method("chacha20-ietf-poly1305").unwrap().key_len(),
        32
    );
    // Salt length equals key length for every AEAD cipher.
    for m in ["aes-128-gcm", "aes-256-gcm", "chacha20-ietf-poly1305"] {
        let c = Cipher::from_method(m).unwrap();
        assert_eq!(c.salt_len(), c.key_len());
    }
    // Unknown / legacy methods are rejected (never silently accepted).
    assert!(Cipher::from_method("rc4-md5").is_none());
    assert!(Cipher::from_method("aes-256-cfb").is_none());
}

#[test]
fn aead_chunks_roundtrip_every_cipher() {
    // Bodies at and below the per-chunk maximum round-trip one-to-one.
    let bodies: &[&[u8]] = &[b"", b"a", b"GET / HTTP/1.1\r\n\r\n", &[7u8; 16000]];
    for method in ["aes-128-gcm", "aes-256-gcm", "chacha20-ietf-poly1305"] {
        let got = ss::selftest::chunk_roundtrip(method, "s3cr3t", bodies);
        assert_eq!(got.len(), bodies.len(), "{method}: chunk count");
        for (i, want) in bodies.iter().enumerate() {
            assert_eq!(&got[i][..], *want, "{method}: chunk {i} body mismatch");
        }
    }
    // A body larger than MAX_CHUNK is split by the writer; the receiver yields
    // the pieces back in order, and their concatenation is the original bytes.
    let big: Vec<u8> = (0..70_000u32).map(|i| (i % 251) as u8).collect();
    for method in ["aes-128-gcm", "aes-256-gcm", "chacha20-ietf-poly1305"] {
        let parts = ss::selftest::chunk_roundtrip(method, "s3cr3t", &[&big]);
        let joined: Vec<u8> = parts.concat();
        assert_eq!(joined, big, "{method}: large-body reassembly");
    }
}

#[test]
fn wrong_password_is_rejected_by_aead_tag() {
    for method in ["aes-128-gcm", "aes-256-gcm", "chacha20-ietf-poly1305"] {
        assert!(
            ss::selftest::tamper_rejected(method, "right-password"),
            "{method}: a wrong key must fail the AEAD tag"
        );
    }
}

/// SIP002 form: `ss://base64url(method:password)@host:port#name`.
#[test]
fn parses_sip002_base64_userinfo() {
    // base64("chacha20-ietf-poly1305:passw0rd")
    let userinfo = b64("chacha20-ietf-poly1305:passw0rd");
    let link = format!("ss://{userinfo}@1.2.3.4:8388#JP%20Node");
    let p = sub::parse_body(&link, SubFormat::Share);
    assert_eq!(p.entries.len(), 1, "one usable node");
    let e = &p.entries[0];
    assert_eq!(e.kind, ProxyKind::Ss);
    assert_eq!(e.host, "1.2.3.4");
    assert_eq!(e.port, 8388);
    assert_eq!(e.cipher, "chacha20-ietf-poly1305");
    assert_eq!(e.password, "passw0rd");
    assert_eq!(e.name, "JP Node");
}

/// Legacy whole-blob form: `ss://base64(method:password@host:port)#name`.
#[test]
fn parses_legacy_whole_blob() {
    let blob = b64("aes-256-gcm:pw@5.6.7.8:9000");
    let link = format!("ss://{blob}#HK");
    let p = sub::parse_body(&link, SubFormat::Share);
    assert_eq!(p.entries.len(), 1);
    let e = &p.entries[0];
    assert_eq!(e.kind, ProxyKind::Ss);
    assert_eq!((e.host.as_str(), e.port), ("5.6.7.8", 9000));
    assert_eq!(e.cipher, "aes-256-gcm");
    assert_eq!(e.password, "pw");
}

/// An `ss://` node with a cipher we do not implement is reported as unsupported
/// (counted), not silently dropped and not mis-imported.
#[test]
fn unsupported_ss_cipher_is_reported_not_imported() {
    let userinfo = b64("rc4-md5:pw");
    let link = format!("ss://{userinfo}@1.2.3.4:8388#old");
    let p = sub::parse_body(&link, SubFormat::Share);
    assert!(p.entries.is_empty(), "legacy cipher must not import");
    assert_eq!(p.skipped.len(), 1);
    assert_eq!(p.skipped[0].scheme, "ss");
}

/// A Clash `type: ss` node with a supported cipher imports as an `Ss` entry.
#[test]
fn clash_ss_node_imports() {
    let body = "proxies:\n  - {name: ss1, type: ss, server: 9.9.9.9, port: 443, cipher: aes-128-gcm, password: secret}\n";
    let p = sub::parse_body(body, SubFormat::Clash);
    assert_eq!(p.entries.len(), 1);
    let e = &p.entries[0];
    assert_eq!(e.kind, ProxyKind::Ss);
    assert_eq!(e.cipher, "aes-128-gcm");
    assert_eq!(e.password, "secret");
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn b64(s: &str) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(s.as_bytes())
}
