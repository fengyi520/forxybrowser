//! agent_media.rs — 内置 AI 助手的内容块（图片 / 文本）处理.
//!
//! 内置 agent 走 OpenAI chat-completions：图片只能以 `image_url` 内容块存在，
//! 因为 `role:"tool"` 的 content 只能是字符串（规范限制），所以工具产出的
//! 图片也得另起一条 user 消息回灌。这一层负责四件事，全部是纯函数：
//!
//!   1. 入站清洗：未知类型的块、超大图片在"上游 400 / token 一次烧光"之前
//!      就降级成占位文本；
//!   2. 历史压缩：图片不参与摘要（把 base64 喂给模型做摘要会直接烧穿预算），
//!      摘要与离线 digest 只看文本视图；
//!   3. 会话落盘：base64 不写进会话文件（一张 1MB 的图会变成 1.3MB 文本，
//!      而且每次请求都要重发一遍）；
//!   4. 工具回灌：约定 `{"__forxy_image__": {...}}` 这种工具结果要作为
//!      user 消息里的图片块送给模型（截图给自己看）。
//!
//! 集成测试覆盖在 tests/coherence.rs（`[lib] test = false`，lib 内的测试在本
//! 仓库 Windows 上跑不起来）。

use serde_json::{json, Value};

/// 单张图片 data URL 的字符上限（base64 约为原始字节的 1.37 倍，≈4 MiB）。
/// 超限的图片降级成占位文本，而不是把整轮请求交给上游去拒绝。
pub const MAX_IMAGE_URL_CHARS: usize = 5_600_000;
/// 一条消息最多带几张图片（多出来的降级成占位文本）。
pub const MAX_IMAGES_PER_MESSAGE: usize = 4;
/// 历史压缩时一张图折算的"字符成本"：视觉 token 与分辨率相关，与 base64 长度
/// 不成比例 —— 按 base64 长度算，任何一张图都会立刻把阈值顶穿。
pub const IMAGE_CHAR_COST: usize = 4_000;
/// 图片被省略后留在历史里的占位文本。
pub const IMAGE_PLACEHOLDER: &str = "[图片已省略]";
/// 整条 content 被清空（附件全部不可用）时的占位文本。
pub const EMPTY_CONTENT_PLACEHOLDER: &str = "(附件无法发送)";
/// 工具结果里承载图片的约定键。
pub const TOOL_IMAGE_KEY: &str = "__forxy_image__";

/// 单条 content 的"字符成本"：字符串按字数；内容块数组里文本按字数、图片按
/// `IMAGE_CHAR_COST` 折算；其余形态按 0（清洗阶段会处理掉）。
pub fn content_char_cost(content: &Value) -> usize {
    match content {
        Value::String(s) => s.chars().count(),
        Value::Array(parts) => parts
            .iter()
            .map(|p| match p.get("type").and_then(|t| t.as_str()) {
                Some("text") => p
                    .get("text")
                    .and_then(|t| t.as_str())
                    .map(|t| t.chars().count())
                    .unwrap_or(0),
                Some("image_url") => IMAGE_CHAR_COST,
                _ => 0,
            })
            .sum(),
        _ => 0,
    }
}

/// 一个块是不是可用的图片块：`image_url.url` 是 data URL 或 http(s) 且没超限。
fn usable_image_url(part: &Value) -> Option<&str> {
    let url = part
        .pointer("/image_url/url")
        .and_then(|u| u.as_str())
        .unwrap_or("");
    if url.is_empty() || url.chars().count() > MAX_IMAGE_URL_CHARS {
        return None;
    }
    if url.starts_with("data:image/") || url.starts_with("http://") || url.starts_with("https://") {
        Some(url)
    } else {
        None
    }
}

/// 入站消息清洗：
///   - 丢掉空文本块与未知类型的块（上游遇到不认识的 type 会直接 400）；
///   - 超限/非图片的 `image_url` 降级成占位文本；
///   - 单条消息图片数量超过 `MAX_IMAGES_PER_MESSAGE` 的降级成占位文本；
///   - 清洗后整条为空的 content 换成占位文本，避免空 content 被上游拒绝。
///
/// 返回被降级或丢弃的块数（0 = 原样通过）。
pub fn sanitize_messages(messages: &mut Value) -> usize {
    let Some(arr) = messages.as_array_mut() else {
        return 0;
    };
    let mut touched = 0usize;
    for msg in arr.iter_mut() {
        let Some(parts) = msg.get("content").and_then(|c| c.as_array()).cloned() else {
            continue;
        };
        let mut kept: Vec<Value> = Vec::new();
        let mut images = 0usize;
        let mut omitted = 0usize;
        for part in parts {
            match part.get("type").and_then(|t| t.as_str()) {
                Some("text") => {
                    let text = part.get("text").and_then(|t| t.as_str()).unwrap_or("");
                    if text.trim().is_empty() {
                        touched += 1;
                        continue;
                    }
                    kept.push(json!({ "type": "text", "text": text }));
                }
                Some("image_url") => {
                    if images < MAX_IMAGES_PER_MESSAGE && usable_image_url(&part).is_some() {
                        images += 1;
                        kept.push(part);
                    } else {
                        omitted += 1;
                        touched += 1;
                    }
                }
                _ => {
                    // 未知块：既可能是别的协议的扩展，也可能是攻击载荷，
                    // 一律丢掉（上游不认识就会 400）。
                    touched += 1;
                }
            }
        }
        if omitted > 0 {
            kept.push(json!({
                "type": "text",
                "text": format!("{IMAGE_PLACEHOLDER}（{omitted} 张超限或格式不支持）"),
            }));
        }
        if kept.is_empty() {
            kept.push(json!({ "type": "text", "text": EMPTY_CONTENT_PLACEHOLDER }));
            touched += 1;
        }
        msg["content"] = Value::Array(kept);
    }
    touched
}

/// 落盘前的视图：图片块换成占位文本，其余保持原样。
/// 会话文件因此不会被 base64 撑大（也让"读回历史"的请求轻得多）。
pub fn strip_images_for_storage(messages: &Value) -> Value {
    let Some(arr) = messages.as_array() else {
        return messages.clone();
    };
    let out: Vec<Value> = arr
        .iter()
        .map(|msg| {
            let Some(parts) = msg.get("content").and_then(|c| c.as_array()) else {
                return msg.clone();
            };
            let mut kept: Vec<Value> = Vec::new();
            let mut omitted = 0usize;
            for part in parts {
                match part.get("type").and_then(|t| t.as_str()) {
                    Some("text") => {
                        let text = part.get("text").and_then(|t| t.as_str()).unwrap_or("");
                        if !text.trim().is_empty() {
                            kept.push(json!({ "type": "text", "text": text }));
                        }
                    }
                    Some("image_url") => omitted += 1,
                    _ => {}
                }
            }
            if omitted > 0 {
                kept.push(json!({
                    "type": "text",
                    "text": format!("{IMAGE_PLACEHOLDER}（{omitted} 张，仅本次对话可见）"),
                }));
            }
            if kept.is_empty() {
                kept.push(json!({ "type": "text", "text": EMPTY_CONTENT_PLACEHOLDER }));
            }
            let mut m = msg.clone();
            if let Some(obj) = m.as_object_mut() {
                obj.insert("content".into(), Value::Array(kept));
            }
            m
        })
        .collect();
    Value::Array(out)
}

/// 只保留文本的视图：图片换成占位文本，返回一段字符串。
/// 摘要（`summarize_older`）与离线 digest 用它，避免 base64 进模型。
pub fn text_only_view(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => {
            let mut out: Vec<String> = Vec::new();
            for p in parts {
                match p.get("type").and_then(|t| t.as_str()) {
                    Some("text") => {
                        if let Some(t) = p.get("text").and_then(|t| t.as_str()) {
                            if !t.trim().is_empty() {
                                out.push(t.to_string());
                            }
                        }
                    }
                    Some("image_url") => out.push(IMAGE_PLACEHOLDER.to_string()),
                    _ => {}
                }
            }
            out.join("\n")
        }
        _ => String::new(),
    }
}

/// 工具结果里的"给模型看的图片"。命中约定结构时返回 (说明文字, data URL)。
/// 说明文字为空时给一个默认值，保证回灌的 tool 消息不会变成空 content。
pub fn extract_tool_image(result: &str) -> Option<(String, String)> {
    let v: Value = serde_json::from_str(result).ok()?;
    let obj = v.get(TOOL_IMAGE_KEY)?;
    let data_url = obj.get("data_url").and_then(|u| u.as_str())?.to_string();
    if !data_url.starts_with("data:image/") {
        return None;
    }
    let note = obj
        .get("note")
        .and_then(|n| n.as_str())
        .filter(|n| !n.trim().is_empty())
        .unwrap_or("截图已附上，请查看图片。")
        .to_string();
    Some((note, data_url))
}

/// 打包一个"给模型看的图片"工具结果（工具侧调用）。
pub fn tool_image_payload(note: &str, data_url: &str, extra: Value) -> Value {
    let mut out = json!({ TOOL_IMAGE_KEY: { "note": note, "data_url": data_url } });
    if let (Some(dst), Some(src)) = (out.as_object_mut(), extra.as_object()) {
        for (k, v) in src.iter() {
            dst.insert(k.clone(), v.clone());
        }
    }
    out
}

/// 拆分工具结果：给模型的 tool 文本 +（可选）要回灌的图片。
///
/// OpenAI 规范里 tool 消息的 content 只能是字符串，所以**工具产出的图片**必须
/// 单独走一条 user 消息的 `image_url` 内容块。注意顺序：一条 assistant 消息里的
/// 多个 tool_calls 必须由连续的多条 tool 消息回应，中间插 user 消息严格上游会
/// 400 —— 图片由调用方在本轮**全部** tool 消息之后再回灌。
///
/// `max_chars` 是 tool 文本的截断上限（与 `cap()` 同源）。
pub fn tool_result_parts(result: &str, max_chars: usize) -> (String, Option<(String, String)>) {
    fn truncate(text: String, max_chars: usize) -> String {
        if text.chars().count() <= max_chars {
            text
        } else {
            let cut: String = text.chars().take(max_chars).collect();
            format!("{cut}… [truncated]")
        }
    }
    match extract_tool_image(result) {
        Some((note, data_url)) => {
            let mut shown: Value = serde_json::from_str(result).unwrap_or(json!({}));
            if let Some(obj) = shown.as_object_mut() {
                // 模型在 tool 文本里只需要人类可读的部分（路径/尺寸），
                // 图片本体走那条 user 消息。
                obj.remove(TOOL_IMAGE_KEY);
            }
            if data_url.chars().count() <= MAX_IMAGE_URL_CHARS {
                (truncate(format!("{note}
{shown}"), max_chars), Some((note, data_url)))
            } else {
                (
                    truncate(format!("{note}
（图片过大，未随消息发送）"), max_chars),
                    None,
                )
            }
        }
        None => (truncate(result.to_string(), max_chars), None),
    }
}

/// 会话里是否带图片（错误提示/日志用）。
pub fn conversation_has_images(messages: &Value) -> bool {
    messages
        .as_array()
        .map(|arr| {
            arr.iter().any(|m| {
                m.get("content")
                    .and_then(|c| c.as_array())
                    .map(|parts| parts.iter().any(|p| p.get("type").and_then(|t| t.as_str()) == Some("image_url")))
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false)
}

/// 给上游错误补一句"换成多模态模型"的提示。
///
/// 配了纯文本模型时，带图请求最常见的失败就是上游 400（各家文案不同：
/// "content must be a string" / "invalid content type" / "image not supported"）。
/// 只在会话确实带图、且错误文案像是拒绝时补提示，避免把网络错误也说成模型问题。
pub fn media_error_hint(messages: &Value, err: &str) -> String {
    if !conversation_has_images(messages) {
        return err.to_string();
    }
    let lower = err.to_ascii_lowercase();
    let looks_like_rejection = ["400", "image", "content", "unsupported", "invalid", "modality"]
        .iter()
        .any(|k| lower.contains(k));
    if !looks_like_rejection {
        return err.to_string();
    }
    format!(
        "{err}
（这条消息带了图片。如果上游报的是不支持图片/内容类型，请在设置 → AI 网关换成多模态模型。）"
    )
}
