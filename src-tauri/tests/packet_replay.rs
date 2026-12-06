//! 重放模板里不依赖引擎就能测的部分：导出 cURL / Python 的格式与转义、从抓包记录
//! 建模板时的头清洗。
//!
//! 导出的片段尽量**原样执行**一遍（bash / python 的路径分别在 `FORXY_BASH` /
//! `FORXY_PYTHON` 里指了的话）：结构断言只能证明「长得像」，真跑一遍才能证明引号、
//! 换行、`$`、反引号到了 shell / requests 那头没变样。cURL 那条以前每行各写各的、
//! 行尾没有续行符，整段粘进终端第二行起全是 `-H: command not found`（真机实测
//! 2026-12-05 才发现）—— 这种问题只有真跑才测得出来。

use forxybrowser_lib::packet_capture;
use forxybrowser_lib::packet_replay::{self as replay, ReplayTemplateInput};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::time::Duration;

/// 只收一个请求的回环服务：把原样收到的请求文本交回去。
fn one_shot_server() -> (String, std::sync::mpsc::Receiver<String>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://127.0.0.1:{}", listener.local_addr().expect("addr").port());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let Ok((mut sock, _)) = listener.accept() else { return };
        sock.set_read_timeout(Some(Duration::from_secs(10))).ok();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 16 * 1024];
        let head_end = loop {
            let Ok(n) = sock.read(&mut chunk) else { return };
            if n == 0 {
                return;
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        let len: usize = head
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.trim().eq_ignore_ascii_case("content-length").then(|| v.trim().parse().ok())?
            })
            .unwrap_or(0);
        while buf.len() < head_end + len {
            let Ok(n) = sock.read(&mut chunk) else { return };
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
        let _ = tx.send(String::from_utf8_lossy(&buf).to_string());
    });
    (base, rx)
}

/// 请求文本里的某个头（小写名比较）。
fn header_of<'a>(request: &'a str, name: &str) -> Option<&'a str> {
    request.lines().take_while(|l| !l.is_empty()).find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

/// 只给 `requests` 记参数、不联网的替身模块。
const REQUESTS_STUB: &str = r#"
import json as _json, sys as _sys
class _Resp:
    status_code = 200
    text = "stub"
    ok = True
def _call(method, url, headers=None, data=None, timeout=None, **kw):
    _sys.stdout.write("FORXY_JSON:" + _json.dumps({"method": method, "url": url, "headers": headers, "data": data, "timeout": timeout}, ensure_ascii=False) + "\n")
    return _Resp()
def get(url, **kw): return _call("get", url, **kw)
def post(url, **kw): return _call("post", url, **kw)
def put(url, **kw): return _call("put", url, **kw)
def patch(url, **kw): return _call("patch", url, **kw)
def delete(url, **kw): return _call("delete", url, **kw)
def head(url, **kw): return _call("head", url, **kw)
def options(url, **kw): return _call("options", url, **kw)
"#;

/// 导出的 Python 片段原样执行（`requests` 用上面的替身），返回它准备发出的参数。
fn run_python(code: &str) -> Result<Value, String> {
    let dir = std::env::temp_dir().join(format!("forxy-replay-py-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stub = dir.join("requests.py");
    let script = dir.join("snippet.py");
    std::fs::write(&stub, REQUESTS_STUB).map_err(|e| e.to_string())?;
    std::fs::write(&script, code).map_err(|e| e.to_string())?;
    let py = std::env::var("FORXY_PYTHON").unwrap_or_else(|_| "python".into());
    let out = std::process::Command::new(py)
        .args([
            "-I",
            "-X",
            "utf8",
            "-c",
            "import sys; sys.path.insert(0, sys.argv[1]); exec(compile(open(sys.argv[2], encoding='utf-8').read(), sys.argv[2], 'exec'))",
        ])
        .arg(&dir)
        .arg(&script)
        .output()
        .map_err(|e| format!("spawn python: {e}"))?;
    let _ = std::fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    if !out.status.success() {
        return Err(format!("python exited with {}: {stderr}", out.status));
    }
    let line = stdout
        .lines()
        .find(|l| l.starts_with("FORXY_JSON:"))
        .ok_or_else(|| format!("no requests call captured; stdout was: {stdout}"))?;
    serde_json::from_str(line.trim_start_matches("FORXY_JSON:")).map_err(|e| e.to_string())
}

/// cURL 片段里命令本身（去掉末尾的注释行）。
fn curl_command(code: &str) -> &str {
    match code.find("\n# ") {
        Some(i) => &code[..i],
        None => code,
    }
}

/// 命令必须是一条：除最后一行外，行尾都是续行符 `\`。
fn assert_one_command(code: &str, case: &str) {
    let command = curl_command(code);
    let lines: Vec<&str> = command.lines().collect();
    assert!(lines.len() >= 2, "{case}: 至少应有 curl 行和 --compressed 行：{code}");
    assert!(lines[0].starts_with("curl "), "{case}: 第一行应是 curl 命令：{code}");
    for (i, line) in lines[..lines.len() - 1].iter().enumerate() {
        assert!(line.ends_with(" \\"), "{case}: 第 {} 行行尾没有续行符，粘进终端会断成两条命令：{code}", i + 1);
    }
    assert!(!lines[lines.len() - 1].ends_with('\\'), "{case}: 最后一行不该再续行（会把注释接进命令）：{code}");
    // 注释只在命令之后。
    assert!(code[command.len()..].lines().all(|l| l.is_empty() || l.starts_with('#')), "{case}: 命令之后只该有注释：{code}");
}

fn tpl(name: &str, method: &str, url: String, headers: BTreeMap<String, String>, body: String) -> ReplayTemplateInput {
    ReplayTemplateInput {
        name: name.into(),
        method: method.into(),
        url,
        headers,
        body,
        ..Default::default()
    }
}

#[test]
fn replay_export_and_from_packet() {
    // 模板存在 `<config_root>/replays.json`：指到一个临时目录，别碰用户自己的模板。
    let root: PathBuf =
        std::env::temp_dir().join(format!("forxy-replay-test-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&root).expect("scratch config root");
    forxybrowser_lib::set_config_root_for_test(Some(root.clone()));

    let (base, got) = one_shot_server();
    let bash = std::env::var("FORXY_BASH").ok();
    let python = std::env::var("FORXY_PYTHON").ok();

    // (a) 引号 / 换行 / `$` / 反引号 / 自带 Content-Type
    let body = "{\"s\":\"a'b\", \"t\":\"c\\\"d\", \"u\":\"line1\\nline2\"}".to_string();
    let hq = "it's \"quoted\" $(pwd) `id`".to_string();
    let path = "/echo?q='x'&a=1&b=2";
    let a = replay::save_entry(tpl(
        "quoting",
        "post",
        format!("{base}{path}"),
        BTreeMap::from([("X-Q".to_string(), hq.clone()), ("Content-Type".to_string(), "text/plain".into())]),
        body.clone(),
    ))
    .expect("save a");
    let curl = replay::export_code(&a.id, "curl").expect("export curl a");
    let py = replay::export_code(&a.id, "python").expect("export python a");
    assert_one_command(&curl, "a");
    assert_eq!(curl.matches("-H 'Content-Type:").count(), 1, "a: 模板自带 Content-Type 时不该再补一行：{curl}");
    assert!(curl.contains(&format!("-H 'X-Q: {}'", hq.replace('\'', r"'\''"))), "a: 单引号要转义：{curl}");
    assert!(!curl.contains("按请求体猜"), "a: 不该有猜 Content-Type 的说明：{curl}");

    if let Some(bash) = &bash {
        let out = std::process::Command::new(bash)
            .arg("-c")
            .arg(curl_command(&curl))
            .output()
            .expect("run bash");
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(out.status.success(), "a: cURL 片段在 bash 里跑失败：{stderr}\n{curl}");
        let request = got.recv_timeout(Duration::from_secs(10)).expect("server saw the curl request");
        assert!(request.starts_with(&format!("POST {path} HTTP/1.1")), "a: 请求行不对：{request}");
        assert_eq!(header_of(&request, "x-q"), Some(hq.as_str()), "a: X-Q 到服务端变了样");
        assert_eq!(header_of(&request, "content-type"), Some("text/plain"), "a: Content-Type 不对");
        assert!(request.ends_with(&body), "a: 请求体到服务端变了样：{request:?}");
    }

    if python.is_some() {
        let sent = run_python(&py).expect("python a runs");
        assert_eq!(sent["method"], json!("post"));
        assert_eq!(sent["url"], json!(format!("{base}{path}")));
        assert_eq!(sent["headers"]["X-Q"], json!(hq));
        assert_eq!(sent["headers"]["Content-Type"], json!("text/plain"));
        assert_eq!(sent["data"], json!(body));
    }

    // (b) 没写 Content-Type：按请求体补一行，并说明是猜的。
    let b = replay::save_entry(tpl(
        "json",
        "POST",
        format!("{base}/echo?b=1"),
        BTreeMap::from([("X-A".to_string(), "1".to_string())]),
        "{\"a\": 1}".to_string(),
    ))
    .expect("save b");
    let curl = replay::export_code(&b.id, "curl").expect("export curl b");
    let py = replay::export_code(&b.id, "python").expect("export python b");
    assert_one_command(&curl, "b");
    assert_eq!(curl.matches("-H 'Content-Type: application/json'").count(), 1, "b: {curl}");
    assert!(curl.contains("按请求体猜"), "b: {curl}");
    if python.is_some() {
        let sent = run_python(&py).expect("python b runs");
        assert_eq!(sent["data"], json!("{\"a\": 1}"));
        assert_eq!(sent["headers"]["X-A"], json!("1"));
    }

    // (c) GET、没有请求体、没有头
    let c = replay::save_entry(tpl("get", "get", format!("{base}/echo?c=1"), BTreeMap::new(), String::new()))
        .expect("save c");
    assert_eq!(c.method, "GET", "方法存下来时该统一成大写");
    let curl = replay::export_code(&c.id, "curl").expect("export curl c");
    let py = replay::export_code(&c.id, "python").expect("export python c");
    assert_one_command(&curl, "c");
    assert!(!curl.contains("--data-raw"), "c: 没有请求体不该有 --data-raw：{curl}");
    assert!(!curl.contains("-H "), "c: 没有头不该有 -H：{curl}");
    if python.is_some() {
        let sent = run_python(&py).expect("python c runs");
        assert_eq!(sent["method"], json!("get"));
        assert_eq!(sent["headers"], json!({}));
        assert_eq!(sent["data"], json!(null));
    }

    // (d) 保存时和「从抓包记录建模板」时都洗头：Cookie / 伪头 / 由浏览器自己算的头不带出去。
    let profile = format!("replay-har-{}", uuid::Uuid::new_v4().simple());
    let har = json!({"log": {"version": "1.2", "entries": [{
        "startedDateTime": "2026-12-05T00:00:00.000Z", "time": 5,
        "request": {
            "method": "post", "url": "https://api.example.com/v1/x", "httpVersion": "h2",
            "headers": [
                { "name": "Cookie", "value": "sid=1" },
                { "name": ":authority", "value": "api.example.com" },
                { "name": "Host", "value": "api.example.com" },
                { "name": "Content-Length", "value": "7" },
                { "name": "Authorization", "value": "********" },
                { "name": "Content-Type", "value": "application/json" },
                { "name": "X-Real", "value": "keep" }
            ],
            "queryString": [], "headersSize": -1, "bodySize": 7,
            "postData": { "mimeType": "application/json", "text": "{\"a\":1}" }
        },
        "response": {
            "status": 200, "statusText": "OK", "httpVersion": "h2", "headers": [],
            "content": { "size": 2, "mimeType": "application/json", "text": "{}" },
            "redirectURL": "", "headersSize": -1, "bodySize": 2
        },
        "cache": {},
        "timings": { "blocked": -1, "dns": -1, "ssl": -1, "connect": -1, "send": -1, "wait": -1, "receive": -1 }
    }]}});
    packet_capture::import_har(&profile, &har).expect("import sample HAR");
    let packets = packet_capture::list(&profile, Some(10), None, None, None, None);
    let packet_id = packets["packets"][0]["id"].as_str().expect("imported packet id").to_string();
    let d = replay::from_packet(&profile, &packet_id, "from-packet").expect("template from packet");
    let keys: Vec<&str> = d.headers.keys().map(String::as_str).collect();
    assert_eq!(keys, vec!["Authorization", "Content-Type", "X-Real"], "Cookie / 伪头 / 浏览器自己算的头不该进模板");
    assert_eq!(d.method, "POST");
    assert_eq!(d.url, "https://api.example.com/v1/x");
    assert_eq!(d.body, "{\"a\":1}");
    let saved = replay::save_entry(tpl(
        "strip",
        "GET",
        "https://api.example.com/".into(),
        BTreeMap::from([
            ("cookie".to_string(), "sid=1".to_string()),
            (":path".to_string(), "/".to_string()),
            ("Accept".to_string(), "*/*".to_string()),
        ]),
        String::new(),
    ))
    .expect("save strip");
    assert_eq!(
        saved.headers.keys().map(String::as_str).collect::<Vec<_>>(),
        vec!["Accept"],
        "保存模板时 Cookie / 伪头要洗掉"
    );

    // (e) 校验
    assert!(replay::save_entry(tpl("", "GET", "https://a.example/".into(), BTreeMap::new(), String::new())).is_err(), "没有名字的模板不该保存");
    assert!(replay::save_entry(tpl("nourl", "GET", "  ".into(), BTreeMap::new(), String::new())).is_err(), "没有地址的模板不该保存");

    forxybrowser_lib::set_config_root_for_test(None);
    let _ = std::fs::remove_dir_all(&root);
    packet_capture::clear(&profile);
}
