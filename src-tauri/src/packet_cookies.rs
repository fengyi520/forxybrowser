//! 按抓包范围导出 Cookie。
//!
//! 抓包记录里**没有** Cookie 库：它能回答的只有「这次抓到了哪些站点」。
//! 真正的 Cookie 值在该环境的 Chromium `Cookies` SQLite 里（`cookies::export`
//! 负责解密）。所以这里做的是两段拼接：
//!
//! 1. `packet_capture::scope_hosts` 按导出口径（全部 / 当前筛选 / 仅选中）
//!    收集这批请求涉及的域名；
//! 2. 从环境的 Cookie 库里筛出落在这些域名上的 Cookie，写成三种常用格式。
//!
//! 为什么不做「从抓包记录里抠 Cookie 头」：那条路在采集期就被 `redact_sensitive`
//! 遮成 `********` 了，抠出来的只有掩码；而 Cookie 库里的值是完整的、带
//! domain/path/expires/httpOnly/sameSite 的全量快照。用户要的「完整 Cookie」
//! 只有这条路给得了。

use crate::cookies::{self, Cookie};
use crate::{cookie_formats, packet_capture};
use anyhow::{anyhow, Result};
use serde_json::json;
use std::collections::HashSet;

/// 支持的出口格式。
/// - `json`     EditThisCookie / 指纹浏览器通用的 JSON cookie jar
/// - `netscape` curl `-b cookies.txt`、requests、wget 都能直接吃
/// - `header`   按域名分组的 `Cookie: a=1; b=2`，贴进 Postman / 手写脚本
pub const COOKIE_FORMATS: &[&str] = &["json", "netscape", "header"];

/// 一个 Cookie 是否属于这批域名。
///
/// 后缀规则而不是精确相等：Cookie 域 `.example.com` 要覆盖
/// `api.example.com` 的请求，否则「按抓包域名导 Cookie」会漏掉绝大部分。
pub fn cookie_matches(c: &Cookie, hosts: &[String]) -> bool {
    let d = c.domain.trim().trim_start_matches('.').trim_end_matches('.').to_ascii_lowercase();
    if d.is_empty() {
        return false;
    }
    hosts
        .iter()
        .any(|h| h == &d || h.ends_with(&format!(".{d}")))
}

/// 按域名分组的 `Cookie:` 头文本。
///
/// 同一域名下同名 Cookie 只留一个（`path` 更长的优先，和浏览器发送时的
/// 选择一致）；否则一行里出现两个 `sid=`，贴到 Postman 里只有最后一个生效，
/// 用户会以为导错了。
pub fn header_text(cookies: &[Cookie]) -> String {
    let mut groups: std::collections::BTreeMap<String, Vec<&Cookie>> = Default::default();
    for c in cookies {
        groups.entry(c.domain.clone()).or_default().push(c);
    }
    let mut out = String::new();
    out.push_str("# forxybrowser — Cookie header per domain\n");
    out.push_str("# 直接贴进 Postman / curl -H，或复制到脚本里\n");
    for (domain, list) in groups {
        let mut sorted = list;
        // path 长的在前（更具体的路径优先），同名只留第一个。
        sorted.sort_by(|a, b| b.path.len().cmp(&a.path.len()).then(a.name.cmp(&b.name)));
        let mut seen: HashSet<&str> = HashSet::new();
        let mut pairs: Vec<String> = Vec::new();
        for c in sorted {
            if !seen.insert(c.name.as_str()) {
                continue;
            }
            pairs.push(format!("{}={}", c.name, c.value));
        }
        out.push_str(&format!("# {domain}\n"));
        out.push_str(&format!("Cookie: {}\n", pairs.join("; ")));
    }
    out
}

/// 按抓包口径导出该环境在这些域名下的 Cookie。
///
/// 与 `packet_capture::export_to_file` 一样先写 `<path>.part` 再改名：中途失败
/// 不会留下半截文件冒充「导出成功」。返回值里的 `hosts` / `domains` 是给界面
/// 提示用的 —— 「导了 12 个 Cookie，来自 3 个域名，命中 7 个抓到的站点」比
/// 光一个数字有用。
pub fn export_to_file(
    profile_id: &str,
    path: &str,
    format: &str,
    scope: &str,
    query: Option<&packet_capture::PacketQuery>,
    ids: Option<&[String]>,
) -> Result<serde_json::Value> {
    if path.trim().is_empty() {
        return Err(anyhow!("path must not be empty"));
    }
    if !COOKIE_FORMATS.contains(&format) {
        return Err(anyhow!(
            "format must be one of json|netscape|header, got `{format}`"
        ));
    }

    let hosts = packet_capture::scope_hosts(profile_id, scope, query, ids)?;
    if hosts.is_empty() {
        return Err(anyhow!(
            "这个范围里没有抓到任何请求，无法确定要导出哪些域名的 Cookie"
        ));
    }

    let all = cookies::export(profile_id)?;
    // 去重键带上 path：同名的 `sid` 在不同 path 下是两条真实存在的 Cookie。
    let mut seen: HashSet<(String, String, String)> = HashSet::new();
    let mut matched: Vec<Cookie> = all
        .into_iter()
        .filter(|c| cookie_matches(c, &hosts))
        .filter(|c| seen.insert((c.domain.clone(), c.path.clone(), c.name.clone())))
        .collect();
    matched.sort_by(|a, b| {
        a.domain
            .cmp(&b.domain)
            .then(a.path.cmp(&b.path))
            .then(a.name.cmp(&b.name))
    });

    let body = match format {
        "netscape" => cookie_formats::to_netscape(&matched),
        "json" => cookie_formats::to_json_jar(&matched),
        _ => header_text(&matched),
    };

    let target = std::path::PathBuf::from(path);
    if let Some(dir) = target.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)?;
        }
    }
    let part = std::path::PathBuf::from(format!("{path}.part"));
    std::fs::write(&part, body.as_bytes())?;
    let bytes = std::fs::metadata(&part)?.len();
    std::fs::rename(&part, &target)?;

    let domains: HashSet<&str> = matched.iter().map(|c| c.domain.as_str()).collect();
    let hit_hosts: Vec<&String> = hosts
        .iter()
        .filter(|h| matched.iter().any(|c| cookie_matches(c, std::slice::from_ref(h))))
        .collect();

    Ok(json!({
        "ok": true,
        "profile_id": profile_id,
        "path": path,
        "format": format,
        "scope": scope,
        "exported": matched.len(),
        "bytes": bytes,
        "domains": domains.len(),
        "hosts": hit_hosts,
        "hosts_total": hosts.len(),
    }))
}
