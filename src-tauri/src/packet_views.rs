//! 保存的搜索视图（工作区）。
//!
//! 抓包台的一次排查往往是"筛 → 看 → 改筛选条件 → 再看"。搜索框里的条件
//! 组合（`status:4xx domain:api.example.com`）敲一次很费劲，改一次更费劲。
//!
//! 保存视图就是把这组条件存下来，给它起个名字，随时点回来。
//!
//! 存储：`config_root()/packet-views.json`（走 vault 加密 —— 视图里可能含
//! 内部域名，不该明文躺在磁盘上）。
//!
//! 与 `test-cases.json` 的分工：用例是**带断言的可重复执行**（有窗口、有
//! 规则集、有判定），视图是**纯筛选条件**（人看着用的）。

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::packet_store::PacketQuery;

/// 一个保存的视图。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedView {
    pub id: String,
    pub name: String,
    /// 筛选条件（与 `PacketQuery` 同构；不认识的字段忽略）。
    #[serde(default)]
    pub query: PacketQuery,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct ViewStore {
    #[serde(default)]
    views: Vec<SavedView>,
}

fn store_path() -> Result<std::path::PathBuf> {
    Ok(crate::store::config_root()?.join("packet-views.json"))
}

fn load() -> ViewStore {
    let Ok(p) = store_path() else {
        return ViewStore::default();
    };
    if !p.exists() {
        return ViewStore::default();
    }
    let body = crate::vault::read_text(&p)
        .or_else(|_| std::fs::read_to_string(&p))
        .unwrap_or_default();
    crate::store::parse_json_or_backup(&p, &body).unwrap_or_default()
}

fn save(st: &ViewStore) -> Result<()> {
    let body = serde_json::to_string_pretty(st)?;
    crate::vault::write_text(&store_path()?, &body)?;
    Ok(())
}

/// 全部视图（按创建时间倒序）。
pub fn list() -> Result<Vec<SavedView>> {
    let mut v = load().views;
    v.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(v)
}

/// 存一个视图。同名覆盖（避免"保存了两次"变成两条同名项）。
pub fn save_view(name: &str, query: PacketQuery) -> Result<SavedView> {
    let name = name.trim();
    if name.is_empty() {
        anyhow::bail!("视图名称不能为空");
    }
    let mut st = load();
    let view = SavedView {
        id: format!("pv_{}", uuid::Uuid::new_v4().simple()),
        name: name.to_string(),
        query,
        created_at: chrono::Utc::now().to_rfc3339(),
    };
    let replaced = st.views.iter_mut().find(|v| v.name == name).map(|existing| {
        existing.query = view.query.clone();
        existing.created_at = view.created_at.clone();
        existing.clone()
    });
    // 同名覆盖也要落盘：以前这条分支直接 return，改过的筛选条件只活在内存里，
    // 重启应用就退回旧的条件。
    if let Some(existing) = replaced {
        save(&st)?;
        return Ok(existing);
    }
    st.views.push(view.clone());
    save(&st)?;
    Ok(view)
}

/// 删除一个视图。
pub fn delete(id: &str) -> Result<bool> {
    let mut st = load();
    let before = st.views.len();
    st.views.retain(|v| v.id != id);
    let removed = before != st.views.len();
    if removed {
        save(&st)?;
    }
    Ok(removed)
}

/// 视图列表 → JSON。
pub fn list_json() -> Result<Value> {
    let views = list()?;
    Ok(serde_json::json!({ "count": views.len(), "views": views }))
}
