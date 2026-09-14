//! Captcha solving pipeline (验证码闭环 · M0 打码平台层).
//!
//! Mirrors docs/captcha-architecture.md L1 layer:
//!   - unified `CaptchaProvider` trait: create task -> poll -> result
//!   - built-in adapters: 2Captcha (Text/ReCaptchaV2) + CapSolver
//!     (ReCaptchaV2/V3/HCaptcha/Turnstile + ImageToText)
//!   - pipeline: try providers in `pipeline_order`, degrade on failure,
//!     never fake a success
//!   - keys live in `<config_root>/captcha.json`, vault-sealed
//!
//! Out of scope for M0 (documented in the architecture doc):
//!   - L0 behavioural captchas (slider/click) -> return a clear error
//!   - L2 local OCR / L3 AI fallback / human-confirm dialog (M1)

use crate::store;
use anyhow::{anyhow, Context, Result};
use futures_util::FutureExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;
use tokio::time::sleep;

// ---- kinds ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CaptchaKind {
    Text,
    RecaptchaV2,
    RecaptchaV3,
    Hcaptcha,
    Turnstile,
    Slider,
    Click,
}

impl CaptchaKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            CaptchaKind::Text => "text",
            CaptchaKind::RecaptchaV2 => "recaptchav2",
            CaptchaKind::RecaptchaV3 => "recaptchav3",
            CaptchaKind::Hcaptcha => "hcaptcha",
            CaptchaKind::Turnstile => "turnstile",
            CaptchaKind::Slider => "slider",
            CaptchaKind::Click => "click",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "text" | "image" | "captcha" => Some(CaptchaKind::Text),
            "recaptchav2" | "recaptcha_v2" | "recaptcha-v2" => Some(CaptchaKind::RecaptchaV2),
            "recaptchav3" | "recaptcha_v3" | "recaptcha-v3" => Some(CaptchaKind::RecaptchaV3),
            "hcaptcha" => Some(CaptchaKind::Hcaptcha),
            "turnstile" | "cloudflare_turnstile" => Some(CaptchaKind::Turnstile),
            "slider" | "slide" => Some(CaptchaKind::Slider),
            "click" | "coordinates" => Some(CaptchaKind::Click),
            _ => None,
        }
    }
}

/// All kinds the UI can offer. Ordered roughly by expected usage.
pub fn kind_options() -> Vec<(&'static str, &'static str)> {
    vec![
        ("", "none — 不处理"),
        ("text", "图形字符码（图片 base64）"),
        ("recaptchav2", "reCAPTCHA v2"),
        ("recaptchav3", "reCAPTCHA v3"),
        ("hcaptcha", "hCaptcha"),
        ("turnstile", "Cloudflare Turnstile"),
        ("slider", "滑块（M1 行为型）"),
        ("click", "点选（M1 行为型）"),
    ]
}

// ---- task / result ----

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CaptchaTask {
    /// `CaptchaKind` string ("text" | "recaptchav2" | ...). Empty/unknown -> error.
    pub kind: String,
    /// Base64 image for Text/Click kinds (data URL or raw base64 accepted).
    pub image: Option<String>,
    pub site_key: Option<String>,
    pub page_url: Option<String>,
    /// Extra human instructions for the solver (e.g. "only 4 letters").
    pub text_instructions: Option<String>,
    #[serde(default)]
    pub min_score: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptchaResult {
    pub value: String,
    /// provider id that produced it ("2captcha" | "capsolver").
    pub source: String,
    pub kind: String,
    pub took_ms: u64,
    /// Outcome of a human-confirm step (M0: audit marker, UI in M1).
    pub confirmed: bool,
    pub record_id: String,
}

// ---- provider trait ----

/// Unified adapter contract. `solve()` runs create-task + poll until done or
/// timeout; `key` is the vault-stored API key for that provider.
pub trait CaptchaProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn display(&self) -> &'static str;
    fn solve<'a>(
        &'a self,
        task: &'a CaptchaTask,
        api_key: &'a str,
        timeout_secs: u64,
    ) -> Pin<Box<dyn Future<Output = Result<CaptchaResult>> + Send + 'a>>;
}

// ---- built-in adapters ----

#[derive(Default)]
pub struct TwoCaptcha;
#[derive(Default)]
pub struct CapSolver;

static TWO_CAPTCHA: TwoCaptcha = TwoCaptcha;
static CAPSOLVER: CapSolver = CapSolver;

impl CaptchaProvider for TwoCaptcha {
    fn id(&self) -> &'static str { "2captcha" }
    fn display(&self) -> &'static str { "2Captcha" }
    fn solve<'a>(
        &'a self,
        task: &'a CaptchaTask,
        api_key: &'a str,
        timeout_secs: u64,
    ) -> Pin<Box<dyn Future<Output = Result<CaptchaResult>> + Send + 'a>> {
        two_captcha_solve(task, api_key, timeout_secs).boxed()
    }
}

impl CaptchaProvider for CapSolver {
    fn id(&self) -> &'static str { "capsolver" }
    fn display(&self) -> &'static str { "CapSolver" }
    fn solve<'a>(
        &'a self,
        task: &'a CaptchaTask,
        api_key: &'a str,
        timeout_secs: u64,
    ) -> Pin<Box<dyn Future<Output = Result<CaptchaResult>> + Send + 'a>> {
        capsolver_solve(task, api_key, timeout_secs).boxed()
    }
}

pub fn all_providers() -> Vec<&'static dyn CaptchaProvider> {
    vec![&TWO_CAPTCHA, &CAPSOLVER]
}

pub fn provider_by_id(id: &str) -> Option<&'static dyn CaptchaProvider> {
    all_providers().into_iter().find(|p| p.id() == id)
}

/// Provider capabilities for the settings page / API docs.
#[derive(Debug, Clone, Serialize)]
pub struct ProviderInfo {
    pub id: &'static str,
    pub display: &'static str,
    pub kinds: Vec<&'static str>,
    pub needs_key: bool,
    pub key_masked: String,
}

pub fn provider_infos() -> Vec<ProviderInfo> {
    let prefs = load_prefs().unwrap_or_default();
    all_providers()
        .into_iter()
        .map(|p| ProviderInfo {
            id: p.id(),
            display: p.display(),
            kinds: p.supported_kinds().to_vec(),
            needs_key: true,
            key_masked: mask_key(prefs.keys.get(p.id()).map(|s| s.as_str()).unwrap_or("")),
        })
        .collect()
}

pub trait ProviderKinds {
    fn supported_kinds(&self) -> &'static [&'static str];
}
impl ProviderKinds for dyn CaptchaProvider {
    fn supported_kinds(&self) -> &'static [&'static str] {
        match self.id() {
            "2captcha" => &["text", "recaptchav2"],
            _ => &["text", "recaptchav2", "recaptchav3", "hcaptcha", "turnstile"],
        }
    }
}

// ---- pipeline ----

/// Solve a captcha through the configured pipeline. Never returns a fake
/// success: when every provider fails the error lists each failure.
pub async fn solve(task: &CaptchaTask) -> Result<CaptchaResult> {
    let prefs = load_prefs()?;
    let kind =
        CaptchaKind::parse(&task.kind).ok_or_else(|| anyhow!("未知验证码类型 `{}`", task.kind))?;
    validate_task(kind, task)?;

    let order = resolve_order(&prefs);
    let mut errors: Vec<String> = Vec::new();
    let mut tried = 0usize;
    for id in order {
        let Some(provider) = provider_by_id(id) else { continue };
        let key = prefs.keys.get(id).map(|s| s.as_str()).unwrap_or("");
        if key.is_empty() {
            errors.push(format!("{} 未配置 API key", provider.display()));
            continue;
        }
        tried += 1;
        match provider.solve(task, key, prefs.timeout_secs).await {
            Ok(mut res) => {
                // Human-confirm gate: M0 records the audit line; the dialog UI
                // lands with M1. `confirmed` stays false until then.
                if prefs.require_confirm {
                    append_confirmation(&res.record_id, false)?;
                }
                res.confirmed = !prefs.require_confirm;
                return Ok(res);
            }
            Err(e) => errors.push(format!("{}: {e}", provider.display())),
        }
    }
    if tried == 0 {
        Err(anyhow!("验证码管线为空：请在设置中启用至少一个打码平台并填写 API key"))
    } else {
        Err(anyhow!("打码平台全部失败 —— {}", errors.join("；")))
    }
}

/// Solve with one explicit provider (settings "Test" button).
pub async fn test(provider_id: &str, task: &CaptchaTask) -> Result<CaptchaResult> {
    let prefs = load_prefs()?;
    let provider =
        provider_by_id(provider_id).ok_or_else(|| anyhow!("未知打码平台 `{provider_id}`"))?;
    let key = prefs.keys.get(provider_id).map(|s| s.as_str()).unwrap_or("");
    if key.is_empty() {
        return Err(anyhow!("{} 尚未配置 API key", provider.display()));
    }
    let kind =
        CaptchaKind::parse(&task.kind).ok_or_else(|| anyhow!("未知验证码类型 `{}`", task.kind))?;
    validate_task(kind, task)?;
    provider.solve(task, key, prefs.timeout_secs).await
}

fn resolve_order(prefs: &CaptchaPrefs) -> Vec<&'static str> {
    let known: Vec<&'static str> = all_providers().iter().map(|p| p.id()).collect();
    if prefs.pipeline_order.is_empty() {
        return known;
    }
    let mut out = Vec::new();
    for id in &prefs.pipeline_order {
        if known.contains(&id.as_str()) && !out.contains(&id.as_str()) {
            out.push(Box::leak(id.clone().into_boxed_str()));
        }
    }
    for k in known {
        if !out.contains(&k) {
            out.push(k);
        }
    }
    out
}

fn validate_task(kind: CaptchaKind, task: &CaptchaTask) -> Result<()> {
    match kind {
        CaptchaKind::Text => {
            if task.image.as_deref().unwrap_or("").trim().is_empty() {
                return Err(anyhow!("图形字符码需要提供图片（base64）"));
            }
        }
        CaptchaKind::RecaptchaV2 | CaptchaKind::RecaptchaV3 | CaptchaKind::Hcaptcha | CaptchaKind::Turnstile => {
            if task.site_key.as_deref().unwrap_or("").trim().is_empty() {
                return Err(anyhow!("{} 需要 site key", kind.as_str()));
            }
            if task.page_url.as_deref().unwrap_or("").trim().is_empty() {
                return Err(anyhow!("{} 需要页面 URL", kind.as_str()));
            }
        }
        CaptchaKind::Slider | CaptchaKind::Click => {
            return Err(anyhow!(
                "{} 属于行为型验证码（M1 打码坐标 + 轨迹注入），M0 打码平台层暂不处理；协议重放场景请改用 reCAPTCHA/Turnstile 或 captcha_js",
                kind.as_str()
            ));
        }
    }
    Ok(())
}

// ---- 2Captcha adapter ----

async fn two_captcha_solve(task: &CaptchaTask, key: &str, timeout_secs: u64) -> Result<CaptchaResult> {
    let started = std::time::Instant::now();
    let kind = CaptchaKind::parse(&task.kind).ok_or_else(|| anyhow!("unknown kind"))?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .context("http client")?;

    // Create task.
    let mut form = HashMap::new();
    form.insert("key", key.to_string());
    form.insert("json", "1".to_string());
    match kind {
        CaptchaKind::Text => {
            let image = normalize_base64(task.image.as_deref().unwrap_or(""));
            form.insert("method", "base64".to_string());
            form.insert("body", image);
        }
        CaptchaKind::RecaptchaV2 => {
            form.insert("method", "userrecaptcha".to_string());
            form.insert("googlekey", task.site_key.clone().unwrap_or_default());
            form.insert("pageurl", task.page_url.clone().unwrap_or_default());
        }
        _ => return Err(anyhow!("2Captcha 不支持该类型（可用 CapSolver 或换类型）")),
    }
    let create: Value = client
        .post("https://2captcha.com/in.php")
        .form(&form)
        .send()
        .await
        .context("2captcha create")?
        .json()
        .await
        .context("2captcha create json")?;
    if create.get("status").and_then(Value::as_u64) != Some(1) {
        let err = create.get("request").and_then(Value::as_str).unwrap_or("unknown error");
        return Err(anyhow!("2Captcha 建任务失败: {err}"));
    }
    let task_id = create
        .get("request")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("2Captcha 未返回 task id"))?
        .to_string();

    // Poll.
    let mut last_err = String::new();
    loop {
        if started.elapsed() >= Duration::from_secs(timeout_secs) {
            return Err(anyhow!("2Captcha 超时（>{timeout_secs}s）；最后状态: {last_err}"));
        }
        sleep(Duration::from_secs(3)).await;
        let url = format!(
            "https://2captcha.com/res.php?key={}&action=get&id={}&json=1",
            key, task_id
        );
        let res: Value = client
            .get(&url)
            .send()
            .await
            .context("2captcha poll")?
            .json()
            .await
            .context("2captcha poll json")?;
        let status = res.get("status").and_then(Value::as_u64).unwrap_or(0);
        if status == 1 {
            let value = res
                .get("request")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            return Ok(CaptchaResult {
                value,
                source: "2captcha".to_string(),
                kind: kind.as_str().to_string(),
                took_ms: started.elapsed().as_millis() as u64,
                confirmed: false,
                record_id: format!("2captcha-{task_id}"),
            });
        }
        last_err = res
            .get("request")
            .and_then(Value::as_str)
            .unwrap_or("CAPCHA_NOT_READY")
            .to_string();
        if last_err != "CAPCHA_NOT_READY" {
            return Err(anyhow!("2Captcha 结果失败: {last_err}"));
        }
    }
}

// ---- CapSolver adapter ----

async fn capsolver_solve(task: &CaptchaTask, key: &str, timeout_secs: u64) -> Result<CaptchaResult> {
    let started = std::time::Instant::now();
    let kind = CaptchaKind::parse(&task.kind).ok_or_else(|| anyhow!("unknown kind"))?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .context("http client")?;

    let task_type = match kind {
        CaptchaKind::Text => Some("ImageToTextTask"),
        CaptchaKind::RecaptchaV2 => Some("ReCaptchaV2TaskProxyLess"),
        CaptchaKind::RecaptchaV3 => Some("ReCaptchaV3TaskProxyLess"),
        CaptchaKind::Hcaptcha => Some("HCaptchaTaskProxyLess"),
        CaptchaKind::Turnstile => Some("AntiTurnstileTaskProxyLess"),
        _ => return Err(anyhow!("CapSolver 不支持该类型")),
    }
    .unwrap();

    let mut inner = serde_json::Map::new();
    inner.insert("type".to_string(), json!(task_type));
    match kind {
        CaptchaKind::Text => {
            let image = normalize_base64(task.image.as_deref().unwrap_or(""));
            inner.insert("body".to_string(), json!(image));
            if let Some(inst) = task.text_instructions.as_deref().filter(|s| !s.trim().is_empty()) {
                inner.insert("module".to_string(), json!(inst.trim().to_string()));
            }
        }
        _ => {
            inner.insert("websiteURL".to_string(), json!(task.page_url.clone().unwrap_or_default()));
            inner.insert("websiteKey".to_string(), json!(task.site_key.clone().unwrap_or_default()));
            if kind == CaptchaKind::RecaptchaV3 {
                inner.insert("pageAction".to_string(), json!("verify"));
                if let Some(ms) = task.min_score {
                    inner.insert("minScore".to_string(), json!(ms));
                }
            }
        }
    }
    let create_body = json!({ "clientKey": key, "task": Value::Object(inner) });
    let create: Value = client
        .post("https://api.capsolver.com/createTask")
        .json(&create_body)
        .send()
        .await
        .context("capsolver create")?
        .json()
        .await
        .context("capsolver create json")?;
    if create.get("errorId").and_then(Value::as_i64) != Some(0) {
        let err = create
            .get("errorDescription")
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        return Err(anyhow!("CapSolver 建任务失败: {err}"));
    }
    let task_id = create
        .get("taskId")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("CapSolver 未返回 taskId"))?
        .to_string();

    // Poll.
    let mut last = String::new();
    loop {
        if started.elapsed() >= Duration::from_secs(timeout_secs) {
            return Err(anyhow!("CapSolver 超时（>{timeout_secs}s）；最后状态: {last}"));
        }
        sleep(Duration::from_secs(3)).await;
        let poll_body = json!({ "clientKey": key, "taskId": task_id });
        let res: Value = client
            .post("https://api.capsolver.com/getTaskResult")
            .json(&poll_body)
            .send()
            .await
            .context("capsolver poll")?
            .json()
            .await
            .context("capsolver poll json")?;
        if res.get("errorId").and_then(Value::as_i64) != Some(0) {
            let err = res
                .get("errorDescription")
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            return Err(anyhow!("CapSolver 结果失败: {err}"));
        }
        let status = res.get("status").and_then(Value::as_str).unwrap_or("");
        if status == "ready" {
            let sol = res.get("solution").cloned().unwrap_or_default();
            let value = sol
                .get("gRecaptchaResponse")
                .or_else(|| sol.get("token"))
                .or_else(|| sol.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if value.is_empty() {
                return Err(anyhow!("CapSolver ready 但 solution 中没有 token/text"));
            }
            return Ok(CaptchaResult {
                value,
                source: "capsolver".to_string(),
                kind: kind.as_str().to_string(),
                took_ms: started.elapsed().as_millis() as u64,
                confirmed: false,
                record_id: format!("capsolver-{task_id}"),
            });
        }
        last = status.to_string();
    }
}

fn normalize_base64(image: &str) -> String {
    let s = image.trim();
    if let Some((_, b)) = s.split_once(",") {
        return b.trim().to_string();
    }
    s.to_string()
}

// ---- prefs (vault-sealed, independent of settings.json so the two stores
// ---- don't fight) ----

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CaptchaPrefs {
    pub default_provider: String,
    pub require_confirm: bool,
    pub pipeline_order: Vec<String>,
    pub timeout_secs: u64,
    /// provider id -> API key (plaintext in memory, vault-sealed on disk).
    pub keys: HashMap<String, String>,
}

impl Default for CaptchaPrefs {
    fn default() -> Self {
        Self {
            default_provider: "2captcha".to_string(),
            require_confirm: false,
            pipeline_order: vec!["2captcha".to_string(), "capsolver".to_string()],
            timeout_secs: 90,
            keys: HashMap::new(),
        }
    }
}

/// Client-facing prefs: keys are masked ("abc***f12"), never returned fully.
#[derive(Debug, Clone, Serialize)]
pub struct CaptchaPrefsView {
    pub default_provider: String,
    pub require_confirm: bool,
    pub pipeline_order: Vec<String>,
    pub timeout_secs: u64,
    pub keys: HashMap<String, String>,
}

/// Save payload. `keys` with non-empty values overwrite; values starting with
/// "masked:" are ignored so the UI can echo back what it received.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CaptchaPrefsInput {
    pub default_provider: Option<String>,
    pub require_confirm: Option<bool>,
    pub pipeline_order: Option<Vec<String>>,
    pub timeout_secs: Option<u64>,
    pub keys: Option<HashMap<String, String>>,
}

pub fn prefs_path() -> Result<PathBuf> {
    Ok(store::config_root()?.join("captcha.json"))
}

fn load_prefs() -> Result<CaptchaPrefs> {
    let p = prefs_path()?;
    if !p.exists() {
        return Ok(CaptchaPrefs::default());
    }
    let body = crate::vault::read_text(&p)
        .or_else(|_| std::fs::read_to_string(&p))
        .unwrap_or_default();
    if body.trim().is_empty() {
        return Ok(CaptchaPrefs::default());
    }
    Ok(serde_json::from_str(&body).unwrap_or_default())
}

fn save_prefs(prefs: &CaptchaPrefs) -> Result<()> {
    let body = serde_json::to_string_pretty(prefs)?;
    crate::vault::write_text(&prefs_path()?, &body)?;
    Ok(())
}

pub fn prefs_view() -> Result<CaptchaPrefsView> {
    let prefs = load_prefs()?;
    let keys = prefs
        .keys
        .iter()
        .map(|(k, v)| (k.clone(), mask_key(v)))
        .collect();
    Ok(CaptchaPrefsView {
        default_provider: prefs.default_provider,
        require_confirm: prefs.require_confirm,
        pipeline_order: prefs.pipeline_order,
        timeout_secs: prefs.timeout_secs,
        keys,
    })
}

pub fn update_prefs(input: CaptchaPrefsInput) -> Result<CaptchaPrefsView> {
    let mut prefs = load_prefs()?;
    if let Some(v) = input.default_provider {
        if !v.trim().is_empty() {
            prefs.default_provider = v.trim().to_string();
        }
    }
    if let Some(v) = input.require_confirm {
        prefs.require_confirm = v;
    }
    if let Some(v) = input.pipeline_order {
        let cleaned: Vec<String> = v.into_iter().filter(|s| !s.trim().is_empty()).collect();
        if !cleaned.is_empty() {
            prefs.pipeline_order = cleaned;
        }
    }
    if let Some(v) = input.timeout_secs {
        if v >= 10 {
            prefs.timeout_secs = v;
        }
    }
    if let Some(keys) = input.keys {
        for (k, v) in keys {
            let k = k.trim().to_string();
            if k.is_empty() {
                continue;
            }
            let v = v.trim().to_string();
            if v.is_empty() || v.starts_with("masked:") {
                continue;
            }
            prefs.keys.insert(k, v);
        }
    }
    save_prefs(&prefs)?;
    prefs_view()
}

fn mask_key(key: &str) -> String {
    if key.is_empty() {
        return String::new();
    }
    if key.len() <= 6 {
        return format!("masked:{}", "*".repeat(key.len()));
    }
    format!("masked:{}***{}", &key[..3], &key[key.len() - 3..])
}

// ---- human-confirm audit (M0 record; dialog UI with M1) ----

pub fn append_confirmation(record_id: &str, approved: bool) -> Result<()> {
    let path = store::config_root()?.join("captcha_confirmations.jsonl");
    let line = serde_json::to_string(&json!({
        "at": chrono::Utc::now().to_rfc3339(),
        "record_id": record_id,
        "approved": approved,
    }))?;
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(f, "{line}")?;
    Ok(())
}

// ---- helpers for template replay (packet_replay.rs) ----

/// Build the pipeline task for a replay template. Text kinds need an image the
/// template cannot provide, so they return an explicit error directing the
/// operator to captcha_js or a token kind.
pub fn task_from_template(kind: &str, site_key: &str, page_url: &str) -> Result<CaptchaTask> {
    let k = CaptchaKind::parse(kind)
        .ok_or_else(|| anyhow!("unknown captcha type `{kind}`"))?;
    match k {
        CaptchaKind::Text => {
            return Err(anyhow!(
                "模板验证码为图形字符码：协议重放无法自动截取图片，请在模板 captcha_js 里接打码平台，或改用 reCAPTCHA/Turnstile"
            ));
        }
        CaptchaKind::Slider | CaptchaKind::Click => {
            return Err(anyhow!(
                "{} 属于行为型验证码（M1），模板重放暂不支持",
                k.as_str()
            ));
        }
        _ => {}
    }
    Ok(CaptchaTask {
        kind: k.as_str().to_string(),
        image: None,
        site_key: if site_key.trim().is_empty() {
            None
        } else {
            Some(site_key.trim().to_string())
        },
        page_url: if page_url.trim().is_empty() {
            None
        } else {
            Some(page_url.trim().to_string())
        },
        text_instructions: None,
        min_score: None,
    })
}
