//! Mailbox pool tests: verification-code extraction, MIME/encoded-word
//! decoding, and allocation against a provider that needs no network.
//!
//! These run as an integration target because the lib unit-test harness is
//! disabled on Windows (see Cargo.toml `[lib] test = false`).

use forxybrowser_lib::mail::{self, MailProvider, MailStatus, Mailbox};
use forxybrowser_lib::mail_imap as imap;
use forxybrowser_lib::set_config_root_for_test;

static ROOT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn with_temp_root<T>(f: impl FnOnce() -> T) -> T {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let dir = std::env::temp_dir().join(format!("fx-mail-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    set_config_root_for_test(Some(dir.clone()));
    let out = f();
    set_config_root_for_test(None);
    let _ = std::fs::remove_dir_all(&dir);
    out
}

/// A mailbox that needs no provider at all, so allocation is testable offline.
fn manual(address: &str, name: &str) -> Mailbox {
    Mailbox {
        name: name.into(),
        address: address.into(),
        provider: MailProvider::Manual,
        ..Default::default()
    }
}

fn imap_box(address: &str, name: &str) -> Mailbox {
    Mailbox {
        name: name.into(),
        address: address.into(),
        provider: MailProvider::Imap,
        imap: Some(mail::ImapConfig {
            host: "imap.example.com".into(),
            port: 993,
            tls: true,
            username: address.into(),
            password: "pw".into(),
            folder: String::new(),
            access_token: String::new(),
        }),
        ..Default::default()
    }
}

// ---- code extraction ----

#[test]
fn keyword_hits_win_over_stray_digits() {
    assert_eq!(mail::extract_code("Your code is 483920").as_deref(), Some("483920"));
    assert_eq!(mail::extract_code("验证码：7391").as_deref(), Some("7391"));
    assert_eq!(mail::extract_code("OTP: 55213").as_deref(), Some("55213"));
    assert_eq!(mail::extract_code("Your 2FA passcode is 112233").as_deref(), Some("112233"));
}

#[test]
fn a_long_number_is_not_a_code() {
    // 11 digits next to the keyword: an order id, not a verification code.
    assert_eq!(mail::extract_code("Your code order 12345678901"), None);
}

#[test]
fn separated_digits_are_joined() {
    assert_eq!(mail::extract_code("Your code: 821-347").as_deref(), Some("821347"));
}

#[test]
fn keywordless_fallbacks_skip_footers() {
    let body = "Thanks for signing up.\n\n482913\n\nUnsubscribe: 9191";
    assert_eq!(mail::extract_code(&body).as_deref(), Some("482913"));
}

#[test]
fn a_custom_pattern_can_be_a_capture_group() {
    // `code=(\d{6})` should hand back just the digits.
    assert_eq!(
        mail::extract_code_with("token code=778899 end", r"code=(\d{6})").as_deref(),
        Some("778899")
    );
}

#[test]
fn a_broken_pattern_falls_back_instead_of_reporting_nothing() {
    // A typo in the pattern must not make a mailbox look empty.
    assert_eq!(
        mail::extract_code_with("Your code is 445566", "(((").as_deref(),
        Some("445566")
    );
}

#[test]
fn empty_text_has_no_code() {
    assert_eq!(mail::extract_code(""), None);
    assert_eq!(mail::extract_code("   "), None);
}

// ---- address redaction ----

#[test]
fn addresses_are_redacted_for_logs() {
    assert_eq!(mail::redact_address("jane.doe@example.com"), "j***e@example.com");
    assert_eq!(mail::redact_address("ab@x.io"), "a***@x.io");
    assert_eq!(mail::redact_address("not-an-address"), "***");
}

// ---- MIME / header decoding ----

#[test]
fn rfc2047_subjects_are_decoded() {
    // A Chinese subject arrives base64-encoded; without decoding, a subject
    // filter would never match the mail it was written for.
    assert_eq!(
        imap::decode_encoded_words("=?UTF-8?B?6aqM6K+B56CB?="),
        "验证码"
    );
    // Q encoding, with `_` standing in for a space.
    assert_eq!(imap::decode_encoded_words("=?UTF-8?Q?Code_is_ready?="), "Code is ready");
    // Mixed encoded and plain text.
    assert_eq!(
        imap::decode_encoded_words("Re: =?UTF-8?B?6aqM6K+B56CB?= (no reply)"),
        "Re: 验证码 (no reply)"
    );
}

#[test]
fn a_stray_encoded_word_marker_is_kept() {
    // Not a real encoded word: it must not be swallowed.
    assert_eq!(imap::decode_encoded_words("what is =? this"), "what is =? this");
}

#[test]
fn quoted_printable_is_decoded() {
    assert_eq!(imap::decode_quoted_printable("code=3D483920"), "code=483920");
    // Soft line break.
    assert_eq!(imap::decode_quoted_printable("48=\r\n3920"), "483920");
    assert_eq!(imap::decode_quoted_printable("caf=C3=A9"), "café");
}

#[test]
fn plain_bodies_pass_through() {
    let raw = "From: a@b.c\r\nSubject: hi\r\nContent-Type: text/plain\r\n\r\nYour code is 111222\r\n";
    let text = imap::extract_text_part(raw);
    assert!(text.contains("111222"), "got {text:?}");
    assert_eq!(mail::extract_code(&text).as_deref(), Some("111222"));
}

#[test]
fn multipart_prefers_text_plain_over_html() {
    let raw = "\
From: a@b.c\r
Subject: verify\r
Content-Type: multipart/alternative; boundary=\"XYZ\"\r
\r
--XYZ\r
Content-Type: text/plain; charset=utf-8\r
Content-Transfer-Encoding: quoted-printable\r
\r
Your code is 654321\r
--XYZ\r
Content-Type: text/html; charset=utf-8\r
\r
<html><style>td{color:#a1b2c3}</style><body>Your code is 654321</body></html>\r
--XYZ--\r
";
    let text = imap::extract_text_part(raw);
    assert_eq!(mail::extract_code(&text).as_deref(), Some("654321"));
    // The CSS hex colour must not become a candidate.
    assert!(!text.contains("a1b2c3"), "style block leaked: {text:?}");
}

#[test]
fn base64_bodies_are_decoded_before_extraction() {
    use base64::Engine as _;
    let body = base64::engine::general_purpose::STANDARD.encode("Your code is 990011");
    let raw = format!(
        "Content-Type: text/plain\r\nContent-Transfer-Encoding: base64\r\n\r\n{body}\r\n"
    );
    let text = imap::extract_text_part(&raw);
    assert_eq!(mail::extract_code(&text).as_deref(), Some("990011"));
}

#[test]
fn html_only_mail_still_yields_a_code() {
    let raw = "\
Content-Type: text/html; charset=utf-8\r
\r
<html><head><style>.x{color:#ff0000}</style></head>\r
<body><p>Your code is <b>334455</b></p><p>Unsubscribe 778899</p></body></html>\r
";
    let text = imap::extract_text_part(raw);
    assert_eq!(mail::extract_code(&text).as_deref(), Some("334455"));
}

// ---- pool allocation ----

#[test]
fn allocation_rents_and_returns_a_mailbox() {
    with_temp_root(|| {
        let a = mail::save_entry(imap_box("a@example.com", "a")).unwrap();
        let b = mail::save_entry(imap_box("b@example.com", "b")).unwrap();

        let st = mail::stats();
        assert_eq!((st.total, st.available, st.in_use), (2, 2, 0));

        let rented = mail::allocate(None, Some("acct-1"), Some("prof-1")).unwrap();
        assert_eq!(rented.id, a.id, "the pool drains oldest-first");
        assert_eq!(rented.status, MailStatus::InUse);
        assert_eq!(rented.assigned_account_id.as_deref(), Some("acct-1"));
        assert_eq!(rented.assigned_profile_id.as_deref(), Some("prof-1"));
        assert!(rented.assigned_at.is_some());

        // A second allocation must not hand out the same address.
        let second = mail::allocate(None, Some("acct-2"), None).unwrap();
        assert_eq!(second.id, b.id);

        // Pool exhausted.
        let err = mail::allocate(None, None, None).unwrap_err().to_string();
        assert!(err.contains("no available address"), "got {err}");

        let held = mail::held_by_account("acct-1");
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].id, a.id);

        // Release one and it is rentable again.
        mail::release(&a.id).unwrap();
        let again = mail::allocate(None, Some("acct-3"), None).unwrap();
        assert_eq!(again.id, a.id);
        assert!(mail::held_by_account("acct-1").is_empty());

        // Release by account, then everything.
        assert_eq!(mail::release_account("acct-3").unwrap(), 1);
        let _ = mail::allocate(None, Some("acct-4"), None).unwrap();
        assert_eq!(mail::release_all().unwrap(), 2);
        assert_eq!(mail::stats().in_use, 0);
    });
}

#[test]
fn a_specific_mailbox_can_be_rented_and_refused() {
    with_temp_root(|| {
        let a = mail::save_entry(imap_box("a@example.com", "a")).unwrap();

        let picked = mail::allocate(Some(&a.id), None, None).unwrap();
        assert_eq!(picked.id, a.id);

        // Already rented: asking for it by id must fail rather than double-book.
        let err = mail::allocate(Some(&a.id), None, None).unwrap_err().to_string();
        assert!(err.contains("cannot be allocated"), "got {err}");

        let err = mail::allocate(Some("nope"), None, None).unwrap_err().to_string();
        assert!(err.contains("cannot be allocated"), "got {err}");
    });
}

#[test]
fn manual_mailboxes_are_never_auto_allocated() {
    with_temp_root(|| {
        mail::save_entry(manual("manual@example.com", "manual")).unwrap();
        mail::save_entry(imap_box("pooled@example.com", "pooled")).unwrap();

        // The manual one is a debugging aid, not a pool member: auto-allocation
        // must skip it, but asking for it by id must still work.
        let first = mail::allocate(None, None, None).unwrap();
        assert_eq!(first.address, "pooled@example.com");
        let err = mail::allocate(None, None, None).unwrap_err().to_string();
        assert!(err.contains("no available address"), "got {err}");

        let manual = mail::list()
            .unwrap()
            .into_iter()
            .find(|m| m.address == "manual@example.com")
            .unwrap();
        let picked = mail::allocate(Some(&manual.id), None, None).unwrap();
        assert_eq!(picked.id, manual.id);
    });
}

#[test]
fn duplicate_addresses_are_refused() {
    with_temp_root(|| {
        mail::save_entry(imap_box("dup@example.com", "first")).unwrap();
        let err = mail::save_entry(imap_box("DUP@example.com", "second"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("already in the pool"), "got {err}");
        assert_eq!(mail::list().unwrap().len(), 1);
    });
}

#[test]
fn editing_a_mailbox_does_not_steal_its_rental_state() {
    with_temp_root(|| {
        let a = mail::save_entry(imap_box("a@example.com", "a")).unwrap();
        let rented = mail::allocate(Some(&a.id), Some("acct-1"), Some("prof-1")).unwrap();
        assert_eq!(rented.status, MailStatus::InUse);

        // The editor saves the whole record back; allocation state is owned by
        // allocate/release and must survive the round trip.
        let mut edited = a.clone();
        edited.name = "renamed".into();
        edited.status = MailStatus::Disabled;
        edited.assigned_account_id = None;
        let saved = mail::save_entry(edited).unwrap();
        assert_eq!(saved.name, "renamed");
        assert_eq!(saved.status, MailStatus::InUse, "rental state was clobbered");
        assert_eq!(saved.assigned_account_id.as_deref(), Some("acct-1"));
        assert_eq!(saved.created_at, a.created_at);
    });
}

#[test]
fn a_mailbox_without_an_address_is_refused() {
    with_temp_root(|| {
        let err = mail::save_entry(manual("", "no address")).unwrap_err().to_string();
        assert!(err.contains("needs an address"), "got {err}");
    });
}

#[test]
fn manual_codes_are_recorded_like_a_polled_one() {
    with_temp_root(|| {
        let m = mail::save_entry(manual("m@example.com", "m")).unwrap();
        let out = mail::set_manual_code(&m.id, " 123456 ", "typed by hand").unwrap();
        let code = out.last_code.unwrap();
        assert_eq!(code.code, "123456");
        assert_eq!(code.subject, "typed by hand");
        assert!(out.last_check_at.is_some());

        assert!(mail::set_manual_code(&m.id, "   ", "").is_err());
    });
}

#[test]
fn a_manual_mailbox_lists_no_messages() {
    with_temp_root(|| {
        let m = mail::save_entry(manual("m@example.com", "m")).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let msgs = rt.block_on(mail::messages(&m.id, 10)).unwrap();
        assert!(msgs.is_empty());
        // And it tests clean, because there is nothing to connect to.
        let test = rt.block_on(mail::test(&m.id));
        assert!(test.ok);
        assert_eq!(test.address, "m***@example.com");
    });
}

#[test]
fn filters_select_the_right_message() {
    let m = |from: &str, subject: &str, at: &str| mail::MailMessage {
        id: "1".into(),
        from: from.into(),
        subject: subject.into(),
        intro: "Your code is 102030".into(),
        received_at: at.into(),
        seen: false,
        code: None,
    };
    let q = mail::FindCode {
        subject_filter: "verify".into(),
        from_filter: String::new(),
        since: None,
        pattern: String::new(),
    };
    // Filtering is substring + case-insensitive.
    assert!(mail::message_matches(
        &m("noreply@site.com", "Please VERIFY your email", "2026-01-01T00:00:00Z"),
        &q
    ));
    assert!(!mail::message_matches(
        &m("noreply@site.com", "Welcome aboard", "2026-01-01T00:00:00Z"),
        &q
    ));

    let q = mail::FindCode {
        subject_filter: String::new(),
        from_filter: "site.com".into(),
        since: Some("2026-06-01T00:00:00Z".into()),
        pattern: String::new(),
    };
    let old = m("noreply@site.com", "verify", "2026-01-01T00:00:00Z");
    assert!(!mail::message_matches(&old, &q), "mail older than `since` must be skipped");
    let fresh = m("noreply@site.com", "verify", "2026-07-01T00:00:00Z");
    assert!(mail::message_matches(&fresh, &q));
}

#[test]
fn imap_presets_are_usable() {
    let presets = mail::imap_presets();
    assert!(presets.len() > 5);
    let gmail = presets.iter().find(|p| p.id == "gmail").unwrap();
    assert_eq!(gmail.host, "imap.gmail.com");
    assert_eq!(gmail.port, 993);
    // The custom entry is the escape hatch and must not claim a host.
    let custom = presets.iter().find(|p| p.id == "custom").unwrap();
    assert!(custom.host.is_empty());
}

#[test]
fn imap_config_defaults_are_sane() {
    let cfg = mail::ImapConfig::default();
    assert_eq!(cfg.effective_port(), 993);
    assert_eq!(cfg.effective_folder(), "INBOX");
    let cfg = mail::ImapConfig {
        port: 143,
        folder: "  Junk  ".into(),
        ..Default::default()
    };
    assert_eq!(cfg.effective_port(), 143);
    assert_eq!(cfg.effective_folder(), "Junk");
}
