//! P3：响应体解码器注册表 —— 本地结构化解码。
//!
//! 抓包记录里的响应体只有 text / b64 两种原始形态；AI 分析（`packet_ai`）把
//! 数据送出机器靠 LLM 读，本地结构化解码为零。本模块提供**纯本地、不联网**的
//! 解码插件点：按注册顺序逐个 `probe`，第一个 probe 命中且 decode 成功的解码器
//! 产出结构化结果。
//!
//! 设计口径：
//! - **probe 便宜、decode 严格**：probe 只看 mime / 首字节；decode 解不出就
//!   落到下一个解码器（不会因为顺序靠前的解码器"看走眼"而丢结果）。
//! - **零新增出网**：与 `packet_ai` 互补 —— 本模块的数据不出机器。
//! - 出口三件套共用 [`decode_record`]：REST `GET /profiles/:id/packets/:pid/decoded`、
//!   Tauri `packet_decode`、MCP `decode_packet`。
//!
//! 顺序敏感的兜底链：`sse → json → msgpack → grpc → base64-text`。JSON 永远
//! 排在 msgpack 前（JSON 字节流不是合法的单一 msgpack 文档，全量消费校验会
//! 拒绝它）；base64-text 是最后兜底，只处理"b64 存储且解码后是合法 UTF-8"的
//! 纯文本（此时 body_text 为空，不会与前面重复报告）。

use base64::Engine as _;
use serde_json::{json, Map, Value};

use crate::packet_store::PacketRecord;

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;
/// JWT 用的是 base64**url**（`-` `_`，无填充），与标准 base64 字母表不同。
const URL_SAFE: base64::engine::GeneralPurpose = base64::engine::general_purpose::URL_SAFE_NO_PAD;

/// pretty 输出上限（字符）：结构化结果本身不该比原始 body 更大。
const PRETTY_LIMIT: usize = 48 * 1024;
/// SSE 事件数上限：一个话痨流不该把结果撑爆。
const MAX_SSE_EVENTS: usize = 500;
/// base64-text 兜底的文本上限。
const TEXT_LIMIT: usize = 128 * 1024;

pub trait BodyDecoder: Send + Sync {
    fn id(&self) -> &'static str;
    /// 是否可能处理这条记录（只做便宜检查；不承诺 decode 一定成功）。
    fn probe(&self, rec: &PacketRecord) -> bool;
    /// 产出该解码器的结果对象（不含 `decoder` 字段 —— 由 [`decode_record`] 统一注入）。
    fn decode(&self, rec: &PacketRecord) -> Option<Value>;
}

/// 记录的响应体文本：优先 `body_text`；否则尝试 `response_body_b64` → UTF-8。
fn body_text(rec: &PacketRecord) -> Option<String> {
    if let Some(t) = rec.body_text.as_deref() {
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    let bytes = body_bytes(rec)?;
    String::from_utf8(bytes).ok()
}

/// b64 存储的原始字节（msgpack / grpc 只认二进制形态）。
fn body_bytes(rec: &PacketRecord) -> Option<Vec<u8>> {
    let b64 = rec.response_body_b64.as_deref()?;
    if b64.is_empty() {
        return None;
    }
    B64.decode(b64).ok()
}

// ------------------------------- sse -------------------------------

struct Sse;

/// 一个 SSE 事件的累积器；空行 = 事件边界（`take` 清空并产出）。
#[derive(Default)]
struct SseAcc {
    event: String,
    data: Vec<String>,
    id: String,
    retry: Option<u64>,
}

impl SseAcc {
    fn take(&mut self) -> Option<Value> {
        if self.data.is_empty() && self.event.is_empty() {
            return None;
        }
        let mut o = Map::new();
        if !self.event.is_empty() {
            o.insert("event".into(), json!(self.event.clone()));
        }
        o.insert("data".into(), json!(self.data.join("\n")));
        if !self.id.is_empty() {
            o.insert("id".into(), json!(self.id.clone()));
        }
        if let Some(r) = self.retry {
            o.insert("retry".into(), json!(r));
        }
        self.event.clear();
        self.data.clear();
        self.id.clear();
        self.retry = None;
        Some(Value::Object(o))
    }
}

impl BodyDecoder for Sse {
    fn id(&self) -> &'static str {
        "sse"
    }

    fn probe(&self, rec: &PacketRecord) -> bool {
        let mime = rec.mime_type.as_deref().unwrap_or("").to_ascii_lowercase();
        if mime.contains("text/event-stream") {
            return body_text(rec).map(|t| !t.trim().is_empty()).unwrap_or(false);
        }
        // 没有 mime 的老记录：body 里出现 `data:` / `event:` 行也认。
        body_text(rec)
            .map(|t| t.lines().any(|l| l.starts_with("data:") || l.starts_with("event:")))
            .unwrap_or(false)
    }

    fn decode(&self, rec: &PacketRecord) -> Option<Value> {
        let text = body_text(rec)?;
        let mut events: Vec<Value> = Vec::new();
        let mut acc = SseAcc::default();
        for line in text.lines() {
            if line.is_empty() {
                if let Some(v) = acc.take() {
                    events.push(v);
                }
                continue;
            }
            // 字段名后紧跟的一个空格按规范剥掉（SSE 规范 §字段处理）。
            if let Some(v) = line.strip_prefix("data:") {
                acc.data.push(v.strip_prefix(' ').unwrap_or(v).to_string());
            } else if let Some(v) = line.strip_prefix("event:") {
                acc.event = v.strip_prefix(' ').unwrap_or(v).to_string();
            } else if let Some(v) = line.strip_prefix("id:") {
                acc.id = v.strip_prefix(' ').unwrap_or(v).to_string();
            } else if let Some(v) = line.strip_prefix("retry:") {
                acc.retry = v.trim().parse().ok();
            }
            // `:` 开头的注释行与其他未知字段忽略。
        }
        if let Some(v) = acc.take() {
            events.push(v);
        }
        if events.is_empty() {
            return None;
        }
        let total = events.len();
        let truncated = total > MAX_SSE_EVENTS;
        events.truncate(MAX_SSE_EVENTS);
        let mut o = Map::new();
        o.insert("events".into(), Value::Array(events));
        o.insert("event_count".into(), json!(total));
        if truncated {
            o.insert("truncated".into(), json!(true));
        }
        Some(Value::Object(o))
    }
}

// ------------------------------- json -------------------------------

struct Json;

const TYPE_KEYS: [&str; 6] = ["null", "bool", "number", "string", "array", "object"];

/// 统计每个节点的类型分布，返回以该节点为根的子树深度（叶子 = 1）。
fn walk(v: &Value, types: &mut [u64; 6]) -> usize {
    match v {
        Value::Null => {
            types[0] += 1;
            1
        }
        Value::Bool(_) => {
            types[1] += 1;
            1
        }
        Value::Number(_) => {
            types[2] += 1;
            1
        }
        Value::String(_) => {
            types[3] += 1;
            1
        }
        Value::Array(a) => {
            types[4] += 1;
            1 + a.iter().map(|x| walk(x, types)).max().unwrap_or(0)
        }
        Value::Object(o) => {
            types[5] += 1;
            1 + o.values().map(|x| walk(x, types)).max().unwrap_or(0)
        }
    }
}

impl BodyDecoder for Json {
    fn id(&self) -> &'static str {
        "json"
    }

    fn probe(&self, rec: &PacketRecord) -> bool {
        let mime = rec.mime_type.as_deref().unwrap_or("").to_ascii_lowercase();
        if mime.contains("json") {
            return body_text(rec).map(|t| !t.trim().is_empty()).unwrap_or(false);
        }
        body_text(rec)
            .map(|t| {
                let t = t.trim_start();
                t.starts_with('{') || t.starts_with('[')
            })
            .unwrap_or(false)
    }

    fn decode(&self, rec: &PacketRecord) -> Option<Value> {
        let text = body_text(rec)?;
        let v: Value = serde_json::from_str(text.trim()).ok()?;
        let mut types = [0u64; 6];
        let depth = walk(&v, &mut types);
        let keys = match &v {
            Value::Object(o) => Some(o.len()),
            Value::Array(a) => Some(a.len()),
            _ => None,
        };
        let pretty_full = serde_json::to_string_pretty(&v).ok()?;
        let pretty_truncated = pretty_full.len() > PRETTY_LIMIT;
        let mut pretty = pretty_full;
        if pretty_truncated {
            let mut end = PRETTY_LIMIT;
            while end > 0 && !pretty.is_char_boundary(end) {
                end -= 1;
            }
            pretty.truncate(end);
        }
        let mut tmap = Map::new();
        for (k, c) in TYPE_KEYS.iter().zip(types.iter()) {
            if *c > 0 {
                tmap.insert((*k).to_string(), json!(c));
            }
        }
        let mut o = Map::new();
        o.insert("keys".into(), keys.map(|k| json!(k)).unwrap_or(Value::Null));
        o.insert("depth".into(), json!(depth));
        o.insert("types".into(), Value::Object(tmap));
        o.insert("pretty".into(), json!(pretty));
        if pretty_truncated {
            o.insert("pretty_truncated".into(), json!(true));
        }
        Some(Value::Object(o))
    }
}

// ------------------------------ msgpack ------------------------------

struct MsgPack;

/// rmpv::Value → serde_json::Value。Binary/Ext 没有天然 JSON 形态 → b64 字符串
/// （标注类型），非字符串 Map key → `to_string()`。
fn rmp_to_json(v: rmpv::Value) -> Value {
    match v {
        rmpv::Value::Nil => Value::Null,
        rmpv::Value::Boolean(b) => json!(b),
        rmpv::Value::Integer(i) => match (i.as_u64(), i.as_i64()) {
            (Some(u), _) => json!(u),
            (None, Some(s)) => json!(s),
            _ => json!(i.to_string()),
        },
        rmpv::Value::F32(f) => json!(f),
        rmpv::Value::F64(f) => json!(f),
        rmpv::Value::String(s) => match s.as_str() {
            Some(t) => json!(t),
            None => json!(String::from_utf8_lossy(s.as_bytes()).into_owned()),
        },
        rmpv::Value::Binary(b) => json!(B64.encode(b)),
        rmpv::Value::Array(a) => Value::Array(a.into_iter().map(rmp_to_json).collect()),
        rmpv::Value::Map(m) => {
            let mut o = Map::new();
            for (k, v) in m {
                let key = match k {
                    rmpv::Value::String(s) => match s.as_str() {
                        Some(t) => t.to_string(),
                        None => String::from_utf8_lossy(s.as_bytes()).into_owned(),
                    },
                    other => other.to_string(),
                };
                o.insert(key, rmp_to_json(v));
            }
            Value::Object(o)
        }
        rmpv::Value::Ext(t, b) => json!({ "ext_type": t, "data_b64": B64.encode(b) }),
    }
}

impl MsgPack {
    /// 严格解码：**整个** b64 载荷必须恰好是一个 msgpack 值（全量消费，剩余
    /// 字节即失败）。这保证纯文本 / gRPC 帧不会被误判成 msgpack。
    fn parse(bytes: &[u8]) -> Option<Value> {
        let mut cursor = bytes;
        let v = rmpv::decode::read_value(&mut cursor).ok()?;
        if !cursor.is_empty() {
            return None;
        }
        Some(rmp_to_json(v))
    }
}

impl BodyDecoder for MsgPack {
    fn id(&self) -> &'static str {
        "msgpack"
    }

    fn probe(&self, rec: &PacketRecord) -> bool {
        body_bytes(rec).is_some_and(|b| MsgPack::parse(&b).is_some())
    }

    fn decode(&self, rec: &PacketRecord) -> Option<Value> {
        let bytes = body_bytes(rec)?;
        let v = MsgPack::parse(&bytes)?;
        let mut o = Map::new();
        o.insert("value".into(), v);
        Some(Value::Object(o))
    }
}

// ------------------------------- grpc -------------------------------

struct Grpc;

impl Grpc {
    /// gRPC 长度前缀帧：1 字节压缩标志 + 4 字节大端长度，逐帧切。
    fn frames(bytes: &[u8]) -> Vec<Value> {
        let mut frames = Vec::new();
        let mut off = 0usize;
        while off + 5 <= bytes.len() {
            let compressed = bytes[off] == 1;
            let len = u32::from_be_bytes([bytes[off + 1], bytes[off + 2], bytes[off + 3], bytes[off + 4]])
                as usize;
            let end = off + 5 + len;
            if end > bytes.len() {
                frames.push(json!({ "compressed": compressed, "length": len, "truncated": true }));
                break;
            }
            frames.push(json!({ "compressed": compressed, "length": len }));
            off = end;
        }
        frames
    }
}

impl BodyDecoder for Grpc {
    fn id(&self) -> &'static str {
        "grpc"
    }

    fn probe(&self, rec: &PacketRecord) -> bool {
        // 压缩标志位只能是 0/1；第一帧长度必须放得下。无 schema 不解字段，
        // 只报告帧结构 —— 这也是它排在 msgpack 之后仍不被误吞的原因：
        // msgpack 要求全量消费单一值，0x00 开头 + protobuf 尾部必然失败。
        body_bytes(rec)
            .map(|b| {
                b.len() >= 5
                    && b[0] <= 1
                    && 5 + u32::from_be_bytes([b[1], b[2], b[3], b[4]]) as usize <= b.len()
            })
            .unwrap_or(false)
    }

    fn decode(&self, rec: &PacketRecord) -> Option<Value> {
        let bytes = body_bytes(rec)?;
        let frames = Grpc::frames(&bytes);
        if frames.is_empty() {
            return None;
        }
        Some(json!({
            "frames": frames,
            "frame_count": frames.len(),
            "note": "gRPC 长度前缀帧；没有 proto schema 不解字段",
        }))
    }
}

// ----------------------------- base64-text -----------------------------

struct Base64Text;

impl BodyDecoder for Base64Text {
    fn id(&self) -> &'static str {
        "base64-text"
    }

    fn probe(&self, rec: &PacketRecord) -> bool {
        // 只兜底"body_text 缺席但 b64 是合法 UTF-8"的记录；body_text 已有
        // 文本时前面的解码器已经有机会处理，这里不再重复报告。
        rec.body_text.as_deref().unwrap_or("").is_empty() && body_text(rec).is_some()
    }

    fn decode(&self, rec: &PacketRecord) -> Option<Value> {
        let text = body_text(rec)?;
        if text.is_empty() {
            return None;
        }
        let truncated = text.len() > TEXT_LIMIT;
        let text = if truncated {
            let mut end = TEXT_LIMIT;
            while end > 0 && !text.is_char_boundary(end) {
                end -= 1;
            }
            text[..end].to_string()
        } else {
            text
        };
        let mut o = Map::new();
        o.insert("text".into(), json!(text));
        if truncated {
            o.insert("truncated".into(), json!(true));
        }
        Some(Value::Object(o))
    }
}

// ------------------------------- jwt --------------------------------

/// JWT 解码器。
///
/// 注册流程里 token 是最高频要看的东西，但它**不是响应体** —— 它在
/// `Authorization: Bearer xxx` 请求头、`Set-Cookie` 响应头，或 JSON 响应的
/// `access_token` 字段里。所以这个解码器不看 body，而是**全记录扫描**：
/// 请求头 → 响应头 → body 文本，找出所有 JWT 形状的 token 并解出
/// header/payload/过期时间。
///
/// 只解 base64url 的 payload（不验签 —— 验签需要公钥，且我们只做**观察**
/// 不做鉴权）；解不出就跳过，不猜。
struct Jwt;

impl Jwt {
    /// 从一段文本里抽出所有候选 token（三段 base64url，`x.y.z`）。
    fn candidates(text: &str) -> Vec<String> {
        let mut out = Vec::new();
        let bytes = text.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            // token 字符集：base64url（`-` `_`）+ 字母数字 + `.` + `=` 填充
            if bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_' {
                let start = i;
                let mut dots = 0usize;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric()
                        || bytes[i] == b'-'
                        || bytes[i] == b'_'
                        || bytes[i] == b'.')
                {
                    if bytes[i] == b'.' {
                        dots += 1;
                        if dots > 2 {
                            break;
                        }
                    }
                    i += 1;
                }
                if dots == 2 {
                    let cand = &text[start..i];
                    if Self::looks_like_jwt(cand) {
                        out.push(cand.to_string());
                    }
                }
            } else {
                i += 1;
            }
        }
        out
    }

    /// 粗筛：三段、每段非空、长度合理（JWT 最短 `a.b.c` 但实际 header 段
    /// 是 `{"alg":"HS256","typ":"JWT"}` 的 base64url，约 36 字符）。
    fn looks_like_jwt(s: &str) -> bool {
        let parts: Vec<&str> = s.split('.').collect();
        parts.len() == 3
            && parts.iter().all(|p| !p.is_empty())
            && parts[0].len() >= 8
            && parts[1].len() >= 4
    }

    /// 解单个 token → 结构化结果。解不出返回 None。
    fn decode_token(tok: &str) -> Option<Value> {
        let parts: Vec<&str> = tok.split('.').collect();
        if parts.len() != 3 {
            return None;
        }
        let header = Self::b64url_json(parts[0])?;
        let payload = Self::b64url_json(parts[1])?;

        let mut o = Map::new();
        o.insert("header".into(), header.clone());
        o.insert("payload".into(), payload.clone());

        // 常见时间声明：exp（秒）/ nbf / iat
        let exp = payload.get("exp").and_then(|v| v.as_i64());
        if let Some(exp) = exp {
            o.insert("exp".into(), json!(exp));
            let now = chrono::Utc::now().timestamp();
            o.insert("expired".into(), json!(exp <= now));
            o.insert("expires_in_sec".into(), json!(exp - now));
        }
        if let Some(iat) = payload.get("iat").and_then(|v| v.as_i64()) {
            o.insert("issued_at".into(), json!(iat));
        }
        if let Some(sub) = payload.get("sub").and_then(|v| v.as_str()) {
            o.insert("subject".into(), json!(sub));
        }
        // alg 单独提出来（header 里的 alg 是判断签名算法的关键）
        if let Some(alg) = header.get("alg").and_then(|v| v.as_str()) {
            o.insert("alg".into(), json!(alg));
        }
        Some(Value::Object(o))
    }

    /// base64url（无填充）解 JSON。
    fn b64url_json(seg: &str) -> Option<Value> {
        let seg = seg.trim_end_matches('=');
        let b = URL_SAFE.decode(seg).ok()?;
        let text = String::from_utf8(b).ok()?;
        serde_json::from_str(&text).ok()
    }

    /// 在记录里找 token：请求头 → 响应头 → body。返回 (来源, token)。
    fn find_tokens(rec: &PacketRecord) -> Vec<(String, String)> {
        let mut found = Vec::new();
        for (label, headers) in [
            ("request", &rec.request_headers),
            ("response", &rec.response_headers),
        ] {
            let obj = match headers.as_object() {
                Some(o) => o,
                None => continue,
            };
            for (name, val) in obj {
                let text = match val {
                    Value::String(s) => s.clone(),
                    Value::Array(a) => a
                        .iter()
                        .filter_map(|x| x.as_str())
                        .collect::<Vec<_>>()
                        .join("; "),
                    _ => continue,
                };
                for tok in Self::candidates(&text) {
                    found.push((format!("{label}.{name}"), tok));
                }
            }
        }
        if let Some(t) = body_text(rec) {
            for tok in Self::candidates(&t) {
                found.push(("body".to_string(), tok));
            }
        }
        found
    }
}

impl BodyDecoder for Jwt {
    fn id(&self) -> &'static str {
        "jwt"
    }

    fn probe(&self, rec: &PacketRecord) -> bool {
        // JWT 可以在没有 body 的记录里（纯 header），所以 probe 不看 body。
        // 但也不能恒 true —— 否则每条记录都白跑一次全字段扫描。
        // 快速筛：header 里有 "bearer"/"jwt" 字样，或 body 里有 '.' 分段特征。
        let has_hint = [&rec.request_headers, &rec.response_headers]
            .iter()
            .any(|h| {
                h.as_object()
                    .map(|o| {
                        o.values().any(|v| {
                            v.as_str()
                                .map(|s| {
                                    let s = s.to_ascii_lowercase();
                                    s.contains("bearer ") || s.contains("eyj")
                                })
                                .unwrap_or(false)
                        })
                    })
                    .unwrap_or(false)
            });
        if has_hint {
            return true;
        }
        body_text(rec)
            .map(|t| t.contains("eyJ") || t.contains(".eyJ"))
            .unwrap_or(false)
    }

    fn decode(&self, rec: &PacketRecord) -> Option<Value> {
        let found = Jwt::find_tokens(rec);
        if found.is_empty() {
            return None;
        }
        let mut tokens = Vec::new();
        for (source, tok) in found {
            // 同一个 token 可能在多个来源出现，按 (source, token) 去重
            let parsed = match Jwt::decode_token(&tok) {
                Some(v) => v,
                None => continue,
            };
            let mut entry = Map::new();
            entry.insert("source".into(), json!(source));
            entry.insert("token".into(), json!(tok));
            if let Some(o) = parsed.as_object() {
                for (k, v) in o {
                    entry.insert(k.clone(), v.clone());
                }
            }
            tokens.push(Value::Object(entry));
        }
        if tokens.is_empty() {
            return None;
        }
        Some(json!({
            "tokens": tokens,
            "count": tokens.len(),
            "note": "JWT 只解 payload 不验签（观察用途）",
        }))
    }
}

// ----------------------------- graphql ------------------------------

/// GraphQL 解码器：识别 `{"query": "...", "operationName": "...", "variables": {...}}`
/// 这类请求/响应体，提取 operation 名、query 里的字段名、变量、返回的顶层字段。
///
/// GraphQL 的全部流量都挤在一个 URL（`/graphql`）上，URL 维度看不出区别 ——
/// 必须按 `operationName` 分组才有用。
struct GraphQl;

impl BodyDecoder for GraphQl {
    fn id(&self) -> &'static str {
        "graphql"
    }

    fn probe(&self, rec: &PacketRecord) -> bool {
        let text = match body_text(rec) {
            Some(t) => t,
            None => return false,
        };
        let trimmed = text.trim_start();
        if !trimmed.starts_with('{') {
            return false;
        }
        let v: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => return false,
        };
        let o = match v.as_object() {
            Some(o) => o,
            None => return false,
        };
        // 至少命中一个 GraphQL 特征键
        o.contains_key("query") || o.contains_key("operationName") || o.contains_key("errors")
    }

    fn decode(&self, rec: &PacketRecord) -> Option<Value> {
        let text = body_text(rec)?;
        let v: Value = serde_json::from_str(text.trim()).ok()?;
        let o = v.as_object()?;

        let mut out = Map::new();
        if let Some(q) = o.get("query").and_then(|x| x.as_str()) {
            out.insert("query".into(), json!(q));
            out.insert("operation_name".into(), json!(GraphQl::operation_name(q)));
            out.insert("fields".into(), json!(GraphQl::query_fields(q)));
        }
        if let Some(n) = o.get("operationName").and_then(|x| x.as_str()) {
            out.insert("operation_name".into(), json!(n));
        }
        if let Some(vars) = o.get("variables") {
            if let Some(vo) = vars.as_object() {
                out.insert("variables".into(), json!(vo.keys().collect::<Vec<_>>()));
            } else {
                out.insert("variables".into(), Value::Null);
            }
        }
        // 响应侧：顶层 data 的字段 + errors
        if let Some(data) = o.get("data") {
            if let Some(dobj) = data.as_object() {
                out.insert("data_fields".into(), json!(dobj.keys().collect::<Vec<_>>()));
            }
        }
        if let Some(errs) = o.get("errors") {
            let list = errs.as_array().cloned().unwrap_or_default();
            let mut msgs = Vec::new();
            for e in list.iter().take(20) {
                if let Some(m) = e.get("message").and_then(|x| x.as_str()) {
                    msgs.push(m.to_string());
                }
            }
            out.insert("errors".into(), json!(msgs));
            out.insert("has_errors".into(), json!(true));
        }
        if out.is_empty() {
            return None;
        }
        Some(Value::Object(out))
    }
}

impl GraphQl {
    /// 从 query 文本里取 operation 名（`query Foo($x: Int) { ... }` → `Foo`；
    /// 匿名 operation → None）。
    fn operation_name(query: &str) -> Option<String> {
        let head = query.trim_start();
        for kw in ["query", "mutation", "subscription"] {
            if let Some(rest) = head.strip_prefix(kw) {
                let rest = rest.trim_start();
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    return Some(name);
                }
                return None;
            }
        }
        None
    }

    /// 粗提取 query 里的顶层字段名（花括号内第一层 `name(...)` / `name {`）。
    /// 不做完整 GraphQL 语法分析 —— 只要字段名用于分组和展示。
    fn query_fields(query: &str) -> Vec<String> {
        let start = match query.find('{') {
            Some(i) => i,
            None => return Vec::new(),
        };
        let rest = &query[start + 1..];
        let mut fields = Vec::new();
        let mut braces = 1i32; // 已越过 operation 的起始 `{`
        let mut parens = 0i32; // `(...)` 参数列表里的标识符不是字段
        let mut cur = String::new();
        for c in rest.chars() {
            match c {
                '(' => {
                    parens += 1;
                    if parens == 1 && braces == 1 && !cur.is_empty() {
                        fields.push(std::mem::take(&mut cur));
                    }
                }
                ')' => parens = (parens - 1).max(0),
                '{' => {
                    if braces == 1 && parens == 0 && !cur.is_empty() {
                        fields.push(std::mem::take(&mut cur));
                    }
                    braces += 1;
                }
                '}' => {
                    braces -= 1;
                    if braces == 0 {
                        break;
                    }
                }
                c if c.is_alphanumeric() || c == '_' => {
                    if braces == 1 && parens == 0 {
                        cur.push(c);
                    }
                }
                _ => {
                    if braces == 1 && parens == 0 && !cur.is_empty() {
                        fields.push(std::mem::take(&mut cur));
                    }
                }
            }
        }
        if !cur.is_empty() {
            fields.push(cur);
        }
        fields.sort();
        fields.dedup();
        fields.truncate(100);
        fields
    }
}

// --------------------------- multipart ------------------------------

/// multipart/form-data 解码器：把表单拆成 part 列表（名字 / 文件名 / 大小 /
/// content-type / 是否是文件），**不把文件内容塞进结果**。
///
/// 注册/登录表单大量走 multipart，看原始 body 是一坨二进制，拆开才看得懂
/// "这个请求到底传了哪些字段"。
struct Multipart;

impl Multipart {
    /// 从 content-type 里取 boundary（`multipart/form-data; boundary=----X`）。
    fn boundary(rec: &PacketRecord) -> Option<String> {
        // 头里没有 content-type 的老记录回退到 mime_type 字段（与 Sse 的 probe 惯例一致）
        let raw = header_value(rec, "content-type").or_else(|| rec.mime_type.clone())?;
        if !raw.to_ascii_lowercase().contains("multipart/") {
            return None;
        }
        for part in raw.split(';') {
            let part = part.trim();
            if let Some(v) = part.strip_prefix("boundary=") {
                let v = v.trim().trim_matches('"');
                if v.is_empty() {
                    return None;
                }
                return Some(v.to_string());
            }
        }
        None
    }

    /// 拆 part。返回 (headers, body) 对。
    fn split_parts(text: &str, boundary: &str) -> Vec<(String, String)> {
        let delim = format!("--{boundary}");
        let mut out = Vec::new();
        for chunk in text.split(&delim) {
            let chunk = chunk.trim_start_matches(['\r', '\n']);
            if chunk.is_empty() || chunk.starts_with("--") {
                continue;
            }
            let (head, body) = match chunk.find("\r\n\r\n") {
                Some(i) => (&chunk[..i], &chunk[i + 4..]),
                None => match chunk.find("\n\n") {
                    Some(i) => (&chunk[..i], &chunk[i + 2..]),
                    None => continue,
                },
            };
            out.push((head.to_string(), body.to_string()));
        }
        out
    }

    /// 从 part 头里读某个参数。
    fn part_param(head: &str, key: &str) -> Option<String> {
        for line in head.lines() {
            let lower = line.to_ascii_lowercase();
            if lower.starts_with(&format!("content-disposition:")) {
                for p in line.split(';') {
                    let p = p.trim();
                    if let Some(v) = p.strip_prefix(&format!("{key}=")) {
                        return Some(v.trim().trim_matches('"').to_string());
                    }
                }
            }
        }
        None
    }
}

impl BodyDecoder for Multipart {
    fn id(&self) -> &'static str {
        "multipart"
    }

    fn probe(&self, rec: &PacketRecord) -> bool {
        Multipart::boundary(rec).is_some() && body_text(rec).is_some()
    }

    fn decode(&self, rec: &PacketRecord) -> Option<Value> {
        let boundary = Multipart::boundary(rec)?;
        let text = body_text(rec)?;
        let parts = Multipart::split_parts(&text, &boundary);
        if parts.is_empty() {
            return None;
        }
        let mut items = Vec::new();
        let mut file_count = 0usize;
        for (head, body) in parts {
            let name = Multipart::part_param(&head, "name");
            let filename = Multipart::part_param(&head, "filename");
            let ctype = head
                .lines()
                .find(|l| l.to_ascii_lowercase().starts_with("content-type:"))
                .map(|l| l.splitn(2, ':').nth(1).unwrap_or("").trim().to_string());
            let is_file = filename.is_some();
            if is_file {
                file_count += 1;
            }
            let mut o = Map::new();
            o.insert("name".into(), json!(name));
            o.insert("filename".into(), json!(filename));
            o.insert("content_type".into(), json!(ctype));
            o.insert("size".into(), json!(body.len()));
            o.insert("is_file".into(), json!(is_file));
            // 非文件字段直接给值（注册表单的字段名和值就是关键信息）；
            // 文件只给大小，**不把文件内容塞进结果**。
            if !is_file {
                let v = body.trim_end_matches(['\r', '\n']);
                o.insert("value".into(), json!(v));
            }
            items.push(Value::Object(o));
        }
        Some(json!({
            "parts": items,
            "part_count": items.len(),
            "file_count": file_count,
            "note": "文件 part 只报大小，不含内容",
        }))
    }
}

/// 从请求/响应头里按名取值（大小写不敏感）。
pub(crate) fn header_value(rec: &PacketRecord, name: &str) -> Option<String> {
    for headers in [&rec.request_headers, &rec.response_headers] {
        if let Some(o) = headers.as_object() {
            for (k, v) in o {
                if k.eq_ignore_ascii_case(name) {
                    if let Some(s) = v.as_str() {
                        return Some(s.to_string());
                    }
                    if let Value::Array(a) = v {
                        if let Some(first) = a.first().and_then(|x| x.as_str()) {
                            return Some(first.to_string());
                        }
                    }
                }
            }
        }
    }
    None
}

/// 主体解码器：**互斥**，按顺序 probe，第一个命中者胜出。
///
/// 这些解码器对同一份 body 只可能有一个正确答案（这段字节到底是 SSE 还是
/// JSON 还是 msgpack），所以是"替代"关系。
static BODY_DECODERS: &[&dyn BodyDecoder] = &[&Sse, &Json, &MsgPack, &Grpc, &Base64Text];

/// 增强型解码器：**并存**，结果作为兄弟键合并进主体结果。
///
/// 它们回答的是主体解码器答不了的问题：
/// - `jwt`：token 在**头**里（`Authorization` / `Set-Cookie`），body 里没有；
///   body 里也可能有。一条 JSON 响应体和它携带的 token 是**两件事**。
/// - `graphql`：body 本身是 JSON（所以主体解码器是 json），但 GraphQL 流量
///   全挤在一个 URL 上，必须按 operation 维度才看得懂。
/// - `multipart`：body 是表单原文，与 JSON 主体解码器不冲突，但同时给出
///   part 清单比只给原始文本有用。
static EXTRA_DECODERS: &[&dyn BodyDecoder] = &[&Jwt, &GraphQl, &Multipart];

/// 所有内置解码器的 id（前端 / MCP 可枚举）。主体在前，增强在后。
pub fn decoders() -> Vec<&'static str> {
    let mut v: Vec<&'static str> = BODY_DECODERS.iter().map(|d| d.id()).collect();
    v.extend(EXTRA_DECODERS.iter().map(|d| d.id()));
    v
}

/// 解一条记录：主体解码器给出结构化主体，增强解码器的结果并入兄弟键。
///
/// - 主体命中 → 返回主体结果 + 增强键（`jwt` / `graphql` / `multipart`）。
/// - 主体全不命中但增强命中 → 直接返回增强结果（`decoder` 字段标出是谁解的）。
/// - 全不命中 → `None`。
pub fn decode_record(rec: &PacketRecord) -> Option<Value> {
    let mut primary: Option<(String, Value)> = None;
    for d in BODY_DECODERS {
        if !d.probe(rec) {
            continue;
        }
        if let Some(v) = d.decode(rec) {
            primary = Some((d.id().to_string(), v));
            break;
        }
    }

    let mut extras: Map<String, Value> = Map::new();
    for d in EXTRA_DECODERS {
        if !d.probe(rec) {
            continue;
        }
        if let Some(v) = d.decode(rec) {
            if let Some(o) = v.as_object() {
                // 增强结果自身可能带 "decoder" 标记，改成键名标记，避免覆盖主体的。
                let mut inner = o.clone();
                inner.remove("decoder");
                extras.insert(d.id().to_string(), Value::Object(inner));
            }
        }
    }

    match primary {
        Some((id, mut v)) => {
            if let Some(o) = v.as_object_mut() {
                o.insert("decoder".into(), json!(id));
                for (k, val) in extras {
                    o.insert(k, val);
                }
            }
            Some(v)
        }
        None => {
            if extras.is_empty() {
                return None;
            }
            let mut o = extras;
            let first = o.keys().next().cloned().unwrap_or_default();
            o.insert("decoder".into(), json!(first));
            Some(Value::Object(o))
        }
    }
}
