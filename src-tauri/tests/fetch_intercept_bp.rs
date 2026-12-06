//! 断点放行时的两条纯规则，不依赖引擎：请求头怎么合并成整份、暂停事件里的请求体怎么读。
//!
//! 两条都是真机上才暴露出来的（2026-12-05，内核 156）：`Fetch.continueRequest.headers`
//! 是整份替换而不是合并 —— 只发改动的几个，原请求里没动的头全丢了；暂停事件里的请求体
//! 是 `postData` 字符串，不是 HAR 的 `postData.text`。

use forxybrowser_lib::fetch_intercept::{merge_continue_headers, post_data_of};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// `[{name, value}]` → (名字, 值) 列表。
fn pairs(headers: &Value) -> Vec<(String, String)> {
    headers
        .as_array()
        .expect("header entry array")
        .iter()
        .map(|h| {
            (
                h["name"].as_str().expect("name").to_string(),
                h["value"].as_str().expect("value").to_string(),
            )
        })
        .collect()
}

fn edits(list: &[(&str, &str)]) -> BTreeMap<String, String> {
    list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

#[test]
fn continue_headers_are_sent_whole_so_edits_merge_onto_the_originals() {
    let original = json!({
        "Accept": "*/*",
        "User-Agent": "Mozilla/5.0",
        "X-Keep": "keep",
        "X-Drop": "drop",
    });
    // 加一个头、删一个头（值为空），别的不动。
    let out = merge_continue_headers(&original, &edits(&[("X-Debug", "1"), ("X-Drop", "")]));
    assert_eq!(
        pairs(&out),
        vec![
            ("Accept".to_string(), "*/*".to_string()),
            ("User-Agent".to_string(), "Mozilla/5.0".to_string()),
            ("X-Keep".to_string(), "keep".to_string()),
            ("X-Debug".to_string(), "1".to_string()),
        ],
        "没动的头必须原样带上，要删的头不能出现（也不能以空值出现），新加的放最后"
    );
}

#[test]
fn editing_a_header_replaces_it_case_insensitively() {
    let original = json!({ "X-Token": "old", "Accept": "*/*" });
    let out = merge_continue_headers(&original, &edits(&[("x-token", "new")]));
    assert_eq!(
        pairs(&out),
        vec![("Accept".to_string(), "*/*".to_string()), ("x-token".to_string(), "new".to_string())],
        "同名头不分大小写只留一份，值是改动后的"
    );
}

#[test]
fn originals_may_come_as_an_entry_array_and_missing_originals_are_tolerated() {
    let as_array = json!([{ "name": "A", "value": "1" }, { "name": "B", "value": "2" }]);
    let out = merge_continue_headers(&as_array, &edits(&[("C", "3")]));
    assert_eq!(pairs(&out), vec![("A".into(), "1".into()), ("B".into(), "2".into()), ("C".into(), "3".into())]);

    // 待决记录已经不在了（比如刚被清掉）：只有改动本身，也得给出合法的数组。
    let out = merge_continue_headers(&Value::Null, &edits(&[("C", "3")]));
    assert_eq!(pairs(&out), vec![("C".into(), "3".into())]);
}

#[test]
fn post_data_is_read_from_post_data_then_from_base64_entries() {
    assert_eq!(post_data_of(&json!({ "postData": "a=1&b=2" })), Some("a=1&b=2".to_string()));
    assert_eq!(post_data_of(&json!({ "postData": { "text": "har-shape" } })), None, "HAR 的形状不是协议的形状");
    assert_eq!(
        post_data_of(&json!({ "hasPostData": true, "postDataEntries": [ { "bytes": "YSwx" }, { "bytes": "PTI=" } ] })),
        Some("a,1=2".to_string()),
        "分块按顺序拼起来"
    );
    assert_eq!(post_data_of(&json!({ "hasPostData": true })), None, "只有 hasPostData 时取不到正文");
    assert_eq!(post_data_of(&json!({ "postDataEntries": [ { "bytes": "not*base64" } ] })), None);
}
