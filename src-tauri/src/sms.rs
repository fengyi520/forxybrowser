//! SMS verification-code center (接码中心).
//!
//! Rents virtual phone numbers from an SMS-activation provider (5sim.net and
//! compatible), polls for incoming messages and extracts the verification
//! code. This is the receiving half of the captcha story — the
//! "短信/邮件验证码 → 走接码平台" branch, complementing the 打码平台/AI pipeline
//! in captcha-architecture.md.
//!
//! Design mirrors accounts.rs / packet_replay.rs: a write-through
//! vault-encrypted store at $CONFIG/sms_orders.json. Provider calls are thin
//! HTTP (reqwest, reuse the existing rustls client) unified behind plain
//! functions; a `provider` field keeps the door open for more platforms
//! (smspin / sms-activate / ...) later.

use anyhow::{anyhow, bail, Context, Result};
use chrono::Utc;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use crate::settings;
use crate::store;
use crate::vault;

/// Default 5sim API root.
pub const DEFAULT_BASE_URL: &str = "https://5sim.net/v1";

// ---- order status machine (5sim statuses + a local expiry) ----
pub const STATUS_PENDING: &str = "PENDING";
pub const STATUS_TEXT_RECEIVED: &str = "TEXT_RECEIVED";
pub const STATUS_FINISHED: &str = "FINISHED";
pub const STATUS_CANCELED: &str = "CANCELED";
pub const STATUS_TIMEOUT: &str = "TIMEOUT";
pub const STATUS_BANNED: &str = "BANNED";
/// Local-only: rented but no SMS arrived before expiry_secs.
pub const STATUS_EXPIRED: &str = "EXPIRED";

/// Statuses that still expect an SMS (auto-pollable).
pub const ACTIVE_STATUSES: [&str; 2] = [STATUS_PENDING, STATUS_TEXT_RECEIVED];

// ---- persisted model ----

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SmsMessage {
    pub sender: String,
    pub text: String,
    /// Extracted verification code (provider "code" field or local regex).
    pub code: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmsOrder {
    /// Local uuid — what the UI / commands / REST address.
    pub id: String,
    /// Provider order id (5sim numeric id as string).
    pub remote_id: String,
    pub provider: String,
    pub country: String,
    pub operator: String,
    pub product: String,
    pub phone: String,
    pub price: Option<f64>,
    pub status: String,
    pub sms: Vec<SmsMessage>,
    /// RFC3339 (UTC) local creation time.
    pub created_at: String,
    /// RFC3339 (UTC) — still active past this => EXPIRED.
    pub expires_at: String,
    pub updated_at: String,
    pub note: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SmsStore {
    pub orders: Vec<SmsOrder>,
}

impl SmsStore {
    fn path() -> Result<PathBuf> {
        Ok(store::config_root()?.join("sms_orders.json"))
    }

    pub fn load() -> Result<SmsStore> {
        let p = Self::path()?;
        if !p.exists() {
            return Ok(SmsStore::default());
        }
        let body = vault::read_text(&p).unwrap_or_default();
        if body.trim().is_empty() {
            return Ok(SmsStore::default());
        }
        let mut s: SmsStore = store::parse_json_or_backup(&p, &body)?;
        Self::mark_expired_if_needed(&mut s.orders);
        s.orders.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(s)
    }

    fn save(&self) -> Result<()> {
        let body = serde_json::to_string_pretty(self)?;
        vault::write_text(&Self::path()?, &body)?;
        Ok(())
    }

    fn get(id: &str) -> Result<SmsOrder> {
        Self::load()?
            .orders
            .into_iter()
            .find(|o| o.id == id)
            .ok_or_else(|| anyhow!("接码订单不存在"))
    }

    pub fn history() -> Result<Vec<SmsOrder>> {
        Ok(Self::load()?.orders)
    }

    fn upsert(&self, order: SmsOrder) -> Result<()> {
        let mut s = Self::load()?;
        if let Some(e) = s.orders.iter_mut().find(|o| o.id == order.id) {
            *e = order;
        } else {
            s.orders.push(order);
        }
        s.save()
    }

    fn delete(id: &str) -> Result<()> {
        let mut s = Self::load()?;
        s.orders.retain(|o| o.id != id);
        s.save()
    }

    /// Flip still-active orders whose local window elapsed to EXPIRED.
    pub fn mark_expired_if_needed(orders: &mut [SmsOrder]) {
        let now = Utc::now();
        for o in orders.iter_mut() {
            if ACTIVE_STATUSES.contains(&o.status.as_str()) {
                if let Ok(exp) = chrono::DateTime::parse_from_rfc3339(&o.expires_at) {
                    if now > exp {
                        o.status = STATUS_EXPIRED.to_string();
                    }
                }
            }
        }
    }
}

fn set_local_status(id: &str, status: &str) -> Result<()> {
    let mut s = SmsStore::load()?;
    if let Some(o) = s.orders.iter_mut().find(|o| o.id == id) {
        o.status = status.to_string();
        o.updated_at = Utc::now().to_rfc3339();
    }
    s.save()?;
    Ok(())
}

// ---- settings helpers ----

/// Normalised active prefs (empty provider/base fall back to defaults).
fn prefs() -> Result<settings::SmsPrefs> {
    let s = settings::load()?;
    Ok(normalize_prefs(s.sms_prefs.clone().unwrap_or_default()))
}

fn normalize_prefs(mut p: settings::SmsPrefs) -> settings::SmsPrefs {
    if p.provider.trim().is_empty() {
        p.provider = "5sim".to_string();
    }
    if p.base_url.trim().is_empty() {
        p.base_url = DEFAULT_BASE_URL.to_string();
    }
    if p.poll_interval_ms == 0 {
        p.poll_interval_ms = 3_000;
    }
    if p.expiry_secs < 30 {
        p.expiry_secs = 600;
    }
    p
}

pub fn settings_get() -> Result<settings::SmsPrefs> {
    Ok(normalize_prefs(settings::load()?.sms_prefs.clone().unwrap_or_default()))
}

pub fn settings_set(prefs: settings::SmsPrefs) -> Result<settings::SmsPrefs> {
    let normalized = normalize_prefs(prefs);
    settings::update(|s| {
        s.sms_prefs = Some(normalized.clone());
        Ok(())
    })?;
    Ok(normalized)
}

// ---- 5sim HTTP ----

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

fn extract_error(body: &str) -> Option<String> {
    if let Ok(v) = serde_json::from_str::<Value>(body) {
        if let Some(arr) = v.get("errors").and_then(|e| e.as_array()) {
            if let Some(s) = arr.first().and_then(|x| x.as_str()) {
                return Some(s.to_string());
            }
        }
        if let Some(s) = v.get("error").and_then(|x| x.as_str()) {
            return Some(s.to_string());
        }
        if let Some(s) = v.get("message").and_then(|x| x.as_str()) {
            return Some(s.to_string());
        }
        if let Some(d) = v.get("detail") {
            if let Some(s) = d.as_str() {
                return Some(s.to_string());
            }
            return Some(d.to_string());
        }
    }
    if !body.is_empty() && body.len() < 400 {
        return Some(body.to_string());
    }
    None
}

async fn api_get(path: &str, key: &str, base: &str) -> Result<Value> {
    let url = format!("{}/{}", base.trim_end_matches('/'), path.trim_start_matches('/'));
    let builder = Client::builder()
        .timeout(Duration::from_secs(25))
        .build()
        .map_err(|e| anyhow!("HTTP client 初始化失败: {e}"))?
        .get(&url)
        .header("Accept", "application/json");
    // Public endpoints (e.g. prices) work without a key; only attach bearer
    // auth when one is actually configured.
    let builder = if key.trim().is_empty() { builder } else { builder.bearer_auth(key) };
    let resp = builder.send()
        .await
        .with_context(|| format!("请求接码平台失败: {url}"))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let msg = extract_error(&text).unwrap_or_else(|| format!("HTTP {status}"));
        bail!("接码平台错误 {status}: {msg}");
    }
    if text.trim().is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str(&text).map_err(|e| anyhow!("接码平台响应解析失败: {e}"))
}

fn api_key() -> Result<String> {
    let p = prefs()?;
    let key = p.api_key.trim();
    if key.is_empty() {
        bail!("未配置接码平台 API Key（设置 → 接码平台）");
    }
    Ok(key.to_string())
}

// ---- provider operations ----

/// GET /v1/user/profile — account / balance info.
pub async fn profile() -> Result<Value> {
    let p = prefs()?;
    let key = api_key()?;
    let v = api_get("user/profile", &key, &p.base_url).await?;
    Ok(json!({
        "provider": p.provider,
        "email": v.get("email").and_then(|x| x.as_str()).unwrap_or(""),
        "balance": v.get("balance").cloned().unwrap_or(Value::Null),
        "currency": v.get("currency").and_then(|x| x.as_str()).unwrap_or(""),
        "rating": v.get("rating").cloned().unwrap_or(Value::Null),
    }))
}

/// 5sim's live endpoint names the per-operator field `cost`; older docs and
/// other providers use `price`. Read either, preferring the live shape.
fn op_price(info: &Value) -> Value {
    info.get("cost")
        .or_else(|| info.get("price"))
        .cloned()
        .unwrap_or(Value::Null)
}

/// Parse a 5sim prices payload into the normalised operator list.
///
/// The live `guest/prices` response is `{country: {product: {operator:
/// {cost, count, ...}}}}`; some shapes nest an `operator` map under the
/// product or use `price` instead of `cost`. Pure so it can be unit-tested.
fn parse_prices_payload(country: &str, product: &str, v: &Value) -> Value {
    let mut operators: Vec<Value> = Vec::new();
    let mut fallback_price = Value::Null;
    let mut fallback_count = Value::Null;
    if let Some(cnode) = v.get(country) {
        if let Some(pnode) = cnode.get(product) {
            if let Some(ops) = pnode.get("operator").and_then(|o| o.as_object()) {
                for (name, info) in ops {
                    operators.push(json!({
                        "name": name,
                        "price": op_price(info),
                        "count": info.get("count").cloned().unwrap_or(Value::Null),
                    }));
                }
            } else if let Some(ops) = pnode.as_object() {
                // Some shapes nest the operator map directly under the product.
                for (name, info) in ops {
                    if !op_price(info).is_null() {
                        operators.push(json!({
                            "name": name,
                            "price": op_price(info),
                            "count": info.get("count").cloned().unwrap_or(Value::Null),
                        }));
                    }
                }
            }
            fallback_price = op_price(pnode);
            fallback_count = pnode.get("count").cloned().unwrap_or(Value::Null);
        }
    }
    if operators.is_empty() {
        operators.push(json!({
            "name": "any",
            "price": fallback_price,
            "count": fallback_count,
        }));
    }
    operators.sort_by(|a, b| {
        let ap = a["price"].as_f64().unwrap_or(f64::MAX);
        let bp = b["price"].as_f64().unwrap_or(f64::MAX);
        ap.partial_cmp(&bp).unwrap_or(std::cmp::Ordering::Equal)
    });
    json!({ "country": country, "product": product, "operators": operators })
}

/// GET /v1/guest/prices?country=&product= — operator price table.
pub async fn prices(country: &str, product: &str) -> Result<Value> {
    let p = prefs()?;
    let key = if p.api_key.trim().is_empty() {
        String::new() // guest prices endpoint works without auth
    } else {
        p.api_key.trim().to_string()
    };
    let q = format!(
        "guest/prices?country={}&product={}",
        enc(country),
        enc(product)
    );
    let v = api_get(&q, &key, &p.base_url).await?;
    Ok(parse_prices_payload(country, product, &v))
}

/// Normalised country descriptor for the rent form (guest countries endpoint).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmsCountry {
    /// Lowercase provider slug ("afghanistan").
    pub slug: String,
    /// English display name ("Afghanistan").
    pub name: String,
    /// Dialing prefix ("+93") when known.
    pub prefix: String,
    /// Available products for this country ("instagram", "virtual21", ...).
    pub products: Vec<String>,
}

/// GET /v1/guest/countries — countries and their products (works without a key).
pub async fn countries() -> Result<Vec<SmsCountry>> {
    let p = prefs()?;
    let key = if p.api_key.trim().is_empty() {
        String::new() // guest endpoint works without auth
    } else {
        p.api_key.trim().to_string()
    };
    let v = api_get("guest/countries", &key, &p.base_url).await?;
    Ok(parse_countries_payload(&v))
}

/// Parse the live `guest/countries` payload. Each entry has meta keys (`iso`,
/// `prefix`, `text_en`, `text_ru`) plus one per-product key. Pure for tests.
fn parse_countries_payload(v: &Value) -> Vec<SmsCountry> {
    let mut out: Vec<SmsCountry> = Vec::new();
    if let Some(obj) = v.as_object() {
        for (slug, info) in obj {
            let name = info
                .get("text_en")
                .and_then(|x| x.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(slug)
                .to_string();
            let prefix = info
                .get("prefix")
                .and_then(|x| x.as_object())
                .and_then(|m| m.keys().next().cloned())
                .unwrap_or_default();
            let mut products: Vec<String> = Vec::new();
            if let Some(map) = info.as_object() {
                for (k, val) in map {
                    if matches!(k.as_str(), "iso" | "prefix" | "text_en" | "text_ru") {
                        continue;
                    }
                    // Product entries look like {"activation": 1, ...}.
                    if val.is_object() {
                        products.push(k.clone());
                    }
                }
            }
            products.sort();
            out.push(SmsCountry {
                slug: slug.clone(),
                name,
                prefix,
                products,
            });
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

/// Normalised product descriptor for the rent form (guest products endpoint).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmsProduct {
    /// Provider product slug ("instagram", "telegram", ...).
    pub name: String,
    /// Category as reported by the provider ("activation" today).
    pub category: String,
    /// Stock available at the queried operator, when reported.
    pub qty: Option<i64>,
    /// Indicative price for the queried operator, when reported.
    pub price: Option<f64>,
}

/// Parse the live `guest/products` payload: `{product: {Category, Qty, Price}}`.
/// Accepts the lowercase/legacy aliases too, mirroring `op_price`. Pure for tests.
fn parse_products_payload(v: &Value) -> Vec<SmsProduct> {
    let mut out: Vec<SmsProduct> = Vec::new();
    if let Some(obj) = v.as_object() {
        for (name, info) in obj {
            let field = |keys: &[&str]| keys.iter().find_map(|k| info.get(*k));
            out.push(SmsProduct {
                name: name.clone(),
                category: field(&["Category", "category"])
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string(),
                qty: field(&["Qty", "qty", "count"]).and_then(|x| x.as_i64()),
                price: field(&["Price", "price", "cost"]).and_then(|x| x.as_f64()),
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// GET /v1/guest/products/{country}/{operator} — the real service catalogue for
/// one country (`instagram`, `telegram`, ...), unlike `guest/countries`, whose
/// per-country keys are activation *types* (`virtual21`) rather than services.
/// Guest endpoint: works without a key. `operator` defaults to `any`.
pub async fn products(country: &str, operator: &str) -> Result<Vec<SmsProduct>> {
    let p = prefs()?;
    let key = if p.api_key.trim().is_empty() {
        String::new() // guest endpoint works without auth
    } else {
        p.api_key.trim().to_string()
    };
    let op = if operator.trim().is_empty() { "any" } else { operator.trim() };
    let path = format!("guest/products/{}/{}", enc(country), enc(op));
    let v = api_get(&path, &key, &p.base_url).await?;
    Ok(parse_products_payload(&v))
}

/// GET /v1/user/buy/activation/{country}/{operator}/{product} — rent a number.
pub async fn order(country: &str, operator: &str, product: &str) -> Result<SmsOrder> {
    let p = prefs()?;
    let key = api_key()?;
    let path = format!(
        "user/buy/activation/{}/{}/{}",
        enc(country),
        enc(operator),
        enc(product)
    );
    let v = api_get(&path, &key, &p.base_url).await?;
    let now = Utc::now();
    let remote = v
        .get("id")
        .and_then(|x| x.as_i64())
        .map(|i| i.to_string())
        .or_else(|| v.get("id").and_then(|x| x.as_str()).map(String::from))
        .ok_or_else(|| anyhow!("下单响应缺少订单 id"))?;
    let status = v
        .get("status")
        .and_then(|x| x.as_str())
        .unwrap_or(STATUS_PENDING)
        .to_string();
    let order = SmsOrder {
        id: uuid::Uuid::new_v4().to_string(),
        remote_id: remote,
        provider: p.provider.clone(),
        country: country.to_string(),
        operator: operator.to_string(),
        product: product.to_string(),
        phone: v.get("phone").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        price: v.get("price").and_then(|x| x.as_f64()),
        status: if status.is_empty() { STATUS_PENDING.to_string() } else { status },
        sms: Vec::new(),
        created_at: now.to_rfc3339(),
        expires_at: (now + chrono::Duration::seconds(p.expiry_secs as i64)).to_rfc3339(),
        updated_at: now.to_rfc3339(),
        note: String::new(),
    };
    let store = SmsStore::load()?;
    store.upsert(order.clone())?;
    crate::notify_store_changed("sms");
    Ok(order)
}

/// GET /v1/user/check/{id} — poll the order, merge new SMS, return updated.
pub async fn check(id: &str) -> Result<SmsOrder> {
    let key = api_key()?;
    let p = prefs()?;
    let mut s = SmsStore::load()?;
    let idx = s
        .orders
        .iter()
        .position(|o| o.id == id)
        .ok_or_else(|| anyhow!("接码订单不存在"))?;
    let remote = s.orders[idx].remote_id.clone();
    let v = api_get(&format!("user/check/{}", remote), &key, &p.base_url).await?;
    let mut order = s.orders.remove(idx);
    if let Some(st) = v.get("status").and_then(|x| x.as_str()) {
        if !st.is_empty() {
            order.status = st.to_string();
        }
    }
    if let Some(arr) = v.get("sms").and_then(|x| x.as_array()) {
        let mut seen: HashSet<String> = order
            .sms
            .iter()
            .map(|m| format!("{}|{}|{}", m.sender, m.created_at, m.text))
            .collect();
        for item in arr {
            let sender = item.get("sender").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let text = item.get("text").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let created = item.get("created_at").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let key = format!("{sender}|{created}|{text}");
            if seen.contains(&key) {
                continue;
            }
            seen.insert(key);
            let code = item
                .get("code")
                .and_then(|x| x.as_str())
                .map(String::from)
                .or_else(|| extract_code(&text));
            order.sms.push(SmsMessage { sender, text, code, created_at: created });
        }
        if !arr.is_empty() {
            order.status = STATUS_TEXT_RECEIVED.to_string();
        }
    }
    SmsStore::mark_expired_if_needed(std::slice::from_mut(&mut order));
    order.updated_at = Utc::now().to_rfc3339();
    let out = order.clone();
    let store = SmsStore::load()?;
    store.upsert(order)?;
    Ok(out)
}

/// GET /v1/user/finish/{id} — mark the order done and refund-worthy.
pub async fn finish(id: &str) -> Result<SmsOrder> {
    let key = api_key()?;
    let p = prefs()?;
    let order = SmsStore::get(id)?;
    if !ACTIVE_STATUSES.contains(&order.status.as_str()) {
        return Ok(order);
    }
    let v = api_get(&format!("user/finish/{}", order.remote_id), &key, &p.base_url).await?;
    let status = v
        .get("status")
        .and_then(|x| x.as_str())
        .unwrap_or(STATUS_FINISHED);
    set_local_status(id, status)?;
    crate::notify_store_changed("sms");
    SmsStore::get(id)
}

/// GET /v1/user/cancel/{id} — cancel a pending order (partial refund).
pub async fn cancel(id: &str) -> Result<SmsOrder> {
    let key = api_key()?;
    let p = prefs()?;
    let order = SmsStore::get(id)?;
    if !ACTIVE_STATUSES.contains(&order.status.as_str()) {
        return Ok(order);
    }
    let v = api_get(&format!("user/cancel/{}", order.remote_id), &key, &p.base_url).await?;
    let status = v
        .get("status")
        .and_then(|x| x.as_str())
        .unwrap_or(STATUS_CANCELED);
    set_local_status(id, status)?;
    crate::notify_store_changed("sms");
    SmsStore::get(id)
}

pub fn history() -> Result<Vec<SmsOrder>> {
    SmsStore::history()
}

/// Poll one order (or the newest active one) and return its code as soon as it
/// has one.
///
/// This is the call an RPA "wait for SMS code" node makes: `check` refreshes
/// the order from the provider, and the code is whatever `extract_code` found
/// in the newest message. Returns `Ok(None)` while the SMS has not arrived yet,
/// which the caller polls on an interval.
pub async fn check_for_code(order_id: Option<&str>) -> Result<Option<(String, String)>> {
    let id = match order_id.map(|s| s.trim()).filter(|s| !s.is_empty()) {
        Some(id) => id.to_string(),
        None => {
            let active = SmsStore::history()?
                .into_iter()
                .find(|o| ACTIVE_STATUSES.contains(&o.status.as_str()))
                .map(|o| o.id);
            match active {
                Some(id) => id,
                None => anyhow::bail!("no active SMS order — rent a number on the SMS page first"),
            }
        }
    };
    let order = check(&id).await?;
    let code = order
        .sms
        .iter()
        .rev()
        .find_map(|m| m.code.clone().or_else(|| extract_code(&m.text)));
    Ok(code.map(|c| (order.id.clone(), c)))
}

pub fn delete(id: &str) -> Result<()> {
    SmsStore::delete(id)?;
    crate::notify_store_changed("sms");
    Ok(())
}

// ---- code extraction ----

fn flush(cur: &mut String, out: &mut Vec<String>) {
    if !cur.is_empty() {
        let cleaned: String = cur.chars().filter(|c| c.is_ascii_digit()).collect();
        if (4..=8).contains(&cleaned.len()) {
            out.push(cleaned);
        }
        cur.clear();
    }
}

/// Split a snippet into 4-8 digit tokens, tolerating separators like
/// "821-347" (becomes "821347").
fn split_digits(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            cur.push(ch);
        } else if matches!(ch, '-' | '_' | ' ' | '.' | '#') && !cur.is_empty() {
            cur.push(ch);
        } else {
            flush(&mut cur, &mut out);
        }
    }
    flush(&mut cur, &mut out);
    out
}

/// Pull the verification code from an SMS body: prefers the
/// "code: 1234" / "код: 1234" pattern, falls back to the last numeric token.
pub fn extract_code(text: &str) -> Option<String> {
    let lowered = text.to_lowercase();
    let keywords = [
        "code", "код", "otp", "pin", "verification", "confirm", "password",
        "пароль", "验证码", "密码",
    ];
    for kw in keywords {
        if let Some(rel) = lowered.find(kw) {
            let tail: String = text[rel + kw.len()..].chars().take(48).collect();
            if let Some(first) = split_digits(&tail).first() {
                return Some(first.clone());
            }
        }
    }
    split_digits(text).last().cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_codes() {
        assert_eq!(extract_code("Your code: 821-347"), Some("821347".to_string()));
        assert_eq!(extract_code("Instagram code is 5246"), Some("5246".to_string()));
        assert_eq!(extract_code("Код подтверждения: 123456"), Some("123456".to_string()));
        assert_eq!(extract_code("验证码：8848，5分钟内有效"), Some("8848".to_string()));
        assert_eq!(extract_code("hi there"), None);
        assert_eq!(extract_code("no code here 12"), None);
    }

    #[test]
    fn parses_live_prices_shape() {
        // Current guest/prices response shape: country -> product -> operator {cost, count}.
        let payload = json!({
            "afghanistan": {
                "instagram": {
                    "virtual21": { "cost": 0.2756, "count": 0 },
                    "virtual34": { "cost": 0.2064, "count": 802 },
                    "virtual27": { "price": 1.5, "count": 3 } // legacy price shape
                }
            }
        });
        let out = parse_prices_payload("afghanistan", "instagram", &payload);
        let ops = out["operators"].as_array().unwrap();
        assert_eq!(ops.len(), 3);
        // Sorted by price ascending: virtual34 (0.2064) < virtual21 (0.2756) < virtual27 (1.5).
        assert_eq!(ops[0]["name"], "virtual34");
        assert_eq!(ops[0]["price"].as_f64().unwrap(), 0.2064);
        assert_eq!(ops[0]["count"].as_u64().unwrap(), 802);
        assert_eq!(ops[1]["name"], "virtual21");
        assert_eq!(ops[2]["name"], "virtual27");
        assert_eq!(ops[2]["price"].as_f64().unwrap(), 1.5);

        // Country/product miss -> one "any" fallback with a null price.
        let miss = parse_prices_payload("nowhere", "instagram", &payload);
        assert_eq!(miss["operators"].as_array().unwrap().len(), 1);
        assert_eq!(miss["operators"][0]["name"], "any");
        assert!(miss["operators"][0]["price"].is_null());
    }

    #[test]
    fn parses_countries_shape() {
        let v = json!({
            "afghanistan": {
                "iso": {"af": 1},
                "prefix": {"+93": 1},
                "text_en": "Afghanistan",
                "text_ru": "Афганистан",
                "virtual21": {"activation": 1},
                "instagram": {"activation": 1}
            },
            "albania": {
                "prefix": {"+355": 1},
                "text_ru": "Албания",
                "whatsapp": {"activation": 1}
            }
        });
        let list = parse_countries_payload(&v);
        assert_eq!(list.len(), 2);
        // Sorted by english name: Afghanistan, Albania.
        assert_eq!(list[0].name, "Afghanistan");
        assert_eq!(list[0].slug, "afghanistan");
        assert_eq!(list[0].prefix, "+93");
        assert_eq!(list[0].products, vec!["instagram".to_string(), "virtual21".to_string()]);
        assert_eq!(list[1].name, "albania"); // text_en missing -> slug fallback
        assert_eq!(list[1].products, vec!["whatsapp".to_string()]);
    }

    #[test]
    fn parses_products_shape() {
        // Live guest/products shape: {product: {Category, Qty, Price}}.
        let v = json!({
            "instagram": {"Category": "activation", "Qty": 1373121, "Price": 0.06},
            "telegram": {"Category": "activation", "Qty": 1134556, "Price": 0.32},
            "legacy": {"category": "activation", "count": 3, "cost": 1.5}
        });
        let list = parse_products_payload(&v);
        // Sorted by name: instagram, legacy, telegram.
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].name, "instagram");
        assert_eq!(list[0].category, "activation");
        assert_eq!(list[0].qty, Some(1373121));
        assert_eq!(list[0].price, Some(0.06));
        assert_eq!(list[1].name, "legacy");
        assert_eq!(list[1].qty, Some(3));
        assert_eq!(list[1].price, Some(1.5));
        assert_eq!(list[2].name, "telegram");

        // Empty / non-object payload -> empty list, never a panic.
        assert!(parse_products_payload(&json!({})).is_empty());
        assert!(parse_products_payload(&Value::Null).is_empty());
    }

    #[test]
    fn prefs_defaults() {
        let p = settings::SmsPrefs::default();
        assert_eq!(p.provider, "5sim");
        assert_eq!(p.base_url, DEFAULT_BASE_URL);
        let n = normalize_prefs(p);
        assert_eq!(n.poll_interval_ms, 3_000);
        assert_eq!(n.expiry_secs, 600);
    }
}

