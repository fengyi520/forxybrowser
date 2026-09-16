//! AI protocol analysis for captured packets (抓包 → 协议分析).
//!
//! Takes one or more captured requests, strips them down to the parts that
//! matter for protocol reverse-engineering, masks anything secret, and asks
//! the configured AI gateway (see `openai_api`) to explain them. The answer is
//! returned as structured JSON so the console can render it instead of dumping
//! prose at the user.
//!
//! Sending packet payloads off-machine is opt-in: `settings.ai_packet_analysis`
//! defaults to false and every call checks it.

use anyhow::{anyhow, Result};
use serde::Deserialize;
use serde_json::{json, Value};

/// Hard limits so a huge body can never blow up the prompt (or the bill).
const MAX_PACKETS: usize = 8;
const MAX_BODY_CHARS: usize = 2_000;
const MAX_TOTAL_CHARS: usize = 24_000;

const SENSITIVE_HEADERS: [&str; 8] = [
    "cookie",
    "set-cookie",
    "authorization",
    "proxy-authorization",
    "x-api-key",
    "x-auth-token",
    "x-csrf-token",
    "x-amz-security-token",
];

/// Keys whose *values* get masked. `sign`/`signature` are deliberately absent:
/// their shape is exactly what an analysis needs to see.
const SENSITIVE_KEYS: [&str; 8] = [
    "password",
    "passwd",
    "secret",
    "token",
    "access_token",
    "refresh_token",
    "api_key",
    "apikey",
];

#[derive(Debug, Clone, Deserialize)]
pub struct AnalyzeInput {
    /// Packet ids from `GET /profiles/:id/packets`, most relevant first.
    pub packet_ids: Vec<String>,
    /// Optional free-form question ("这个签名怎么算的？").
    #[serde(default)]
    pub question: Option<String>,
}

const SYSTEM_PROMPT: &str = r#"你是一名 Web 协议逆向工程师，擅长从抓包数据里还原接口语义、参数来源和风控点。

用户会给你若干条从真实浏览器抓到的 HTTP 请求（已脱敏，敏感值被替换为 ****）。请只输出一个 JSON 对象，不要包含 Markdown 代码块、不要有任何解释性前言或后记。结构如下：

{
  "kind": "接口类型，例如：登录鉴权 / 数据查询 / 提交写入 / 文件上传 / 埋点上报 / 风控校验 / 静态资源",
  "summary": "一到两句中文，说明这条请求做什么",
  "params": [
    { "name": "参数名", "role": "常量|环境|时序|下发|计算", "note": "中文说明，比如取值范围、是否会变" }
  ],
  "signature": "签名或加密参数的推断（写清算法与参与字段；没有则空字符串）",
  "chain": ["上游响应字段 → 本请求参数 的传递链，每条一句，例如：/v1/config 的 salt → sign"],
  "risks": ["风控或隐私相关的注意点，每条一句；没有则空数组"],
  "replay_hints": ["重放时必须注意的点，例如：必须携带的 header、必须重新计算的参数、时间容差"]
}

规则：
- role 只允许取 常量 / 环境 / 时序 / 下发 / 计算 五种之一。
- 看不出来的字段不要编造，写"未知"。
- 全部用中文回答。
- params 最多列 12 个最关键的，按重要性排序。"#;

fn mask_value(v: &str) -> String {
    let chars: Vec<char> = v.chars().collect();
    if chars.len() <= 8 {
        return "********".to_string();
    }
    let head: String = chars.iter().take(4).collect();
    let tail: String = chars.iter().skip(chars.len() - 4).collect();
    format!("{head}****{tail}")
}

fn mask_headers(headers: Option<&Value>) -> Value {
    let Some(map) = headers.and_then(|h| h.as_object()) else {
        return json!({});
    };
    let mut out = serde_json::Map::new();
    for (k, v) in map {
        let value = v.as_str().unwrap_or("");
        let lowered = k.to_ascii_lowercase();
        out.insert(
            k.clone(),
            json!(if SENSITIVE_HEADERS.iter().any(|s| *s == lowered) {
                mask_value(value)
            } else {
                value.to_string()
            }),
        );
    }
    Value::Object(out)
}

/// Recursively mask sensitive keys in a JSON body; non-JSON text is returned
/// unchanged (the header/query masking already covered the common cases).
fn mask_json_value(v: &mut Value) {
    match v {
        Value::Object(map) => {
            for (k, val) in map.iter_mut() {
                let lowered = k.to_ascii_lowercase();
                if SENSITIVE_KEYS.iter().any(|s| lowered.contains(s)) {
                    if let Some(s) = val.as_str() {
                        *val = json!(mask_value(s));
                        continue;
                    }
                }
                mask_json_value(val);
            }
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                mask_json_value(item);
            }
        }
        _ => {}
    }
}

fn cap_text(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= MAX_BODY_CHARS {
        return s.to_string();
    }
    let cut: String = chars.iter().take(MAX_BODY_CHARS).collect();
    format!("{cut}…[truncated]")
}

fn sanitize_body(raw: &str) -> String {
    match serde_json::from_str::<Value>(raw) {
        Ok(mut v) => {
            mask_json_value(&mut v);
            cap_text(&serde_json::to_string(&v).unwrap_or_else(|_| raw.to_string()))
        }
        Err(_) => cap_text(raw),
    }
}

fn redact_url(raw: &str) -> String {
    let Ok(mut u) = url::Url::parse(raw) else {
        return raw.to_string();
    };
    let pairs: Vec<(String, String)> = u
        .query_pairs()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    if pairs.is_empty() {
        return raw.to_string();
    }
    {
        let mut qp = u.query_pairs_mut();
        qp.clear();
        for (k, v) in pairs {
            let lowered = k.to_ascii_lowercase();
            if SENSITIVE_KEYS.iter().any(|s| lowered.contains(s)) {
                qp.append_pair(&k, &mask_value(&v));
            } else {
                qp.append_pair(&k, &v);
            }
        }
    }
    u.to_string()
}

/// Keep only the fields that carry protocol meaning, and mask the rest.
fn sanitize_record(v: &Value) -> Value {
    let mut out = json!({
        "method": v.get("method").and_then(|x| x.as_str()).unwrap_or("GET"),
        "url": redact_url(v.get("url").and_then(|x| x.as_str()).unwrap_or("")),
        "type": v.get("type").and_then(|x| x.as_str()).unwrap_or("Other"),
        "status": v.get("status"),
        "duration_ms": v.get("duration_ms"),
        "protocol": v.get("protocol"),
        "request_headers": mask_headers(v.get("request_headers")),
        "response_headers": mask_headers(v.get("response_headers")),
    });
    if let Some(pd) = v.get("post_data").and_then(|x| x.as_str()) {
        out["post_data"] = json!(sanitize_body(pd));
    }
    if let Some(b) = v.get("body_text").and_then(|x| x.as_str()) {
        out["response_body"] = json!(sanitize_body(b));
    } else if v.get("response_body_b64").is_some() {
        out["response_body"] = json!("<binary body omitted>");
    }
    out
}

/// Models sometimes wrap JSON in a markdown fence; unwrap it, and fall back to
/// the outermost `{...}` before giving up.
fn parse_json_object(raw: &str) -> Value {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .unwrap_or(trimmed)
        .trim_end_matches("```")
        .trim();
    if let Ok(v) = serde_json::from_str::<Value>(stripped) {
        return v;
    }
    if let (Some(start), Some(end)) = (stripped.find('{'), stripped.rfind('}')) {
        if end > start {
            if let Ok(v) = serde_json::from_str::<Value>(&stripped[start..=end]) {
                return v;
            }
        }
    }
    json!({ "summary": raw })
}

/// Analyse one or more captured packets. Returns `{ profile_id, packet_count,
/// analysis, raw }` where `analysis` is the parsed JSON object described in the
/// system prompt (or `{summary: <raw text>}` when the model wandered off).
pub async fn analyze(profile_id: &str, input: &AnalyzeInput) -> Result<Value> {
    let settings = crate::settings::load()?;
    if !settings.ai_packet_analysis {
        return Err(anyhow!(
            "抓包数据外发分析已关闭：请在设置 → AI 中开启「允许抓包数据外发分析」"
        ));
    }
    if input.packet_ids.is_empty() {
        return Err(anyhow!("packet_ids 不能为空"));
    }

    let mut records: Vec<Value> = Vec::new();
    for id in input.packet_ids.iter().take(MAX_PACKETS) {
        let rec = crate::packet_capture::get(profile_id, id)?;
        records.push(sanitize_record(&rec));
    }

    let mut payload = serde_json::to_string_pretty(&records).unwrap_or_else(|_| "[]".to_string());
    let chars: Vec<char> = payload.chars().collect();
    if chars.len() > MAX_TOTAL_CHARS {
        payload = chars.iter().take(MAX_TOTAL_CHARS).collect();
        payload.push_str("\n…[truncated]");
    }

    let mut user = String::from("以下是抓到的请求（JSON 数组，已脱敏）：\n");
    user.push_str(&payload);
    if let Some(q) = input.question.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
        user.push_str("\n\n我的问题：");
        user.push_str(q);
    }

    let raw = crate::openai_api::simple_completion(SYSTEM_PROMPT, &user)
        .await
        .map_err(|e| anyhow!(e))?;
    let analysis = parse_json_object(&raw);

    Ok(json!({
        "profile_id": profile_id,
        "packet_count": records.len(),
        "analysis": analysis,
        "raw": raw,
    }))
}
