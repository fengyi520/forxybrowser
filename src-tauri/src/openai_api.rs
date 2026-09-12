//! OpenAI-compatible gateway: POST /v1/chat/completions with built-in tools
//! that drive profiles and a CDP browser. The upstream is any provider
//! speaking the chat-completions protocol; the gateway runs the tool loop
//! server-side, so any OpenAI-protocol client works without bespoke glue.

use axum::{
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use serde_json::{json, Value};

use crate::{cdp_min, profile, settings};

/// Tool-loop safety cap.
const MAX_TOOL_ROUNDS: usize = 12;
/// Payload cap for tool results fed back to the model (chars).
const RESULT_CAP: usize = 12_000;

fn cap(s: String) -> String {
    if s.chars().count() <= RESULT_CAP {
        s
    } else {
        let cut: String = s.chars().take(RESULT_CAP).collect();
        format!("{cut}… [truncated]")
    }
}

// ---- tool schemas ----

fn tools() -> Value {
    json!([
        { "type": "function", "function": {
            "name": "list_profiles",
            "description": "List browser profiles with their ids, names, proxies and running state.",
            "parameters": { "type": "object", "properties": {} }
        }},
        { "type": "function", "function": {
            "name": "create_profile",
            "description": "Create a browser profile with a freshly generated fingerprint. Returns the new profile id.",
            "parameters": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Optional profile name." },
                    "proxy": { "type": "string", "description": "Optional proxy to bind, format [socks5://|http://|https://]host:port[:user:pass]. It is added to the proxy store, tested, and bound to the profile. Without it the profile uses the global network setting." }
                }
            }
        }},
        { "type": "function", "function": {
            "name": "start_profile",
            "description": "Launch a profile's browser. Call this before any page tool. Returns the profile id on success.",
            "parameters": {
                "type": "object",
                "properties": {
                    "profile_id": { "type": "string" }
                },
                "required": ["profile_id"]
            }
        }},
        { "type": "function", "function": {
            "name": "stop_profile",
            "description": "Close a profile's browser window.",
            "parameters": {
                "type": "object",
                "properties": {
                    "profile_id": { "type": "string" }
                },
                "required": ["profile_id"]
            }
        }},
        { "type": "function", "function": {
            "name": "navigate",
            "description": "Open a URL in the profile's browser and wait for the page to load.",
            "parameters": {
                "type": "object",
                "properties": {
                    "profile_id": { "type": "string" },
                    "url": { "type": "string" }
                },
                "required": ["profile_id", "url"]
            }
        }},
        { "type": "function", "function": {
            "name": "get_content",
            "description": "Read the current page. mode=text gives visible text, mode=html gives the full DOM.",
            "parameters": {
                "type": "object",
                "properties": {
                    "profile_id": { "type": "string" },
                    "mode": { "type": "string", "enum": ["text", "html"] }
                },
                "required": ["profile_id"]
            }
        }},
        { "type": "function", "function": {
            "name": "evaluate",
            "description": "Run a JavaScript expression in the page and return its value (awaitPromise enabled). Use for analysis or injecting code.",
            "parameters": {
                "type": "object",
                "properties": {
                    "profile_id": { "type": "string" },
                    "expression": { "type": "string" }
                },
                "required": ["profile_id", "expression"]
            }
        }},
        { "type": "function", "function": {
            "name": "click",
            "description": "Click the first element matching a CSS selector.",
            "parameters": {
                "type": "object",
                "properties": {
                    "profile_id": { "type": "string" },
                    "selector": { "type": "string" }
                },
                "required": ["profile_id", "selector"]
            }
        }},
        { "type": "function", "function": {
            "name": "fill",
            "description": "Fill an input/textarea matching a CSS selector (fires input/change events, works with React).",
            "parameters": {
                "type": "object",
                "properties": {
                    "profile_id": { "type": "string" },
                    "selector": { "type": "string" },
                    "value": { "type": "string" }
                },
                "required": ["profile_id", "selector", "value"]
            }
        }}
    ])
}

const SYSTEM_PROMPT: &str = "\
You operate an anti-detect browser through tools. Workflow: list_profiles to find \
or create_profile to make one, start_profile before any page tool, then navigate / \
get_content / evaluate / click / fill. Always pass the same profile_id within one \
task. Report results concisely; when a page is needed for the user's question, \
fetch and read it with tools before answering.";

// ---- tool execution ----

async fn exec_tool(name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "list_profiles" => {
            let list = profile::list_all().map_err(|e| e.to_string())?;
            let items: Vec<Value> = list
                .iter()
                .map(|p| {
                    json!({
                        "id": p.id,
                        "name": p.name,
                        "proxy_id": p.proxy_id,
                        "notes": p.notes,
                        "last_launched_at": p.last_launched_at,
                    })
                })
                .collect();
            Ok(json!({ "profiles": items }))
        }
        "create_profile" => {
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty());
            let proxy = args
                .get("proxy")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty());
            // Fresh fingerprint → persist → return id.
            let created = crate::api::create_with_fingerprint(name, proxy)
                .await
                .map_err(|(_, e)| e)?;
            let id = created
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let out_name = created
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            Ok(json!({ "id": id, "name": out_name }))
        }
        "start_profile" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            let out = crate::launch::launch_profile(id, true, false)
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({ "pid": out.pid, "cdp": out.cdp.map(|c| c.web_socket_debugger_url) }))
        }
        "stop_profile" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            let stopped = crate::process::Tracker::shared()
                .kill(id)
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({ "stopped": stopped }))
        }
        "navigate" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            let url = args.get("url").and_then(|v| v.as_str()).unwrap_or_default();
            cdp_min::navigate(id, url, true).await.map_err(|e| e.to_string())
        }
        "get_content" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            let mode = args.get("mode").and_then(|v| v.as_str()).unwrap_or("text");
            cdp_min::content(id, mode).await.map_err(|e| e.to_string())
        }
        "evaluate" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            let expr = args.get("expression").and_then(|v| v.as_str()).unwrap_or_default();
            cdp_min::evaluate(id, expr).await.map_err(|e| e.to_string())
        }
        "click" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            let sel = args.get("selector").and_then(|v| v.as_str()).unwrap_or_default();
            cdp_min::click(id, sel).await.map_err(|e| e.to_string())
        }
        "fill" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            let sel = args.get("selector").and_then(|v| v.as_str()).unwrap_or_default();
            let val = args.get("value").and_then(|v| v.as_str()).unwrap_or_default();
            cdp_min::fill(id, sel, val).await.map_err(|e| e.to_string())
        }
        other => Err(format!("unknown tool: {other}")),
    }
}

// ---- upstream loop ----

struct Upstream {
    base_url: String,
    api_key: String,
    model: String,
}

async fn call_upstream(
    up: &Upstream,
    messages: &Value,
    client: &reqwest::Client,
) -> Result<Value, String> {
    let url = format!(
        "{}/chat/completions",
        up.base_url.trim_end_matches('/')
    );
    let body = json!({
        "model": up.model,
        "messages": messages,
        "tools": tools(),
        "tool_choice": "auto",
    });
    let resp = client
        .post(&url)
        .bearer_auth(&up.api_key)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("upstream request failed: {e:?}"))?;
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("upstream {status}: {}", cap(text)));
    }
    serde_json::from_str(&text).map_err(|e| format!("upstream returned invalid JSON: {e}"))
}

fn first_choice(resp: &Value) -> Result<&Value, String> {
    resp.pointer("/choices/0/message")
        .ok_or_else(|| format!("upstream response has no choices/0/message: {}", cap(resp.to_string())))
}

/// Loopback upstreams must never go through a proxy picked up from the
/// environment (HTTP_PROXY etc.) — a dev-shell proxy would otherwise eat
/// requests to 127.0.0.1. Remote upstreams keep the default behaviour so a
/// system proxy can still reach a blocked provider.
pub(crate) fn upstream_client(base_url: &str) -> reqwest::Client {
    let local = reqwest::Url::parse(base_url)
        .ok()
        .and_then(|u| {
            u.host_str().map(|h| {
                h == "127.0.0.1" || h == "localhost" || h == "::1" || h == "[::1]"
            })
        })
        .unwrap_or(false);
    if local {
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap_or_default()
    } else {
        reqwest::Client::new()
    }
}

// ---- endpoint ----

pub async fn chat_completions(
    Json(body): Json<Value>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let s = settings::load().map_err(|e| internal(e.to_string()))?;
    let Some(gw) = s.ai_gateway else {
        return Err((
            StatusCode::NOT_FOUND,
            "AI gateway is not configured — set it in Settings → AI Gateway".into(),
        ));
    };
    if !gw.enabled {
        return Err((StatusCode::NOT_FOUND, "AI gateway is disabled".into()));
    }
    let up = Upstream {
        base_url: gw.base_url.clone(),
        api_key: gw.api_key.clone(),
        model: gw.model.clone(),
    };
    let client = upstream_client(&gw.base_url);

    // Normalise: ensure a system prompt precedes the caller's messages.
    let mut messages = body
        .get("messages")
        .and_then(|m| m.as_array())
        .cloned()
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "messages array required".into()))?;
    let has_system = messages
        .first()
        .map(|m| m.get("role").and_then(|r| r.as_str()) == Some("system"))
        .unwrap_or(false);
    if !has_system {
        messages.insert(0, json!({ "role": "system", "content": SYSTEM_PROMPT }));
    }

    let mut messages_value = json!(messages);

    // Server-side tool loop.
    for _round in 0..MAX_TOOL_ROUNDS {
        let resp = call_upstream(&up, &messages_value, &client)
            .await
            .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
        let msg = first_choice(&resp).map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
        let tool_calls = msg.get("tool_calls").and_then(|t| t.as_array()).cloned();

        let Some(calls) = tool_calls else {
            // Final answer — echo the upstream response shape back.
            return Ok(Json(resp));
        };

        // Append the assistant message (with tool_calls) verbatim.
        messages_value.as_array_mut().unwrap().push(msg.clone());

        for call in &calls {
            let tool_id = call
                .get("id")
                .and_then(|i| i.as_str())
                .unwrap_or("call_0")
                .to_string();
            let name = call
                .pointer("/function/name")
                .and_then(|n| n.as_str())
                .unwrap_or("")
                .to_string();
            let raw_args = call
                .pointer("/function/arguments")
                .and_then(|a| a.as_str())
                .unwrap_or("{}");
            let parsed: Value = serde_json::from_str(raw_args).unwrap_or(json!({}));

            let result = match exec_tool(&name, &parsed).await {
                Ok(v) => v.to_string(),
                Err(e) => json!({ "error": e }).to_string(),
            };
            messages_value.as_array_mut().unwrap().push(json!({
                "role": "tool",
                "tool_call_id": tool_id,
                "content": cap(result),
            }));
        }
    }
    Err((
        StatusCode::LOOP_DETECTED,
        format!("tool loop exceeded {MAX_TOOL_ROUNDS} rounds"),
    ))
}

fn internal(e: String) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, e)
}

// ---- router ----
// Auth is applied by the caller: this router is nested under /v1 inside the
// protected (Bearer JWT) router in api.rs.

pub fn router() -> axum::Router {
    use axum::routing::post;
    axum::Router::new().route("/chat/completions", post(chat_completions))
}
