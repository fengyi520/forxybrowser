//! 与运行时上下文无关的后台任务派发。
//!
//! Tauri 的**同步**命令跑在主线程上 —— 那里没有 Tokio 的运行上下文。
//! 在那种线程里调裸 `tokio::spawn` 会 panic（"there is no reactor running,
//! must be called from the context of a Tokio 1.x runtime"）；更糟的是这条
//! panic 发生在 Windows 消息循环的 `extern "C"` 边界内，无法 unwind →
//! **直接 abort 整个进程**：窗口消失、没有任何错误提示，日志里只留一条
//! `panic in a function that cannot unwind`。
//!
//! 实测（2026-09-17）：点「开始抓包」→ `packet_configure`（同步命令）→
//! `packet_capture::maybe_spawn_worker` → `tokio::spawn` → 进程消失。
//!
//! 所以凡可能被同步命令触发的 spawn 一律走 [`detach`]：
//! - 线程里已有 runtime（async 命令 / axum handler / runtime worker）→
//!   行为与裸 `tokio::spawn` **完全等价**，不会换 runtime；
//! - 没有上下文（主线程 / 任意 std 线程）→ 借 Tauri 自己的 Tokio 句柄，
//!   返回的还是 `tokio::task::JoinHandle`，调用方 `abort()` / `abort_handle()`
//!   一律不受影响。
//!
//! 反例（已安全的写法，别"顺手统一"掉）：`tauri::async_runtime::spawn`
//! 本来就能从任意线程用 —— lib.rs / scheduler.rs 里那些就是。

use std::future::Future;

/// Spawn a background task, whichever Tokio runtime is reachable.
pub fn detach<F>(fut: F) -> tokio::task::JoinHandle<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    match tokio::runtime::Handle::try_current() {
        Ok(h) => h.spawn(fut),
        // 没有 runtime 上下文：借 Tauri 的。`async_runtime::handle()` 惰性
        // 初始化 Tauri 自己的 runtime；`inner()` 是 `tokio::runtime::Handle`
        // 的公开再导出，其 `spawn` 返回 tokio 的 JoinHandle —— 类型不丢。
        Err(_) => tauri::async_runtime::handle().inner().spawn(fut),
    }
}
