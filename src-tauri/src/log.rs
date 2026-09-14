//! 统一可观测性日志。
//!
//! release 包在 Windows 上是 GUI 子系统（`windows_subsystem = "windows"`，
//! 见 main.rs），没有控制台 —— 散落在各模块的 `eprintln!`（约 126 处）在
//! 生产环境"写了但看不见"。这里做三件事：
//!
//! 1. **stderr 重定向**：把标准错误句柄指到 `<config_root>/logs/launcher-stderr.log`，
//!    让既有 `eprintln!` 自动落盘（不必逐个改造调用点）。
//! 2. **panic hook**：panic 消息 + backtrace 写结构化 JSONL，绕开 stderr 锁。
//! 3. **结构化 JSONL**：新代码（引擎启动/退出、前端错误）写入
//!    `<config_root>/logs/app-YYYY-MM-DD.jsonl`，并支持一键导出诊断包。

use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};

// ------------------------ 路径 / 时间 ------------------------

pub fn logs_dir() -> Result<PathBuf, String> {
    crate::store::config_root()
        .map(|r| r.join("logs"))
        .map_err(|e| e.to_string())
}

fn today_key() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}

fn fmt_ts() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

// ------------------------ 结构化 JSONL ------------------------

/// 追加一行 JSONL；磁盘失败静默（日志不能拖垮主流程）。
pub fn write_json(level: &str, module: &str, message: &str, extra: Option<Value>) {
    let Ok(dir) = logs_dir() else { return };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join(format!("app-{}.jsonl", today_key()));
    let mut entry = json!({
        "ts": fmt_ts(),
        "level": level,
        "module": module,
        "message": message,
    });
    if let Some(Value::Object(map)) = extra {
        if let Some(obj) = entry.as_object_mut() {
            for (k, v) in map {
                obj.insert(k, v);
            }
        }
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{entry}");
    }
}

// ------------------------ stderr -> 文件 ------------------------

/// stderr 重定向目标：<config_root>/logs/launcher-stderr.log
fn stderr_path() -> PathBuf {
    logs_dir()
        .map(|d| d.join("launcher-stderr.log"))
        .unwrap_or_else(|_| std::env::temp_dir().join("forxybrowser-launcher-stderr.log"))
}

#[cfg(windows)]
fn redirect_stderr_impl() {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_APPEND_DATA, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE,
        OPEN_ALWAYS,
    };
    use windows_sys::Win32::System::Console::{SetStdHandle, STD_ERROR_HANDLE};
    let path = stderr_path();
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
        let handle = CreateFileW(
            wide.as_ptr(),
            FILE_APPEND_DATA,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        );
        if !handle.is_null() {
            // Rust std 的 Windows stderr 每次写都经 GetStdHandle 取句柄
            // （不缓存），所以 SetStdHandle 后既有 eprintln! 立即落盘
            // （已用 throwaway probe 实测验证）。
            SetStdHandle(STD_ERROR_HANDLE, handle);
        }
    }
}

#[cfg(unix)]
fn redirect_stderr_impl() {
    use std::os::fd::AsRawFd;
    if let Ok(f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(stderr_path())
    {
        unsafe { libc::dup2(f.as_raw_fd(), 2) };
        // fd 2 已指向文件；drop 本地 File 以免关闭 fd。
        std::mem::forget(f);
    }
}

fn redirect_stderr() {
    // FORXY_LOG_CONSOLE=1 保留终端输出（调试用）。
    let keep_console = std::env::var("FORXY_LOG_CONSOLE")
        .map(|v| v == "1")
        .unwrap_or(false);
    // FORXY_LOG_STDERR_FILE=1 强制写入文件，即使在 debug 构建（测试用）。
    let force_file = std::env::var("FORXY_LOG_STDERR_FILE")
        .map(|v| v == "1")
        .unwrap_or(false);
    if keep_console {
        return;
    }
    let should_redirect = force_file || !cfg!(debug_assertions);
    if should_redirect && logs_dir().is_ok() {
        redirect_stderr_impl();
    }
}

// ------------------------ panic hook ------------------------

fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| format!("non-string panic payload: {:?}", info.payload()));
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_default();
        let backtrace = std::backtrace::Backtrace::force_capture();
        let entry = json!({
            "ts": fmt_ts(),
            "level": "panic",
            "module": "panic",
            "message": message,
            "location": location,
            "backtrace": backtrace.to_string(),
        });
        if let Ok(dir) = logs_dir() {
            if std::fs::create_dir_all(&dir).is_ok() {
                let path = dir.join(format!("app-{}.jsonl", today_key()));
                if let Ok(mut f) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)
                {
                    let _ = writeln!(f, "{entry}");
                }
            }
        }
        // 尽量也输出到 stderr（dev 控制台可见；panic 同一线程可重入 stderr 锁，安全）。
        let _ = writeln!(std::io::stderr(), "PANIC {location}: {message}\n{backtrace}");
    }));
}

// ------------------------ 入口 ------------------------

/// 启动时初始化：stderr 重定向 + panic hook（幂等，任何入口可安全重复调用）。
pub fn init() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        redirect_stderr();
        install_panic_hook();
        write_json("info", "launcher", "logging initialized", None);
    });
}

// ------------------------ 业务埋点 ------------------------

/// 引擎子进程退出记录（含异常退出码/被杀），与 engine_launched 配对可统计
/// 崩溃率与启动成功率。
pub fn engine_exit(profile_id: &str, exit_code: Option<i32>, uptime_ms: u64, reason: &str) {
    write_json(
        "info",
        "engine",
        "profile engine exited",
        Some(json!({
            "profile_id": profile_id,
            "exit_code": exit_code,
            "uptime_ms": uptime_ms,
            "reason": reason,
        })),
    );
}

/// 引擎启动成功记录（CDP ready）。
pub fn engine_launched(profile_id: &str) {
    write_json(
        "info",
        "engine",
        "profile engine launched",
        Some(json!({ "profile_id": profile_id })),
    );
}

// ------------------------ 前端错误上报 ------------------------

/// 前端运行时错误（window.onerror / unhandledrejection / React ErrorBoundary）。
#[tauri::command]
pub fn frontend_error(level: String, message: String, stack: String) {
    write_json(&level, "frontend", &message, Some(json!({ "stack": stack })));
}

// ------------------------ 诊断导出 ------------------------

/// 导出诊断包：复制 api_logs + logs + 脱敏配置 + 环境信息到 target_dir，
/// 返回生成的目录路径。
#[tauri::command]
pub fn export_diagnostics(target_dir: String) -> Result<String, String> {
    let out = PathBuf::from(&target_dir).join(format!(
        "forxy-diagnostics-{}",
        chrono::Utc::now().format("%Y%m%d-%H%M%S")
    ));
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;

    for sub in ["api_logs", "logs"] {
        if let Ok(src) = crate::store::config_root().map(|r| r.join(sub)) {
            if src.exists() {
                copy_dir(&src, &out.join(sub)).map_err(|e| e.to_string())?;
            }
        }
    }

    let mut redacted = crate::settings::load()
        .ok()
        .and_then(|s| serde_json::to_value(s).ok())
        .unwrap_or_else(|| json!({ "unavailable": true }));
    redact(&mut redacted);
    std::fs::write(
        out.join("settings.redacted.json"),
        serde_json::to_string_pretty(&redacted).unwrap_or_default(),
    )
    .map_err(|e| e.to_string())?;

    let env = json!({
        "app_version": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "family": std::env::consts::FAMILY,
        "exported_at": fmt_ts(),
        "api_log_enabled": crate::api::log_enabled(),
        "config_root": crate::store::config_root().map(|p| p.display().to_string()).unwrap_or_default(),
    });
    std::fs::write(
        out.join("environment.json"),
        serde_json::to_string_pretty(&env).unwrap_or_default(),
    )
    .map_err(|e| e.to_string())?;

    Ok(out.display().to_string())
}

fn copy_dir(src: &Path, dest: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dest)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let from = entry.path();
        let to = dest.join(entry.file_name());
        if ty.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// 递归把敏感字段打码（诊断导出前调用），按 key 名保守匹配。
fn redact(value: &mut Value) {
    const SENSITIVE: &[&str] = &[
        "secret", "token", "password", "passwd", "credential", "authorization", "api_key",
        "apikey", "key",
    ];
    match value {
        Value::Object(map) => {
            let keys: Vec<String> = map.keys().cloned().collect();
            for k in keys {
                let lower = k.to_lowercase();
                let is_sensitive = SENSITIVE.iter().any(|s| lower.contains(s));
                if is_sensitive {
                    map.insert(k, Value::String("<redacted>".to_string()));
                } else if let Some(v) = map.get_mut(&k) {
                    redact(v);
                }
            }
        }
        Value::Array(arr) => {
            for v in arr.iter_mut() {
                redact(v);
            }
        }
        _ => {}
    }
}