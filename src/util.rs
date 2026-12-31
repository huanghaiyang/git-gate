//! 通用工具：时间、容量、路径、打开链接 / 目录。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Local, TimeZone};

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn format_datetime(ms: i64) -> String {
    match Local.timestamp_millis_opt(ms).single() {
        Some(dt) => dt.format("%Y-%m-%d %H:%M:%S").to_string(),
        None => "-".into(),
    }
}

pub fn format_clock_time(ms: i64) -> String {
    match Local.timestamp_millis_opt(ms).single() {
        Some(dt) => dt.format("%H:%M:%S").to_string(),
        None => "-".into(),
    }
}

/// 运行时长：`2 小时 5 分` / `3 分 12 秒` / `45 秒`。
pub fn format_elapsed(secs: i64) -> String {
    let s = secs.max(0);
    if s >= 3600 {
        format!("{} 小时 {} 分", s / 3600, (s % 3600) / 60)
    } else if s >= 60 {
        format!("{} 分 {} 秒", s / 60, s % 60)
    } else {
        format!("{s} 秒")
    }
}

pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let b = bytes as f64;
    if b < KB {
        format!("{bytes} B")
    } else if b < KB * KB {
        format!("{:.1} KB", b / KB)
    } else if b < KB * KB * KB {
        format!("{:.2} MB", b / (KB * KB))
    } else {
        format!("{:.2} GB", b / (KB * KB * KB))
    }
}

pub fn format_ms(ms: Option<u32>) -> String {
    match ms {
        None => "—".into(),
        Some(v) if v < 1000 => format!("{v} ms"),
        Some(v) => format!("{:.2} s", v as f64 / 1000.0),
    }
}

/// 数据目录：优先 `GITGATE_DATA_DIR`；调试构建放在项目的 `.runtime/data`，发布版放在 exe 同级的 `data/`。
/// 所有临时文件、日志、配置都落在数据目录内，不向系统盘临时目录写文件。
pub fn resolve_data_dir() -> PathBuf {
    if let Ok(p) = std::env::var("GITGATE_DATA_DIR") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    if cfg!(debug_assertions) {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".runtime")
            .join("data")
    } else if let Ok(exe) = std::env::current_exe() {
        exe.parent()
            .map(|p| p.join("data"))
            .unwrap_or_else(|| PathBuf::from("data"))
    } else {
        PathBuf::from("data")
    }
}

pub fn display_path(path: &Path) -> String {
    let s = path.display().to_string();
    s.strip_prefix(r"\\?\").map(|x| x.to_string()).unwrap_or(s)
}

pub fn open_url(url: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .creation_flags(0x0800_0000)
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

pub fn open_folder(path: &str) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer").arg(path).spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_durations() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(2048), "2.0 KB");
        assert_eq!(format_size(3 * 1024 * 1024), "3.00 MB");
        assert_eq!(format_elapsed(45), "45 秒");
        assert_eq!(format_elapsed(192), "3 分 12 秒");
        assert_eq!(format_elapsed(7500), "2 小时 5 分");
        assert_eq!(format_ms(None), "—");
        assert_eq!(format_ms(Some(83)), "83 ms");
        assert_eq!(format_ms(Some(1250)), "1.25 s");
    }
}
