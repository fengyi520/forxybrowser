// Fingerprint template library (指纹模板库).
//
// Lets the user save a "tuned" fingerprint (platform + browser version +
// timezone + GPU combo) as a reusable template, then apply it to any number
// of new profiles -- instead of re-tuning or re-randomising every time.
//
// A template is a full FingerprintConfig (the same payload a profile stores),
// saved under $CONFIG/forxybrowser/fingerprint_templates/<id>.json. Creating
// a profile from a template goes through the same
// `create_from_fingerprint_core` path the Fingerprints page uses, so the
// resulting profile is identical to one built in the UI.

use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;

use crate::store;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FingerprintTemplate {
    pub id: String,
    pub label: String,
    /// Platform the fingerprint emulates: "Windows" / "macOS" / "Linux".
    pub platform: String,
    /// Chrome major version, e.g. "131".
    pub chrome_major: String,
    pub timezone: String,
    /// GPU renderer string (preview, descriptive only).
    pub gpu: String,
    pub notes: String,
    /// UTC RFC3339.
    pub created_at: String,
    /// Verbatim FingerprintConfig payload (without `_meta`).
    pub payload: Value,
}

impl Default for FingerprintTemplate {
    fn default() -> Self {
        Self {
            id: uuid::Uuid::new_v4().simple().to_string(),
            label: String::new(),
            platform: String::new(),
            chrome_major: String::new(),
            timezone: String::new(),
            gpu: String::new(),
            notes: String::new(),
            created_at: Utc::now().to_rfc3339(),
            payload: Value::Object(serde_json::Map::new()),
        }
    }
}

fn safe_id(id: &str) -> Result<String> {
    if id.is_empty() || id.contains(['/', '\\']) || id.contains("..") {
        anyhow::bail!("invalid template id");
    }
    Ok(id.to_string())
}

fn path_for(id: &str) -> Result<PathBuf> {
    let id = safe_id(id)?;
    Ok(store::config_root()?.join("fingerprint_templates").join(format!("{id}.json")))
}

// ---- public API ----

pub fn list() -> Result<Vec<FingerprintTemplate>> {
    let dir = store::config_root()?.join("fingerprint_templates");
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        if entry.path().extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let body = fs::read_to_string(entry.path())?;
        if let Ok(t) = serde_json::from_str::<FingerprintTemplate>(&body) {
            out.push(t);
        }
    }
    out.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    Ok(out)
}

pub fn get(id: &str) -> Result<Option<FingerprintTemplate>> {
    let p = path_for(id)?;
    if !p.exists() {
        return Ok(None);
    }
    let body = fs::read_to_string(&p)?;
    Ok(serde_json::from_str(&body).ok())
}

pub fn save_entry(mut t: FingerprintTemplate) -> Result<FingerprintTemplate> {
    if t.id.is_empty() {
        t.id = uuid::Uuid::new_v4().simple().to_string();
        t.created_at = Utc::now().to_rfc3339();
    }
    if t.label.trim().is_empty() {
        anyhow::bail!("template label is required");
    }
    if t.payload.is_null() || !t.payload.is_object() {
        anyhow::bail!("template payload must be a fingerprint config object");
    }
    let p = path_for(&t.id)?;
    fs::create_dir_all(p.parent().unwrap())?;
    fs::write(&p, serde_json::to_string_pretty(&t)?)?;
    Ok(t)
}

pub fn delete(id: &str) -> Result<()> {
    let p = path_for(id)?;
    if p.exists() {
        fs::remove_file(p)?;
    }
    Ok(())
}

/// Capture a profile's fingerprint config (without its `_meta` envelope) as a
/// reusable template. Metadata (platform / chrome / timezone / gpu) is
/// extracted from the config for the list view and previews.
pub fn save_from_profile(profile_id: &str, label: &str, notes: &str) -> Result<FingerprintTemplate> {
    let stored = crate::profile::load_raw(profile_id)?;
    let config = &stored.config;

    let text = |key: &str| -> String {
        config
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let gpu = config
        .get("gpu")
        .and_then(Value::as_object)
        .and_then(|o| o.get("renderer"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let mut payload = Value::Object(serde_json::Map::new());
    payload
        .as_object_mut()
        .unwrap()
        .extend(config.clone().into_iter());

    let mut t = FingerprintTemplate {
        label: if label.trim().is_empty() {
            format!("{} fingerprint", text("name"))
        } else {
            label.to_string()
        },
        platform: text("platform"),
        chrome_major: {
            let cm = text("chrome_major");
            if cm.is_empty() {
                config
                    .get("browser")
                    .and_then(Value::as_object)
                    .and_then(|o| o.get("full_version"))
                    .and_then(Value::as_str)
                    .map(|s| s.split('.').next().unwrap_or("").to_string())
                    .unwrap_or_default()
            } else {
                cm
            }
        },
        timezone: text("timezone"),
        gpu,
        notes: notes.trim().to_string(),
        payload,
        ..Default::default()
    };
    // save_entry assigns the id / created_at when empty
    t = save_entry(t)?;
    Ok(t)
}

/// Convenience JSON shape for list responses (avoids shipping the heavy
/// payload to callers that only need the card).
pub fn summary_list() -> Result<Vec<Value>> {
    Ok(list()?
        .into_iter()
        .map(|t| {
            json!({
                "id": t.id,
                "label": t.label,
                "platform": t.platform,
                "chrome_major": t.chrome_major,
                "timezone": t.timezone,
                "gpu": t.gpu,
                "notes": t.notes,
                "created_at": t.created_at,
            })
        })
        .collect())
}
