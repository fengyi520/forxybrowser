// Tracker for launched ShardX child processes; keyed by profile_id.

use anyhow::Result;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;
use tokio::process::Child;

pub struct Tracker {
    inner: Mutex<HashMap<String, ChildEntry>>,
}

struct ChildEntry {
    pid: u32,
    killer: tokio::sync::mpsc::Sender<()>,
    /// Set once DevToolsActivePort is read; None for UI launches.
    cdp: Option<CdpInfo>,
    /// Process start; serialised as elapsed ms in RunningProfile.
    started_at: Instant,
}

/// CDP endpoint for an API-launched profile.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CdpInfo {
    pub port: u16,
    pub http_url: String,
    /// ws://127.0.0.1:<port>/devtools/browser/<id> for Puppeteer/Playwright.
    pub web_socket_debugger_url: String,
}

impl Tracker {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
        }
    }

    /// Take a spawned child + monitor it; entry removed on exit/kill.
    pub fn track(self: &'static Self, profile_id: String, mut child: Child, temporary: bool) -> u32 {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(1);

        // Duplicate-launch guard, atomic with the insert: two engines on one
        // user-data-dir corrupt each other's session state, and an
        // unconditional insert made the first exit drop the second
        // instance's entry (kill/uptime/temporary cleanup then mis-fired).
        // A duplicate that raced past the launch-entry check is killed here;
        // the tracked (older) engine keeps the user-data-dir.
        let pid = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(prev) = g.get(&profile_id).map(|e| e.pid) {
                let _ = child.start_kill();
                eprintln!(
                    "[launcher] track({profile_id}): engine already tracked (pid {prev}); killed the duplicate spawn"
                );
                return 0;
            }
            let pid = child.id().unwrap_or(0);
            g.insert(
                profile_id.clone(),
                ChildEntry { pid, killer: tx, cdp: None, started_at: Instant::now() },
            );
            pid
        };
        let tracked_pid = pid;

        // Graceful shutdown (SIGTERM / taskkill WM_CLOSE) → 5s → hard kill.
        // Graceful path flushes session state so next launch skips the restore prompt.
        let started_at = Instant::now();
        crate::spawn::detach(async move {
            // Engine lifecycle telemetry (C4): capture why/how the child exited.
            let mut exit_status: Option<std::process::ExitStatus> = None;
            let mut reason: &'static str = "normal";
            tokio::select! {
                res = child.wait() => {
                    exit_status = res.ok();
                }
                _ = rx.recv() => {
                    reason = "graceful-killed";
                    // Windows 上 `taskkill /PID`（不带 /F）只是投一个 WM_CLOSE。
                    // 自动化客户端在 stop 之前往往已经关掉了所有标签页，Chromium
                    // 没有窗口可以收这条消息，于是每次收尾都必然滑到 5s 后的强杀：
                    // 一个「优雅关闭」从头到尾没成功过一次。CDP 的 Browser.close
                    // 不依赖窗口，先走它；失败或超时再回落到原来的窗口消息路径。
                    let cdp_url = Tracker::shared()
                        .cdp(&profile_id)
                        .map(|info| info.web_socket_debugger_url);
                    if let Some(url) = cdp_url {
                        if try_cdp_browser_close(&url).await {
                            eprintln!("[launcher] CDP Browser.close accepted for {profile_id}");
                        }
                    }
                    #[cfg(unix)]
                    {
                        if let Some(p) = child.id() {
                            // SAFETY: libc::kill on a child pid we own.
                            unsafe { libc::kill(p as libc::pid_t, libc::SIGTERM); }
                        }
                    }
                    #[cfg(windows)]
                    {
                        use std::os::windows::process::CommandExt;
                        if let Some(p) = child.id() {
                            // taskkill /PID without /F posts WM_CLOSE for clean shutdown.
                            // 0x08000000 = CREATE_NO_WINDOW — suppress the console flash.
                            let _ = std::process::Command::new("taskkill")
                                .args(["/PID", &p.to_string()])
                                .creation_flags(0x08000000)
                                .stdout(std::process::Stdio::null())
                                .stderr(std::process::Stdio::null())
                                .status();
                        }
                    }
                    let graceful = tokio::time::timeout(
                        std::time::Duration::from_secs(5),
                        child.wait(),
                    ).await;
                    match graceful {
                        Ok(res) => { exit_status = res.ok(); }
                        Err(_) => {
                            reason = "hard-killed";
                            // 只杀了主进程等于没关窗口：Chromium 是多进程架构，
                            // 主进程一死就再没人回收它拉起的 renderer/gpu/utility
                            // 子进程，它们变成孤儿继续占着内存和 user-data 目录。
                            // 注册这类连续启动几十个窗口的场景里，孤儿越积越多，
                            // 下一次启动被拖慢，最终 CDP 迟迟不就绪。整棵树一起杀
                            // 才是真的关掉了这个窗口。
                            #[cfg(windows)]
                            {
                                if !kill_tree(tracked_pid) {
                                    let _ = child.kill().await;
                                }
                            }
                            #[cfg(not(windows))]
                            {
                                let _ = child.kill().await;
                            }
                            let _ = child.wait().await;
                        }
                    }
                }
            }
            // Engine exit telemetry, paired with engine_launched (CDP ready)
            // to compute launch success / crash rate from the JSONL logs.
            crate::log::engine_exit(
                &profile_id,
                exit_status.and_then(|s| s.code()),
                started_at.elapsed().as_millis() as u64,
                reason,
            );
            {
                let mut g = Self::shared().inner.lock().unwrap_or_else(|p| p.into_inner());
                // Conditional removal: only drop the entry this task owns. A
                // blind remove would delete a newer instance's record should
                // one ever replace ours.
                if g.get(&profile_id).map(|e| e.pid) == Some(tracked_pid) {
                    g.remove(&profile_id);
                }
            }
            // The chain bridge port is tied to the running engine; forget it
            // once that engine exits so a stopped profile stops appearing as
            // chained in /running.
            crate::chain::clear_port(&profile_id);
            // Stop the protocol-level Fetch interception worker (方案B) — its
            // CDP endpoint is gone, so retrying would just spin.
            crate::fetch_intercept::stop_worker(&profile_id);
            crate::packet_capture::stop_worker(&profile_id);
            crate::traffic_stats::stop_worker(&profile_id);
            // Drop the pooled CDP connection for the page tools: the socket is
            // dead anyway, and a stale entry would make the next launch look up
            // a target on a browser that no longer exists.
            crate::cdp_min::forget_profile(&profile_id);
            // Bump the persisted total runtime; non-temporary only (temp
            // profiles get deleted next line so their counter is moot).
            if !temporary {
                let elapsed_ms = started_at.elapsed().as_millis() as u64;
                if let Err(e) = crate::profile::add_runtime(&profile_id, elapsed_ms) {
                    eprintln!("[launcher] add_runtime({profile_id}) failed: {e}");
                }
            }

            // Outbound webhook: a managed browser window has fully exited.
            crate::webhook::fire(
                "profile.exited",
                serde_json::json!({
                    "profile_id": profile_id,
                    "uptime_ms": started_at.elapsed().as_millis() as u64,
                    "temporary": temporary,
                }),
            );
            // Tear down temporary profile (config + udd) on close.
            if temporary {
                match crate::profile::delete(&profile_id) {
                    Ok(()) => eprintln!("[launcher] temporary profile {profile_id} deleted on close"),
                    Err(e) => eprintln!("[launcher] temporary profile {profile_id} cleanup failed: {e}"),
                }
            }
        });

        pid
    }

    /// Attach CDP to a tracked profile; no-op if the profile already exited.
    pub fn set_cdp(&self, profile_id: &str, cdp: CdpInfo) {
        if let Ok(mut g) = self.inner.lock() {
            if let Some(e) = g.get_mut(profile_id) {
                e.cdp = Some(cdp);
            }
        }
        // The opt-in light observer follows newly launched profiles while its
        // global mode is enabled. It uses its own read-only CDP connection.
        crate::traffic_stats::maybe_spawn_worker(profile_id);
    }

    /// CDP endpoint when the profile was launched with remote debugging.
    pub fn cdp(&self, profile_id: &str) -> Option<CdpInfo> {
        self.inner.lock().ok()?.get(profile_id)?.cdp.clone()
    }

    pub fn running(&self) -> Vec<RunningProfile> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.iter()
            .map(|(id, e)| RunningProfile {
                profile_id: id.clone(),
                pid: e.pid,
                cdp: e.cdp.clone(),
                uptime_ms: e.started_at.elapsed().as_millis() as u64,
            })
            .collect()
    }

    pub async fn kill(&self, profile_id: &str) -> Result<bool> {
        let killer = {
            let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            g.get(profile_id).map(|e| e.killer.clone())
        };
        if let Some(k) = killer {
            let _ = k.send(()).await;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn shared() -> &'static Tracker {
        static INSTANCE: std::sync::OnceLock<Tracker> = std::sync::OnceLock::new();
        INSTANCE.get_or_init(Tracker::new)
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct RunningProfile {
    pub profile_id: String,
    pub pid: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cdp: Option<CdpInfo>,
    /// Milliseconds since the engine was spawned; frontend formats as
    /// "1h 23m" / "12m 30s" / "45s".
    pub uptime_ms: u64,
}

/// Kill engine process trees this launcher no longer owns.
///
/// Browser engines are spawned as children of the launcher and tracked only
/// in memory (Tracker). If the launcher exits uncleanly (crash, End task,
/// forced reboot) nothing kills those children; they survive as orphaned
/// headless zombies that hold RAM/CPU and make the next launch crawl (the
/// shell has to spin up WebView2 under heavy paging). This scans for
/// chrome.exe whose command line references this app engine binary dir or
/// user-data dir and whose parent is NOT the current launcher process (parent
/// dead => orphaned), then hard-kills each process tree.
///
/// Safe against racing a fresh launch: an engine this process spawned has
/// this PID as its parent and is skipped. Run at startup on a background
/// thread. Returns how many root process trees were killed.
#[cfg(windows)]
pub fn sweep_orphaned_engines() -> usize {
    let Some(script) = orphan_script() else {
        return 0;
    };
    // CREATE_NO_WINDOW: like kill_tree/kill_all_sync, never let the console
    // subsystem flash a window during the startup orphan sweep.
    use std::os::windows::process::CommandExt;
    let Ok(out) = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(0x08000000)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output()
    else {
        eprintln!("[launcher] orphan sweep: powershell unavailable");
        return 0;
    };
    let mut pids: Vec<u32> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.trim().parse::<u32>().ok())
        .collect();
    pids.sort_unstable();
    pids.dedup();
    let mut killed = 0usize;
    for pid in pids {
        if kill_tree(pid) {
            killed += 1;
        }
    }
    if killed > 0 {
        eprintln!("[launcher] orphan sweep: killed {killed} orphaned engine process tree(s)");
    }
    killed
}

/// Close every engine this process still tracks. Called on launcher exit so
/// profile windows do not survive the launcher and pile up as orphans the
/// next time the app starts. WM_CLOSE first so Chromium flushes session
/// state; whatever ignores it is reaped by the startup sweep later.
#[cfg(windows)]
pub fn kill_all_sync() {
    let pids: Vec<u32> = {
        let g = Tracker::shared().inner.lock().unwrap_or_else(|p| p.into_inner());
        g.values().map(|e| e.pid).collect()
    };
    // 与 track() 的收尾路径保持一致：关窗口就要连子进程树一起关，否则 launcher
    // 退出时留下一堆 renderer 孤儿，下次启动的 orphan sweep 才补收。
    for pid in pids {
        let _ = kill_tree(pid);
    }
}

/// Best-effort CDP `Browser.close` against a profile's DevTools endpoint.
///
/// 返回 `true` 表示命令已送达（引擎随后会自己退出）。返回 `false` 的常见原因：
/// profile 没有 CDP 端点（UI 启动、DevToolsActivePort 从未出现）、握手超时、
/// 或 socket 已被引擎自己断开。调用方拿到 `false` 时继续走窗口消息 + 强杀，
/// 所以这里不区分失败原因。
///
/// 存在的理由：`taskkill /PID`（不带 `/F`）只是投一个 WM_CLOSE，而没有窗口的
/// Chromium 收不到它 —— 自动化场景下「优雅关闭」几乎必然失败，每个窗口都靠
/// 5s 强杀收尾。
async fn try_cdp_browser_close(web_socket_url: &str) -> bool {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    // 握手单独限时：端口可能已被 accept 但引擎还没起好，裸等会把整条关闭
    // 链路一起挂住。
    let ws = match tokio::time::timeout(
        std::time::Duration::from_secs(3),
        tokio_tungstenite::connect_async(web_socket_url),
    )
    .await
    {
        Ok(Ok((ws, _))) => ws,
        _ => return false,
    };

    let (mut sink, mut stream) = ws.split();
    if sink
        .send(Message::Text(
            r#"{"id":1,"method":"Browser.close"}"#.into(),
        ))
        .await
        .is_err()
    {
        return false;
    }
    // 引擎受理后会主动断开连接。读到流结束或等到我方超时都算已送达 ——
    // 真正的退出确认交给调用方的 `child.wait()`。
    let _ = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while stream.next().await.is_some() {}
    })
    .await;
    true
}

#[cfg(windows)]
fn kill_tree(pid: u32) -> bool {
    use std::os::windows::process::CommandExt;
    // /T = whole process tree, /F = force (an orphan has no window to close).
    std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .creation_flags(0x08000000) // CREATE_NO_WINDOW: no console flash
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Build the PowerShell filter around the current engine/user-data paths.
#[cfg(windows)]
fn orphan_script() -> Option<String> {
    let my_pid = std::process::id();
    let mut markers: Vec<String> = Vec::new();
    if let Ok(p) = crate::runtime::runtime_dir() {
        markers.push(p.to_string_lossy().replace('\\', "/"));
    }
    if let Ok(p) = crate::store::user_data_root() {
        markers.push(p.to_string_lossy().replace('\\', "/"));
    }
    // Command lines use backslashes; also keep a backslash variant so engine
    // binaries kept under a non-standard path are still matched.
    let mut quoted: Vec<String> = Vec::new();
    for m in markers {
        quoted.push(m.clone()); // forward-slash variant
        quoted.push(m.replace('/', "\\")); // backslash variant: chrome keeps the original path case
    }
    if quoted.is_empty() {
        return None;
    }
    let cond = quoted
        .iter()
        .map(|m| format!("$_.CommandLine -like \"*{m}*\""))
        .collect::<Vec<_>>()
        .join(" -or ");
    Some(format!(
        "$s={my_pid}; Get-CimInstance Win32_Process -Filter \"Name='chrome.exe'\" | Where-Object {{ $_.ParentProcessId -ne $s -and ({cond}) }} | ForEach-Object {{ $_.ProcessId }}"
    ))
}
