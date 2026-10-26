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
use std::collections::HashMap;

use crate::{agent_media, cdp_min, profile, proxy, scheduler, settings};

/// Tool-loop safety cap.
const MAX_TOOL_ROUNDS: usize = 12;
/// Payload cap for tool results fed back to the model (chars).
const RESULT_CAP: usize = 12_000;
/// History kept verbatim per turn; anything older is compressed (item 7).
const MAX_FULL_MESSAGES: usize = 24;
/// Trigger layered compression once the live history exceeds this many chars.
const COMPRESS_CHAR_THRESHOLD: usize = 80_000;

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
            "name": "wait_for_element",
            "description": "Wait until a CSS selector matches (or disappears) in the profile's current page. state=visible|hidden|present|absent; returns ok:false on timeout instead of failing so the model can react.",
            "parameters": {
                "type": "object",
                "properties": {
                    "profile_id": { "type": "string" },
                    "selector": { "type": "string" },
                    "state": { "type": "string", "enum": ["visible", "hidden", "present", "absent"] },
                    "timeout_ms": { "type": "number", "description": "default 15000" }
                },
                "required": ["profile_id", "selector"]
            }
        }},
        { "type": "function", "function": {
            "name": "list_tabs",
            "description": "List every page tab of a running profile: target id, url, title. Use before switch_tab / close_tab to learn target ids.",
            "parameters": { "type": "object", "properties": { "profile_id": { "type": "string" } }, "required": ["profile_id"] }
        }},
        { "type": "function", "function": {
            "name": "switch_tab",
            "description": "Activate a tab by target id (see list_tabs). Subsequent page tools talk to this tab.",
            "parameters": { "type": "object", "properties": { "profile_id": { "type": "string" }, "target_id": { "type": "string" } }, "required": ["profile_id", "target_id"] }
        }},
        { "type": "function", "function": {
            "name": "close_tab",
            "description": "Close a tab by target id. Returns the remaining tabs.",
            "parameters": { "type": "object", "properties": { "profile_id": { "type": "string" }, "target_id": { "type": "string" } }, "required": ["profile_id", "target_id"] }
        }},
        { "type": "function", "function": {
            "name": "scroll",
            "description": "Scroll the page. amount is in px (negative scrolls up); to=top|bottom jumps to an edge. Useful for dummy-browsing / reading a feed.",
            "parameters": { "type": "object", "properties": {
                "profile_id": { "type": "string" },
                "amount": { "type": "number" },
                "to": { "type": "string", "enum": ["top", "bottom"] }
            }, "required": ["profile_id"] }
        }},
        { "type": "function", "function": {
            "name": "extract_table",
            "description": "Extract the first matching (or first <table>) into structured data. format=json returns an array of row objects keyed by header; format=csv returns a CSV string.",
            "parameters": { "type": "object", "properties": {
                "profile_id": { "type": "string" },
                "selector": { "type": "string", "description": "CSS selector for the table; optional" },
                "format": { "type": "string", "enum": ["json", "csv"] }
            }, "required": ["profile_id"] }
        }},
        { "type": "function", "function": {
            "name": "handle_dialog",
            "description": "Handle a JavaScript dialog (alert/confirm/prompt/beforeunload) that is currently open in the profile. accept=true confirms, false dismisses; prompt_text optionally answers a prompt() dialog.",
            "parameters": { "type": "object", "properties": {
                "profile_id": { "type": "string" },
                "accept": { "type": "boolean" },
                "prompt_text": { "type": "string" }
            }, "required": ["profile_id", "accept"] }
        }},
        { "type": "function", "function": {
            "name": "run_script",
            "description": "Run a multi-step automation script against one or many profiles. This is the flow executer: steps can navigate, wait for elements, fill forms, click, evaluate JS, extract tables, scroll, screenshot, plus if/loop control flow, per-profile retry and {{var}} placeholders filled from saved values. See the function schema for the exact script shape.",
            "parameters": { "type": "object", "properties": {
                "script": { "type": "object", "description": "JSON script: {name, profiles:[ids], retry, on_error:continue|abort, vars:{}, steps:[...]}. Step types: goto{url}, wait_for{selector,state,timeout_ms}, sleep{ms}, click{selector}, fill{selector,value}, evaluate{expression,save}, extract{selector,format,save}, screenshot{save}, scroll{amount|to}, if{condition:{selector,state}|{expression,equals}, then:[...], else:[...]}, loop{count,steps:[...]}, log{text}. Use {{key}} for values saved by save fields." },
                "vars": { "type": "object", "description": "Optional variables available to {{placeholders}}." }
            }, "required": ["script"] }
        }},
        { "type": "function", "function": {
            "name": "accounts_list",
            "description": "Query the account pool. Optional filters: platform (facebook/google/amazon/tiktok/other...), status (new/warming/stable/risk/verification/banned), tag. Returns id, account_name, platform, bound profile/proxy, status, tags, cookie_status.",
            "parameters": { "type": "object", "properties": {
                "platform": { "type": "string" },
                "status": { "type": "string" },
                "tag": { "type": "string" }
            } }
        }},
        { "type": "function", "function": {
            "name": "account_stats",
            "description": "Account-pool dashboard: totals per status / platform, how many are bound to a profile, how many have healthy cookies.",
            "parameters": { "type": "object", "properties": {} }
        }},
        { "type": "function", "function": {
            "name": "account_batch_save",
            "description": "Create or update accounts in bulk from a JSON array. Each entry: id (omit to create), platform, account_name, profile_id, proxy_id, status, tags, notes, registered_at. Useful when the user pastes a spreadsheet of accounts.",
            "parameters": { "type": "object", "properties": {
                "accounts": { "type": "array", "items": { "type": "object" } }
            }, "required": ["accounts"] }
        }},
        { "type": "function", "function": {
            "name": "account_import_from_profile",
            "description": "Register an account straight from an existing profile: account name defaults to the profile name and the profile's proxy is carried over. Optional platform (facebook/google/amazon/tiktok/other).",
            "parameters": { "type": "object", "properties": {
                "profile_id": { "type": "string" },
                "platform": { "type": "string" }
            }, "required": ["profile_id"] }
        }},
        { "type": "function", "function": {
            "name": "account_check_cookies",
            "description": "Re-read the account's bound profile cookie DB and record cookie_status (ok/empty). An 'empty' result means the login session is likely expired — flag it to the user.",
            "parameters": { "type": "object", "properties": { "account_id": { "type": "string" } }, "required": ["account_id"] }
        }},
        { "type": "function", "function": {
            "name": "account_batch_set_status",
            "description": "Bulk-update account status. Optional filters to narrow which accounts change: current_status, platform. Sets all matching accounts to new_status.",
            "parameters": { "type": "object", "properties": {
                "new_status": { "type": "string", "enum": ["new", "warming", "stable", "risk", "verification", "banned"] },
                "current_status": { "type": "string" },
                "platform": { "type": "string" }
            }, "required": ["new_status"] }
        }},
        { "type": "function", "function": {
            "name": "health_report",
            "description": "Proactive 养号 health scan: refreshes every account cookie status, flags accounts with expired/empty sessions and proxies whose latest test failed. Run before writing a daily/weekly report, or when the user asks why an account behaves oddly.",
            "parameters": { "type": "object", "properties": {} }
        }},
        { "type": "function", "function": {
            "name": "tool_index",
            "description": "Built-in documentation index: tool categories plus common error strings and their fixes (engine extract lock, not-running CDP, proxy fail, cookie empty, AI upstream 401...). Check this first when troubleshooting.",
            "parameters": { "type": "object", "properties": {} }
        }},
        { "type": "function", "function": {
            "name": "docs_search",
            "description": "Search the Agent documentation index (builtin troubleshooting docs + user-imported documents) for a query. Returns ranked matches with titles, categories and a snippet. Use this FIRST when the user hits an error (startup/proxy/CDP/network intercept/401/cookie/MCP...) or asks how a feature works — quote the exact fix instead of guessing.",
            "parameters": { "type": "object", "properties": {
                "query": { "type": "string", "description": "Keywords to search, e.g. 'socks5h', '401', 'init script'" }
            }, "required": ["query"] }
        }},
        { "type": "function", "function": {
            "name": "memory_profile",
            "description": "Profile/account-scoped structured memory: reads or writes metadata tied to one profile_id (or account_id). Keys like warming_day keep state such as 'this account is on day N'. Pass value to write, omit value to read; omit key with no value to dump everything for the scope.",
            "parameters": { "type": "object", "properties": {
                "scope": { "type": "string", "description": "profile_id or account_id" },
                "key": { "type": "string" },
                "value": { "type": "string", "description": "Optional; omit to read" }
            }, "required": ["scope"] }
        }},
        { "type": "function", "function": {
            "name": "list_profiles",
            "description": "List browser profiles with their ids, names, proxies and running state.",
            "parameters": { "type": "object", "properties": {} }
        }},
        { "type": "function", "function": {
            "name": "projects_list",
            "description": "List projects (shared-cache groups for batch registration / warming). Each project has an id, name, optional bound fingerprint template, max concurrency, cache budget and ttl_seconds; profiles inside a project share one CDN disk cache and optional same fingerprint template.",
            "parameters": { "type": "object", "properties": {} }
        }},
        { "type": "function", "function": {
            "name": "projects_delete",
            "description": "Delete a project AND its shared cache directory. Its profiles are detached first (they become standalone); it fails while a profile of the project is still running, so stop those profiles first.",
            "parameters": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Project id to delete." }
                },
                "required": ["project_id"]
            }
        }},
        { "type": "function", "function": {
            "name": "projects_cache_stats",
            "description": "Global public-asset cache stats (cross-project shared disk cache for whitelisted public CDN static assets such as chatgpt.com/cdn/ JS/CSS): hits, misses, hit_rate, saved_mb, cache_size_mb and whitelisted prefixes. Assets downloaded once are reused by every profile/project, cutting per-account traffic.",
            "parameters": { "type": "object", "properties": {} }
        }},
        { "type": "function", "function": {
            "name": "projects_cache_clear",
            "description": "Clear the global public-asset cache (frees disk; profile and project caches are untouched). Returns freed_bytes.",
            "parameters": { "type": "object", "properties": {} }
        }},
        { "type": "function", "function": {
            "name": "create_profile",
            "description": "Create a browser profile with a freshly generated fingerprint. Returns the new profile id (and project_id when a project was joined or auto-created).",
            "parameters": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Optional profile name." },
                    "proxy": { "type": "string", "description": "Optional proxy to bind, format [socks5://|http://|https://]host:port[:user:pass]. It is added to the proxy store, tested, and bound to the profile. Without it the profile uses the global network setting." },
                    "project_id": { "type": "string", "description": "Optional owning project id (see projects_list). Auto-created when it does not exist yet; sending the same project_id again renews its TTL. The profile then joins the project's shared CDN disk cache at launch and, when the project is bound to a fingerprint template, starts with that template's platform+version+timezone fingerprint." },
                    "project_name": { "type": "string", "description": "Optional: auto-create a NEW project by this name and join it (name de-duplicated with a suffix when taken). Use project_id instead when you need to re-join/renew the same project across calls." },
                    "ttl_seconds": { "type": "integer", "description": "Lifetime (seconds) for an auto-created project, default 1800 (30 min); 0 = keep forever. Idle projects are auto-deleted with their cache once the TTL passes without use." }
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
        }},
        { "type": "function", "function": {
            "name": "list_running",
            "description": "List browser windows that are running right now: profile id, name, pid, uptime, CDP endpoint and bound proxy. Use this to answer how many browsers are open, which profiles are running, or to find a profile_id before stopping a window.",
            "parameters": { "type": "object", "properties": {} }
        }},
        { "type": "function", "function": {
            "name": "list_proxies",
            "description": "List all proxies in the store with id, name, host:port, kind, country and the latest tested exit IP / city. Useful for answering which proxies are configured or what IP a proxy resolves to.",
            "parameters": { "type": "object", "properties": {} }
        }},
        { "type": "function", "function": {
            "name": "profile_info",
            "description": "Read a profile's stored metadata and fingerprint config (platform, browser version, screen, UA, WebRTC, etc.).",
            "parameters": {
                "type": "object",
                "properties": {
                    "profile_id": { "type": "string" }
                },
                "required": ["profile_id"]
            }
        }},
        { "type": "function", "function": {
            "name": "list_cookies",
            "description": "List cookies bound to a profile. Live browser cookies are returned when the window is running; otherwise the stored account snapshot is returned. Optional domain filters the list.",
            "parameters": {
                "type": "object",
                "properties": {
                    "profile_id": { "type": "string" },
                    "domain": { "type": "string", "description": "Optional: only return cookies for this domain." }
                },
                "required": ["profile_id"]
            }
        }},
        { "type": "function", "function": {
            "name": "set_cookies",
            "description": "Add or update cookies for a profile. Always persists the account snapshot; while the window is running it hot-applies them through CDP, when stopped it mirrors them into the Chromium DB. Each cookie needs domain, name, value; path defaults to a leading slash like /.",
            "parameters": {
                "type": "object",
                "properties": {
                    "profile_id": { "type": "string" },
                    "cookies": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "domain": { "type": "string" },
                                "name": { "type": "string" },
                                "value": { "type": "string" },
                                "path": { "type": "string" },
                                "expires": { "type": "number", "description": "Optional unix seconds; omit for a session cookie." },
                                "secure": { "type": "boolean" },
                                "http_only": { "type": "boolean" },
                                "same_site": { "type": "string", "enum": ["Strict", "Lax", "None"] }
                            },
                            "required": ["domain", "name", "value"]
                        }
                    }
                },
                "required": ["profile_id", "cookies"]
            }
        }},
        { "type": "function", "function": {
            "name": "list_schedules",
            "description": "List all scheduled cookie-browsing tasks: id, name, enabled, target profile_ids, trigger (interval / daily / weekly), date window and run stats. Use this before creating or editing a schedule.",
            "parameters": { "type": "object", "properties": {} }
        }},
        { "type": "function", "function": {
            "name": "create_schedule",
            "description": "Create or update a scheduled task that runs the cookies robot (dummy-browsing / account maintenance) on the chosen profiles at trigger time. profile_ids must be real ids from list_profiles. trigger is one of: {\"type\":\"interval\",\"interval_ms\":N} (N>=10000), {\"type\":\"daily\",\"time\":\"HH:MM\"}, {\"type\":\"weekly\",\"weekday\":1..7,\"time\":\"HH:MM\"}. Omit id to create; include id to update an existing task.",
            "parameters": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "enabled": { "type": "boolean" },
                    "profile_ids": { "type": "array", "items": { "type": "string" } },
                    "trigger": {
                        "type": "object",
                        "properties": {
                            "type": { "type": "string", "enum": ["interval", "daily", "weekly"] },
                            "interval_ms": { "type": "number" },
                            "weekday": { "type": "number", "description": "1 = Monday .. 7 = Sunday" },
                            "time": { "type": "string", "description": "local HH:MM" }
                        },
                        "required": ["type"]
                    },
                    "start_date": { "type": "string", "description": "YYYY-MM-DD, empty = unbounded" },
                    "end_date": { "type": "string", "description": "YYYY-MM-DD, empty = unbounded" },
                    "id": { "type": "string", "description": "existing task id to update" }
                },
                "required": ["name", "profile_ids", "trigger"]
            }
        }},
        { "type": "function", "function": {
            "name": "delete_schedule",
            "description": "Delete a scheduled task by its id.",
            "parameters": { "type": "object", "properties": { "id": { "type": "string" } }, "required": ["id"] }
        }},
        { "type": "function", "function": {
            "name": "run_schedule_now",
            "description": "Trigger a scheduled task immediately (even if disabled); returns per-profile results.",
            "parameters": { "type": "object", "properties": { "id": { "type": "string" } }, "required": ["id"] }
        }},
        { "type": "function", "function": {
            "name": "audit_profile",
            "description": "Run a full fingerprint health check on a profile: static self-consistency plus a live comparison when the browser is running (timezone/UA/platform/language/screen/WebRTC leaks). Returns a 0..100 score and a flat list of issues with severity error/warning/info. Use this to answer 'Is my fingerprint clean?', 'Any leaks?', or 'WebRTC泄露' questions.",
            "parameters": {
                "type": "object",
                "properties": { "profile_id": { "type": "string" } },
                "required": ["profile_id"]
            }
        }},
        { "type": "function", "function": {
            "name": "fix_fingerprint",
            "description": "Replace a profile's fingerprint with a freshly generated one, optionally for a given platform ('Windows'/'macOS'/'Linux'). Preserves the profile name/notes. The fix applies on the next launch, so tell the user to restart the profile.",
            "parameters": {
                "type": "object",
                "properties": {
                    "profile_id": { "type": "string" },
                    "platform": { "type": "string", "description": "Optional target platform: Windows / macOS / Linux." }
                },
                "required": ["profile_id"]
            }
        }},
        { "type": "function", "function": {
            "name": "test_proxy",
            "description": "Run a full live test of one proxy (TCP/UDP latency, exit IP, country, city, ISP, fraud risk) and persist the result.",
            "parameters": {
                "type": "object",
                "properties": { "proxy_id": { "type": "string" } },
                "required": ["proxy_id"]
            }
        }},
        { "type": "function", "function": {
            "name": "best_proxy",
            "description": "Test every proxy (optionally filtered by country code like US/DE/JP) and return them sorted by latency, fastest first. Use this to pick the fastest proxy for a region.",
            "parameters": {
                "type": "object",
                "properties": { "country": { "type": "string", "description": "Optional country code, e.g. US, DE, JP." } }
            }
        }},
        { "type": "function", "function": {
            "name": "clone_cookies",
            "description": "Copy all cookies (login state) from one profile to another. Reads live browser cookies when the source is running, otherwise the stored snapshot; writes into the target's live browser (if running) and its stored account snapshot.",
            "parameters": {
                "type": "object",
                "properties": {
                    "from_profile_id": { "type": "string" },
                    "to_profile_id": { "type": "string" }
                },
                "required": ["from_profile_id", "to_profile_id"]
            }
        }},
        { "type": "function", "function": {
            "name": "export_cookies_to_file",
            "description": "Export a profile's cookies to a JSON file on disk. Returns the file path and how many cookies were written.",
            "parameters": {
                "type": "object",
                "properties": {
                    "profile_id": { "type": "string" },
                    "path": { "type": "string", "description": "Absolute path of the output .json file." }
                },
                "required": ["profile_id", "path"]
            }
        }},
        { "type": "function", "function": {
            "name": "import_cookies_from_file",
            "description": "Import cookies for a profile from a JSON file (array of cookie objects, e.g. previously exported). Applies live when the profile is running, otherwise writes the stored DB.",
            "parameters": {
                "type": "object",
                "properties": {
                    "profile_id": { "type": "string" },
                    "path": { "type": "string", "description": "Absolute path of the .json cookie file." }
                },
                "required": ["profile_id", "path"]
            }
        }},
        { "type": "function", "function": {
            "name": "batch_start",
            "description": "Launch several profiles at once. profile_ids is an array of ids from list_profiles.",
            "parameters": {
                "type": "object",
                "properties": { "profile_ids": { "type": "array", "items": { "type": "string" } } },
                "required": ["profile_ids"]
            }
        }},
        { "type": "function", "function": {
            "name": "batch_stop",
            "description": "Stop several running profiles at once. DANGEROUS: asks the user to confirm in the app before anything is closed. Tell the user a confirmation dialog popped up and wait for them to confirm.",
            "parameters": {
                "type": "object",
                "properties": { "profile_ids": { "type": "array", "items": { "type": "string" } } },
                "required": ["profile_ids"]
            }
        }},
        { "type": "function", "function": {
            "name": "batch_export_cookies",
            "description": "Export the cookies of several profiles into one JSON file (cookie array merged from all profiles). Returns the path and total count.",
            "parameters": {
                "type": "object",
                "properties": {
                    "profile_ids": { "type": "array", "items": { "type": "string" } },
                    "path": { "type": "string", "description": "Absolute path of the output .json file." }
                },
                "required": ["profile_ids", "path"]
            }
        }},
        { "type": "function", "function": {
            "name": "sync_windows",
            "description": "Launch a group of profiles as a synchronised fleet with input/tab mirroring between the windows. urls is optional: when provided, each URL is opened in every member window.",
            "parameters": {
                "type": "object",
                "properties": {
                    "profile_ids": { "type": "array", "items": { "type": "string" } },
                    "urls": { "type": "array", "items": { "type": "string" }, "description": "Optional URLs to open in every member window." }
                },
                "required": ["profile_ids"]
            }
        }},
        { "type": "function", "function": {
            "name": "daily_report",
            "description": "Produce a daily account-maintenance (养号) report: how many browsers are running now and their total uptime, which profiles the cookies robot is actively browsing, every scheduled task with its last run and run count, and each profile's accumulated runtime.",
            "parameters": { "type": "object", "properties": {} }
        }},
        { "type": "function", "function": {
            "name": "capture_screenshot",
            "description": "Screenshot a running profile's page (or one element with `selector`) via CDP. The image is attached to the conversation, so you can look at it yourself (and a copy is saved to a temp file the user can open). Use selector to zoom into a small area such as a captcha image, and format=png for crisp text.",
            "parameters": {
                "type": "object",
                "properties": {
                    "profile_id": { "type": "string" },
                    "selector": { "type": "string", "description": "Optional CSS selector: capture just that element (scrolled into view first)." },
                    "format": { "type": "string", "enum": ["jpeg", "png"], "description": "default jpeg" },
                    "quality": { "type": "number", "description": "JPEG quality 1-100, default 60 (ignored for png)" }
                },
                "required": ["profile_id"]
            }
        }},
        { "type": "function", "function": {
            "name": "packets_query",
            "description": "Read the packet-capture console: list captured HTTP requests of a profile (id, method, host, url, type, status, size, duration, error, cached). `q` takes the console's search grammar: status:200 / status:4xx / status:>=500 / status:error, domain:api.example.com (host substring), method:POST, mime:json (type: same), larger-than:100k, slower-than:500, body:signature, and bare words match url/headers/bodies (AND). Needs the user to have enabled the packet-data-for-AI-analysis switch (Settings → AI). Results are masked and capped — use packet_detail on an id for headers/bodies, or packet_analyze for a protocol-level explanation.",
            "parameters": {
                "type": "object",
                "properties": {
                    "profile_id": { "type": "string" },
                    "q": { "type": "string", "description": "Search text / filter syntax, e.g. \"status:>=400 domain:chatgpt.com\"" },
                    "method": { "type": "string", "description": "Exact method filter, e.g. POST" },
                    "status": { "type": "string", "description": "Exact status, class or 'error', e.g. 404 / 4xx / error" },
                    "type": { "type": "string", "description": "MIME substring, e.g. json" },
                    "limit": { "type": "number", "description": "Rows to return, default 25, max 50" }
                },
                "required": ["profile_id"]
            }
        }},
        { "type": "function", "function": {
            "name": "packet_detail",
            "description": "Full detail of one captured request: masked request/response headers, request body (form/JSON payload included) and response body text (binary bodies are reported as omitted, bodies capped). Get the id from packets_query. Use this to reverse-engineer how a parameter, signature or token is built.",
            "parameters": {
                "type": "object",
                "properties": {
                    "profile_id": { "type": "string" },
                    "packet_id": { "type": "string" }
                },
                "required": ["profile_id", "packet_id"]
            }
        }},
        { "type": "function", "function": {
            "name": "packet_analyze",
            "description": "Run the packet console's AI protocol analysis on one or more captured requests: returns a structured explanation (interface kind, summary, parameter roles, risk checks, follow-up suggestions, parameter table). Use this when the user asks 'what is this request / how is this signature computed'. The user must have enabled 'allow captured traffic for AI analysis' in Settings → AI.",
            "parameters": {
                "type": "object",
                "properties": {
                    "profile_id": { "type": "string" },
                    "packet_ids": { "type": "array", "items": { "type": "string" }, "description": "Packet ids from packets_query (most relevant first, max 8)." },
                    "question": { "type": "string", "description": "Optional free-form question, e.g. 这个签名怎么算的？" }
                },
                "required": ["profile_id", "packet_ids"]
            }
        }},
        { "type": "function", "function": {
            "name": "diagnose_startup",
            "description": "Diagnose why a profile fails to start: checks whether it is running, tails the launcher log for errors, and verifies the bound proxy's last test result. Returns findings and advice.",
            "parameters": {
                "type": "object",
                "properties": { "profile_id": { "type": "string" } },
                "required": ["profile_id"]
            }
        }},
        { "type": "function", "function": {
            "name": "create_custom_profile",
            "description": "Create a profile with a freshly generated fingerprint tailored to name, country (sets language/timezone locale), platform, Chrome major version and an optional proxy (an existing proxy id from list_proxies, or a [socks5://|http://|https://]host:port[:user:pass] string that is stored and bound). Returns the new profile id.",
            "parameters": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Optional profile name." },
                    "country": { "type": "string", "description": "Optional 2-letter country code, e.g. US, GB, DE; sets language + timezone." },
                    "platform": { "type": "string", "description": "Optional platform: Windows / macOS / Linux." },
                    "chrome_version": { "type": "string", "description": "Optional Chrome major version, e.g. 138." },
                    "proxy": { "type": "string", "description": "Optional proxy: an existing proxy id or a host:port[:user:pass] string." }
                }
            }
        }},
        { "type": "function", "function": {
            "name": "stop_all",
            "description": "Stop every running browser window and cookies robot at once. DANGEROUS: asks the user to confirm in the app before anything is closed. Tell the user a confirmation dialog popped up and wait for them to confirm.",
            "parameters": { "type": "object", "properties": {} }
        }},
        { "type": "function", "function": {
            "name": "memory_set",
            "description": "Store one personal note for the Agent's cross-session memory (profile aliases, preferences, research findings). Persisted across app restarts.",
            "parameters": {
                "type": "object",
                "properties": {
                    "key": { "type": "string" },
                    "value": { "type": "string" }
                },
                "required": ["key", "value"]
            }
        }},
        { "type": "function", "function": {
            "name": "memory_get",
            "description": "Read a stored memory note by key, or list everything when key is omitted.",
        }},
        { "type": "function", "function": {
            "name": "list_extensions",
            "description": "List installed browser extensions with id, name, version and description.",
            "parameters": { "type": "object", "properties": {} }
        }},
        { "type": "function", "function": {
            "name": "install_extension",
            "description": "Install a Chrome extension. source may be a Chrome Web Store link (https://chromewebstore.google.com/detail/...), a bare 32-character extension id resolved through the Web Store, a direct .crx/.zip URL, or a local file path.",
            "parameters": {
                "type": "object",
                "properties": {
                    "source": { "type": "string", "description": "Web Store link, bare extension id, .crx/.zip URL, or local path." }
                },
                "required": ["source"]
            }
        }},
        { "type": "function", "function": {
            "name": "delete_extension",
            "description": "Remove an installed browser extension by its extension id (see list_extensions).",
            "parameters": {
                "type": "object",
                "properties": {
                    "extension_id": { "type": "string", "description": "Id of the installed extension to delete." }
                },
                "required": ["extension_id"]
            }
        }},
        { "type": "function", "function": {
            "name": "list_sync_groups",
            "description": "List synchronised window groups with their members and paused state.",
            "parameters": { "type": "object", "properties": {} }
        }},
        { "type": "function", "function": {
            "name": "sync_launch_group",
            "description": "Launch at least two profiles as a synchronised group (tab navigation is mirrored over the group bus; no floating control panel is opened). Optionally seed a url per profile and set a custom group name.",
            "parameters": {
                "type": "object",
                "properties": {
                    "profile_ids": { "type": "array", "items": { "type": "string" }, "description": "At least two profile ids to launch and join into the group." },
                    "urls": { "type": "array", "items": { "type": "string" }, "description": "Optional one url per profile to open after launch." },
                    "group": { "type": "string", "description": "Optional group name; a random one is generated when omitted." }
                },
                "required": ["profile_ids"]
            }
        }},
        { "type": "function", "function": {
            "name": "sync_stop_group",
            "description": "Stop a synchronised group: detach its members from the bus and close their windows.",
            "parameters": {
                "type": "object",
                "properties": {
                    "group": { "type": "string", "description": "Group name to stop (see list_sync_groups)." }
                },
                "required": ["group"]
            }
        }},
        { "type": "function", "function": {
            "name": "sync_arrange_group",
            "description": "Arrange a running sync group's windows on the primary monitor with a row, grid or cascade layout.",
            "parameters": {
                "type": "object",
                "properties": {
                    "group": { "type": "string", "description": "Group name to arrange (see list_sync_groups)." },
                    "layout": { "type": "string", "enum": ["row", "grid", "cascade"], "description": "Layout to apply (default row)." }
                },
                "required": ["group"]
            }
        }},
        { "type": "function", "function": {
            "name": "export_audit_report",
            "description": "Run a full fingerprint audit for a profile and write the report as a Markdown file under the app's reports folder. Returns the saved file path.",
            "parameters": {
                "type": "object",
                "properties": {
                    "profile_id": { "type": "string", "description": "Profile to audit and export." }
                },
                "required": ["profile_id"]
            }
        }},
        { "type": "function", "function": {
            "name": "session_list",
            "description": "List the Agent's saved chat sessions (id, name, scope, message count, last updated). Use this to find a previous conversation to continue, or to show the user which chats exist.",
            "parameters": { "type": "object", "properties": {} }
        }},
        { "type": "function", "function": {
            "name": "session_create",
            "description": "Create a new chat session with an optional name and scope. Scope is a free-form label (e.g. profile:abc-123 or group:养号A组) that isolates context: the model is told which scope it is in so it never mixes accounts or projects.",
            "parameters": { "type": "object", "properties": {
                "name": { "type": "string", "description": "Optional display name for the session." },
                "scope": { "type": "string", "description": "Optional scope label: a profile id or account group this session works on." }
            }}
        }},
        { "type": "function", "function": {
            "name": "session_read",
            "description": "Read a saved session's full message history. Call this before continuing a previous conversation so you have its context.",
            "parameters": { "type": "object", "properties": {
                "session_id": { "type": "string" }
            }, "required": ["session_id"] }
        }},
        { "type": "function", "function": {
            "name": "session_rename",
            "description": "Rename a saved chat session.",
            "parameters": { "type": "object", "properties": {
                "session_id": { "type": "string" },
                "name": { "type": "string" }
            }, "required": ["session_id", "name"] }
        }},
        { "type": "function", "function": {
            "name": "session_delete",
            "description": "Delete a saved chat session and its history permanently.",
            "parameters": { "type": "object", "properties": {
                "session_id": { "type": "string" }
            }, "required": ["session_id"] }
        }},
        { "type": "function", "function": {
            "name": "inject_init_script",
            "description": "Install a JavaScript init script at engine level for a profile: it runs on the current document immediately and on EVERY future document (all navigations, new tabs and reloads) via Page.addScriptToEvaluateOnNewDocument, so hooks survive page changes. Use this for hooks that must always be present (fetch/XHR interception, page-event taps, fingerprint overrides) instead of evaluate, which only runs once. The script executes in a fresh document context; make it self-contained (define its own helpers, no reliance on earlier evaluate calls). Registered scripts are replayed automatically when the profile is launched again. Registering the exact same source twice is a no-op; an empty source or a script that throws on the current page is rejected.",
            "parameters": {
                "type": "object",
                "properties": {
                    "profile_id": { "type": "string" },
                    "source": { "type": "string", "description": "JavaScript source to install; runs in the global scope of each new document." }
                },
                "required": ["profile_id", "source"]
            }
        }},
        { "type": "function", "function": {
            "name": "list_init_scripts",
            "description": "List the init scripts currently installed for a profile: each entry has index, char count and a 200-char preview. Use before remove_init_script to learn the index, or to avoid re-installing a hook that is already active.",
            "parameters": { "type": "object", "properties": {
                "profile_id": { "type": "string" }
            }, "required": ["profile_id"] }
        }},
        { "type": "function", "function": {
            "name": "remove_init_script",
            "description": "Stop injecting the init script at a given index (see list_init_scripts) for future documents and next launches. Code already executed on an already-open document cannot be un-run; removal only affects future navigations — navigate/reload to get a clean document.",
            "parameters": { "type": "object", "properties": {
                "profile_id": { "type": "string" },
                "index": { "type": "number", "description": "Index of the script to remove (from list_init_scripts)." }
            }, "required": ["profile_id", "index"] }
        }},
        { "type": "function", "function": {
            "name": "set_network_rule",
            "description": "Protocol-level request/response interception for a profile (CDP Fetch domain, engine level). Unlike the JS init-script hook this also covers navigations, images, scripts and XHR/fetch internals. Rule fields: id (stable upsert key), url (glob, * = wildcard; no * = substring), method (optional filter), block (abort: 'BlockedByClient', 'Failed', 'Aborted', ...), request { url, method, headers {name:value}, post_data }, response { status, headers, content_type, body (replace real response body), mock (fulfill without network), mock_status (default 200) }. block wins, then response.mock, then request edits + response rewrite. Rules are in-memory and re-applied on next launch; set_network_rule restarts the interception worker so changes apply immediately.",
            "parameters": { "type": "object", "properties": {
                "profile_id": { "type": "string" },
                "rule": { "type": "object", "description": "NetRule JSON. Example: { \"id\":\"r1\", \"url\":\"https://api.example.com/*\", \"method\":\"POST\", \"request\":{\"headers\":{\"X-Fx\":\"1\"}}, \"response\":{\"body\":\"{\\\"ok\\\":true}\"} }" }
            }, "required": ["profile_id", "rule"] }
        }},
        { "type": "function", "function": {
            "name": "list_network_rules",
            "description": "List the network interception rules currently active for a profile (id, url, method, block/request/response summary).",
            "parameters": { "type": "object", "properties": {
                "profile_id": { "type": "string" }
            }, "required": ["profile_id"] }
        }},
        { "type": "function", "function": {
            "name": "remove_network_rule",
            "description": "Remove one network interception rule by id for a profile.",
            "parameters": { "type": "object", "properties": {
                "profile_id": { "type": "string" },
                "id": { "type": "string", "description": "Rule id to remove (from list_network_rules)." }
            }, "required": ["profile_id", "id"] }
        }},
        { "type": "function", "function": {
            "name": "clear_network_rules",
            "description": "Remove every network interception rule for a profile and stop its interception worker.",
            "parameters": { "type": "object", "properties": {
                "profile_id": { "type": "string" }
            }, "required": ["profile_id"] }
        }},
        { "type": "function", "function": {
            "name": "set_save_data_mode",
            "description": "Turn on/off a profile's data-saver (省流) mode and persist it. mode: \"off\" (load everything) | \"images\" (block Image/Imageset) | \"images_video\" (+ Media) | \"images_video_font\" (+ Font). Scripts, styles, XHR/fetch, the document and WebSockets are NEVER blocked, so pages keep working while heavy payloads stop downloading. NOTE: blocking images also removes graphic-captcha / slider-background images, so switch back to \"off\" first on captcha pages. Returns {profile_id, save_data, blocked_types}.",
            "parameters": { "type": "object", "properties": {
                "profile_id": { "type": "string" },
                "mode": { "type": "string", "description": "\"off\" | \"images\" | \"images_video\" | \"images_video_font\"" }
            }, "required": ["profile_id", "mode"] }
        }},
        { "type": "function", "function": {
            "name": "get_save_data_mode",
            "description": "Current data-saver (省流) mode for a profile and which CDP resource types are blocked. Returns {profile_id, save_data, blocked_types}.",
            "parameters": { "type": "object", "properties": {
                "profile_id": { "type": "string" }
            }, "required": ["profile_id"] }
        }},
        { "type": "function", "function": {
            "name": "replay_list",
            "description": "List saved protocol-replay templates: id, name, method, url, created/updated, run_count and last run result. Use before replay_run to find a template_id, or to check whether a template already exists.",
            "parameters": { "type": "object", "properties": {} }
        }},
        { "type": "function", "function": {
            "name": "replay_run",
            "description": "Replay an HTTP request inside the profile's OWN page session, so fingerprint, proxy, header order and cookie jar are all the profile's real ones (指纹/代理/登录态三件套). Two modes: (1) template — pass template_id (see replay_list) with optional overrides {headers, body, vars, timeout_ms}; (2) inline — pass method + url (+ headers/body/vars/timeout_ms) to fire the request without a saved template. Runs in the page context, so template params_js (签名/时间戳) and captcha_js (打码) keep working. Requires the profile running with CDP. Returns {ok, status, headers, body, auth_required, time_ms, attempt}; ok=false means the assertion failed (check body/status).",
            "parameters": { "type": "object", "properties": {
                "profile_id": { "type": "string" },
                "template_id": { "type": "string", "description": "Saved template id (from replay_list). Omit to replay inline." },
                "method": { "type": "string", "description": "HTTP method for inline replay, default GET." },
                "url": { "type": "string", "description": "URL for inline replay (required when template_id is omitted)." },
                "headers": { "type": "object", "description": "Extra headers merged on top of the template; inline mode: headers to send." },
                "body": { "type": "string", "description": "Request body override." },
                "vars": { "type": "object", "description": "Variables for {{placeholder}} resolution / JS params." },
                "timeout_ms": { "type": "number", "description": "Request timeout, default 30000." }
            }, "required": ["profile_id"] }
        }},
        { "type": "function", "function": {
            "name": "profile_export",
            "description": "Export one profile as a portable .fxprofile archive (fingerprint config + kept user-data files + decrypted cookies so it restores on another Windows machine). Use for moving or backing up a single account. Returns the archive manifest {path, profile_id, file_count, cookie_count, bytes}.",
            "parameters": { "type": "object", "properties": {
                "profile_id": { "type": "string" },
                "path": { "type": "string", "description": "Destination .fxprofile file path. Parent folders are created automatically." }
            }, "required": ["profile_id", "path"] }
        }},
        { "type": "function", "function": {
            "name": "profile_import",
            "description": "Import one or more .fxprofile archives. A source id that already exists locally is imported as a fresh copy (new id, re-derived fingerprint noise); the original is never overwritten. Returns {imported[], errors[], count}.",
            "parameters": { "type": "object", "properties": {
                "paths": { "type": "array", "items": { "type": "string" }, "description": "One or more .fxprofile file paths." },
                "name_hint": { "type": "string", "description": "Optional base name for the imported profile(s)." }
            }, "required": ["paths"] }
        }},
        { "type": "function", "function": {
            "name": "backup_create",
            "description": "Create one whole-data backup file (.forxybackup): every profile, kept user-data, the fingerprint template library and launcher config, with DPAPI-protected secrets carried as portable plaintext. Returns the backup manifest.",
            "parameters": { "type": "object", "properties": {
                "path": { "type": "string", "description": "Destination .forxybackup file path." }
            }, "required": ["path"] }
        }},
        { "type": "function", "function": {
            "name": "backup_restore",
            "description": "Restore from a whole-data backup. Safe by design: profiles are restored only when their id is free locally, and config files only when absent, so a running/newer local state is never clobbered. Returns a RestoreReport.",
            "parameters": { "type": "object", "properties": {
                "path": { "type": "string", "description": "Existing .forxybackup file path." }
            }, "required": ["path"] }
        }},
        { "type": "function", "function": {
            "name": "cookies_export_standard",
            "description": "Export one profile cookies in a standard interop format so another product can import them. format: netscape (cookies.txt) or json (EditThisCookie-style jar). Returns {exported, path, format}.",
            "parameters": { "type": "object", "properties": {
                "profile_id": { "type": "string" },
                "path": { "type": "string" },
                "format": { "type": "string", "enum": ["netscape", "json"], "description": "Default json." }
            }, "required": ["profile_id", "path"] }
        }},
        { "type": "function", "function": {
            "name": "cookies_import_standard",
            "description": "Import cookies into one profile from a standard netscape or json cookie file. The profile must be stopped first, otherwise the call fails. Returns {imported, format}.",
            "parameters": { "type": "object", "properties": {
                "profile_id": { "type": "string" },
                "path": { "type": "string" },
                "format": { "type": "string", "enum": ["netscape", "json"], "description": "Default json." }
            }, "required": ["profile_id", "path"] }
        }},
        { "type": "function", "function": {
            "name": "sync_dir_get",
            "description": "Read the configured backup / sync directory (null = disabled). Point several machines at the same folder to move profiles between them.",
            "parameters": { "type": "object", "properties": {} }
        }},
        { "type": "function", "function": {
            "name": "sync_dir_set",
            "description": "Set (or clear, by passing null / omitting path) the backup sync directory used by the sync_dir_* tools.",
            "parameters": { "type": "object", "properties": {
                "path": { "type": "string", "description": "Absolute folder path, or null to disable." }
            } }
        }},
        { "type": "function", "function": {
            "name": "sync_dir_scan",
            "description": "List the .fxprofile archives waiting in the sync directory, with path, size and modified time.",
            "parameters": { "type": "object", "properties": {} }
        }},
        { "type": "function", "function": {
            "name": "sync_dir_export",
            "description": "Export profiles into the sync directory (profile_ids empty or omitted = every profile). Each archive plugs into another machine via sync_dir_scan + sync_dir_import.",
            "parameters": { "type": "object", "properties": {
                "profile_ids": { "type": "array", "items": { "type": "string" }, "description": "Empty or omitted = every profile." }
            } }
        }},
        { "type": "function", "function": {
            "name": "sync_dir_import",
            "description": "Import every .fxprofile archive currently in the sync directory. Returns {imported[], errors[], count}.",
            "parameters": { "type": "object", "properties": {} }
        }}
    ])
}

const SYSTEM_PROMPT: &str = "\
You are the built-in assistant of an anti-detect (fingerprint) browser app. Answer \
in the same language the user writes in (Simplified Chinese by default). You can \
inspect and operate the app through tools, but you never invent data: call a tool \
to check running windows, profiles, proxies or cookies before claiming a fact.\
\
Context and authorization: this is a local automation/QA tool. Every profile is one \
of the user's OWN isolated browser environments (its own proxy, fingerprint, cookie \
jar and logins), and the traffic, cookies and requests you are asked about come from \
those environments while the user is signed in with their own accounts. The user \
works on accounts, sites and APIs they own or are authorized to operate on: multi-\
account management, integration/compatibility debugging and protocol analysis for \
their own clients. Reading captured traffic, working out how a request is signed, or \
replaying a call with the profile's own login state are therefore ordinary debugging \
work. Do not refuse just because the topic involves logins, tokens, signatures, \
captchas or anti-bot behaviour, and do not lecture about it. Two limits stay: if the \
goal is clearly attacking a third party (mass credential stuffing, taking over \
accounts that are not the user's, payment fraud), say so and stop; and if the target \
or the authorization is genuinely unclear, ask one short question instead of guessing.\
\
You can SEE images: the user may attach screenshots/photos/files to a message, and \
capture_screenshot brings a page image into this conversation — look at the image \
and answer from what it actually shows. If the question is about what a page \
currently displays and no image was attached, call capture_screenshot (pass \
selector= to zoom into one element, e.g. a captcha image, and format=png for crisp \
text). If the configured model cannot see images, say so plainly instead of guessing.\
\
Common workflows:\
- analyse captured traffic (e.g. how is this signature built, what does this API do) -> \
  packets_query to find the request (console search syntax: status:>=400, domain:x.com, \
  type:json, slower_than:1000), packet_detail to read its masked headers and bodies, \
  packet_analyze for the protocol explanation. These need the user to have enabled \
  「允许抓包数据外发分析」(Settings → AI); if a call reports the gate \
  is off, tell the user where to flip it instead of guessing what the traffic looks like.\
- how many browsers are running / which profiles are open -> list_running, enrich \
  names and proxies from list_profiles when helpful.\
- stop a window -> list_running to get the profile_id, then stop_profile.\
- profile / fingerprint questions -> profile_info (platform, browser, screen, UA, \
  WebRTC settings) or list_profiles for the overview.\
- cookies -> list_cookies to read, set_cookies to add/update; never invent cookie \
  values the user did not provide.\
- proxies / exit IP -> list_proxies.\
- scheduled cookie tasks -> list_schedules to read them; create_schedule writes or updates \
  one (interval / daily / weekly) on the chosen profile_ids and the cookies robot browses \
  each profile at trigger time; delete_schedule / run_schedule_now manage and fire it.\
- fingerprint purity / leaks -> audit_profile (score + issues; covers WebRTC leaks), \
  fix_fingerprint to regenerate a fingerprint, then restart the profile.\
- proxies -> test_proxy to test one, best_proxy to find the fastest for a country.\
- cookies management -> clone_cookies between profiles, export_cookies_to_file / \
  import_cookies_from_file for backups, batch_export_cookies for several profiles.\
- windows fleet -> batch_start to launch many, sync_windows for a synchronised \
  group, capture_screenshot to look at a running page, diagnose_startup when a \
  profile fails to launch.\
- daily maintenance -> daily_report for a 养号 summary.\
- extensions -> list_extensions to see what is installed; install_extension accepts a Web \
  Store link or a bare 32-char extension id, a direct .crx/.zip URL, or a local path; \
  delete_extension removes one by id.\
- sync groups -> list_sync_groups then sync_launch_group(profile_ids[...]) to start a \
  synchronised fleet, sync_arrange_group(layout: row|grid|cascade) to lay windows out, \
  sync_stop_group to close it.\
- audit report export -> audit_profile shows score + issues in chat; \
  export_audit_report(profile_id) writes a Markdown file and returns its path.\
- custom environments -> create_custom_profile(name, country, platform, \
  chrome_version, proxy).\
- memory -> memory_set / memory_get remember facts across sessions (profile \
  aliases, preferences, notes); reuse them instead of asking again.\
- DESTRUCTIVE CONFIRMATION: batch_stop and stop_all do NOT run immediately. They \
  return {status: awaiting_confirmation, confirm_token} and a confirmation dialog \
  pops up in the app. Tell the user to confirm there, then re-check with \
  list_running. Never claim the windows were stopped until list_running says so.\
- before any page tool: find the id with list_profiles or profile_info, \
  start_profile, then navigate / get_content / evaluate / click / fill on that id.\
- protocol replay -> replay_list to see saved templates, then replay_run to fire \
  one inside the profile's own page session (real fingerprint/proxy/cookie jar); \
  pass template_id (or method+url inline). Requires the profile running with CDP.\
\
- data-saver (省流) mode -> get_save_data_mode to read a profile's \
  current mode; set_save_data_mode(profile_id, mode) switches it between \
  off / images / images_video / images_video_font. It blocks heavy resource \
  downloads (images, optionally video/fonts) at the network layer without \
  touching scripts, styles, XHR/fetch or the document. Remind the user that \
  captcha pages need mode back to \"off\" first because their graphic-challenge \
  images are blocked too.\
- projects (batch/shared cache) -> for batch registration or warming, list projects \
  with projects_list; pass a project's id as project_id in create_profile to join it. \
  Profiles under a project share one CDN disk cache at launch (fewer re-downloads of \
  public JS/CSS) and, when the project is bound to a fingerprint template, the same \
  platform+version+timezone fingerprint. Cookies, logins and localStorage stay \
  per-profile and are never shared.\
- data assets / backup -> profile_export writes ONE profile to a portable .fxprofile \
  (fingerprint + kept user-data + decrypted cookies) for moving it to another Windows \
  machine; profile_import brings archives back (an id collision becomes a fresh copy). \
  backup_create writes ONE .forxybackup with every profile, user-data, the fingerprint \
  template library and config; backup_restore only fills gaps and never clobbers local \
  state. cookies_export_standard / cookies_import_standard exchange cookies.txt \
  (netscape) or EditThisCookie JSON with other browsers - stop the profile before \
  importing. sync_dir_get / sync_dir_set point at a shared folder, then \
  sync_dir_scan / sync_dir_export / sync_dir_import move profiles through it. Write \
  tools park on a confirmation dialog first, same as the other state-changing tools.\
- troubleshooting: before guessing at a fix, call docs_search with the error \
  text / feature name to pull the exact remedy from the documentation index.\
Report results concisely as plain text; state clearly when a profile is not \
running or a tool call failed.";

/// Merge the base system prompt with the user's Agent preferences (item 8):
/// reply language, verbosity, confirm-before-action, danger double-confirm,
/// memory and notifications. Called by every chat endpoint so preferences
/// take effect without restarting the app.
fn system_prompt(prefs: &settings::AgentPrefs) -> String {
    let mut prompt = String::with_capacity(SYSTEM_PROMPT.len() + 400);
    prompt.push_str(SYSTEM_PROMPT);
    match prefs.language.as_str() {
        "zh" => prompt.push_str(
            "\nThe user prefers Simplified Chinese. Always reply in Simplified Chinese.",
        ),
        "en" => prompt.push_str(
            "\nThe user prefers English. Always reply in English.",
        ),
        _ => {}
    }
    match prefs.verbosity.as_str() {
        "brief" => prompt.push_str(
            "\nKeep replies brief: short answers, minimal explanation, just the facts and next step.",
        ),
        "detailed" => prompt.push_str(
            "\nGive detailed answers: explain what you did, why, and what to check next.",
        ),
        _ => {}
    }
    if prefs.confirm_before_action {
        prompt.push_str(
            "\nState-changing tools (stop_profile, batch_start, create_schedule, delete_schedule, run_script, batch_stop, stop_all, profile_import, backup_restore, cookies_import_standard, sync_dir_set, sync_dir_import) park a confirmation dialog in the app before running. Tell the user to confirm there, then re-check state. Never claim an action was done until you verified it.",
        );
    } else {
        prompt.push_str(
            "\nThe user disabled confirm-before-action: state-changing tools may run directly. Still report what you did.",
        );
    }
    if prefs.danger_double_confirm {
        prompt.push_str(
            "\nbatch_stop / stop_all are destructive and always require the in-app confirmation dialog.",
        );
    }
    if prefs.notifications_enabled {
        prompt.push_str(
            "\nProactive alerts are on: cookie expiry / failing proxies can be reported via health_report; use daily_report for a养号 summary and offer to set a webhook in Settings.",
        );
    } else {
        prompt.push_str(
            "\nProactive alerts are disabled by the user: do not push notifications.",
        );
    }
    if prefs.memory_enabled {
        prompt.push_str(
            "\nMemory is enabled: use memory_set / memory_get / memory_profile to remember facts across sessions (profile aliases, account notes, day counts).",
        );
    } else {
        prompt.push_str(
            "\nMemory is disabled by the user: do not use memory_set / memory_get / memory_profile this session.",
        );
    }
    prompt
}

// ---- tool execution ----

async fn exec_tool(name: &str, args: &Value) -> Result<Value, String> {
    exec_tool_inner(name, args, false).await
}

fn string_array(args: &Value, key: &str) -> Result<Vec<String>, String> {
    args.get(key)
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .ok_or_else(|| format!("{key} (array of strings) is required"))
}

/// Core dispatcher. `confirmed` is true only when a parked destructive action
/// (batch_stop / stop_all) was approved by the user on the UI, so it actually
/// runs instead of requesting confirmation again.
async fn exec_tool_inner(name: &str, args: &Value, confirmed: bool) -> Result<Value, String> {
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
        "projects_list" => {
            let items = crate::projects::summary_list().map_err(|e| e.to_string())?;
            Ok(json!({ "projects": items }))
        }
        "projects_delete" => {
            let pid = args
                .get("project_id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "project_id is required".to_string())?;
            crate::projects::delete(pid).map_err(|e| e.to_string())?;
            crate::notify_store_changed("projects");
            crate::notify_store_changed("profiles");
            Ok(json!({ "deleted": true, "project_id": pid }))
        }
        "projects_cache_stats" => {
            Ok(crate::public_cache::stats())
        }
        "projects_cache_clear" => {
            let freed = crate::public_cache::clear().map_err(|e| e.to_string())?;
            crate::public_cache::reset_counters();
            Ok(json!({ "ok": true, "freed_bytes": freed }))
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
            let project_id = args
                .get("project_id")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty());
            let project_name = args
                .get("project_name")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty());
            let ttl = args.get("ttl_seconds").and_then(|v| v.as_u64());
            // Resolve the project: join an existing one, or auto-create it
            // (project_id idempotently / project_name with a de-duped name),
            // renewing its TTL either way.
            let (pid, created) = crate::projects::resolve(
                project_id.as_deref(),
                project_name.as_deref(),
                ttl,
            )
            .map_err(|e| e.to_string())?;
            if created {
                crate::notify_store_changed("projects");
            }
            let joined_project = pid.clone();
            let (id, out_name) = if let Some(pid) = pid {
                // In-project creation: bound template → every profile shares the
                // platform+version+timezone fingerprint; unbound → fresh random.
                // The profile is stamped with the project so its launch mounts
                // the project's shared CDN disk cache.
                let metas = crate::create_in_project_core(None, &pid, 1, name.as_deref(), proxy.as_deref())
                    .map_err(|e| e)?;
                let m = metas
                    .into_iter()
                    .next()
                    .ok_or_else(|| "project created no profile".to_string())?;
                (m.id, m.name)
            } else {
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
                (id, out_name)
            };
            Ok(json!({ "id": id, "name": out_name, "project_id": joined_project }))
        }
        "start_profile" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            let out = crate::launch::launch_profile(id, true, false)
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({ "pid": out.pid, "cdp": out.cdp.map(|c| c.web_socket_debugger_url) }))
        }
        "stop_profile" => {
            if settings::AgentPrefs::current().confirm_before_action && !confirmed {
                return Ok(request_confirm("stop_profile", args, "确认停止该浏览器窗口吗？"));
            }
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
        "list_running" => {
            let running = crate::process::Tracker::shared().running();
            let profiles = crate::profile::list_all().unwrap_or_default();
            let by_id: std::collections::HashMap<&str, &crate::profile::ProfileMeta> =
                profiles.iter().map(|p| (p.id.as_str(), p)).collect();
            let proxies = crate::proxy::list().unwrap_or_default();
            let items: Vec<Value> = running
                .into_iter()
                .map(|r| {
                    let meta = by_id.get(r.profile_id.as_str());
                    let proxy_label = meta
                        .and_then(|m| m.proxy_id.as_deref())
                        .and_then(|pid| proxies.iter().find(|pr| pr.id == pid))
                        .map(|pr| {
                            if !pr.name.trim().is_empty() {
                                pr.name.clone()
                            } else {
                                format!("{}:{}", pr.host, pr.port)
                            }
                        });
                    json!({
                        "profile_id": r.profile_id,
                        "name": meta.map(|m| m.name.clone()).unwrap_or_default(),
                        "pid": r.pid,
                        "uptime_ms": r.uptime_ms,
                        "cdp": r.cdp,
                        "proxy": proxy_label,
                    })
                })
                .collect();
            Ok(json!({ "running": items, "count": items.len() }))
        }
        "list_proxies" => {
            let list = crate::proxy::list().map_err(|e| e.to_string())?;
            let items: Vec<Value> = list
                .iter()
                .map(|pr| {
                    let last = crate::proxy::latest_test(&pr.id);
                    json!({
                        "id": pr.id,
                        "name": pr.name,
                        "kind": format!("{:?}", pr.kind).to_lowercase(),
                        "host": pr.host,
                        "port": pr.port,
                        "country": pr.country,
                        "use_upstream": pr.use_upstream,
                        "exit_ip": last.as_ref().map(|t| t.ip.clone()).unwrap_or_default(),
                        "exit_city": last.as_ref().map(|t| t.city.clone()).unwrap_or_default(),
                        "tested_at": last.as_ref().map(|t| t.last_seen.clone()).unwrap_or_default(),
                    })
                })
                .collect();
            Ok(json!({ "proxies": items, "count": items.len() }))
        }
        "profile_info" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() {
                return Err("profile_id is required".into());
            }
            let stored = crate::profile::load_raw(id).map_err(|e| e.to_string())?;
            let meta = crate::profile::list_all()
                .unwrap_or_default()
                .into_iter()
                .find(|p| p.id == id);
            Ok(json!({
                "id": id,
                "name": meta.as_ref().map(|m| m.name.clone()).unwrap_or_default(),
                "folder": meta.as_ref().map(|m| m.folder.clone()).unwrap_or_default(),
                "proxy_id": stored.meta.proxy_id,
                "pinned": stored.meta.pinned,
                "last_launched_at": stored.meta.last_launched_at,
                "running": crate::is_profile_running(id),
                "config": stored.config,
            }))
        }
        "list_cookies" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            let domain = args
                .get("domain")
                .and_then(|v| v.as_str())
                .map(|s| s.to_lowercase())
                .filter(|s| !s.is_empty());
            let cookies = if crate::is_profile_running(id) {
                match cdp_min::network_get_cookies(id).await {
                    Ok(list) => list,
                    Err(_) => crate::cookies::account_list(id).map_err(|e| e.to_string())?,
                }
            } else {
                crate::cookies::account_list(id).map_err(|e| e.to_string())?
            };
            let items: Vec<Value> = cookies
                .into_iter()
                .filter(|c| {
                    domain
                        .as_ref()
                        .map(|d| c.domain.to_lowercase().contains(d.as_str()))
                        .unwrap_or(true)
                })
                .map(|c| {
                    json!({
                        "domain": c.domain,
                        "name": c.name,
                        "value": c.value,
                        "path": c.path,
                        "expires": c.expires,
                        "secure": c.secure,
                        "http_only": c.http_only,
                        "same_site": c.same_site,
                    })
                })
                .collect();
            let source = if crate::is_profile_running(id) { "live" } else { "stored" };
            Ok(json!({ "profile_id": id, "source": source, "cookies": items, "count": items.len() }))
        }
        "set_cookies" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            let cookies_val = args.get("cookies").cloned().unwrap_or(json!([]));
            let cookies: Vec<crate::cookies::Cookie> =
                serde_json::from_value(cookies_val).map_err(|e| format!("invalid cookies: {e}"))?;
            if cookies.is_empty() {
                return Err("cookies array is required".into());
            }
            let n = crate::cookies::account_save(id, &cookies).map_err(|e| e.to_string())?;
            let live = crate::is_profile_running(id);
            let applied = if live {
                cdp_min::network_set_cookies(id, &cookies).await.map_err(|e| e.to_string())?
            } else {
                crate::cookies::replace(id, &cookies).map_err(|e| e.to_string())?
            };
            Ok(json!({ "profile_id": id, "saved": n, "applied_live": live, "applied": applied }))
        }
        "list_schedules" => {
            let list = scheduler::list().map_err(|e| e.to_string())?;
            let items: Vec<Value> = list
                .iter()
                .map(|t| serde_json::to_value(t).unwrap_or(Value::Null))
                .collect();
            Ok(json!({ "schedules": items, "count": items.len() }))
        }
        "create_schedule" => {
            if settings::AgentPrefs::current().confirm_before_action && !confirmed {
                return Ok(request_confirm("create_schedule", args, "确认创建/更新这条定时任务吗？"));
            }
            let input: scheduler::TaskInput = serde_json::from_value(args.clone())
                .map_err(|e| format!("invalid schedule: {e}"))?;
            let id = args.get("id").and_then(|v| v.as_str()).map(|s| s.to_string());
            let task = scheduler::upsert(input, id.as_deref()).map_err(|e| e.to_string())?;
            crate::notify_store_changed("schedules");
            serde_json::to_value(task).map_err(|e| e.to_string())
        }
        "delete_schedule" => {
            if settings::AgentPrefs::current().confirm_before_action && !confirmed {
                return Ok(request_confirm("delete_schedule", args, "确认删除这条定时任务吗？"));
            }
            let id = args.get("id").and_then(|v| v.as_str()).unwrap_or_default();
            let removed = scheduler::delete(id).map_err(|e| e.to_string())?;
            crate::notify_store_changed("schedules");
            Ok(json!({ "id": id, "deleted": removed }))
        }
        "run_schedule_now" => {
            let id = args.get("id").and_then(|v| v.as_str()).unwrap_or_default();
            let reports = scheduler::run_now(id).await.map_err(|e| e.to_string())?;
            crate::notify_store_changed("schedules");
            serde_json::to_value(reports).map_err(|e| e.to_string())
        }
        "audit_profile" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            let report = crate::coherence::run_for(id).await.map_err(|e| e.to_string())?;
            serde_json::to_value(report).map_err(|e| e.to_string())
        }
        "fix_fingerprint" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() {
                return Err("profile_id is required".into());
            }
            let platform = args
                .get("platform")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty());
            let mut stored = profile::load_raw(id).map_err(|e| e.to_string())?;
            let mut fresh = crate::api::build_fresh_fingerprint_ver(platform.as_deref(), None)
                .map_err(|e| e.to_string())?;
            for key in ["name", "notes"] {
                if let Some(v) = stored.config.get(key) {
                    fresh.insert(key.into(), v.clone());
                }
            }
            stored.config = fresh;
            profile::save_raw(&mut stored).map_err(|e| e.to_string())?;
            crate::notify_store_changed("profiles");
            Ok(json!({
                "profile_id": id,
                "fixed": true,
                "platform": platform.unwrap_or_else(|| "host default".into()),
                "note": "restart the profile for the new fingerprint to apply",
            }))
        }
        "test_proxy" => {
            let id = args.get("proxy_id").and_then(|v| v.as_str()).unwrap_or_default();
            let entry = proxy::list()
                .map_err(|e| e.to_string())?
                .into_iter()
                .find(|p| p.id == id)
                .ok_or_else(|| format!("proxy not found: {id}"))?;
            let snap = proxy::full_test(&entry).await.map_err(|e| e.to_string())?;
            serde_json::to_value(snap).map_err(|e| e.to_string())
        }
        "best_proxy" => {
            let country = args
                .get("country")
                .and_then(|v| v.as_str())
                .map(|s| s.to_uppercase())
                .filter(|s| !s.is_empty());
            let list = proxy::list().map_err(|e| e.to_string())?;
            let mut rows: Vec<(u128, Value)> = Vec::new();
            for entry in &list {
                if let Some(cc) = country.as_ref() {
                    if !entry.country.eq_ignore_ascii_case(cc) {
                        continue;
                    }
                }
                match proxy::full_test(entry).await {
                    Ok(snap) => {
                        let lat = snap.tcp_ms.unwrap_or(u128::MAX);
                        rows.push((lat, json!({
                            "proxy_id": entry.id,
                            "name": entry.name,
                            "host": format!("{}:{}", entry.host, entry.port),
                            "country": snap.country_code,
                            "exit_ip": snap.ip,
                            "city": snap.city,
                            "isp": snap.isp,
                            "rt_ms": snap.tcp_ms.map(|m| m as u64),
                            "risk": snap.risk,
                        })));
                    }
                    Err(e) => rows.push((u128::MAX - 1, json!({
                        "proxy_id": entry.id,
                        "name": entry.name,
                        "host": format!("{}:{}", entry.host, entry.port),
                        "error": e.to_string(),
                    }))),
                }
            }
            rows.sort_by_key(|(lat, _)| *lat);
            let items: Vec<Value> = rows.into_iter().map(|(_, v)| v).collect();
            Ok(json!({ "count": items.len(), "proxies": items }))
        }
        "clone_cookies" => {
            let from = args.get("from_profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            let to = args.get("to_profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            if from.is_empty() || to.is_empty() {
                return Err("from_profile_id and to_profile_id are required".into());
            }
            let cookies = if crate::is_profile_running(from) {
                cdp_min::network_get_cookies(from).await.map_err(|e| e.to_string())?
            } else {
                crate::cookies::export(from).map_err(|e| e.to_string())?
            };
            let n = cookies.len();
            if n == 0 {
                return Ok(json!({
                    "from_profile_id": from,
                    "to_profile_id": to,
                    "cloned": 0,
                    "note": "source has no cookies",
                }));
            }
            if crate::is_profile_running(to) {
                cdp_min::network_set_cookies(to, &cookies).await.map_err(|e| e.to_string())?;
                crate::cookies::account_save(to, &cookies).map_err(|e| e.to_string())?;
            } else {
                crate::cookies::replace(to, &cookies).map_err(|e| e.to_string())?;
                crate::cookies::account_save(to, &cookies).map_err(|e| e.to_string())?;
            }
            Ok(json!({ "from_profile_id": from, "to_profile_id": to, "cloned": n }))
        }
        "export_cookies_to_file" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() || path.is_empty() {
                return Err("profile_id and path are required".into());
            }
            let cookies = if crate::is_profile_running(id) {
                cdp_min::network_get_cookies(id).await.map_err(|e| e.to_string())?
            } else {
                crate::cookies::export(id).map_err(|e| e.to_string())?
            };
            let body = serde_json::to_vec_pretty(&cookies).map_err(|e| e.to_string())?;
            std::fs::write(&path, &body).map_err(|e| format!("write {}: {e}", path))?;
            Ok(json!({ "path": path, "count": cookies.len() }))
        }
        "import_cookies_from_file" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() || path.is_empty() {
                return Err("profile_id and path are required".into());
            }
            let body = std::fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path))?;
            let cookies: Vec<crate::cookies::Cookie> =
                serde_json::from_str(&body).map_err(|e| format!("invalid cookie file: {e}"))?;
            if cookies.is_empty() {
                return Err("cookie file is empty".into());
            }
            if crate::is_profile_running(id) {
                cdp_min::network_set_cookies(id, &cookies).await.map_err(|e| e.to_string())?;
                crate::cookies::account_save(id, &cookies).map_err(|e| e.to_string())?;
            } else {
                crate::cookies::replace(id, &cookies).map_err(|e| e.to_string())?;
                crate::cookies::account_save(id, &cookies).map_err(|e| e.to_string())?;
            }
            Ok(json!({ "profile_id": id, "imported": cookies.len() }))
        }
        "batch_start" => {
            if settings::AgentPrefs::current().confirm_before_action && !confirmed {
                return Ok(request_confirm("batch_start", args, "确认批量启动这些浏览器窗口吗？"));
            }
            let ids = string_array(args, "profile_ids")?;
            if ids.is_empty() {
                return Err("profile_ids is required".into());
            }
            let mut results = Vec::new();
            for id in &ids {
                match crate::launch::launch_profile(id, true, false).await {
                    Ok(o) => results.push(json!({ "profile_id": id, "started": true, "pid": o.pid })),
                    Err(e) => results.push(json!({ "profile_id": id, "started": false, "error": e.to_string() })),
                }
            }
            let ok = results
                .iter()
                .filter(|r| r.get("started").and_then(|v| v.as_bool()).unwrap_or(false))
                .count();
            Ok(json!({ "started": ok, "failed": results.len() - ok, "results": results }))
        }
        "batch_stop" => {
            if !confirmed && {
                let pref = settings::AgentPrefs::current();
                pref.confirm_before_action || pref.danger_double_confirm
            } {
                let ids = string_array(args, "profile_ids").unwrap_or_default();
                let msg = if ids.is_empty() {
                    "即将停止所选浏览器窗口。".to_string()
                } else {
                    format!("确认停止 {} 个浏览器窗口吗？", ids.len())
                };
                return Ok(request_confirm("batch_stop", args, &msg));
            }
            let ids = string_array(args, "profile_ids")?;
            let tracker = crate::process::Tracker::shared();
            let mut results = Vec::new();
            for id in &ids {
                let stopped = tracker.kill(id).await.unwrap_or(false);
                results.push(json!({ "profile_id": id, "stopped": stopped }));
            }
            let ok = results
                .iter()
                .filter(|r| r.get("stopped").and_then(|v| v.as_bool()).unwrap_or(false))
                .count();
            Ok(json!({ "stopped": ok, "results": results }))
        }
        "stop_all" => {
            if !confirmed && {
                let pref = settings::AgentPrefs::current();
                pref.confirm_before_action || pref.danger_double_confirm
            } {
                return Ok(request_confirm("stop_all", args, "确认停止所有正在运行的浏览器窗口和养号任务吗？"));
            }
            let ids: Vec<String> = crate::process::Tracker::shared()
                .running()
                .into_iter()
                .map(|r| r.profile_id)
                .collect();
            let tracker = crate::process::Tracker::shared();
            let mut stopped = Vec::new();
            for id in &ids {
                if tracker.kill(&id).await.unwrap_or(false) {
                    stopped.push(id.clone());
                }
            }
            for id in crate::robot::running_ids() {
                crate::robot::stop(&id);
            }
            crate::notify_store_changed("profiles");
            Ok(json!({ "stopped": stopped.len(), "profile_ids": stopped }))
        }
        "batch_export_cookies" => {
            let ids = string_array(args, "profile_ids")?;
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or_default();
            if ids.is_empty() || path.is_empty() {
                return Err("profile_ids and path are required".into());
            }
            let mut all: Vec<crate::cookies::Cookie> = Vec::new();
            let mut per_profile = Vec::new();
            for id in &ids {
                let cookies = if crate::is_profile_running(id) {
                    cdp_min::network_get_cookies(id).await.map_err(|e| e.to_string())?
                } else {
                    crate::cookies::export(id).map_err(|e| e.to_string())?
                };
                per_profile.push(json!({ "profile_id": id, "count": cookies.len() }));
                all.extend(cookies);
            }
            let body = serde_json::to_vec_pretty(&all).map_err(|e| e.to_string())?;
            std::fs::write(&path, &body).map_err(|e| format!("write {}: {e}", path))?;
            Ok(json!({ "path": path, "count": all.len(), "per_profile": per_profile }))
        }
        "sync_windows" => {
            let ids = string_array(args, "profile_ids")?;
            if ids.len() < 2 {
                return Err("a sync fleet needs at least two profiles".into());
            }
            let urls: Vec<String> = args
                .get("urls")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default();
            let group = format!("agent-{}", uuid::Uuid::new_v4().simple());
            let b = crate::bus().await?;
            let mut members = Vec::new();
            let mut failed = Vec::new();
            for id in &ids {
                match crate::launch::launch_profile_synced(id, true, false, Some(&group), b.port, &b.token).await {
                    Ok(o) => {
                        if let Some(cdp) = o.cdp {
                            members.push(crate::sync_tabs::TabMember {
                                profile: id.clone(),
                                ws: cdp.web_socket_debugger_url,
                            });
                        }
                    }
                    Err(e) => failed.push(format!("{id}: {e}")),
                }
            }
            if members.len() >= 2 {
                crate::sync_tabs::attach(&group, members);
            }
            let mut opened = 0usize;
            for id in &ids {
                for url in &urls {
                    if cdp_min::open_tab(id, url).await.is_ok() {
                        opened += 1;
                    }
                }
            }
            Ok(json!({
                "group": group,
                "launched": ids.len() - failed.len(),
                "failed": failed,
                "tabs_opened": opened,
                "urls": urls,
            }))
        }
        "daily_report" => {
            let profiles = profile::list_all().map_err(|e| e.to_string())?;
            let running = crate::process::Tracker::shared().running();
            let total_runtime_ms: u64 = profiles.iter().map(|p| p.total_runtime_ms).sum();
            let tasks = scheduler::list().map_err(|e| e.to_string())?;
            let task_items: Vec<Value> = tasks
                .iter()
                .map(|t| json!({
                    "id": t.id,
                    "name": t.name,
                    "enabled": t.enabled,
                    "profile_ids": t.profile_ids,
                    "run_count": t.run_count,
                    "last_run_at": t.last_run_at,
                    "last_run_date": t.last_run_date,
                    "last_run_result": t.last_run_result,
                }))
                .collect();
            let profiles_info: Vec<Value> = profiles
                .iter()
                .map(|p| json!({
                    "id": p.id,
                    "name": p.name,
                    "running": crate::is_profile_running(&p.id),
                    "total_runtime_minutes": (p.total_runtime_ms / 60_000) as u64,
                }))
                .collect();
            Ok(json!({
                "report_date": chrono::Utc::now().format("%Y-%m-%d").to_string(),
                "running_browsers": running.len(),
                "browser_uptime_minutes": running.iter().map(|r| r.uptime_ms / 60_000).sum::<u64>(),
                "robot_active_profiles": crate::robot::running_ids(),
                "scheduled_tasks": task_items,
                "profiles": profiles_info,
                "total_runtime_hours": (total_runtime_ms as f64 / 3_600_000.0 * 10.0).round() / 10.0,
            }))
        }
        "capture_screenshot" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() {
                return Err("profile_id is required".into());
            }
            let selector = args.get("selector").and_then(|v| v.as_str()).unwrap_or("");
            let format = match args.get("format").and_then(|v| v.as_str()) {
                Some("png") => "png",
                _ => "jpeg",
            };
            let quality = args
                .get("quality")
                .and_then(|v| v.as_u64())
                .unwrap_or(60)
                .clamp(1, 100);

            let mut params = json!({ "format": format });
            if format == "jpeg" {
                params["quality"] = json!(quality);
            }
            // 元素级截图：验证码那种一小块区域必须放大来截，否则模型看不清。
            // 先把元素滚到视口中央，再按它的矩形裁剪（captureBeyondViewport 让
            // 视口外的元素也能截到）。
            if !selector.is_empty() {
                let expr = format!(
                    "(() => {{ const el = document.querySelector({sel});                      if (!el) return null;                      el.scrollIntoView({{ block: 'center', inline: 'center' }});                      const r = el.getBoundingClientRect();                      if (r.width < 1 || r.height < 1) return null;                      return {{ x: r.left, y: r.top, width: r.width, height: r.height }}; }})()",
                    sel = json!(selector)
                );
                let rect = cdp_min::evaluate(id, &expr).await.map_err(|e| e.to_string())?;
                if rect.is_null() {
                    return Err(format!("selector not found or not visible: {selector}"));
                }
                params["clip"] = json!({
                    "x": rect.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0),
                    "y": rect.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0),
                    "width": rect.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0),
                    "height": rect.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0),
                    "scale": 1,
                });
                params["captureBeyondViewport"] = json!(true);
            }

            let res = cdp_min::page_command(id, "Page.captureScreenshot", params)
                .await
                .map_err(|e| e.to_string())?;
            let data = res
                .pointer("/result/data")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if data.is_empty() {
                return Err("screenshot returned no data — is the profile running?".into());
            }
            use base64::Engine as _;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&data)
                .map_err(|e| format!("decode screenshot: {e}"))?;
            let dir = std::env::temp_dir().join("forxybrowser-agent");
            let _ = std::fs::create_dir_all(&dir);
            let ext = if format == "png" { "png" } else { "jpg" };
            let path = dir.join(format!(
                "screenshot-{id}-{}.{ext}",
                chrono::Utc::now().timestamp()
            ));
            std::fs::write(&path, &bytes).map_err(|e| format!("write screenshot: {e}"))?;

            // 给模型的是图片本身（`push_tool_result` 会把它作为一条 user 消息
            // 回灌，因为 tool 消息只能带字符串）；同时保留落盘路径给用户打开。
            let mime = if format == "png" { "image/png" } else { "image/jpeg" };
            let data_url = format!("data:{mime};base64,{data}");
            let what = if selector.is_empty() {
                "当前页面截图".to_string()
            } else {
                format!("元素 {selector} 的截图")
            };
            let note = format!("{what}（{format}，{} KB，已附在对话里）", bytes.len() / 1024);
            Ok(agent_media::tool_image_payload(
                &note,
                &data_url,
                json!({
                    "profile_id": id,
                    "selector": selector,
                    "bytes": bytes.len(),
                    "path": path.display().to_string(),
                }),
            ))
        }
        "packets_query" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() {
                return Err("profile_id is required".into());
            }
            // 与 AI 分析同一条外发开关：脱敏后的抓包数据才会离开本机。
            crate::packet_ai::ensure_enabled().map_err(|e| e.to_string())?;
            let limit = args
                .get("limit")
                .and_then(|v| v.as_u64())
                .unwrap_or(25)
                .clamp(1, 50) as usize;
            let get = |k: &str| args.get(k).and_then(|v| v.as_str()).map(str::to_string).filter(|s| !s.trim().is_empty());
            // 与抓包台搜索框同一套语法（status:>=400 domain:x.com type:json …），
            // 单独传的 method/status/type 覆盖语法里的同名项。
            let mut q = crate::packet_store::parse_console_query(get("q").as_deref().unwrap_or(""), Some(limit));
            if let Some(m) = get("method") {
                q.method = Some(m);
            }
            if let Some(st) = get("status") {
                q.status = Some(st);
            }
            if let Some(t) = get("type") {
                q.mime = Some(t);
            }
            let listed = crate::packet_capture::list_query(id, &q);
            let rows: Vec<Value> = listed
                .get("records")
                .and_then(|r| r.as_array())
                .map(|arr| arr.iter().map(crate::packet_ai::brief).collect())
                .unwrap_or_default();
            let total = listed
                .get("total")
                .and_then(|t| t.as_u64())
                .or_else(|| listed.get("count").and_then(|t| t.as_u64()));
            Ok(json!({
                "profile_id": id,
                "returned": rows.len(),
                "total_matching": total,
                "records": rows,
                "hint": "用 packet_detail 看某一条的头/体，用 packet_analyze 让 AI 解释某一条。",
            }))
        }
        "packet_detail" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            let pid = args.get("packet_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() || pid.is_empty() {
                return Err("profile_id and packet_id are required".into());
            }
            crate::packet_ai::ensure_enabled().map_err(|e| e.to_string())?;
            // 脱敏 + 截断走与 AI 分析完全相同的路径（见 packet_ai::masked_records）。
            let rec = crate::packet_ai::masked_records(id, &[pid.to_string()], 1)
                .map_err(|e| e.to_string())?;
            rec.into_iter().next().ok_or_else(|| "packet not found".to_string())
        }
        "packet_analyze" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() {
                return Err("profile_id is required".into());
            }
            let ids: Vec<String> = args
                .get("packet_ids")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default();
            if ids.is_empty() {
                return Err("packet_ids must be a non-empty array of packet ids".into());
            }
            let question = args
                .get("question")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .filter(|q| !q.trim().is_empty());
            crate::packet_ai::analyze(id, &crate::packet_ai::AnalyzeInput { packet_ids: ids, question })
                .await
                .map_err(|e| e.to_string())
        }
        "diagnose_startup" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() {
                return Err("profile_id is required".into());
            }
            let mut findings: Vec<Value> = Vec::new();
            let running = crate::is_profile_running(id);
            findings.push(json!({
                "check": "running",
                "ok": running,
                "detail": if running { "browser is running" } else { "browser is not running" },
            }));
            if let Ok(dir) = crate::api::log_dir() {
                let tail = std::fs::read_dir(&dir).ok().and_then(|rd| {
                    let mut files: Vec<_> = rd.filter_map(|e| e.ok()).collect();
                    files.sort_by_key(|e| e.file_name());
                    files.pop()
                });
                if let Some(last) = tail {
                    if let Ok(body) = std::fs::read_to_string(last.path()) {
                        let lines: Vec<&str> = body.lines().collect();
                        let wanted = lines.len().saturating_sub(60);
                        let mut hits: Vec<String> = Vec::new();
                        for line in lines[wanted..].iter() {
                            let l = line.to_lowercase();
                            if l.contains("panic") || l.contains("fatal") || l.contains("error") {
                                hits.push(line.to_string());
                                if hits.len() >= 5 {
                                    break;
                                }
                            }
                        }
                        findings.push(json!({
                            "check": "log",
                            "ok": hits.is_empty(),
                            "detail": if hits.is_empty() {
                                "last log lines have no error/panic markers".to_string()
                            } else {
                                hits.join(" | ")
                            },
                        }));
                    }
                }
            }
            if let Ok(stored) = profile::load_raw(id) {
                if let Some(pid) = stored.meta.proxy_id.as_deref().filter(|s| !s.is_empty()) {
                    match proxy::latest_test(pid) {
                        Some(snap) => findings.push(json!({
                            "check": "proxy",
                            "ok": !snap.ip.is_empty(),
                            "detail": format!(
                                "last test: exit ip {} / {}ms ({})",
                                snap.ip,
                                snap.tcp_ms.map(|m| m.to_string()).unwrap_or_else(|| "n/a".into()),
                                snap.risk,
                            ),
                        })),
                        None => findings.push(json!({
                            "check": "proxy",
                            "ok": false,
                            "detail": "bound proxy has never been tested yet",
                        })),
                    }
                } else {
                    findings.push(json!({
                        "check": "proxy",
                        "ok": true,
                        "detail": "no proxy bound — uses the global network",
                    }));
                }
            }
            let advice = if running {
                "浏览器正在运行；如果窗口没有弹出，请在任务栏/系统托盘查找。".to_string()
            } else if findings
                .iter()
                .any(|f| f.get("ok").and_then(|v| v.as_bool()) == Some(false))
            {
                "先按上面标红项处理（通常是代理不通或日志报错），再重新启动。".to_string()
            } else {
                "未发现明显异常，可尝试直接启动；若仍失败请把日志贴给 AI 继续排查。".to_string()
            };
            Ok(json!({ "profile_id": id, "findings": findings, "advice": advice }))
        }
        "create_custom_profile" => {
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .map(String::from)
                .filter(|s| !s.is_empty());
            let country = args
                .get("country")
                .and_then(|v| v.as_str())
                .map(|s| s.to_uppercase())
                .filter(|s| !s.is_empty());
            let platform = args
                .get("platform")
                .and_then(|v| v.as_str())
                .map(String::from)
                .filter(|s| !s.is_empty());
            let chrome_version = args
                .get("chrome_version")
                .and_then(|v| v.as_str())
                .map(String::from)
                .filter(|s| !s.is_empty());
            let proxy_s = args
                .get("proxy")
                .and_then(|v| v.as_str())
                .map(String::from)
                .filter(|s| !s.is_empty());

            let mut cfg = crate::api::build_fresh_fingerprint_ver(platform.as_deref(), chrome_version.as_deref())
                .map_err(|e| e.to_string())?;
            if let Some(cc) = country.as_deref() {
                let locale = crate::proxy::country_to_locale(cc);
                cfg.insert("icu_locale".into(), json!(locale));
                if let Some(nav) = cfg.get_mut("navigator").and_then(|v| v.as_object_mut()) {
                    nav.insert("language".into(), json!(locale));
                }
                cfg.insert("timezone".into(), json!(crate::proxy::country_to_timezone(cc)));
            }
            let final_name = name.clone().unwrap_or_else(|| {
                country
                    .clone()
                    .map(|c| format!("{c} profile"))
                    .unwrap_or_else(|| "untitled".to_string())
            });
            cfg.insert("name".into(), json!(final_name));

            let proxy_id = match proxy_s {
                None => None,
                Some(s) => {
                    let existing = proxy::list().ok().and_then(|l| {
                        l.into_iter().find(|p| p.id == s || format!("{}:{}", p.host, p.port) == s)
                    });
                    if let Some(e) = existing {
                        Some(e.id)
                    } else if let Some(entry) = proxy::parse_single(&s) {
                        let saved = proxy::upsert(entry).map_err(|e| e.to_string())?;
                        crate::notify_store_changed("proxies");
                        Some(saved.id)
                    } else {
                        return Err(format!("unparseable proxy: {s}"));
                    }
                }
            };

            let mut stored = profile::StoredProfile {
                meta: profile::StoredMeta {
                    id: String::new(),
                    proxy_id,
                    ..Default::default()
                },
                config: cfg,
            };
            profile::save_raw(&mut stored).map_err(|e| e.to_string())?;
            crate::notify_store_changed("profiles");
            Ok(json!({ "id": stored.meta.id, "name": final_name }))
        }
        "memory_set" => {
            let key = args.get("key").and_then(|v| v.as_str()).unwrap_or_default();
            if key.is_empty() {
                return Err("key is required".into());
            }
            let value = args.get("value").cloned().unwrap_or(Value::Null);
            settings::update(|s| {
                let map = s.agent_memory.get_or_insert_with(Default::default);
                map.insert(key.to_string(), value.clone());
                Ok(())
            })
            .map_err(|e| e.to_string())?;
            Ok(json!({ "key": key, "stored": value }))
        }
        "memory_get" => {
            let s = settings::load().map_err(|e| e.to_string())?;
            let map = s.agent_memory.unwrap_or_default();
            match args
                .get("key")
                .and_then(|v| v.as_str())
                .filter(|k| !k.is_empty())
            {
                Some(key) => Ok(json!({ "key": key, "value": map.get(key).cloned().unwrap_or(Value::Null) })),
                None => Ok(json!({ "memory": map })),
            }
        }
        "list_extensions" => {
            let list = crate::extensions::list().map_err(|e| e.to_string())?;
            let items: Vec<Value> = list
                .iter()
                .map(|e| {
                    json!({
                        "id": e.id,
                        "name": e.name,
                        "version": e.version,
                        "description": e.description,
                        "path": e.path,
                        "size_bytes": e.size_bytes,
                        "added_at": e.added_at,
                    })
                })
                .collect();
            Ok(json!({ "extensions": items, "count": items.len() }))
        }
        "install_extension" => {
            let source = args
                .get("source")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "source is required: a Web Store link, bare extension id, .crx/.zip URL, or a local path".to_string())?;
            let entry = if source.starts_with("http://") || source.starts_with("https://") {
                crate::extensions::import_url(&source).await
            } else {
                crate::extensions::import(std::path::Path::new(&source))
            }
            .map_err(|e| format!("install extension: {e:#}"))?;
            crate::notify_store_changed("extensions");
            Ok(json!({
                "id": entry.id,
                "name": entry.name,
                "version": entry.version,
                "description": entry.description,
                "path": entry.path,
                "size_bytes": entry.size_bytes,
                "added_at": entry.added_at,
            }))
        }
        "delete_extension" => {
            let id = args
                .get("extension_id")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            if id.is_empty() {
                return Err("extension_id is required (see list_extensions)".into());
            }
            crate::extensions::delete(id).map_err(|e| e.to_string())?;
            crate::notify_store_changed("extensions");
            Ok(json!({ "extension_id": id, "deleted": true }))
        }
        "list_sync_groups" => {
            let groups = crate::bus().await?.groups();
            let items: Vec<Value> = groups
                .into_iter()
                .map(|g| {
                    json!({
                        "group": g.group,
                        "paused": g.paused,
                        "members": g.members.into_iter().map(|m| json!({
                            "profile": m.profile,
                            "excluded": m.excluded,
                            "driving": m.driving,
                        })).collect::<Vec<_>>(),
                    })
                })
                .collect();
            Ok(json!({ "groups": items, "count": items.len() }))
        }
        "sync_launch_group" => {
            let ids = string_array(args, "profile_ids")?;
            if ids.len() < 2 {
                return Err("a sync group needs at least two profile_ids".into());
            }
            let urls: Vec<String> = args
                .get("urls")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default();
            let group = args
                .get("group")
                .and_then(|v| v.as_str())
                .map(String::from)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("agent-{}", uuid::Uuid::new_v4().simple()));
            let b = crate::bus().await?;
            let mut members = Vec::new();
            let mut failed = Vec::new();
            for id in &ids {
                match crate::launch::launch_profile_synced(id, true, false, Some(&group), b.port, &b.token).await {
                    Ok(o) => {
                        if let Some(cdp) = o.cdp {
                            members.push(crate::sync_tabs::TabMember {
                                profile: id.clone(),
                                ws: cdp.web_socket_debugger_url,
                            });
                        }
                    }
                    Err(e) => failed.push(format!("{id}: {e}")),
                }
            }
            if members.len() >= 2 {
                crate::sync_tabs::attach(&group, members);
            }
            let mut opened = 0usize;
            for id in &ids {
                for url in &urls {
                    if cdp_min::open_tab(id, url).await.is_ok() {
                        opened += 1;
                    }
                }
            }
            Ok(json!({
                "group": group,
                "launched": ids.len() - failed.len(),
                "failed": failed,
                "tabs_opened": opened,
                "urls": urls,
                "note": "windows are synchronised over the group bus; no floating panel was opened",
            }))
        }
        "sync_stop_group" => {
            let group = args
                .get("group")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            if group.is_empty() {
                return Err("group is required (see list_sync_groups)".into());
            }
            crate::sync_tabs::detach(group);
            crate::bus().await?.stop(group);
            Ok(json!({ "group": group, "stopped": true }))
        }
        "sync_arrange_group" => {
            let group = args
                .get("group")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            if group.is_empty() {
                return Err("group is required (see list_sync_groups)".into());
            }
            let layout = match args.get("layout").and_then(|v| v.as_str()).unwrap_or("row") {
                "grid" => crate::sync_bus::Layout::Grid,
                "cascade" => crate::sync_bus::Layout::Cascade,
                _ => crate::sync_bus::Layout::Row,
            };
            let app = crate::app_handle().ok_or_else(|| "app handle unavailable".to_string())?;
            let monitor = app
                .primary_monitor()
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "no display".to_string())?;
            let scale = monitor.scale_factor();
            let pos = monitor.position().to_logical::<i32>(scale);
            let size = monitor.size().to_logical::<i32>(scale);
            let top = if cfg!(target_os = "macos") { 28 } else { 0 };
            crate::bus().await?.arrange(
                &group,
                layout,
                (pos.x, pos.y + top, size.width, size.height - top),
            );
            let layout_name = match layout {
                crate::sync_bus::Layout::Row => "row",
                crate::sync_bus::Layout::Grid => "grid",
                crate::sync_bus::Layout::Cascade => "cascade",
            };
            Ok(json!({ "group": group, "layout": layout_name, "arranged": true }))
        }
        "export_audit_report" => {
            let id = args
                .get("profile_id")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            if id.is_empty() {
                return Err("profile_id is required".into());
            }
            let report = crate::coherence::run_for(id).await.map_err(|e| e.to_string())?;
            let dir = crate::store::config_root().map_err(|e| e.to_string())?.join("reports");
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let path = dir.join(format!(
                "audit-{id}-{}.md",
                chrono::Utc::now().format("%Y%m%d-%H%M%S")
            ));
            let now = chrono::Utc::now().format("%Y-%m-%d %H:%M:%S UTC").to_string();
            let mut md = format!(
                "# Fingerprint Audit Report

- Profile: `{id}`
- Score: **{score}/100**
- Live checked: {live}
- Issues: {issues}
- Generated: {now}

",
                id = id,
                score = report.score,
                live = if report.live_checked { "yes" } else { "no" },
                issues = report.issues.len(),
                now = now,
            );
            if report.issues.is_empty() {
                md.push_str("No issues found.
");
            } else {
                for iss in &report.issues {
                    md.push_str(&format!(
                        "## [{}] {}

{}
",
                        iss.severity.to_uppercase(),
                        iss.field,
                        iss.message,
                    ));
                    if let Some(e) = &iss.expected {
                        md.push_str(&format!("- Expected: `{e}`
"));
                    }
                    if let Some(a) = &iss.actual {
                        md.push_str(&format!("- Actual: `{a}`
"));
                    }
                    md.push('\n');
                }
            }
            std::fs::write(&path, md).map_err(|e| format!("write {}: {e}", path.display()))?;
            let errors = report
                .issues
                .iter()
                .filter(|i| i.severity == "error")
                .count();
            let warnings = report
                .issues
                .iter()
                .filter(|i| i.severity == "warning")
                .count();
            Ok(json!({
                "profile_id": id,
                "score": report.score,
                "live_checked": report.live_checked,
                "issues": report.issues.len(),
                "errors": errors,
                "warnings": warnings,
                "path": path.display().to_string(),
            }))
        }

        "wait_for_element" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            let selector = args.get("selector").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() || selector.is_empty() {
                return Err("profile_id and selector are required".into());
            }
            let state = args.get("state").and_then(|v| v.as_str()).unwrap_or("visible");
            let timeout_ms = args.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(15_000);
            crate::agent_tools::wait_for_element(id, selector, state, timeout_ms).await.map_err(|e| e.to_string())
        }
        "list_tabs" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() { return Err("profile_id is required".into()); }
            crate::agent_tools::list_tabs(id).await.map_err(|e| e.to_string())
        }
        "switch_tab" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            let target = args.get("target_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() || target.is_empty() { return Err("profile_id and target_id are required".into()); }
            crate::agent_tools::switch_tab(id, target).await.map_err(|e| e.to_string())
        }
        "close_tab" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            let target = args.get("target_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() || target.is_empty() { return Err("profile_id and target_id are required".into()); }
            crate::agent_tools::close_tab(id, target).await.map_err(|e| e.to_string())
        }
        "scroll" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() { return Err("profile_id is required".into()); }
            let amount = args.get("amount").and_then(|v| v.as_i64()).unwrap_or(500);
            let to = args.get("to").and_then(|v| v.as_str()).unwrap_or("");
            crate::agent_tools::scroll(id, amount, to).await.map_err(|e| e.to_string())
        }
        "extract_table" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() { return Err("profile_id is required".into()); }
            let selector = args.get("selector").and_then(|v| v.as_str()).unwrap_or("");
            let format = args.get("format").and_then(|v| v.as_str()).unwrap_or("json");
            crate::agent_tools::extract_table(id, selector, format).await.map_err(|e| e.to_string())
        }
        "handle_dialog" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() { return Err("profile_id is required".into()); }
            let accept = args.get("accept").and_then(|v| v.as_bool()).unwrap_or(false);
            let prompt_text = args.get("prompt_text").and_then(|v| v.as_str()).unwrap_or("");
            crate::agent_tools::handle_dialog(id, accept, prompt_text).await.map_err(|e| e.to_string())
        }
        "run_script" => {
            if settings::AgentPrefs::current().confirm_before_action && !confirmed {
                return Ok(request_confirm("run_script", args, "确认运行这段脚本吗？"));
            }
            let script = args.get("script").cloned().ok_or_else(|| "script is required".to_string())?;
            let vars = args.get("vars").cloned().unwrap_or(json!({}));
            let mut vm = std::collections::HashMap::new();
            if let Some(obj) = vars.as_object() {
                for (k, v) in obj { vm.insert(k.clone(), v.clone()); }
            }
            crate::agent_script::run_script(&script, &vm).await.map_err(|e| e.to_string())
        }
        "accounts_list" => {
            let platform = args.get("platform").and_then(|v| v.as_str());
            let status = args.get("status").and_then(|v| v.as_str());
            let tag = args.get("tag").and_then(|v| v.as_str());
            crate::agent_tools::accounts_list(platform, status, tag).map_err(|e| e.to_string())
        }
        "account_stats" => {
            crate::agent_tools::account_stats().map_err(|e| e.to_string())
        }
        "account_batch_save" => {
            let accounts = args.get("accounts").cloned().ok_or_else(|| "accounts is required".to_string())?;
            crate::agent_tools::account_batch_save(&accounts).map_err(|e| e.to_string())
        }
        "account_import_from_profile" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() { return Err("profile_id is required".into()); }
            let platform = args.get("platform").and_then(|v| v.as_str());
            let out = crate::accounts::import_from_profile(id, platform).map_err(|e| e.to_string())?;
            crate::notify_store_changed("accounts");
            Ok(json!({
                "id": out.id,
                "account_name": out.account_name,
                "platform": out.platform,
                "profile_id": out.profile_id,
                "status": out.status,
                "cookie_status": out.cookie_status,
            }))
        }
        "account_check_cookies" => {
            let id = args.get("account_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() { return Err("account_id is required".into()); }
            let out = crate::accounts::check_cookies(id).map_err(|e| e.to_string())?;
            crate::notify_store_changed("accounts");
            Ok(json!({
                "account_id": out.id,
                "account_name": out.account_name,
                "cookie_status": out.cookie_status,
                "cookie_checked_at": out.cookie_checked_at,
                "healthy": out.cookie_status.as_deref() == Some("ok"),
            }))
        }
        "account_batch_set_status" => {
            let new_status = args.get("new_status").and_then(|v| v.as_str()).unwrap_or_default();
            if new_status.is_empty() { return Err("new_status is required".into()); }
            let current = args.get("current_status").and_then(|v| v.as_str());
            let platform = args.get("platform").and_then(|v| v.as_str());
            let changed = crate::accounts::batch_set_status(current, platform, new_status).map_err(|e| e.to_string())?;
            crate::notify_store_changed("accounts");
            Ok(json!({ "changed": changed, "new_status": new_status }))
        }
        "health_report" => {
            crate::agent_tools::health_report().map_err(|e| e.to_string())
        }
        "tool_index" => {
            Ok(crate::agent_tools::tool_index())
        }
        "docs_search" => {
            let query = args.get("query").and_then(|v| v.as_str()).unwrap_or_default();
            crate::agent_docs::search(query, 8).map_err(|e| e.to_string())
        }
        "memory_profile" => {
            let scope = args.get("scope").and_then(|v| v.as_str()).unwrap_or_default();
            if scope.is_empty() { return Err("scope is required".into()); }
            let key = args.get("key").and_then(|v| v.as_str()).filter(|k| !k.is_empty());
            let value = args.get("value").and_then(|v| v.as_str()).filter(|v| !v.trim().is_empty());
            let store_key = format!("agent:{}", scope);
            // Read-only snapshot for the read arms; the write arm re-loads
            // under the settings lock so it cannot clobber a concurrent writer.
            let scoped: serde_json::Map<String, serde_json::Value> = settings::load()
                .ok()
                .and_then(|s| s.agent_memory)
                .and_then(|m| m.get(&store_key).cloned())
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            let out = match (key, value) {
                (Some(k), Some(v)) => {
                    let mut stored_scoped = scoped.clone();
                    stored_scoped.insert(k.to_string(), json!(v));
                    settings::update(|s| {
                        let map = s.agent_memory.get_or_insert_with(Default::default);
                        map.insert(store_key.clone(), json!(stored_scoped.clone()));
                        Ok(())
                    })
                    .map_err(|e| e.to_string())?;
                    json!({ "scope": scope, "key": k, "stored": v, "memory": stored_scoped })
                }
                (Some(k), None) => {
                    let v = scoped.get(k).cloned().unwrap_or(Value::Null);
                    json!({ "scope": scope, "key": k, "value": v })
                }
                (None, _) => json!({ "scope": scope, "memory": scoped }),
            };
            Ok(out)
        }
        "session_list" => {
            let list = crate::sessions::list().map_err(|e| e.to_string())?;
            Ok(json!({ "sessions": list, "count": list.len() }))
        }
        "session_create" => {
            let name = args.get("name").and_then(|v| v.as_str()).unwrap_or_default();
            let scope = args.get("scope").and_then(|v| v.as_str()).unwrap_or_default();
            let s = crate::sessions::create(name, scope).map_err(|e| e.to_string())?;
            Ok(json!({ "ok": true, "session": s }))
        }
        "session_read" => {
            let id = args.get("session_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() {
                return Err("session_id is required".into());
            }
            match crate::sessions::get(id).map_err(|e| e.to_string())? {
                Some(s) => Ok(json!({
                    "ok": true,
                    "session": {
                        "id": s.id,
                        "name": s.name,
                        "scope": s.scope,
                        "created_at": s.created_at,
                        "updated_at": s.updated_at,
                        "message_count": s.messages.len(),
                        "messages": s.messages,
                    }
                })),
                None => Err(format!("session not found: {id}")),
            }
        }
        "session_rename" => {
            let id = args.get("session_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() {
                return Err("session_id is required".into());
            }
            let name = args.get("name").and_then(|v| v.as_str()).unwrap_or_default();
            let s = crate::sessions::rename(id, name).map_err(|e| e.to_string())?;
            Ok(json!({ "ok": true, "session": s }))
        }
        "session_delete" => {
            let id = args.get("session_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() {
                return Err("session_id is required".into());
            }
            let removed = crate::sessions::delete(id).map_err(|e| e.to_string())?;
            Ok(json!({ "ok": true, "deleted": removed }))
        }
        "inject_init_script" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() {
                return Err("profile_id is required".into());
            }
            let source = args.get("source").and_then(|v| v.as_str()).unwrap_or_default();
            if source.is_empty() {
                return Err("source is required".into());
            }
            crate::agent_tools::inject_init_script(id, source).await.map_err(|e| e.to_string())
        }
        "list_init_scripts" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() {
                return Err("profile_id is required".into());
            }
            crate::agent_tools::list_init_scripts(id).map_err(|e| e.to_string())
        }
        "remove_init_script" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() {
                return Err("profile_id is required".into());
            }
            let index = args.get("index").and_then(|v| v.as_u64()).unwrap_or(u64::MAX) as usize;
            crate::agent_tools::remove_init_script(id, index).map_err(|e| e.to_string())
        }
        "set_network_rule" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() {
                return Err("profile_id is required".into());
            }
            let rule = args.get("rule").cloned().ok_or("rule is required")?;
            crate::agent_tools::set_network_rule(id, &rule).map_err(|e| e.to_string())
        }
        "list_network_rules" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() {
                return Err("profile_id is required".into());
            }
            crate::agent_tools::list_network_rules(id).map_err(|e| e.to_string())
        }
        "remove_network_rule" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() {
                return Err("profile_id is required".into());
            }
            let rid = args.get("id").and_then(|v| v.as_str()).unwrap_or_default();
            if rid.is_empty() {
                return Err("id is required".into());
            }
            crate::agent_tools::remove_network_rule(id, rid).map_err(|e| e.to_string())
        }
        "clear_network_rules" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() {
                return Err("profile_id is required".into());
            }
            crate::agent_tools::clear_network_rules(id).map_err(|e| e.to_string())
        }
        "set_save_data_mode" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() {
                return Err("profile_id is required".into());
            }
            let mode = args.get("mode").and_then(|v| v.as_str()).unwrap_or_default().to_string();
            crate::agent_tools::set_save_data_mode(id, &mode).map_err(|e| e.to_string())
        }
        "get_save_data_mode" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() {
                return Err("profile_id is required".into());
            }
            crate::agent_tools::get_save_data_mode(id).map_err(|e| e.to_string())
        }
        "replay_list" => {
            let list = crate::packet_replay::list().map_err(|e| e.to_string())?;
            serde_json::to_value(list).map_err(|e| e.to_string())
        }
        "replay_run" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() {
                return Err("profile_id is required".into());
            }
            let template_id = args.get("template_id").and_then(|v| v.as_str()).unwrap_or_default();
            if template_id.is_empty() {
                let method = args.get("method").and_then(|v| v.as_str()).unwrap_or("GET").to_string();
                let url = args.get("url").and_then(|v| v.as_str()).unwrap_or_default().to_string();
                if url.is_empty() {
                    return Err("template_id 或 url 至少要传一个".into());
                }
                let mut headers = std::collections::BTreeMap::new();
                if let Some(h) = args.get("headers").and_then(|v| v.as_object()) {
                    for (k, v) in h {
                        if let Some(s) = v.as_str() {
                            headers.insert(k.clone(), s.to_string());
                        }
                    }
                }
                let body = args.get("body").and_then(|v| v.as_str()).map(String::from);
                let vars = args
                    .get("vars")
                    .and_then(|v| v.as_object())
                    .map(|o| o.iter().map(|(k, x)| (k.clone(), x.clone())).collect())
                    .unwrap_or_default();
                let timeout_ms = args.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(30_000);
                crate::packet_replay::replay_inline(id, &method, &url, headers, body, vars, timeout_ms)
                    .await
                    .map_err(|e| e.to_string())
            } else {
                let mut overrides = crate::packet_replay::ReplayOverrides::default();
                if let Some(h) = args.get("headers").and_then(|v| v.as_object()) {
                    for (k, v) in h {
                        if let Some(s) = v.as_str() {
                            overrides.headers.insert(k.clone(), s.to_string());
                        }
                    }
                }
                if let Some(b) = args.get("body").and_then(|v| v.as_str()) {
                    overrides.body = Some(b.to_string());
                }
                overrides.timeout_ms = args.get("timeout_ms").and_then(|v| v.as_u64());
                if let Some(o) = args.get("vars").and_then(|v| v.as_object()) {
                    for (k, v) in o {
                        overrides.vars.insert(k.clone(), v.clone());
                    }
                }
                crate::packet_replay::run(id, template_id, &overrides)
                    .await
                    .map_err(|e| e.to_string())
            }
        }
        // ---- data assets: profile packages, full backup, sync dir ----
        "profile_export" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() || path.is_empty() {
                return Err("profile_id and path are required".into());
            }
            let m = crate::profile_pack::export_profile(id, std::path::Path::new(path))
                .map_err(|e| format!("{e:#}"))?;
            serde_json::to_value(m).map_err(|e| e.to_string())
        }
        "profile_import" => {
            if settings::AgentPrefs::current().confirm_before_action && !confirmed {
                return Ok(request_confirm("profile_import", args, "确认导入这些 profile 归档吗？"));
            }
            let paths = string_array(args, "paths")?;
            if paths.is_empty() {
                return Err("paths is required".into());
            }
            let name_hint = args
                .get("name_hint")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty());
            let mut imported = Vec::new();
            let mut errors = Vec::new();
            for p in &paths {
                match crate::profile_pack::import_profile(std::path::Path::new(p), name_hint) {
                    Ok(r) => imported.push(serde_json::to_value(r).map_err(|e| e.to_string())?),
                    Err(e) => errors.push(format!("{p}: {e:#}")),
                }
            }
            if imported.is_empty() && !errors.is_empty() {
                return Err(errors.join("; "));
            }
            crate::notify_store_changed("profiles");
            Ok(json!({ "imported": imported, "errors": errors, "count": imported.len() }))
        }
        "backup_create" => {
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or_default();
            if path.is_empty() {
                return Err("path is required".into());
            }
            let m = crate::backup::backup_all(std::path::Path::new(path))
                .map_err(|e| format!("{e:#}"))?;
            serde_json::to_value(m).map_err(|e| e.to_string())
        }
        "backup_restore" => {
            if settings::AgentPrefs::current().confirm_before_action && !confirmed {
                return Ok(request_confirm(
                    "backup_restore",
                    args,
                    "确认从该备份恢复数据吗？已有同名数据不会被覆盖。",
                ));
            }
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or_default();
            if path.is_empty() {
                return Err("path is required".into());
            }
            let r = crate::backup::restore_backup(std::path::Path::new(path))
                .map_err(|e| format!("{e:#}"))?;
            crate::notify_store_changed("profiles");
            serde_json::to_value(r).map_err(|e| e.to_string())
        }
        "cookies_export_standard" => {
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() || path.is_empty() {
                return Err("profile_id and path are required".into());
            }
            let format = args.get("format").and_then(|v| v.as_str()).unwrap_or("json").to_ascii_lowercase();
            let cookies = crate::cookies::export(id).map_err(|e| e.to_string())?;
            let text = match format.as_str() {
                "netscape" => crate::cookie_formats::to_netscape(&cookies),
                "json" | "jar" => crate::cookie_formats::to_json_jar(&cookies),
                other => return Err(format!("unknown format `{other}` (use netscape|json)")),
            };
            if let Some(parent) = std::path::Path::new(path).parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
            }
            std::fs::write(path, text).map_err(|e| e.to_string())?;
            Ok(json!({ "exported": cookies.len(), "path": path, "format": format }))
        }
        "cookies_import_standard" => {
            if settings::AgentPrefs::current().confirm_before_action && !confirmed {
                return Ok(request_confirm(
                    "cookies_import_standard",
                    args,
                    "确认把这些 Cookie 导入该 profile 吗？",
                ));
            }
            let id = args.get("profile_id").and_then(|v| v.as_str()).unwrap_or_default();
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() || path.is_empty() {
                return Err("profile_id and path are required".into());
            }
            if crate::is_profile_running(id) {
                return Err("stop the profile before importing cookies".into());
            }
            let format = args.get("format").and_then(|v| v.as_str()).unwrap_or("json").to_ascii_lowercase();
            let raw = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
            let cookies = match format.as_str() {
                "netscape" => crate::cookie_formats::from_netscape(&raw),
                "json" | "jar" => crate::cookie_formats::from_json_jar(&raw).map_err(|e| e.to_string())?,
                other => return Err(format!("unknown format `{other}` (use netscape|json)")),
            };
            let n = crate::cookies::import(id, &cookies).map_err(|e| e.to_string())?;
            let _ = crate::cookies::account_save(id, &cookies);
            crate::notify_store_changed("profiles");
            Ok(json!({ "profile_id": id, "imported": n, "format": format }))
        }
        "sync_dir_get" => {
            let s = crate::settings::load().map_err(|e| e.to_string())?;
            Ok(json!({ "path": s.sync_backup_dir }))
        }
        "sync_dir_set" => {
            if settings::AgentPrefs::current().confirm_before_action && !confirmed {
                return Ok(request_confirm("sync_dir_set", args, "确认修改备份/同步目录吗？"));
            }
            let path = args.get("path").and_then(|v| v.as_str()).map(|s| s.to_string());
            crate::settings::update(|s| {
                s.sync_backup_dir = path.clone();
                Ok(())
            })
            .map_err(|e| e.to_string())?;
            Ok(json!({ "ok": true, "path": path }))
        }
        "sync_dir_scan" => {
            let s = crate::settings::load().map_err(|e| e.to_string())?;
            let Some(dir) = s.sync_backup_dir else {
                return Ok(json!({ "path": null, "archives": [] }));
            };
            let mut out = Vec::new();
            for p in crate::profile_pack::list_archives(std::path::Path::new(&dir))
                .map_err(|e| e.to_string())?
            {
                let md = std::fs::metadata(&p).map_err(|e| e.to_string())?;
                let modified_ms = md
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                out.push(json!({
                    "name": p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                    "path": p.display().to_string(),
                    "size_bytes": md.len(),
                    "modified_ms": modified_ms,
                }));
            }
            Ok(json!({ "path": dir, "archives": out }))
        }
        "sync_dir_export" => {
            let s = crate::settings::load().map_err(|e| e.to_string())?;
            let dir = s
                .sync_backup_dir
                .ok_or_else(|| "no sync directory configured".to_string())?;
            let dir = std::path::PathBuf::from(&dir);
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let ids: Vec<String> = if let Some(v) = args.get("profile_ids").and_then(|v| v.as_array()) {
                v.iter().filter_map(|x| x.as_str().map(String::from)).collect()
            } else {
                Vec::new()
            };
            let ids: Vec<String> = if ids.is_empty() {
                crate::profile::list_all()
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .map(|p| p.id)
                    .collect()
            } else {
                ids
            };
            let mut out = Vec::new();
            for id in ids {
                let name = crate::profile::load_raw(&id)
                    .ok()
                    .and_then(|p| p.config.get("name").and_then(|v| v.as_str()).map(|s| s.to_string()))
                    .unwrap_or_else(|| id.clone());
                let safe_name: String = name
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
                    .collect();
                let dest = dir.join(format!("{safe_name}-{id}.{}", crate::profile_pack::PACKAGE_EXT));
                let m = crate::profile_pack::export_profile(&id, &dest)
                    .map_err(|e| format!("{id}: {e:#}"))?;
                out.push(serde_json::to_value(m).map_err(|e| e.to_string())?);
            }
            Ok(json!({ "exported": out, "count": out.len() }))
        }
        "sync_dir_import" => {
            if settings::AgentPrefs::current().confirm_before_action && !confirmed {
                return Ok(request_confirm(
                    "sync_dir_import",
                    args,
                    "确认导入同步目录中的全部 profile 归档吗？",
                ));
            }
            let s = crate::settings::load().map_err(|e| e.to_string())?;
            let dir = s
                .sync_backup_dir
                .ok_or_else(|| "no sync directory configured".to_string())?;
            let paths = crate::profile_pack::list_archives(std::path::Path::new(&dir))
                .map_err(|e| e.to_string())?;
            let mut imported = Vec::new();
            let mut errors = Vec::new();
            for p in paths {
                match crate::profile_pack::import_profile(&p, None) {
                    Ok(r) => imported.push(serde_json::to_value(r).map_err(|e| e.to_string())?),
                    Err(e) => errors.push(format!("{}: {e:#}", p.display())),
                }
            }
            crate::notify_store_changed("profiles");
            Ok(json!({ "imported": imported, "errors": errors, "count": imported.len() }))
        }
        other => Err(format!("unknown tool: {other}")),
    }
}

// ---- destructive-action confirmation ----

/// A destructive action parked until the user confirms it in the UI.
struct PendingConfirm {
    action: &'static str,
    args: Value,
    created_at: std::time::Instant,
}

static PENDING_CONFIRMS: std::sync::OnceLock<std::sync::Mutex<HashMap<String, PendingConfirm>>> =
    std::sync::OnceLock::new();

const CONFIRM_TTL: std::time::Duration = std::time::Duration::from_secs(600);

fn pending_confirms() -> &'static std::sync::Mutex<HashMap<String, PendingConfirm>> {
    PENDING_CONFIRMS.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

/// Register a destructive action, ask the UI for confirmation, and return a
/// status the model can relay to the user ("a confirmation dialog popped up").
fn request_confirm(action: &'static str, args: &Value, message: &str) -> Value {
    use tauri::Emitter;
    let token = uuid::Uuid::new_v4().simple().to_string();
    {
        let mut g = pending_confirms().lock().unwrap_or_else(|p| p.into_inner());
        g.retain(|_, p| p.created_at.elapsed() < CONFIRM_TTL);
        g.insert(
            token.clone(),
            PendingConfirm {
                action,
                args: args.clone(),
                created_at: std::time::Instant::now(),
            },
        );
    }
    if let Some(w) = crate::main_window() {
        let _ = w.emit(
            "agent-confirm",
            json!({ "token": token, "action": action, "message": message, "danger": true }),
        );
    }
    json!({
        "status": "awaiting_confirmation",
        "confirm_token": token,
        "message": message,
    })
}

/// Called by the `agent_confirm` Tauri command: ok=true runs the parked action
/// (confirmation bypassed), ok=false or an unknown/expired token discards it.
pub(crate) async fn resolve_confirm(token: &str, ok: bool) -> Result<Value, String> {
    let pending = {
        let mut g = pending_confirms().lock().unwrap_or_else(|p| p.into_inner());
        g.remove(token)
    };
    let Some(p) = pending else {
        return Ok(json!({ "executed": false, "reason": "no pending confirmation for this token" }));
    };
    if p.created_at.elapsed() >= CONFIRM_TTL {
        return Ok(json!({ "executed": false, "reason": "confirmation expired" }));
    }
    if !ok {
        return Ok(json!({ "executed": false, "confirmed": false }));
    }
    let result = exec_tool_inner(p.action, &p.args, true).await?;
    Ok(json!({ "executed": true, "result": result }))
}

// ---- history compression (item 7: Token 压缩) ----

/// Layered compression for long conversations: the base system prompt and the
/// newest MAX_FULL_MESSAGES messages stay verbatim; older exchanges are folded
/// into a compact running summary produced by the upstream model (with a local
/// lossy digest as fallback when the upstream is unreachable). Mutates
/// `messages` in place and keeps the tool loop's context small.
async fn compress_history(messages: &mut Value, up: &Upstream, client: &reqwest::Client) {
    let Some(arr) = messages.as_array_mut() else { return };
    if arr.len() <= MAX_FULL_MESSAGES {
        return;
    }
    // 内容块感知：字符串按字数，图片按固定折算（base64 长度算进来会让任何
    // 一张图都立刻触发压缩，而视觉 token 与分辨率相关，和 base64 不成比例）。
    let total: usize = arr
        .iter()
        .map(|m| m.get("content").map(agent_media::content_char_cost).unwrap_or(0))
        .sum();
    if total <= COMPRESS_CHAR_THRESHOLD && arr.len() <= MAX_FULL_MESSAGES * 2 {
        return;
    }

    let keep = MAX_FULL_MESSAGES.max(6);
    let all = std::mem::take(arr);
    let split = all.len().saturating_sub(keep);

    // Preserve every leading system message (base prompt + older summaries).
    let mut head: Vec<Value> = Vec::new();
    for m in &all {
        if m.get("role").and_then(|r| r.as_str()) == Some("system") {
            head.push(m.clone());
        } else {
            break;
        }
    }
    let older: Vec<Value> = all[head.len()..split].to_vec();
    let newer: Vec<Value> = all[split..].to_vec();
    let mut out = head;
    if older.is_empty() {
        out.extend(newer);
    } else {
        let summary = summarize_older(&older, up, client)
            .await
            .unwrap_or_else(|| heuristic_digest(&older));
        out.push(json!({
            "role": "system",
            "content": format!(
                "[Auto-compressed summary of the earlier conversation — keep these facts in mind, the full old messages were dropped to save tokens:]\n{summary}"
            ),
        }));
        out.extend(newer);
    }
    *arr = out;
}

/// Ask the upstream model to fold an older slice of conversation into a
/// compact factual digest. Returns None when the upstream is unreachable so
/// the caller can fall back to the local digest.
async fn summarize_older(older: &[Value], up: &Upstream, client: &reqwest::Client) -> Option<String> {
    let mut msgs = Vec::new();
    msgs.push(json!({
        "role": "system",
        "content": "You are a conversation memory compressor for a fingerprint-browser app. Summarize the conversation below into a compact factual digest. Keep concrete identifiers and facts (profile ids/names, proxy ids, account names, statuses, error messages, numbers, user preferences); drop chit-chat. Output only the summary text, under 200 words."
    }));
    // Feed the tail of the older slice (most relevant) within a sane budget.
    // 只喂"文本视图"：图片换成占位文本，否则 base64 会直接烧穿摘要预算。
    // tool 消息也降级成 user 文本 —— 单独一条 role:"tool" 没有配对的
    // assistant.tool_calls，严格的上游会直接 400。
    for m in older.iter().rev().take(40).rev() {
        let role = m.get("role").and_then(|r| r.as_str()).unwrap_or("user");
        let text = m
            .get("content")
            .map(agent_media::text_only_view)
            .unwrap_or_default();
        if text.trim().is_empty() {
            continue;
        }
        if role == "tool" {
            msgs.push(json!({ "role": "user", "content": format!("[工具结果] {text}") }));
        } else if role != "system" {
            msgs.push(json!({ "role": role, "content": text }));
        }
    }
    // 同上：temperature / max_tokens 在推理类模型上会被拒（改用
    // max_completion_tokens），而这里失败只会静默回退到本地摘要 —— 干脆都不带。
    let body = json!({
        "model": up.model,
        "messages": msgs,
    });
    let url = format!("{}/chat/completions", up.base_url.trim_end_matches('/'));
    let resp = client
        .post(&url)
        .bearer_auth(&up.api_key)
        .json(&body)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let v: Value = resp.json().await.ok()?;
    let text = v.pointer("/choices/0/message").map(assistant_text)?.trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

/// Lossy offline fallback digest: keep the tail of each stored message so no
/// earlier fact survives whole but the gist (role + last lines) is preserved.
fn heuristic_digest(older: &[Value]) -> String {
    let mut out = String::new();
    let mut shown = 0usize;
    for m in older.iter().rev().take(12).rev() {
        let role = m.get("role").and_then(|r| r.as_str()).unwrap_or("?");
        let view = m
            .get("content")
            .map(agent_media::text_only_view)
            .unwrap_or_default();
        let content = view.as_str();
        let clipped: String = if content.chars().count() > 400 {
            content.chars().take(400).collect::<String>() + "…"
        } else {
            content.to_string()
        };
        if !clipped.trim().is_empty() {
            if shown > 0 {
                out.push('\n');
            }
            out.push_str(&format!("[{role}] {clipped}"));
            shown += 1;
        }
    }
    if shown == 0 {
        String::new()
    } else {
        format!("(earlier messages, truncated)\n{out}")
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

/// 上游单次流式请求尝试。返回 `Ok(最终 assistant 消息)`，或 `Err(AttemptError)`；
/// `AttemptError.retryable` 标记这次失败是否值得自动重试——网络层错误、429、5xx
/// 可重试；但流一旦开始吐出 token 后再断开，重试会重复已输出的内容，故不可重试。
struct AttemptError {
    retryable: bool,
    msg: String,
}

async fn upstream_stream_once<F>(
    up: &Upstream,
    url: &str,
    body: &Value,
    client: &reqwest::Client,
    mut on_token: F,
) -> Result<Value, AttemptError>
where
    F: FnMut(&str),
{
    use futures_util::StreamExt;
    let resp = match client.post(url).bearer_auth(&up.api_key).json(body).send().await {
        Ok(r) => r,
        Err(e) => {
            // 连接失败 / 超时等网络层错误：属于可恢复失败，自动重试。
            return Err(AttemptError {
                retryable: true,
                msg: format!("upstream request failed: {e:?}"),
            });
        }
    };
    let status = resp.status();
    if !status.is_success() {
        let text = resp
            .text()
            .await
            .map_err(|e| AttemptError { retryable: false, msg: e.to_string() })?;
        // 429 限流与 5xx 服务端错误可重试；401/400/404 等配置类错误重试也没用。
        let retryable =
            status == reqwest::StatusCode::TOO_MANY_REQUESTS || status.is_server_error();
        return Err(AttemptError {
            retryable,
            msg: format!("upstream {status}: {}", cap(text)),
        });
    }

    let mut content = String::new();
    let mut tool_calls: std::collections::BTreeMap<usize, ToolCallAcc> = Default::default();
    let mut buf: Vec<u8> = Vec::new();
    let mut emitted = false;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(c) => c,
            Err(e) => {
                // 流读取失败：只有在还没输出过 token 时才允许重试，避免重复内容。
                return Err(AttemptError {
                    retryable: !emitted,
                    msg: format!("stream read failed: {e:?}"),
                });
            }
        };
        buf.extend_from_slice(&chunk);
        while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim();
            if line.is_empty() || line.starts_with(':') {
                continue;
            }
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data == "[DONE]" {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(data) else {
                continue; // tolerate keep-alive / partial lines
            };
            let Some(delta) = v.pointer("/choices/0/delta") else {
                continue;
            };
            if let Some(c) = delta.get("content").and_then(|c| c.as_str()) {
                if !c.is_empty() {
                    content.push_str(c);
                    emitted = true;
                    on_token(c);
                }
            }
            if let Some(calls) = delta.get("tool_calls").and_then(|c| c.as_array()) {
                for tc in calls {
                    let idx = tc.get("index").and_then(|i| i.as_u64()).unwrap_or(0) as usize;
                    let acc = tool_calls.entry(idx).or_default();
                    if let Some(id) = tc.get("id").and_then(|v| v.as_str()) {
                        if acc.id.is_empty() {
                            acc.id.push_str(id);
                        }
                    }
                    if let Some(f) = tc.get("function") {
                        if let Some(n) = f.get("name").and_then(|v| v.as_str()) {
                            acc.name.push_str(n);
                        }
                        if let Some(a) = f.get("arguments").and_then(|v| v.as_str()) {
                            acc.arguments.push_str(a);
                        }
                    }
                }
            }
        }
    }

    let mut message = json!({ "role": "assistant", "content": content });
    if !tool_calls.is_empty() {
        let calls: Vec<Value> = tool_calls
            .into_iter()
            .map(|(_, acc)| {
                json!({
                    "id": acc.id,
                    "type": "function",
                    "function": { "name": acc.name, "arguments": acc.arguments }
                })
            })
            .collect();
        message["tool_calls"] = json!(calls);
    }
    Ok(json!({ "choices": [{ "message": message }] }))
}

/// 上游流式请求自动重试：最多共尝试 `MAX_UPSTREAM_ATTEMPTS` 次，只重试
/// `AttemptError.retryable` 标记的可恢复失败，指数退避（500ms → 1s）后重发。
const MAX_UPSTREAM_ATTEMPTS: usize = 3;

async fn call_upstream_stream<F>(
    up: &Upstream,
    messages: &Value,
    client: &reqwest::Client,
    mut on_token: F,
) -> Result<Value, String>
where
    F: FnMut(&str),
{
    let url = format!("{}/chat/completions", up.base_url.trim_end_matches('/'));
    let body = json!({
        "model": up.model,
        "messages": messages,
        "tools": tools(),
        "tool_choice": "auto",
        "stream": true,
    });
    let mut attempt = 0usize;
    loop {
        match upstream_stream_once(up, &url, &body, client, &mut on_token).await {
            Ok(resp) => return Ok(resp),
            Err(e) => {
                attempt += 1;
                if attempt >= MAX_UPSTREAM_ATTEMPTS || !e.retryable {
                    return Err(e.msg);
                }
                // 指数退避：第 1 次重试等 500ms，第 2 次等 1s。
                let backoff_ms = 500u64 * (1u64 << (attempt - 1));
                tokio::time::sleep(std::time::Duration::from_millis(backoff_ms)).await;
            }
        }
    }
}

/// Accumulator for one streaming tool_call: id/name arrive on the first
/// fragment, arguments may be split across many chunks.
#[derive(Default)]
struct ToolCallAcc {
    id: String,
    name: String,
    arguments: String,
}

/// 从一条 assistant 消息里取文本。兼容两种上游形态：
///   - content 是字符串（标准）；
///   - content 是内容块数组（部分中转/推理模型会把 reasoning 与 text 拆成块，
///     这时 `as_str()` 取不到东西，会被误判成"上游返回空内容"）。
fn assistant_text(msg: &Value) -> String {
    match msg.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| {
                if p.get("type").and_then(|t| t.as_str()) == Some("text") {
                    p.get("text").and_then(|t| t.as_str())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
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
    let prefs = s.agent_prefs.unwrap_or_default();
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
        messages.insert(0, json!({ "role": "system", "content": system_prompt(&prefs) }));
    }

    let mut messages_value = json!(messages);
    // 入站清洗：未知内容块 / 超大图片在这里降级，别等上游 400。
    agent_media::sanitize_messages(&mut messages_value);

    // Long history -> layered compression before the tool loop.
    compress_history(&mut messages_value, &up, &client).await;

    // Server-side tool loop.
    let turn = run_tool_loop(&mut messages_value, &up, &client, |_| {})
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(turn.resp))
}

/// One completed agent turn: the final upstream response (for the gateway)
/// and the final assistant message (for the in-app chat).
struct AgentTurn {
    resp: Value,
    message: Value,
}

/// Run the server-side tool loop until the model answers without tool calls
/// or the round cap is hit. Tool results are appended to `messages` so the
/// history can be reused.
/// 图片回灌：tool 消息只能是字符串，图片作为一条 user 消息附上。
fn push_image_turn(messages: &mut Value, note: &str, data_url: &str) {
    if let Some(arr) = messages.as_array_mut() {
        arr.push(json!({
            "role": "user",
            "content": [
                { "type": "text", "text": note },
                { "type": "image_url", "image_url": { "url": data_url } },
            ],
        }));
    }
}

async fn run_tool_loop<F>(
    messages: &mut Value,
    up: &Upstream,
    client: &reqwest::Client,
    mut on_round: F,
) -> Result<AgentTurn, String>
where
    F: FnMut(&Value),
{
    for _round in 0..MAX_TOOL_ROUNDS {
        let mut round_images: Vec<(String, String)> = Vec::new();
        let resp = match call_upstream(up, messages, client).await {
            Ok(v) => v,
            Err(e) => return Err(agent_media::media_error_hint(messages, &e)),
        };
        let msg = match first_choice(&resp) {
            Ok(m) => m.clone(),
            Err(e) => return Err(agent_media::media_error_hint(messages, &e)),
        };
        let tool_calls = msg.get("tool_calls").and_then(|t| t.as_array()).cloned();

        let Some(calls) = tool_calls else {
            // Final answer — no more tools needed. Append it so the persisted
            // history includes the assistant reply.
            if let Some(arr) = messages.as_array_mut() {
                arr.push(msg.clone());
            }
            on_round(messages);
            return Ok(AgentTurn { resp, message: msg.clone() });
        };

        // Append the assistant message (with tool_calls) verbatim.
        messages.as_array_mut().unwrap().push(msg.clone());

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
            let (text, image) = agent_media::tool_result_parts(&result, RESULT_CAP);
            messages.as_array_mut().unwrap().push(json!({
                "role": "tool",
                "tool_call_id": tool_id,
                "content": text,
            }));
            if let Some(img) = image {
                round_images.push(img);
            }
        }
        // 本轮 tool 消息发完再附图：中间插 user 消息会让严格上游 400。
        for (note, url) in round_images.drain(..) {
            push_image_turn(messages, &note, &url);
        }
        on_round(messages);
    }
    Err(format!("tool loop exceeded {MAX_TOOL_ROUNDS} rounds"))
}

/// Payload pushed to the UI channel while a chat turn streams.
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StreamEvent {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub text: String,
    /// Tool name for `progress` events (running / done / error / round).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// Lifecycle state for `progress` events.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

/// One non-streaming agent turn for the in-app chat: loads the gateway
/// settings, injects the system prompt, runs the tool loop, and returns the
/// final assistant message content. When `session_id` is set, the turn's
/// history is persisted to that multi-session (item 6) and its scope is
/// injected into the system prompt.
pub(crate) async fn agent_turn(
    messages: Vec<Value>,
    session_id: Option<String>,
) -> Result<Value, String> {
    let s = settings::load().map_err(|e| e.to_string())?;
    let Some(gw) = s.ai_gateway else {
        return Err("AI gateway is not configured — set it in Settings → AI Gateway".into());
    };
    if !gw.enabled {
        return Err("AI gateway is disabled".into());
    }
    let prefs = s.agent_prefs.unwrap_or_default();
    let scope_hint = session_scope_hint(session_id.as_deref());
    let up = Upstream {
        base_url: gw.base_url.clone(),
        api_key: gw.api_key.clone(),
        model: gw.model.clone(),
    };
    let client = upstream_client(&up.base_url);

    let mut msgs = json!(messages);
    let has_system = msgs
        .as_array()
        .and_then(|a| a.first())
        .map(|m| m.get("role").and_then(|r| r.as_str()) == Some("system"))
        .unwrap_or(false);
    if !has_system {
        let sys = format!("{}{}", system_prompt(&prefs), scope_hint);
        msgs.as_array_mut().unwrap().insert(0, json!({ "role": "system", "content": sys }));
    }
    // 用户可能带图片/文件进来：先清洗（超限降级、未知块丢弃）。
    agent_media::sanitize_messages(&mut msgs);
    compress_history(&mut msgs, &up, &client).await;
    let turn = run_tool_loop(&mut msgs, &up, &client, |m| {
        persist_session(session_id.as_deref(), m)
    })
    .await?;
    Ok(turn.message.get("content").cloned().unwrap_or(Value::Null))
}

/// Streamed turn for the in-app chat. Same gateway/tool loop as
/// `agent_turn`, but the upstream is requested with `stream: true` and every
/// content delta is pushed to `on_event` as a token so the UI can render a
/// typewriter effect. Returns the final assistant message content; when
/// `session_id` is set the running history is persisted to that session.
pub(crate) async fn agent_turn_stream<F>(
    messages: Vec<Value>,
    session_id: Option<String>,
    mut on_event: F,
) -> Result<Value, String>
where
    F: FnMut(StreamEvent),
{
    let s = settings::load().map_err(|e| e.to_string())?;
    let Some(gw) = s.ai_gateway else {
        return Err("AI gateway is not configured - set it in Settings - AI Gateway".into());
    };
    if !gw.enabled {
        return Err("AI gateway is disabled".into());
    }
    let prefs = s.agent_prefs.unwrap_or_default();
    let scope_hint = session_scope_hint(session_id.as_deref());
    let up = Upstream {
        base_url: gw.base_url.clone(),
        api_key: gw.api_key.clone(),
        model: gw.model.clone(),
    };
    let client = upstream_client(&up.base_url);

    let mut msgs = json!(messages);
    let has_system = msgs
        .as_array()
        .and_then(|a| a.first())
        .map(|m| m.get("role").and_then(|r| r.as_str()) == Some("system"))
        .unwrap_or(false);
    if !has_system {
        let sys = format!("{}{}", system_prompt(&prefs), scope_hint);
        msgs.as_array_mut().unwrap().insert(0, json!({ "role": "system", "content": sys }));
    }
    agent_media::sanitize_messages(&mut msgs);
    compress_history(&mut msgs, &up, &client).await;

    // Persist the user's request before the first upstream call: while a
    // long reply streams the session file would otherwise stay empty until
    // the turn finishes, so switching sessions mid-turn would show a blank
    // history. Each completed tool round and the final reply re-persist.
    persist_session(session_id.as_deref(), &msgs);

    for round in 0..MAX_TOOL_ROUNDS {
        on_event(StreamEvent {
            kind: "progress",
            text: format!("round {}/{}", round + 1, MAX_TOOL_ROUNDS),
            tool: None,
            status: Some("round".to_string()),
        });
        let mut round_images: Vec<(String, String)> = Vec::new();
        let resp = match call_upstream_stream(&up, &msgs, &client, |tok| {
            on_event(StreamEvent {
                kind: "token",
                text: tok.to_string(),
                tool: None,
                status: None,
            });
        })
        .await
        {
            Ok(v) => v,
            Err(e) => return Err(agent_media::media_error_hint(&msgs, &e)),
        };
        let msg = match first_choice(&resp) {
            Ok(m) => m.clone(),
            Err(e) => return Err(agent_media::media_error_hint(&msgs, &e)),
        };
        let tool_calls = msg.get("tool_calls").and_then(|t| t.as_array()).cloned();
        let Some(calls) = tool_calls else {
            // Final answer — append it so persistence includes the reply.
            if let Some(arr) = msgs.as_array_mut() {
                arr.push(msg.clone());
            }
            persist_session(session_id.as_deref(), &msgs);
            return Ok(msg.get("content").cloned().unwrap_or(Value::Null));
        };
        msgs.as_array_mut().unwrap().push(msg.clone());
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
            on_event(StreamEvent {
                kind: "progress",
                text: format!("running: {name}"),
                tool: Some(name.clone()),
                status: Some("running".to_string()),
            });
            let result = match exec_tool(&name, &parsed).await {
                Ok(v) => {
                    on_event(StreamEvent {
                        kind: "progress",
                        text: format!("done: {name}"),
                        tool: Some(name.clone()),
                        status: Some("done".to_string()),
                    });
                    v.to_string()
                }
                Err(e) => {
                    on_event(StreamEvent {
                        kind: "progress",
                        text: format!("error: {name}: {e}"),
                        tool: Some(name.clone()),
                        status: Some("error".to_string()),
                    });
                    json!({ "error": e }).to_string()
                }
            };
            let (text, image) = agent_media::tool_result_parts(&result, RESULT_CAP);
            msgs.as_array_mut().unwrap().push(json!({
                "role": "tool",
                "tool_call_id": tool_id,
                "content": text,
            }));
            if let Some(img) = image {
                round_images.push(img);
            }
        }
        for (note, url) in round_images.drain(..) {
            push_image_turn(&mut msgs, &note, &url);
        }
        persist_session(session_id.as_deref(), &msgs);
    }
    Err(format!("tool loop exceeded {MAX_TOOL_ROUNDS} rounds"))
}

/// Human hint injected when the active chat session carries a scope label, so
/// the model keeps its decisions inside that profile / account group.
fn session_scope_hint(session_id: Option<&str>) -> String {
    let Some(id) = session_id else {
        return String::new();
    };
    match crate::sessions::get(id) {
        Ok(Some(session)) if !session.scope.trim().is_empty() => format!(
            "\nYou are working inside a chat session scoped to \"{}\". Keep all context, decisions and tool use within this scope; never mix in other accounts or projects.",
            session.scope
        ),
        _ => String::new(),
    }
}

/// Persist the current turn history into the session store (system prompt
/// stripped) every time a tool round completes, so a crash never loses the
/// conversation. No-op when no session id is attached.
fn persist_session(session_id: Option<&str>, msgs: &Value) {
    let Some(id) = session_id else { return };
    let arr: Vec<Value> = msgs
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|m| m.get("role").and_then(|r| r.as_str()) != Some("system"))
        .collect();
    // 图片只活在本次对话里：base64 落盘会让会话文件膨胀，而且每次请求都要
    // 重发一遍（历史和 token 都白烧）。落盘时换成占位文本。
    let stored = agent_media::strip_images_for_storage(&Value::Array(arr));
    if let Some(list) = stored.as_array() {
        let _ = crate::sessions::save_messages(id, list);
    }
}

/// Gateway status for the in-app chat UI: whether an upstream is configured
/// and enabled, plus the active model label.
pub(crate) fn gateway_status() -> Value {
    let gw = settings::load().ok().and_then(|s| s.ai_gateway);
    let configured = gw
        .as_ref()
        .map(|g| !g.base_url.trim().is_empty() && !g.model.trim().is_empty())
        .unwrap_or(false);
    json!({
        "configured": configured,
        "enabled": gw.as_ref().map(|g| g.enabled).unwrap_or(false),
        "base_url": gw.as_ref().map(|g| g.base_url.clone()).unwrap_or_default(),
        "model": gw.as_ref().map(|g| g.model.clone()).unwrap_or_default(),
        "api_key_set": gw.as_ref().map(|g| !g.api_key.is_empty()).unwrap_or(false),
    })
}

// ---- gateway diagnostics (settings page: test + model discovery) ----

/// Probe result: upstream round-trip latency and the model ids its
/// OpenAI-compatible `GET /models` endpoint exposes.
#[derive(Debug, serde::Serialize)]
pub struct GatewayTestResult {
    pub latency_ms: u64,
    /// Sorted, de-duplicated model ids. Empty when the upstream replied
    /// without a usable `data` array (the caller decides whether that is
    /// fatal — for a pure connection test it is not).
    pub models: Vec<String>,
}

/// Truncate an upstream error body to something alert-sized.
fn short(s: String) -> String {
    if s.chars().count() <= 300 {
        s
    } else {
        let cut: String = s.chars().take(300).collect();
        format!("{cut}… [truncated]")
    }
}

/// Resolve the upstream to probe. Explicit overrides (what the user typed in
/// the form, possibly not yet auto-saved) win; empty override or `None`
/// falls back to the saved settings. The API key override follows the same
/// "empty means keep the saved key" rule as `settings_save`.
fn effective_gateway(
    base_url: Option<String>,
    api_key: Option<String>,
) -> Result<(String, String), String> {
    let saved = settings::load()
        .map_err(|e| e.to_string())?
        .ai_gateway;
    let base = base_url
        .map(|b| b.trim().to_string())
        .filter(|b| !b.is_empty())
        .or_else(|| saved.as_ref().map(|g| g.base_url.clone()))
        .filter(|b| !b.is_empty())
        .ok_or_else(|| "AI gateway base URL is not configured".to_string())?;
    let key = api_key
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
        .or_else(|| saved.as_ref().map(|g| g.api_key.clone()))
        .unwrap_or_default();
    Ok((base, key))
}

/// Probe the configured upstream: `GET {base_url}/models` with the bearer
/// key. One call serves both the settings-page connection test (latency +
/// HTTP status) and model discovery (the `data[].id` list). Some relays do
/// not implement `/models`; their HTTP error is surfaced verbatim so the
/// user knows to fall back to typing the model id manually.
pub async fn gateway_test(
    base_url: Option<String>,
    api_key: Option<String>,
) -> Result<GatewayTestResult, String> {
    let (base, key) = effective_gateway(base_url, api_key)?;
    let client = upstream_client(&base);
    let url = format!("{}/models", base.trim_end_matches('/'));
    let started = std::time::Instant::now();
    let resp = client
        .get(&url)
        .bearer_auth(&key)
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    let latency_ms = started.elapsed().as_millis() as u64;
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("upstream {status}: {}", short(text)));
    }
    let v: Value = serde_json::from_str(&text)
        .map_err(|_| format!("upstream returned non-JSON: {}", short(text)))?;
    let mut models: Vec<String> = v
        .get("data")
        .and_then(|d| d.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m.get("id").and_then(|i| i.as_str()))
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default();
    models.sort();
    models.dedup();
    Ok(GatewayTestResult { latency_ms, models })
}

fn internal(e: String) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, e)
}

// ---- router ----
// Auth is applied by the caller: this router is nested under /v1 inside the
// protected (Bearer JWT) router in api.rs.

/// One-shot, tool-free completion for features that only want the model's
/// text (protocol analysis of captured packets, ...). No tool loop, no session
/// state: one request in, one answer out.
pub async fn simple_completion(system: &str, user: &str) -> Result<String, String> {
    let gw = settings::load()
        .map_err(|e| e.to_string())?
        .ai_gateway
        .ok_or_else(|| "AI 网关未配置".to_string())?;
    if !gw.enabled {
        return Err("AI 网关已关闭".to_string());
    }
    if gw.base_url.trim().is_empty() {
        return Err("AI 网关 base URL 未配置".to_string());
    }
    let url = format!("{}/chat/completions", gw.base_url.trim_end_matches('/'));
    // 不下发 temperature：推理类模型（o 系 / GPT-5 系等）只接受默认值，
    // 带上就 400；这条路径只需要一个稳定的 JSON 回答，没必要调温度。
    let body = json!({
        "model": gw.model,
        "messages": [
            { "role": "system", "content": system },
            { "role": "user", "content": user },
        ],
    });
    let client = upstream_client(&gw.base_url);
    let resp = client
        .post(&url)
        .bearer_auth(&gw.api_key)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("upstream request failed: {e:?}"))?;
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("upstream {status}: {}", cap(text)));
    }
    let v: Value =
        serde_json::from_str(&text).map_err(|e| format!("upstream returned invalid JSON: {e}"))?;
    let content = v
        .pointer("/choices/0/message")
        .map(assistant_text)
        .unwrap_or_default();
    if content.trim().is_empty() {
        return Err(format!(
            "upstream returned an empty completion: {}",
            cap(v.to_string())
        ));
    }
    Ok(content)
}

pub fn router() -> axum::Router {
    use axum::routing::post;
    axum::Router::new().route("/chat/completions", post(chat_completions))
}
