#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! GitGate —— GitHub 本地隧道代理 · 桌面端入口（CPUI 原生界面 + 内置本地 HTTP 代理）。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gitgate::state::AppState;
use gitgate::ui::{gitgate_theme, GitApp};
use gitgate::util;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut port_arg: Option<u16> = None;
    let mut data_arg: Option<PathBuf> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--port" if i + 1 < args.len() => {
                port_arg = args[i + 1].parse::<u16>().ok().filter(|p| *p != 0);
                i += 1;
            }
            "--data-dir" if i + 1 < args.len() => {
                data_arg = Some(PathBuf::from(&args[i + 1]));
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }

    let data_dir = data_arg.unwrap_or_else(util::resolve_data_dir);
    let _ = std::fs::create_dir_all(data_dir.join("tmp"));
    // 遵守“不向 C 盘写临时文件”：把进程 TEMP/TMP 指向数据目录内
    unsafe {
        std::env::set_var("TEMP", data_dir.join("tmp"));
        std::env::set_var("TMP", data_dir.join("tmp"));
    }

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .thread_name("gitgate-net")
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            write_boot_log(&data_dir, &format!("创建网络运行时失败：{e}"));
            return;
        }
    };

    let state = AppState::new(data_dir.clone(), rt.handle().clone());
    if let Some(p) = port_arg {
        let mut cfg = state.engine.cfg();
        if p != cfg.port {
            cfg.port = p;
            let _ = state.apply_config(cfg);
        }
    }

    let cfg = state.engine.cfg();
    let mut boot = format!(
        "启动 GitGate v{}：数据目录 {}，端口 {}，自动启动={}",
        env!("CARGO_PKG_VERSION"),
        util::display_path(&data_dir),
        cfg.port,
        cfg.auto_start
    );
    if cfg.auto_start {
        match state.start_tunnel() {
            Ok(p) => boot.push_str(&format!("，隧道已启动 127.0.0.1:{p}")),
            Err(e) => boot.push_str(&format!("，自动启动失败：{e}")),
        }
    }
    state.log_app(&boot);

    let waker_slot: Arc<Mutex<Option<cpui::Waker>>> = Arc::new(Mutex::new(None));
    {
        let slot = waker_slot.clone();
        state.set_waker(Arc::new(move || {
            if let Ok(guard) = slot.lock() {
                if let Some(w) = guard.as_ref() {
                    w.wake();
                }
            }
        }));
    }

    let app = GitApp::new(state.clone(), waker_slot);
    let mut options = cpui::Options::new("GitGate · GitHub 本地隧道代理")
        .size(1280.0, 840.0)
        .min_size(1080.0, 700.0)
        .theme(gitgate_theme());
    if let Some(icon) = cpui::Bitmap::from_rgba(256, 256, include_bytes!("../assets/icon_256.rgba").to_vec()) {
        options = options.icon(icon);
    }
    let _ = cpui::run(options, app);

    state.log_app("界面已关闭，正在恢复系统代理并停止隧道");
    state.shutdown_cleanup();
    rt.shutdown_timeout(Duration::from_millis(600));
}

fn write_boot_log(data_dir: &std::path::Path, message: &str) {
    use std::io::Write;
    let logs = data_dir.join("logs");
    let _ = std::fs::create_dir_all(&logs);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs.join("app.log"))
    {
        let _ = writeln!(f, "[{}] {message}", util::format_datetime(util::now_ms()));
    }
}
