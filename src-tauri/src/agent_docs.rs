//! Agent documentation index (文档索引导入).
//!
//! The built-in assistant used to carry only a tiny hard-coded "tool_index".
//! This module turns that into a real, searchable documentation store:
//!  - a set of BUILT-IN knowledge documents (common errors → locate → fix),
//!  - plus user-imported documents (titles + markdown/text bodies) persisted
//!    under `<config_root>/docs/<id>.json`,
//!  - keyword search (`docs_search`) so the Agent can locate an exact fix
//!    instead of guessing.
//!
//! Exposed to: Tauri commands (settings UI), the local REST API
//! (`/agents/docs`), the MCP server and the OpenAI tool loop (`docs_search`).

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocEntry {
    /// Stable id. Builtin entries use "builtin-<n>"; imported ones
    /// "doc-<timestamp>-<seq>".
    pub id: String,
    pub title: String,
    /// Free-form category, e.g. "启动", "代理", "AI 网关", "网络拦截".
    #[serde(default)]
    pub category: String,
    /// Search keywords, e.g. ["socks5h", "401", "cookie"].
    #[serde(default)]
    pub tags: Vec<String>,
    /// Body: plain text or Markdown, searched as-is.
    pub content: String,
    /// "builtin" | "user".
    #[serde(default = "default_source")]
    pub source: String,
    #[serde(default)]
    pub added_at: String,
}

fn default_source() -> String {
    "user".to_string()
}

fn docs_dir() -> Result<PathBuf> {
    let dir = crate::store::config_root()?.join("docs");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Where the imported documents live, one `<id>.json` each.
fn user_docs_dir() -> Result<PathBuf> {
    let dir = docs_dir()?.join("user");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// A fresh, reasonably unique id for an imported document.
fn new_id() -> String {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("doc-{ms}-{:04}", rand_tail())
}

/// Cheap per-call random suffix; good enough for id uniqueness, no RNG dep.
fn rand_tail() -> u32 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    n % 10000
}

fn now_iso() -> String {
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Seconds since epoch is stable and sortable; keep the shape readable.
    format!("{d}")
}

// ---- built-in knowledge documents ----
//
// These mirror real bugs we diagnosed in this repo (engine lock, socks5h
// silent drop, temporary-profile DELETE 500, chain proxy, CDP injection,
// net-rule interception, AI gateway 401, system-proxy IP detection…) so the
// Agent can quote an exact next step instead of guessing.

fn builtin_docs() -> Vec<DocEntry> {
    macro_rules! doc {
        ($id:expr, $title:expr, $cat:expr, $tags:expr, $content:expr) => {
            DocEntry {
                id: $id.to_string(),
                title: $title.to_string(),
                category: $cat.to_string(),
                tags: $tags.iter().map(|s| s.to_string()).collect(),
                content: $content.to_string(),
                source: "builtin".to_string(),
                added_at: "".to_string(),
            }
        };
    }
    vec![
        doc!(
            "builtin-1",
            "引擎解压失败 / os error 32（文件被占用）",
            "启动",
            ["engine", "os error 32", "解压", "占用", "extract"],
            "现象：启动环境时报 `i/o error: 另一个程序正在使用此文件 / os error 32 (engine extract)`。\n原因：引擎 zip 仍被占用，通常是另一个窗口/安装程序正在启动，或杀毒软件正在扫描。\n处理：1) 关闭其它已启动的浏览器窗口后重试；2) 到「引擎」页面看是否有卡住的引擎，重新下载/校验；3) 加白目录或稍等杀毒扫描完成。"
        ),
        doc!(
            "builtin-2",
            "profile is not running with CDP",
            "自动化",
            ["CDP", "not running", "页面工具", "navigate"],
            "现象：调用 navigate/click/fill/wait_for/extract 等页面工具时报 `profile is not running with CDP`。\n原因：页面级工具要求环境已启动浏览器并开启 CDP。\n处理：先 start_profile，再用 list_running 确认 CDP 可用（有 http_url），之后才能调用页面工具。"
        ),
        doc!(
            "builtin-3",
            "代理测试失败 / connection refused",
            "代理",
            ["proxy", "connection refused", "测速失败", "认证"],
            "现象：代理测速返回失败或 `connection refused`。\n原因：代理离线、认证信息错误，或端口被防火墙拦截。\n处理：1) 用 test_proxy 单独测该代理；2) 检查 host:port:user:pass 格式；3) 换协议重试（http vs socks5）；4) 确认本地网络能连通该端口。"
        ),
        doc!(
            "builtin-4",
            "socks5h:// 导入被静默丢弃",
            "代理",
            ["socks5h", "导入", "静默丢弃", "解析"],
            "现象：粘贴形如 `socks5h://host:port` 的代理批量导入后，这一行悄悄消失，界面没有任何报错。\n原因：历史上导入解析只认 socks5://、http://、https://，socks5h:// 没有对应分支，解析失败的行被静默跳过。\n处理：新版已兼容 socks5h://（等价于 socks5://，DNS 走代理）；如仍导入失败，请先手动把协议换成 socks5:// 再导入，并用批量解析按钮确认每行都被识别。"
        ),
        doc!(
            "builtin-5",
            "wait_for 超时 / 元素找不到",
            "自动化",
            ["wait_for", "timeout", "element not found", "超时"],
            "现象：wait_for 一直超时返回 not found。\n原因：页面选择器变了、页面加载慢，或元素在 iframe 里。\n处理：1) 增大 timeout_ms；2) 先用 get_content 看当前 DOM 确认选择器；3) 检查是否在 iframe/弹层中，需要先切换。"
        ),
        doc!(
            "builtin-6",
            "AI 网关 401/403 / upstream request failed",
            "AI 网关",
            ["401", "403", "AI", "gateway", "upstream"],
            "现象：助手回复报 `upstream request failed / 401 / 403`。\n原因：AI 网关的 base_url、api_key 或 model 配置不对，或上游服务商欠费/限流。\n处理：到「设置 → AI 网关」核对 Base URL、API Key、模型名；确认密钥有额度；如用中转，确认中转地址支持该模型。"
        ),
        doc!(
            "builtin-7",
            "Cookie 状态 empty / 登录态失效",
            "账号",
            ["cookie", "empty", "过期", "登录态"],
            "现象：账号健康度显示 cookie_status = empty，或登录态过期提醒触发。\n原因：环境里没有该账号域名的 Cookie 快照，或登录已过期。\n处理：打开该环境手动登录一次并保存 Cookie；或用 set_cookies 写入；再用 account_check_cookies 复核。"
        ),
        doc!(
            "builtin-8",
            "batch_stop / stop_all 等待确认",
            "批量",
            ["batch_stop", "stop_all", "确认", "awaiting_confirmation"],
            "现象：批量停止返回 `{status: awaiting_confirmation, confirm_token}`，窗口并没有关。\n原因：破坏性操作会先挂起，等你在界面点确认对话框。\n处理：提示用户在应用里点击确认弹窗，然后用 list_running 复核，确认全部关闭前不要声称已经停止。"
        ),
        doc!(
            "builtin-9",
            "REST API 鉴权 401（明明复制了密钥）",
            "API",
            ["401", "鉴权", "API key", "Bearer", "token"],
            "现象：外部调用本地 API 返回 401，明明从设置页复制了密钥。\n原因：通常不是密钥字符错了，而是请求头格式/路径不对，或生成密钥后又被重新生成过（旧 token 立即作废）。\n处理：1) 确认请求头是 `Authorization: Bearer <token>`；2) 确认在设置页重新生成过 token——重生成会立刻作废旧值，需复制新值；3) 本地 API 仅监听 127.0.0.1，确认访问地址为本机。"
        ),
        doc!(
            "builtin-10",
            "MCP 连接失败",
            "MCP",
            ["MCP", "连接失败", "token", "stdio"],
            "现象：MCP 客户端（Claude/Cursor 等）连不上，或工具调用报错。\n原因：MCP 服务端需要本地 API 正在监听且 Bearer token 正确。\n处理：1) 在「设置 → 自动化 API」确认 API 服务已启用并记录端口；2) 用设置页复制的 token 配置 MCP 环境变量 FORXY_TOKEN；3) 先 curl http://127.0.0.1:<port>/health 看是否通。"
        ),
        doc!(
            "builtin-11",
            "系统代理识别不出真实 IP",
            "网络",
            ["系统代理", "IP", "出口", "检测"],
            "现象：设置了系统代理（设为前置/上游代理）后，IP 检测仍显示本机 IP，或显示的不是代理出口 IP。\n原因：IP/归属地检测必须真正把流量从代理出口发出才准确；如果检测走了直连或浏览器没走代理，就会显示真实 IP。\n处理：用系统代理出口 IP 检测功能（system_proxy_geo / 引导页 IP 检测）验证；确认窗口的网络链路里系统代理确实作为前置代理生效（链路图标显示：本地 → 系统代理 → 环境代理 → 目标）；如显示的是真实 IP，检查代理是否可用。"
        ),
        doc!(
            "builtin-12",
            "链式连接 / 前置代理",
            "网络",
            ["链式", "前置代理", "系统代理", "链路"],
            "场景：想让系统代理（或设置里的网络环境）作为前置代理，环境代理作为出口。\n用法：在「设置 → 网络环境」选择本地/系统/自定义代理；本地=直连网络→环境代理→目标；系统=系统代理作为前置→环境代理→目标。UI 上每个窗口会显示网络链路图标，鼠标悬停可查看每一跳的网络环境。\n注意：环境自身绑定代理时，链路为 前置代理 → 环境代理 → 目标；未绑定代理时，链路为 前置代理 → 目标。"
        ),
        doc!(
            "builtin-13",
            "网络拦截规则（B）不生效",
            "网络拦截",
            ["net-rule", "拦截", "改写", "response"],
            "现象：在「网络拦截」页配置了规则但请求没有被拦/改。\n原因：规则按 profile 生效，且要求：1) 规则 url 通配符与目标匹配；2) 环境正在运行；3) block/request/response 至少有一项有效。\n处理：1) 确认规则挂在正确的环境上；2) 用 `*` 或更宽的通配符先验证；3) 修改 body/响应必须在规则里写 response.mock 或 response.body；4) 规则改动后重新访问目标页面。"
        ),
        doc!(
            "builtin-14",
            "引擎级注入 init script（A）不生效",
            "网络拦截",
            ["init-script", "注入", "引擎级", "A 方案"],
            "现象：配置了引擎级注入脚本但页面没变化。\n原因：引擎级注入在当前文档立即执行、并在后续每次导航时重放；脚本需是完整可执行的 JS，且环境需已启动。\n处理：1) 确认脚本注入到正确的环境；2) 重新加载页面触发重放；3) 用控制台/页面内检测验证 window.__fxNet 等挂载对象是否存在；4) 本会话内重开环境会自动重放已注册脚本。"
        ),
        doc!(
            "builtin-15",
            "临时 Profile 删除报 500",
            "API",
            ["temporary", "DELETE", "500", "临时环境"],
            "现象：删除临时环境时 API 返回 500，日志是 `read ...profiles/<id>.json` 找不到文件。\n原因：临时环境停止后由内部跟踪器自动清理，文件已删除，再走 DELETE 收尾时读不到。\n处理：无需处理——临时环境已自动清理，功能不受影响；新版 API 对已不存在的临时环境返回 already_gone 而不是 500。若客户端重复重试，可在收到 already_gone 后停止重试。"
        ),
        doc!(
            "builtin-16",
            "指纹检测/审计怎么看",
            "指纹",
            ["指纹", "audit", "检测", "coherence"],
            "用途：检查环境的指纹一致性，是否泄漏真实信息。\n用法：选择环境 → 「指纹检测/审计」会给出评分与问题清单（WebRTC 泄漏、时区、UA、Canvas 噪声等）；fix_fingerprint 可重新生成指纹，然后重启环境生效。\n注意：时区若选 Auto，来自代理提供方元数据，不保证等于当前出口 IP 的时区；如需严格一致，请在驱动侧用 Emulation.setTimezoneOverride 兜底（即 FORXY_GEOIP_OVERRIDE 的能力）。"
        ),
        doc!(
            "builtin-17",
            "协议重放 replay_run 怎么用 / 报错修复",
            "自动化",
            ["replay", "重放", "协议", "template", "sign", "参数加密"],
            "用途：把抓包得到的接口在环境自己的页面会话里重放，自动带上指纹/代理/登录态三件套，用于注册、AI 对话等协议操作。\n用法：1) 用 replay_list 查看已保存模板；2) 用 replay_run 传 template_id（或内联传 method+url）在指定环境上执行；3) 返回 {ok, status, headers, body, auth_required, time_ms, attempt}，ok=false 表示断言未过。\n常见问题：1) 报 `profile is not running with CDP` → 先 start_profile 再重放；2) 接口要 sign/时间戳 → 在模板的 params_js 里用 JS 计算，或用 vars 传参数；3) 验证码 → 用模板的 captcha_js 接打码平台；4) 返回 auth_required=true / 401/302 → 登录态过期，先补 Cookie 再重试；5) 模板不存在 → 先 replay_list 核对 template_id。"
        ),
        doc!(
            "builtin-18",
            "省流模式（data-saver）怎么用 / 页面图片不显示",
            "网络拦截",
            ["省流", "save-data", "省流量", "图片拦截", "images"],
            "用途：按资源类型拦截大流量下载（图片，可叠加视频/字体），脚本、样式、XHR/Fetch、文档与 WebSocket 永不拦截，页面功能不受影响，适合省流/低带宽场景。\n用法：在环境的「网络环境」区域选择省流模式：关闭（加载全部）/ 图片 / 图片+视频 / 图片+视频+字体；也可用 set_save_data_mode(profile_id, mode) 让助手切换，get_save_data_mode 查询当前状态。\n常见问题：1) 页面图片空白 → 模式拦掉了 Image，切回「关闭」或调低档位；2) 图形验证码/滑块背景不显示 → 拦图片会把验证码图片一起拦掉，验证码页面请临时切回「关闭」；3) 改模式不生效 → 该环境需正在运行，且模式改动即时热应用；4) 环境重启后仍生效 → 模式已持久化到环境配置，启动时自动重放。"
        ),
        
doc!(
            "builtin-19",
            "项目（共享缓存+指纹模板）怎么用 / 批量注册省流量（自动创建与回收）",
            "共享缓存",
            ["项目", "project", "共享缓存", "disk-cache", "批量", "指纹模板", "save-data", "ttl", "自动创建", "自动删除", "全局缓存", "public cache", "global-cache", "projects_delete", "projects_cache_stats"],
            "用途：把一批 profile 归入一个项目，共享同一份 CDN 磁盘缓存（chatgpt.com/cdn/assets 等公开 JS/CSS 只下载一次，跨 profile 命中，单次可省 50-70% 流量）；项目可绑定指纹模板，批量新建时每个 profile 用同一「平台+版本+时区」组合，也可不绑定（每个 profile 独立随机指纹）。
用法：1) 在「项目」页新建项目，可选绑定指纹模板、设置最大并发、缓存容量（MB）与闲置自动删除时长；2) API/Agent 创建 profile 时直接传 project_id 或 project_name —— 项目不存在会自动创建（同一 project_id 重复调用幂等复用并刷新保活；ttl_seconds 默认 1800 秒，传 0 则永久保留），auto 创建的项目闲置超过 TTL 会被连同缓存自动删除；3) 用「创建 N 个 profiles」或 profile_create_in_project / create_project_profiles 批量建号，创建项目内 profile 时仍可同时传 proxy（与普通创建一致，代理会绑定到该 profile）；4) 启动项目内 profile 时自动挂载共享磁盘缓存，容量按当前并发实时分片（有效片数 = min(运行中数量, 最大并发)），缓存命中后省流模式的拦截压力也同步下降。
全局公共缓存：除项目级分片缓存外，白名单公开 CDN 静态资源（当前为 https://chatgpt.com/cdn/ 下的 JS/CSS/字体/图片，严格限定 GET + 静态类型 + 无 Set-Cookie + 静态 Content-Type）还会写入跨项目共享的 global-cache——只要任意项目/账号下载过一次，之后所有 profile 都直接命中，即使项目被自动删除也不影响已缓存的公开资源。命中时由代理层直接合成响应（不触网），仍会走正常的规则/省流拦截逻辑（规则优先于缓存）。查询/清理：REST GET /projects/cache-stats、DELETE /projects/cache；Agent/MCP 用 projects_cache_stats / projects_cache_clear 工具。命中率、已省流量、磁盘占用在「项目」页顶部实时展示。缓存默认 7 天过期自动清理。
删除：
删除：REST API 用 DELETE /projects/{id}，Agent/MCP 用 projects_delete 工具（projects_list 先查 id）；删除会把项目内 profile 解绑为独立 profile，并连同缓存目录一起删除；项目内有运行中 profile 时会拒绝删除。
安全：共享的只是公开 HTTP 响应缓存；Cookie/登录态/localStorage 仍按 profile 独立存放，不跨 profile 共享，不暴露账号关联。
常见问题：1) 想省流但不想同指纹 → 项目不绑模板即可，缓存照常共享；2) 项目容量上限 → 超出的 profile 退化为内存缓存，不影响功能，只影响命中率；3) 项目被自动删除 → 项目闲置超过 TTL 会被清理（含缓存），需要长期保留时把 TTL 设为 0（永久）或持续使用刷新保活；4) 全局缓存与项目缓存的关系 → 两者独立：项目缓存隔离在各自目录（删除项目即删除），全局缓存是所有项目共享的公开 CDN 资源（删除项目不影响）。"
        ),
    ]
}

// ---- list / add / remove / search ----

/// All documents: builtin knowledge + user imports (alphabetical by id).
pub fn list() -> Result<Vec<DocEntry>> {
    let mut all = builtin_docs();
    let dir = user_docs_dir()?;
    let mut names: Vec<PathBuf> = fs::read_dir(&dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().map(|x| x == "json").unwrap_or(false))
        .collect();
    names.sort();
    for path in names {
        let text = fs::read_to_string(&path)?;
        if let Ok(doc) = serde_json::from_str::<DocEntry>(&text) {
            all.push(doc);
        }
    }
    Ok(all)
}

/// Create or replace an imported document. `id` empty → new entry.
pub fn save_entry(
    id: &str,
    title: &str,
    category: &str,
    tags: &[String],
    content: &str,
) -> Result<DocEntry> {
    let title = title.trim();
    if title.is_empty() {
        return Err(anyhow!("title must not be empty"));
    }
    let content = content.trim();
    if content.is_empty() {
        return Err(anyhow!("content must not be empty"));
    }
    let id = if id.trim().is_empty() {
        new_id()
    } else {
        id.trim().to_string()
    };
    if id.starts_with("builtin-") {
        return Err(anyhow!("builtin documents are read-only"));
    }
    let doc = DocEntry {
        id: id.clone(),
        title: title.to_string(),
        category: category.trim().to_string(),
        tags: tags.iter().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect(),
        content: content.to_string(),
        source: "user".to_string(),
        added_at: now_iso(),
    };
    let path = user_docs_dir()?.join(format!("{id}.json"));
    crate::store::atomic_write(&path, serde_json::to_string_pretty(&doc)?.as_bytes())
        .with_context(|| {
            format!("write doc {id}")
        })?;
    Ok(doc)
}

/// Remove an imported document. Builtin entries cannot be removed.
pub fn remove(id: &str) -> Result<bool> {
    if id.starts_with("builtin-") {
        return Err(anyhow!("builtin documents are read-only"));
    }
    let path = user_docs_dir()?.join(format!("{id}.json"));
    if !path.exists() {
        return Err(anyhow!("document not found: {id}"));
    }
    fs::remove_file(&path)?;
    Ok(true)
}

/// Ranked keyword search over title/category/tags/content.
/// Returns up to `limit` hits with a short matching snippet.
pub fn search(query: &str, limit: usize) -> Result<Value> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        let all = list()?;
        return Ok(json!({
            "query": "",
            "count": all.len(),
            "results": all,
        }));
    }
    let needles: Vec<&str> = q.split_whitespace().collect();
    let mut scored: Vec<(usize, DocEntry)> = Vec::new();
    let all = list()?;
    for doc in all {
        let hay = format!(
            "{} {} {} {}",
            doc.title.to_lowercase(),
            doc.category.to_lowercase(),
            doc.tags.join(" ").to_lowercase(),
            doc.content.to_lowercase()
        );
        let mut score = 0usize;
        for n in &needles {
            let c = hay.matches(n).count();
            if c == 0 {
                score = 0;
                break;
            }
            score += c;
        }
        if score > 0 {
            // Title/category matches outrank body-only matches.
            if doc.title.to_lowercase().contains(&needles[0]) {
                score += 10;
            }
            if doc.category.to_lowercase().contains(&needles[0]) {
                score += 5;
            }
            scored.push((score, doc));
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    scored.truncate(limit.max(1));

    let results: Vec<Value> = scored
        .into_iter()
        .map(|(score, doc)| {
            let mut v = serde_json::to_value(&doc).unwrap_or(Value::Null);
            if let Value::Object(map) = &mut v {
                map.insert("score".to_string(), json!(score));
                map.insert("snippet".to_string(), json!(snippet(&doc.content, &q, 240)));
            }
            v
        })
        .collect();
    Ok(json!({
        "query": query,
        "count": results.len(),
        "results": results,
    }))
}

fn snippet(content: &str, query: &str, max_chars: usize) -> String {
    let lower = content.to_lowercase();
    let needle = query.split_whitespace().next().unwrap_or("");
    let start = if needle.is_empty() {
        0
    } else {
        lower.find(needle).unwrap_or(0)
    };
    let start = start.saturating_sub(40);
    let mut s: String = content.chars().skip(start).take(max_chars).collect();
    if start > 0 {
        s = format!("…{s}");
    }
    if content.chars().count() > start + max_chars {
        s.push('…');
    }
    s
}

// ---- tests ----

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store;

    #[test]
    fn builtin_docs_are_searchable() {
        let all = builtin_docs();
        assert!(all.len() >= 10);
        // every builtin has non-empty title + content
        for d in &all {
            assert!(!d.title.is_empty());
            assert!(!d.content.is_empty());
        }
    }

    #[test]
    fn search_finds_socks5h_doc() {
        let out = search("socks5h", 5).unwrap();
        let results = out["results"].as_array().unwrap();
        assert!(!results.is_empty());
        assert!(results[0]["title"].as_str().unwrap().contains("socks5h"));
    }

    #[test]
    fn save_remove_roundtrip() {
        // Redirect the config dir before touching disk so this test never
        // writes user docs into the real `%APPDATA%/forxybrowser/docs`.
        let _serial = store::DATA_ROOT_TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let dir = std::env::temp_dir().join(format!(
            "forxy-agent-docs-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        store::set_config_root_for_test(Some(dir.clone()));

        // Use a throwaway id; the real id is generated by the module.
        let doc = save_entry(
            "",
            "测试文档",
            "测试",
            &["t1".to_string(), "t2".to_string()],
            "body text about upstream 401 proxy",
        )
        .unwrap();
        assert_eq!(doc.source, "user");
        let listed = list().unwrap();
        assert!(listed.iter().any(|d| d.id == doc.id));

        let found = search("upstream", 5).unwrap();
        assert!(found["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == doc.id));

        assert!(remove(&doc.id).unwrap());
        assert!(!list().unwrap().iter().any(|d| d.id == doc.id));
        // removal of missing / builtin is an error, not a silent no-op
        assert!(remove(&doc.id).is_err());
        assert!(remove("builtin-1").is_err());

        store::set_config_root_for_test(None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
