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

/// 注册表：顺序即优先级。新增解码器 = 加一个 struct + 追加到这里。
static DECODERS: &[&dyn BodyDecoder] = &[&Sse, &Json, &MsgPack, &Grpc, &Base64Text];

/// 所有内置解码器的 id（前端 / MCP 可枚举）。
pub fn decoders() -> Vec<&'static str> {
    DECODERS.iter().map(|d| d.id()).collect()
}

/// 按注册顺序 probe + decode，第一个产出结果的解码器胜出（`decoder` 字段
/// 注明是谁解的）。没有任何解码器命中（无响应体 / 不可识别）→ `None`。
pub fn decode_record(rec: &PacketRecord) -> Option<Value> {
    for d in DECODERS {
        if !d.probe(rec) {
            continue;
        }
        if let Some(mut v) = d.decode(rec) {
            if let Some(o) = v.as_object_mut() {
                o.insert("decoder".into(), json!(d.id()));
            }
            return Some(v);
        }
    }
    None
}
