// Proxy health monitor (代理健康巡检).
//
// Keeps a per-proxy verdict — how many checks in a row failed, when the exit
// was last seen alive, and whether it is currently *isolated* — and runs the
// checks on a background cadence.
//
// Isolation is the part that matters for a pool: once a node fails
// `isolate_after` checks in a row it is dropped from pool picks and from
// batch launches, and it stays dropped across restarts because the verdict is
// on disk. Isolated nodes are re-probed on a slower cadence (every
// `isolated_every` sweeps) so a node that comes back is picked up without the
// user having to notice it went away; `recover_after` consecutive successes
// clear the flag.
//
// The probe is a full protocol handshake (`proxy::probe`), not a bare TCP
// connect: a port that accepts connections but cannot reach the internet is
// the common failure mode for a dead vendor endpoint, and a TCP-only check
// reports that as healthy.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use crate::store;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthState {
    /// Never probed (new entry, or the monitor is off).
    Unknown,
    /// Last probe succeeded.
    Healthy,
    /// Failed at least once but not enough to be parked yet.
    Failing,
    /// Parked: excluded from pool picks and batch launches.
    Isolated,
}

impl Default for HealthState {
    fn default() -> Self {
        HealthState::Unknown
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct HealthRecord {
    pub proxy_id: String,
    pub state: HealthState,
    pub consecutive_failures: u32,
    pub consecutive_ok: u32,
    pub checks: u64,
    pub failures: u64,
    pub last_check_at: Option<String>,
    pub last_ok_at: Option<String>,
    pub last_error: String,
    pub latency_ms: Option<u128>,
    /// Set when the state is `isolated`, cleared on recovery.
    pub isolated_at: Option<String>,
}

impl HealthRecord {
    /// Whether this node should be handed out by a pool.
    pub fn usable(&self) -> bool {
        self.state != HealthState::Isolated
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HealthConfig {
    pub enabled: bool,
    /// Seconds between sweeps.
    pub interval_secs: u64,
    /// Per-probe ceiling; a slower exit is treated as failed. Clamped up to
    /// [`MIN_PROBE_SECS`] on read — residential exits need 8–24 s just to dial.
    pub timeout_secs: u64,
    /// Consecutive failures before a node is parked.
    pub isolate_after: u32,
    /// Consecutive successes needed to clear a parked node.
    pub recover_after: u32,
    /// Probes in flight at once.
    pub concurrency: usize,
    /// Probe parked nodes only every Nth sweep (they are expected to be dead).
    pub isolated_every: u64,
    /// Skip nodes the user never wants checked.
    pub skip_ids: Vec<String>,
}

impl Default for HealthConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            interval_secs: 300,
            timeout_secs: 12,
            isolate_after: 3,
            recover_after: 1,
            concurrency: 8,
            isolated_every: 6,
            skip_ids: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct HealthStore {
    #[serde(default)]
    pub config: HealthConfig,
    #[serde(default)]
    pub records: Vec<HealthRecord>,
}

/// Counters the UI shows above the proxy table.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct HealthStats {
    pub total: usize,
    pub healthy: usize,
    pub failing: usize,
    pub isolated: usize,
    pub unknown: usize,
    pub last_sweep_at: Option<String>,
}

pub fn path() -> Result<PathBuf> {
    Ok(store::config_root()?.join("proxy_health.json"))
}

fn load() -> Result<HealthStore> {
    let p = path()?;
    if !p.exists() {
        return Ok(HealthStore {
            config: HealthConfig::default(),
            records: Vec::new(),
        });
    }
    let body = crate::vault::read_text(&p)
        .or_else(|_| std::fs::read_to_string(&p))
        .unwrap_or_default();
    store::parse_json_or_backup(&p, &body)
}

fn save(s: &HealthStore) -> Result<()> {
    let body = serde_json::to_string_pretty(s)?;
    crate::vault::write_text(&path()?, &body)?;
    Ok(())
}

/// Serializes read-modify-write of the health file. The monitor writes from a
/// background task while commands read and write it too, and losing a sweep's
/// counters would silently un-park a node.
fn lock() -> &'static Mutex<()> {
    static L: std::sync::OnceLock<Mutex<()>> = std::sync::OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

pub fn config() -> HealthConfig {
    let mut cfg = load().map(|s| s.config).unwrap_or_default();
    // Older builds persisted 12 s. A residential exit needs 8–24 s just to dial,
    // so that ceiling marked healthy-but-slow nodes dead (269 "probe timed out
    // after 12s" lines in a single log file). Clamp on read instead of rewriting
    // the user's file on every load.
    cfg.timeout_secs = cfg.timeout_secs.max(MIN_PROBE_SECS);
    cfg
}

pub fn set_config(cfg: HealthConfig) -> Result<HealthConfig> {
    let _g = lock().lock().unwrap_or_else(|p| p.into_inner());
    let mut st = load()?;
    st.config = cfg.clone();
    save(&st)?;
    Ok(cfg)
}

pub fn stats() -> HealthStats {
    let st = match load() {
        Ok(s) => s,
        Err(_) => return HealthStats::default(),
    };
    let mut out = HealthStats::default();
    for r in &st.records {
        out.total += 1;
        match r.state {
            HealthState::Healthy => out.healthy += 1,
            HealthState::Failing => out.failing += 1,
            HealthState::Isolated => out.isolated += 1,
            HealthState::Unknown => out.unknown += 1,
        }
    }
    out.last_sweep_at = last_sweep();
    out
}

/// All records, keyed for the UI table.
pub fn records() -> Vec<HealthRecord> {
    load().map(|s| s.records).unwrap_or_default()
}

/// Ids currently parked. Used by pool picks and batch launches.
pub fn isolated_ids() -> HashSet<String> {
    load()
        .map(|s| {
            s.records
                .iter()
                .filter(|r| r.state == HealthState::Isolated)
                .map(|r| r.proxy_id.clone())
                .collect()
        })
        .unwrap_or_default()
}

/// Whether a node may be handed out. Unknown counts as usable: a node nobody
/// has probed yet is not a node known to be broken.
pub fn usable(proxy_id: &str) -> bool {
    load()
        .map(|s| {
            s.records
                .iter()
                .find(|r| r.proxy_id == proxy_id)
                .map(|r| r.usable())
                .unwrap_or(true)
        })
        .unwrap_or(true)
}

/// Record one probe outcome: `Ok(rtt_ms)` or `Err(message)`.
///
/// This is the single place counters move, so a failure reported by the pool
/// (`proxy_pool::mark_failure`) and a failure seen by the sweep both count
/// toward the same isolation threshold.
pub fn record_result(proxy_id: &str, outcome: Result<u128, String>) -> Result<HealthRecord> {
    let _g = lock().lock().unwrap_or_else(|p| p.into_inner());
    let mut st = load()?;
    let cfg = st.config.clone();
    let rec = match st.records.iter_mut().find(|r| r.proxy_id == proxy_id) {
        Some(r) => r,
        None => {
            st.records.push(HealthRecord {
                proxy_id: proxy_id.to_string(),
                ..Default::default()
            });
            st.records
                .last_mut()
                .expect("just pushed")
        }
    };

    rec.checks += 1;
    rec.last_check_at = Some(now());
    match outcome {
        Ok(ms) => {
            rec.consecutive_failures = 0;
            rec.consecutive_ok += 1;
            rec.latency_ms = Some(ms);
            rec.last_ok_at = Some(now());
            rec.last_error = String::new();
            // A parked node needs `recover_after` clean probes before it is
            // trusted again; a live one recovers on the first.
            let need = if rec.state == HealthState::Isolated {
                cfg.recover_after.max(1)
            } else {
                1
            };
            if rec.consecutive_ok >= need {
                rec.state = HealthState::Healthy;
                rec.isolated_at = None;
            }
        }
        Err(e) => {
            rec.failures += 1;
            rec.consecutive_ok = 0;
            rec.consecutive_failures += 1;
            rec.last_error = e;
            if rec.consecutive_failures >= cfg.isolate_after.max(1) {
                if rec.state != HealthState::Isolated {
                    rec.isolated_at = Some(now());
                }
                rec.state = HealthState::Isolated;
            } else {
                rec.state = HealthState::Failing;
            }
        }
    }
    let out = rec.clone();
    save(&st)?;
    Ok(out)
}

/// Clear a node's verdict by hand (the "retry now" / "un-park" action).
pub fn reset(proxy_id: &str) -> Result<()> {
    let _g = lock().lock().unwrap_or_else(|p| p.into_inner());
    let mut st = load()?;
    st.records.retain(|r| r.proxy_id != proxy_id);
    save(&st)?;
    Ok(())
}

/// Drop records for proxies that no longer exist, so the stats do not drift
/// upward as the pool churns.
pub fn prune() -> Result<usize> {
    let live: HashSet<String> = crate::proxy::list()
        .unwrap_or_default()
        .into_iter()
        .map(|p| p.id)
        .collect();
    let _g = lock().lock().unwrap_or_else(|p| p.into_inner());
    let mut st = load()?;
    let before = st.records.len();
    st.records.retain(|r| live.contains(&r.proxy_id));
    let removed = before - st.records.len();
    if removed > 0 {
        save(&st)?;
    }
    Ok(removed)
}

fn sweep_marker_path() -> Result<PathBuf> {
    Ok(store::config_root()?.join("proxy_health.last-sweep"))
}

fn last_sweep() -> Option<String> {
    std::fs::read_to_string(sweep_marker_path().ok()?).ok().map(|s| s.trim().to_string())
}

fn mark_swept() {
    if let Ok(p) = sweep_marker_path() {
        let _ = std::fs::write(&p, now());
    }
}

// ---- sweeping ----

/// Floor for the per-probe ceiling. Below this, residential exits that are
/// actually alive get reported dead.
const MIN_PROBE_SECS: u64 = 15;
/// A node with a usable exit snapshot in its history gets this multiple of the
/// base budget — it has proven it can work, it is just slow to dial.
const KNOWN_GOOD_SCALE: u64 = 2;
/// Hard cap so a wedged probe cannot stall a sweep forever.
const MAX_PROBE_SECS: u64 = 60;

/// Per-proxy probe ceiling: known-good-but-slow exits get headroom, nodes that
/// have never produced a snapshot keep the base budget so dead ones fail fast.
fn probe_budget(base: u64, known_good: bool) -> Duration {
    let secs = if known_good {
        base.saturating_mul(KNOWN_GOOD_SCALE).min(MAX_PROBE_SECS)
    } else {
        base
    };
    Duration::from_secs(secs.max(2))
}

static SWEEP_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Probe every proxy that is due, honouring the concurrency and isolated
/// cadence settings. Returns how many were probed.
pub async fn sweep() -> usize {
    let cfg = config();
    if !cfg.enabled {
        return 0;
    }
    let proxies = crate::proxy::list().unwrap_or_default();
    if proxies.is_empty() {
        mark_swept();
        return 0;
    }
    let _ = prune();

    let sweep_no = SWEEP_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let existing = records();
    let skip: HashSet<&str> = cfg.skip_ids.iter().map(|s| s.as_str()).collect();

    let due: Vec<crate::proxy::ProxyEntry> = proxies
        .into_iter()
        .filter(|p| {
            if skip.contains(p.id.as_str()) {
                return false;
            }
            let Some(rec) = existing.iter().find(|r| r.proxy_id == p.id) else {
                return true;
            };
            if rec.state != HealthState::Isolated {
                return true;
            }
            // Parked nodes are on the slow track.
            cfg.isolated_every == 0 || sweep_no % cfg.isolated_every == 0
        })
        .collect();

    let probed = due.len();
    use futures_util::stream::StreamExt;
    let concurrency = cfg.concurrency.clamp(1, 64);
    let base = cfg.timeout_secs.clamp(2, 120);
    // One history read for the whole sweep; see `probe_budget`.
    let known_good = crate::proxy::ids_with_geo_history();

    futures_util::stream::iter(due.into_iter().map(|p| {
        let id = p.id.clone();
        let timeout = probe_budget(base, known_good.contains(&p.id));
        async move {
            let outcome = match tokio::time::timeout(timeout, crate::proxy::probe(&p)).await {
                Ok(Ok(ms)) => Ok(ms),
                Ok(Err(e)) => Err(format!("{e:#}")),
                Err(_) => Err(format!("probe timed out after {}s", timeout.as_secs())),
            };
            let ok = outcome.is_ok();
            let err = outcome.as_ref().err().cloned();
            let _ = record_result(&id, outcome);
            (id, ok, err)
        }
    }))
    .buffer_unordered(concurrency)
    .collect::<Vec<_>>()
    .await
    .into_iter()
    .for_each(|(id, ok, err)| {
        if !ok {
            eprintln!(
                "[proxy-health] {id} failed: {}",
                err.unwrap_or_default()
            );
        }
    });

    mark_swept();
    let st = stats();
    emit_health(&st);
    probed
}

/// Push the stats to any open window.
fn emit_health(st: &HealthStats) {
    use tauri::Emitter;
    if let Some(w) = crate::main_window() {
        let _ = w.emit("proxy-health", st);
    }
}

/// One entry of a batch speed/health test.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchItem {
    pub proxy_id: String,
    pub name: String,
    pub ok: bool,
    pub latency_ms: Option<u128>,
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BatchOutcome {
    pub done: usize,
    pub total: usize,
    pub ok: usize,
    pub failed: usize,
    pub items: Vec<BatchItem>,
}

/// Probe a set of proxies in parallel, emitting `proxy-health-batch`
/// progress events. Used by the "test selected" action.
pub async fn batch_test(ids: Vec<String>) -> BatchOutcome {
    let cfg = config();
    let all = crate::proxy::list().unwrap_or_default();
    let selected: Vec<crate::proxy::ProxyEntry> = all
        .into_iter()
        .filter(|p| ids.iter().any(|i| i == &p.id))
        .collect();
    let total = selected.len();
    let started = std::sync::Arc::new(tokio::sync::Mutex::new(BatchOutcome {
        total,
        ..Default::default()
    }));

    use futures_util::stream::StreamExt;
    let concurrency = cfg.concurrency.clamp(1, 64);
    let base = cfg.timeout_secs.clamp(2, 120);
    let known_good = crate::proxy::ids_with_geo_history();

    futures_util::stream::iter(selected.into_iter().map(|p| {
        let progress = started.clone();
        let timeout = probe_budget(base, known_good.contains(&p.id));
        async move {
            let outcome = match tokio::time::timeout(timeout, crate::proxy::probe(&p)).await {
                Ok(Ok(ms)) => Ok(ms),
                Ok(Err(e)) => Err(format!("{e:#}")),
                Err(_) => Err(format!("probe timed out after {}s", timeout.as_secs())),
            };
            let item = BatchItem {
                proxy_id: p.id.clone(),
                name: p.name.clone(),
                ok: outcome.is_ok(),
                latency_ms: outcome.as_ref().ok().copied(),
                error: outcome.as_ref().err().cloned().unwrap_or_default(),
            };
            let _ = record_result(&p.id, outcome);
            let mut g = progress.lock().await;
            g.done += 1;
            if item.ok {
                g.ok += 1;
            } else {
                g.failed += 1;
            }
            let snapshot = BatchOutcome {
                done: g.done,
                total: g.total,
                ok: g.ok,
                failed: g.failed,
                items: vec![item],
            };
            drop(g);
            emit_batch(&snapshot);
        }
    }))
    .buffer_unordered(concurrency)
    .collect::<Vec<_>>()
    .await;

    let final_outcome = started.lock().await.clone();
    emit_health(&stats());
    final_outcome
}

fn emit_batch(o: &BatchOutcome) {
    use tauri::Emitter;
    if let Some(w) = crate::main_window() {
        let _ = w.emit("proxy-health-batch", o);
    }
}

// ---- background loop ----

static LOOP_STARTED: std::sync::Once = std::sync::Once::new();

/// Start the monitor once. Mirrors `scheduler::ensure_running`: the first
/// sweep waits a minute so app start is not competing with a probe storm.
pub fn ensure_running() {
    LOOP_STARTED.call_once(|| {
        tauri::async_runtime::spawn(loop_fn());
    });
}

async fn loop_fn() {
    eprintln!("[proxy-health] monitor started");
    // Let the launcher finish booting before the first sweep.
    tokio::time::sleep(Duration::from_secs(60)).await;
    loop {
        // Supervisor pattern, same as the scheduler: a panicking sweep must
        // not take the monitor down with it.
        if let Err(e) = tokio::spawn(tick()).await {
            if e.is_panic() {
                eprintln!("[proxy-health] sweep panicked: {e}");
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        }
        let secs = config().interval_secs.clamp(30, 86_400);
        tokio::time::sleep(Duration::from_secs(secs)).await;
    }
}

async fn tick() {
    let cfg = config();
    if !cfg.enabled {
        return;
    }
    // Subscriptions first: a refresh can add nodes that then get probed in
    // the same pass, so a newly imported batch is never left unjudged.
    for summary in crate::proxy_sub::refresh_due().await {
        crate::notify_store_changed("proxies");
        eprintln!(
            "[proxy-sub] {}: +{} ~{} -{} ({} usable, {} skipped)",
            summary.name,
            summary.added,
            summary.updated,
            summary.removed,
            summary.usable,
            summary.skipped
        );
    }
    let probed = sweep().await;
    if probed > 0 {
        eprintln!("[proxy-health] swept {probed} proxies");
    }
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}
