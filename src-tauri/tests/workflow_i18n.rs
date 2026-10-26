//! Every string the workflow designer shows must exist in the zh dictionary.
//!
//! The node catalog lives in Rust and reaches the screen through `t(spec.label)`
//! / `t(field.label)` / `t(o)` in `pages/workflows/`. Nothing about adding a node
//! kind forces a translation, so the first version of this feature shipped with
//! the entire palette and inspector in English even on a Chinese UI — the
//! palette rendered fine, it was just the wrong language.
//!
//! This test is the forcing function: add a label, summary, field, help line or
//! enum option in `workflow.rs` and this fails until zh.ts catches up.
//!
//! Runs as an integration target because the lib unit-test harness is disabled
//! on Windows (see Cargo.toml `[lib] test = false`).

use forxybrowser_lib::workflow::NODE_CATALOG;
use std::collections::HashSet;
use std::path::PathBuf;

/// The zh dictionary's keys, resolved from their TypeScript escaping to the
/// runtime strings the lookup actually compares against.
fn dictionary_keys() -> HashSet<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("src")
        .join("shared")
        .join("i18n")
        .join("zh.ts");
    let body = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));

    let mut out = HashSet::new();
    for line in body.lines() {
        let t = line.trim();
        if !t.starts_with('"') {
            continue;
        }
        let Some(end) = t.find("\":") else { continue };
        let raw = &t[1..end];
        // Keys are written as JSON string contents, so `\u2014` and `\"` mean
        // what they mean at runtime. Resolve them, or an em-dash key would look
        // absent while the app happily finds it.
        let resolved = unescape(raw);
        out.insert(resolved.clone());
        out.insert(raw.to_string());
    }
    out
}

/// Minimal JSON-string unescaping — enough for TS string contents.
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                if let Ok(n) = u32::from_str_radix(&hex, 16) {
                    if let Some(ch) = char::from_u32(n) {
                        out.push(ch);
                    }
                }
            }
            Some(other) => out.push(other),
            None => break,
        }
    }
    out
}

#[test]
fn every_catalog_string_is_translated() {
    let zh = dictionary_keys();
    let mut missing: Vec<String> = Vec::new();

    // Protocol tokens that are written the same in every language. Each entry
    // is a deliberate decision, not an oversight — the assertion below stays
    // strict for everything else.
    const UNIVERSAL: [&str; 5] = ["GET", "POST", "PUT", "PATCH", "DELETE"];

    let mut check = |s: &str| {
        if s.trim().is_empty() || UNIVERSAL.contains(&s) {
            return;
        }
        if !zh.contains(s) {
            missing.push(s.to_string());
        }
    };

    for spec in NODE_CATALOG {
        check(spec.label);
        check(spec.summary);
        check(spec.group);
        for field in spec.fields {
            check(field.label);
            check(field.help);
            for option in field.options {
                check(option);
            }
        }
    }

    missing.sort();
    missing.dedup();
    assert!(
        missing.is_empty(),
        "{} node-catalog string(s) have no zh entry — the designer would show them in \
         English. Add them to src/shared/i18n/zh.ts:\n{}",
        missing.len(),
        missing.join("\n")
    );
}
