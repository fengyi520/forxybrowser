// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // 尽早初始化可观测性日志（stderr 重定向 + panic hook），必须在任何
    // eprintln!/Tauri 启动之前执行。
    forxybrowser_lib::init_logging();
    forxybrowser_lib::run()
}
