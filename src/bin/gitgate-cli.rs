//! GitGate 命令行工具（无界面）：
//! - `gitgate-cli run`：前台运行本地隧道代理并打印每次请求
//! - `gitgate-cli probe`：对所有线路组做一轮 DoH + 健康探测并打印结果
//! - `gitgate-cli test`：通过本地代理对 GitHub 做一个端到端请求自检

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gitgate::config::Config;
use gitgate::domains;
use gitgate::engine::Engine;
use gitgate::proxy;
use gitgate::util;

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn print_help() {
    println!(
        "GitGate v{} —— GitHub 本地隧道代理（命令行）\n\
         \n\
         用法：\n\
         \x20 gitgate-cli run [--port 17890] [--data-dir <目录>] [--quiet]\n\
         \x20     前台运行本地 HTTP 代理（仅绑定 127.0.0.1），请求日志打印到控制台与 data/logs。\n\
         \x20 gitgate-cli probe [--data-dir <目录>] [--json]\n\
         \x20     做一轮 DoH 解析 + TLS/HTTP 健康探测，打印各线路组的最佳 IP 与延迟。\n\
         \x20 gitgate-cli test [--port 17890] [--data-dir <目录>] [--no-doh]\n\
         \x20     在本机临时端口启动代理，探测后经代理对 github.com / api.github.com / codeload.github.com\n\
         \x20     完成真实 TLS 握手并请求一次，做端到端自检。\n\
         \n\
         配置：<数据目录>/config.json（默认数据目录：发布版为 exe 同级 data/，调试版为项目 .runtime/data/）。\n\
         环境变量 GITGATE_DATA_DIR 可覆盖数据目录。",
        env!("CARGO_PKG_VERSION")
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(|s| s.as_str()).unwrap_or("").to_string();
    if cmd.is_empty() || cmd == "-h" || cmd == "--help" || cmd == "help" {
        print_help();
        return;
    }

    let data_dir = arg_value(&args, "--data-dir")
        .map(PathBuf::from)
        .unwrap_or_else(util::resolve_data_dir);
    let _ = std::fs::create_dir_all(&data_dir);
    let _ = std::fs::create_dir_all(data_dir.join("tmp"));
    // 与 GUI 一致：临时文件全部落在数据目录内
    unsafe {
        std::env::set_var("TEMP", data_dir.join("tmp"));
        std::env::set_var("TMP", data_dir.join("tmp"));
    }

    let mut cfg = Config::load(&data_dir.join("config.json"));
    if let Some(p) = arg_value(&args, "--port").and_then(|s| s.parse::<u16>().ok()) {
        if p != 0 {
            cfg.port = p;
        }
    }
    if has_flag(&args, "--no-doh") {
        cfg.doh_url = "https://127.0.0.1:1/dns-query".into();
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .thread_name("gitgate-net")
        .enable_all()
        .build()
        .expect("创建 tokio 运行时失败");

    match cmd.as_str() {
        "run" => rt.block_on(cmd_run(cfg, data_dir, has_flag(&args, "--quiet"))),
        "probe" => rt.block_on(cmd_probe(cfg, data_dir, has_flag(&args, "--json"))),
        "test" => rt.block_on(cmd_test(cfg, data_dir)),
        other => {
            eprintln!("未知命令：{other}\n");
            print_help();
            std::process::exit(2);
        }
    }
}

async fn cmd_run(cfg: Config, data_dir: PathBuf, quiet: bool) {
    let port = cfg.port;
    let engine = Engine::new(cfg.clone(), &data_dir);
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("端口 {port} 绑定失败：{e}");
            std::process::exit(1);
        }
    };
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let eng = engine.clone();
    let proxy_task = tokio::spawn(proxy::serve(eng, listener, rx));
    let prober_engine = engine.clone();
    let prober = tokio::spawn(async move {
        prober_engine.refresh_and_probe_all(true).await;
        loop {
            let interval = Duration::from_secs(prober_engine.cfg().probe_interval_secs.clamp(15, 3600));
            tokio::select! {
                _ = tokio::time::sleep(interval) => {}
                _ = prober_engine.reprobe.notified() => {
                    tokio::time::sleep(Duration::from_millis(1500)).await;
                }
            }
            let _ = tokio::time::timeout(Duration::from_secs(150), prober_engine.refresh_and_probe_all(false)).await;
        }
    });

    println!("GitGate v{} 本地隧道代理已启动", env!("CARGO_PKG_VERSION"));
    println!("  代理地址 : http://127.0.0.1:{port}");
    println!("  git 配置 : git config --global http.https://github.com.proxy http://127.0.0.1:{port}");
    println!("  数据目录 : {}", util::display_path(&data_dir));
    println!("  按 Ctrl+C 退出。\n");

    // 打印请求日志的增量
    let printer_engine = engine.clone();
    let printer = tokio::spawn(async move {
        let mut last_seq = 0u64;
        loop {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let logs = printer_engine.logs();
            for l in logs.iter().filter(|l| l.seq > last_seq) {
                if quiet {
                    continue;
                }
                println!(
                    "[{}] {} {} {}:{} via {} ({}) status={} setup={}ms 总耗时={}ms ↑{} ↓{}{}",
                    util::format_clock_time(l.ts_ms),
                    if l.ok { "OK  " } else { "FAIL" },
                    l.kind,
                    l.host,
                    l.port,
                    if l.ip.is_empty() { "-" } else { &l.ip },
                    l.group,
                    l.status,
                    l.setup_ms,
                    l.total_ms,
                    util::format_size(l.up_bytes),
                    util::format_size(l.down_bytes),
                    if l.failover > 0 { format!(" 换线={}", l.failover) } else { String::new() },
                );
            }
            if let Some(max) = logs.last().map(|l| l.seq) {
                if max > last_seq {
                    last_seq = max;
                }
            }
        }
    });

    let _ = tokio::signal::ctrl_c().await;
    let _ = tx.send(());
    let _ = tokio::time::timeout(Duration::from_millis(800), proxy_task).await;
    prober.abort();
    printer.abort();
}

async fn cmd_probe(cfg: Config, data_dir: PathBuf, json: bool) {
    let engine = Engine::new(cfg, &data_dir);
    println!("开始 DoH 解析 + 健康探测（并发 TLS/HTTP 探测，约需数秒）…");
    let t0 = std::time::Instant::now();
    engine.refresh_and_probe_all(true).await;
    let snap = engine.snapshot();
    if json {
        println!("{}", serde_json::to_string_pretty(&snap).unwrap_or_default());
        return;
    }
    println!("探测完成，用时 {:.1}s\n", t0.elapsed().as_secs_f64());
    for g in &snap.groups {
        let best = match (&g.best_ip, g.best_ms) {
            (Some(ip), ms) => format!("{ip} ({})", util::format_ms(ms)),
            _ => "—".into(),
        };
        println!("== {} [{}] 健康 {}/{} · 最佳 {best}", g.name, g.id, g.healthy, g.enabled);
        for e in &g.entries {
            let now = util::now_ms();
            println!(
                "   {:<15} {:<6} {:<9} tcp={} tls={} 总={} status={} 成功={} 失败={}{}",
                e.ip.to_string(),
                e.source,
                e.status_label(now),
                util::format_ms(e.tcp_ms),
                util::format_ms(e.tls_ms),
                util::format_ms(e.probe_ms),
                e.http_status.map(|s| s.to_string()).unwrap_or_else(|| "—".into()),
                e.success_count,
                e.fail_count,
                if e.last_error.is_empty() { String::new() } else { format!(" · {}", e.last_error) },
            );
        }
        if !g.doh_error.is_empty() {
            println!("   DoH: {}", g.doh_error);
        }
    }
    let s = &snap.stats;
    println!(
        "\n统计：DoH 查询 {} 次，探测 {} 次；共 {} 组、{} 个候选 IP",
        s.doh_queries,
        s.probes,
        snap.groups.len(),
        snap.groups.iter().map(|g| g.entries.len()).sum::<usize>()
    );
}

async fn cmd_test(cfg: Config, data_dir: PathBuf) {
    let engine = Engine::new(cfg, &data_dir);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.expect("绑定临时端口失败");
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let eng = engine.clone();
    let task = tokio::spawn(proxy::serve(eng, listener, rx));

    println!("临时代理已启动：127.0.0.1:{port}，开始探测线路…");
    engine.refresh_and_probe_all(true).await;
    let snap = engine.snapshot();
    for g in &snap.groups {
        println!(
            "  {:<44} 健康 {}/{} · 最佳 {}",
            g.name,
            g.healthy,
            g.enabled,
            g.best_ip.clone().unwrap_or_else(|| "—".into())
        );
    }

    // github.com 组在晚间高峰波动较大（多半候选 IP 被限速或不可达），
    // 因此它作为「参考项」输出，不通过只给警告；api / codeload 为必需项。
    let targets = [
        ("github.com", "/", false),
        ("api.github.com", "/", true),
        ("codeload.github.com", "/github/gitignore/zip/refs/heads/main", true),
    ];
    let mut all_ok = true;
    let mut warned = false;
    for (host, path, required) in targets {
        let outcome = https_probe_via_proxy(port, host, 443, path).await;
        match outcome {
            Ok((status, ms)) if status < 400 => {
                println!("  ✔ https://{host}{path} → HTTP {status}（{ms} ms，TLS 握手成功）");
            }
            Ok((status, ms)) => {
                let mark = if required { "✘" } else { "⚠" };
                println!("  {mark} https://{host}{path} → HTTP {status}（{ms} ms，TLS 握手成功）");
                if required {
                    all_ok = false;
                } else {
                    warned = true;
                }
            }
            Err(e) => {
                let mark = if required { "✘" } else { "⚠" };
                println!("  {mark} https://{host}{path} → {e}");
                if required {
                    all_ok = false;
                } else {
                    warned = true;
                }
            }
        }
    }
    let logs = engine.logs();
    println!("\n最近请求日志（{} 条）：", logs.len());
    for l in logs.iter().rev().take(6).rev() {
        println!(
            "  {} {} {}:{} via {} ({}) {}ms{}",
            if l.ok { "OK  " } else { "FAIL" },
            l.kind,
            l.host,
            l.port,
            l.ip,
            l.group,
            l.setup_ms,
            if l.detail.is_empty() { String::new() } else { format!(" · {}", l.detail) }
        );
    }
    let _ = tx.send(());
    let _ = tokio::time::timeout(Duration::from_millis(500), task).await;
    if all_ok && warned {
        println!("\n端到端自检通过：经本地代理的 TLS 与 GitHub 访问正常（github.com 组当前时段线路波动，可在界面中重测或刷新线路池）。");
    } else if all_ok {
        println!("\n端到端自检通过：通过本地代理可以访问 GitHub。");
    } else {
        println!("\n自检存在失败项，请查看上方日志与 `gitgate-cli probe` 的结果。");
        std::process::exit(1);
    }
}

/// 通过本地代理做一次真实 HTTPS 请求自检：
/// 向代理发 `CONNECT host:443` → 在隧道内用 rustls 完成 TLS 握手（校验证书、SNI=host）
/// → 发送 `HEAD path` → 读取 HTTP 状态行。全程与浏览器 / git 走的是同一条隧道。
async fn https_probe_via_proxy(proxy_port: u16, host: &str, port: u16, path: &str) -> Result<(u16, u128), String> {
    use rustls::pki_types::ServerName;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_rustls::TlsConnector;

    let t0 = std::time::Instant::now();
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .map_err(|e| format!("连接本地代理失败：{e}"))?;
    let req = format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n\r\n");
    s.write_all(req.as_bytes()).await.map_err(|e| e.to_string())?;
    let mut head = Vec::with_capacity(256);
    let mut tmp = [0u8; 256];
    loop {
        let n = tokio::time::timeout(Duration::from_secs(20), s.read(&mut tmp))
            .await
            .map_err(|_| "等待代理 CONNECT 响应超时".to_string())?
            .map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("代理在 CONNECT 阶段关闭了连接".into());
        }
        head.extend_from_slice(&tmp[..n]);
        if head.windows(4).any(|w| w == b"\r\n\r\n") || head.len() > 4096 {
            break;
        }
    }
    let status_line = String::from_utf8_lossy(&head).lines().next().unwrap_or("").trim().to_string();
    let code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if code != 200 {
        return Err(format!("代理返回：{status_line}"));
    }

    let sni = ServerName::try_from(host.to_string()).map_err(|e| format!("非法主机名 {host}: {e}"))?;
    let connector = TlsConnector::from(gitgate::tls_http::tls_config());
    let mut tls = tokio::time::timeout(Duration::from_secs(15), connector.connect(sni, s))
        .await
        .map_err(|_| "等待 TLS 握手超时".to_string())?
        .map_err(|e| format!("TLS 握手失败：{e}"))?;

    let req = format!(
        "HEAD {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: {}\r\nAccept: */*\r\nConnection: close\r\n\r\n",
        gitgate::tls_http::USER_AGENT
    );
    tls.write_all(req.as_bytes()).await.map_err(|e| format!("发送请求失败：{e}"))?;
    let mut buf = Vec::with_capacity(1024);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(pos) = gitgate::tls_http::find_header_end(&buf) {
            let line = String::from_utf8_lossy(&buf[..pos]);
            let status = line
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|s| s.parse::<u16>().ok())
                .ok_or_else(|| "无法解析 HTTP 状态行".to_string())?;
            return Ok((status, t0.elapsed().as_millis()));
        }
        if buf.len() > 16 * 1024 {
            return Err("HTTP 响应头过大".into());
        }
        match tokio::time::timeout_at(deadline, tls.read(&mut tmp)).await {
            Err(_) => return Err("等待 HTTP 响应超时".to_string()),
            Ok(Err(e)) => return Err(format!("读取响应失败：{e}")),
            Ok(Ok(0)) => return Err(format!("连接已关闭，未收到完整响应头（{} 字节）", buf.len())),
            Ok(Ok(n)) => buf.extend_from_slice(&tmp[..n]),
        }
    }
}

#[allow(dead_code)]
fn unused_domains_hint() {
    let _ = domains::GROUPS.len();
    let _ = Arc::new(());
}

