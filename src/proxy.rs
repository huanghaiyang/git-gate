//! 本地 HTTP 代理（HTTP/1.1 代理协议）：
//! - `CONNECT host:port`：对 GitHub 域名用优选 IP 建立 TCP 隧道（客户端与 GitHub 端到端 TLS，代理不解密）；
//!   非 GitHub 域名按设置直连；连接失败自动换下一个候选 IP。
//! - 明文 `GET http://host/path`：改写为 origin-form 后转发并回传响应。
//! 只监听 127.0.0.1（由调用方绑定），不对外提供开放代理。

use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

use crate::config::Config;
use crate::domains;
use crate::engine::{Candidates, Engine, RequestLog};
use crate::tls_http;
use crate::util;

/// 上游连接（已建立）。
struct UpstreamConn {
    stream: TcpStream,
    group_id: String,
    ip_label: String,
    failovers: u32,
    detail: String,
}

struct ConnectFail {
    group_id: String,
    detail: String,
}

/// 接收连接的主循环；`shutdown` 触发后停止接受新连接（已有连接继续跑完）。
pub async fn serve(engine: Arc<Engine>, listener: TcpListener, mut shutdown: oneshot::Receiver<()>) {
    // 以监听套接字的真实端口为准（GUI 下等于配置端口；测试或 --port 0 时可能是临时端口）
    let local_port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    loop {
        tokio::select! {
            _ = &mut shutdown => break,
            res = listener.accept() => {
                match res {
                    Ok((stream, _peer)) => {
                        let max = engine.cfg().max_connections.max(8);
                        let active = engine.stats.snapshot().active as usize;
                        if active >= max {
                            drop(stream);
                            continue;
                        }
                        let eng = engine.clone();
                        tokio::spawn(async move {
                            handle_client(eng, stream, local_port).await;
                        });
                    }
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(30)).await;
                    }
                }
            }
        }
    }
}

async fn read_head(client: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut buf: Vec<u8> = Vec::with_capacity(2048);
    let mut tmp = [0u8; 2048];
    loop {
        if buf.len() > 64 * 1024 {
            return None;
        }
        match tokio::time::timeout(Duration::from_secs(15), client.read(&mut tmp)).await {
            Ok(Ok(0)) | Ok(Err(_)) | Err(_) => return None,
            Ok(Ok(n)) => {
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = tls_http::find_header_end(&buf) {
                    let head = String::from_utf8_lossy(&buf[..pos]).to_string();
                    let leftover = buf[pos + 4..].to_vec();
                    return Some((head, leftover));
                }
            }
        }
    }
}

async fn handle_client(engine: Arc<Engine>, mut client: TcpStream, local_port: u16) {
    let _ = client.set_nodelay(true);
    let Some((head, leftover)) = read_head(&mut client).await else {
        return;
    };
    let mut lines = head.split("\r\n");
    let Some(first) = lines.next() else { return };
    let parts: Vec<&str> = first.split_whitespace().collect();
    if parts.len() < 3 {
        let _ = respond_error(&mut client, 400, "Bad Request", "无法解析的请求行").await;
        return;
    }
    let method = parts[0].to_ascii_uppercase();
    let target = parts[1].to_string();
    let version = parts[2].to_string();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_string(), v.trim().to_string())))
        .collect();

    if method == "CONNECT" {
        let Some((host, port)) = domains::parse_host_port(&target, 443) else {
            let _ = respond_error(&mut client, 400, "Bad Request", "CONNECT 目标地址不合法").await;
            return;
        };
        engine.request_begin();
        handle_connect(&engine, client, host, port, leftover).await;
        engine.request_end();
        return;
    }

    if starts_with_ci(&target, "http://") {
        engine.request_begin();
        handle_plain(&engine, client, method, target, version, headers, leftover).await;
        engine.request_end();
        return;
    }

    if target.starts_with('/') {
        let path = target.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
        let port = if local_port != 0 { local_port } else { engine.cfg().port };
        if path == "/pac" || path == "/proxy.pac" {
            // 非全局模式：系统 / 浏览器直接来本机取 PAC 脚本（不走代理）
            respond_pac(&mut client, &port, method == "HEAD").await;
        } else {
            respond_info(&mut client, &port).await;
        }
        return;
    }

    let _ = respond_error(&mut client, 400, "Bad Request", "GitGate 是本地 HTTP 代理，请把代理地址设为 127.0.0.1:<端口>").await;
}

async fn handle_connect(engine: &Arc<Engine>, mut client: TcpStream, host: String, port: u16, leftover: Vec<u8>) {
    let started = Instant::now();
    let cfg = engine.cfg();
    let cands = engine.candidates_for_host(&host).await;
    match open_upstream(engine, &host, port, &cfg, &cands).await {
        Ok(conn) => {
            let resp = format!(
                "HTTP/1.1 200 Connection Established\r\nProxy-Agent: GitGate/{}\r\n\r\n",
                env!("CARGO_PKG_VERSION")
            );
            if let Err(e) = client.write_all(resp.as_bytes()).await {
                engine.request_failed();
                engine.log_request(RequestLog {
                    kind: "CONNECT".into(),
                    host,
                    port,
                    group: conn.group_id,
                    ip: conn.ip_label,
                    ok: false,
                    status: 200,
                    setup_ms: started.elapsed().as_millis() as u32,
                    detail: format!("向客户端写 200 失败：{e}"),
                    ..Default::default()
                });
                return;
            }
            let setup_ms = started.elapsed().as_millis() as u32;
            engine.request_established();
            let seq = engine.log_request(RequestLog {
                kind: "CONNECT".into(),
                host: host.clone(),
                port,
                group: conn.group_id.clone(),
                ip: conn.ip_label.clone(),
                ok: true,
                status: 200,
                setup_ms,
                failover: conn.failovers,
                detail: conn.detail.clone(),
                ..Default::default()
            });
            let mut upstream = conn.stream;
            let mut up_extra = 0u64;
            if !leftover.is_empty() {
                up_extra = leftover.len() as u64;
                if upstream.write_all(&leftover).await.is_err() {
                    engine.finish_log(seq, up_extra, 0, started.elapsed().as_millis() as u32);
                    engine.request_failed();
                    return;
                }
            }
            let idle = Duration::from_secs(cfg.idle_timeout_secs.clamp(10, 7200));
            let (up, down) = pipe_streams(client, upstream, idle).await;
            engine.add_bytes(up + up_extra, down);
            engine.finish_log(seq, up + up_extra, down, started.elapsed().as_millis() as u32);
        }
        Err(fail) => {
            let detail = fail.detail;
            let _ = respond_error(
                &mut client,
                502,
                "Bad Gateway",
                &format!("GitGate 无法连接 {host}:{port}：{detail}"),
            )
            .await;
            engine.request_failed();
            engine.log_request(RequestLog {
                kind: "CONNECT".into(),
                host,
                port,
                group: fail.group_id,
                ip: "-".into(),
                ok: false,
                status: 502,
                setup_ms: started.elapsed().as_millis() as u32,
                detail,
                ..Default::default()
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_plain(
    engine: &Arc<Engine>,
    mut client: TcpStream,
    method: String,
    target: String,
    version: String,
    headers: Vec<(String, String)>,
    leftover: Vec<u8>,
) {
    let started = Instant::now();
    let cfg = engine.cfg();
    let rest = target[7..].to_string(); // 去掉 "http://"
    let (authority, path) = match rest.find('/') {
        Some(i) => (rest[..i].to_string(), rest[i..].to_string()),
        None => (rest.clone(), "/".to_string()),
    };
    let Some((host, port)) = domains::parse_host_port(&authority, 80) else {
        let _ = respond_error(&mut client, 400, "Bad Request", "请求 URL 的主机地址不合法").await;
        engine.request_failed();
        return;
    };
    let cands = engine.candidates_for_host(&host).await;
    match open_upstream(engine, &host, port, &cfg, &cands).await {
        Ok(conn) => {
            let mut req = format!("{method} {path} {version}\r\n");
            let has_host = headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host"));
            if !has_host {
                req.push_str(&format!("Host: {authority}\r\n"));
            }
            for (k, v) in &headers {
                let kl = k.to_ascii_lowercase();
                if kl == "proxy-connection" || kl == "proxy-authorization" || kl == "connection" || kl == "keep-alive" {
                    continue;
                }
                req.push_str(&format!("{k}: {v}\r\n"));
            }
            req.push_str("Connection: close\r\n\r\n");
            let req_len = req.len() as u64;
            let mut upstream = conn.stream;
            let sent = upstream.write_all(req.as_bytes()).await.is_ok()
                && (leftover.is_empty() || upstream.write_all(&leftover).await.is_ok());
            if !sent {
                let _ = respond_error(&mut client, 502, "Bad Gateway", "向上游发送请求失败").await;
                engine.request_failed();
                engine.log_request(RequestLog {
                    kind: "HTTP".into(),
                    host,
                    port,
                    group: conn.group_id,
                    ip: conn.ip_label,
                    ok: false,
                    status: 502,
                    setup_ms: started.elapsed().as_millis() as u32,
                    detail: "写入上游失败".into(),
                    ..Default::default()
                });
                return;
            }
            let setup_ms = started.elapsed().as_millis() as u32;
            engine.request_established();
            let seq = engine.log_request(RequestLog {
                kind: "HTTP".into(),
                host: host.clone(),
                port,
                group: conn.group_id,
                ip: conn.ip_label,
                ok: true,
                status: 200,
                setup_ms,
                failover: conn.failovers,
                detail: conn.detail,
                ..Default::default()
            });
            let idle = Duration::from_secs(cfg.idle_timeout_secs.clamp(10, 7200));
            let (up, down) = pipe_streams_inner(client, upstream, idle, Some(Duration::from_millis(1500))).await;
            let up_total = up + leftover.len() as u64 + req_len;
            engine.add_bytes(up_total, down);
            engine.finish_log(seq, up_total, down, started.elapsed().as_millis() as u32);
        }
        Err(fail) => {
            let detail = fail.detail;
            let _ = respond_error(
                &mut client,
                502,
                "Bad Gateway",
                &format!("GitGate 无法连接 {host}:{port}：{detail}"),
            )
            .await;
            engine.request_failed();
            engine.log_request(RequestLog {
                kind: "HTTP".into(),
                host,
                port,
                group: fail.group_id,
                ip: "-".into(),
                ok: false,
                status: 502,
                setup_ms: started.elapsed().as_millis() as u32,
                detail,
                ..Default::default()
            });
        }
    }
}

/// 连接到上游：GitHub 域名按候选 IP 排序依次尝试（失败换下一个），非 GitHub 走系统 DNS 直连。
async fn open_upstream(
    engine: &Arc<Engine>,
    host: &str,
    port: u16,
    cfg: &Config,
    cands: &Candidates,
) -> Result<UpstreamConn, ConnectFail> {
    let timeout = Duration::from_millis(cfg.connect_timeout_ms.clamp(300, 30_000));

    if cands.direct {
        if !cfg.direct_non_github {
            return Err(ConnectFail {
                group_id: "direct".into(),
                detail: "该域名不是 GitHub 域名，且设置中已关闭「非 GitHub 域名直连」".into(),
            });
        }
        return match connect_direct(host, port, timeout).await {
            Ok((stream, ip)) => Ok(UpstreamConn {
                stream,
                group_id: "direct".into(),
                ip_label: ip.to_string(),
                failovers: 0,
                detail: "直连".into(),
            }),
            Err(e) => Err(ConnectFail {
                group_id: "direct".into(),
                detail: e,
            }),
        };
    }

    if cands.ips.is_empty() {
        return Err(ConnectFail {
            group_id: cands.group_id.clone(),
            detail: format!("线路组「{}」没有可用候选 IP（可在线路池启用候选，或等待探测/刷新）", cands.group_name),
        });
    }

    let mut last_err = String::new();
    let mut tried = 0usize;
    // 单次请求最多尝试评分最靠前的 8 个候选，避免极端网络下客户端等待过久
    const MAX_ATTEMPTS: usize = 8;
    for (i, ip) in cands.ips.iter().take(MAX_ATTEMPTS).enumerate() {
        let t0 = Instant::now();
        let attempt = tokio::time::timeout(timeout, TcpStream::connect((*ip, port))).await;
        match attempt {
            Ok(Ok(stream)) => {
                let _ = stream.set_nodelay(true);
                let ms = t0.elapsed().as_millis() as u32;
                if let Some(idx) = cands.group_idx {
                    engine.note_success(idx, *ip, ms);
                }
                if i > 0 {
                    engine.add_failover(i as u64);
                }
                let detail = if i == 0 {
                    format!("首选 IP · 握手 {ms}ms")
                } else {
                    format!("换线第 {} 个候选 · 握手 {ms}ms", i + 1)
                };
                return Ok(UpstreamConn {
                    stream,
                    group_id: cands.group_id.clone(),
                    ip_label: ip.to_string(),
                    failovers: i as u32,
                    detail,
                });
            }
            Ok(Err(e)) => {
                last_err = format!("{ip} 连接失败（{e}）");
            }
            Err(_) => {
                last_err = format!("{ip} 连接超时");
            }
        }
        tried += 1;
        if let Some(idx) = cands.group_idx {
            engine.note_failure(idx, *ip, &last_err);
        }
    }
    Err(ConnectFail {
        group_id: cands.group_id.clone(),
        detail: format!("已尝试 {tried} 个候选 IP 均失败（最近：{last_err}）"),
    })
}

async fn connect_direct(host: &str, port: u16, timeout: Duration) -> Result<(TcpStream, IpAddr), String> {
    let addrs = tls_http::resolve_system(host, port).await?;
    let mut last = String::from("没有可用地址");
    for a in addrs.iter().take(6) {
        match tokio::time::timeout(timeout, TcpStream::connect(*a)).await {
            Ok(Ok(s)) => {
                let _ = s.set_nodelay(true);
                return Ok((s, a.ip()));
            }
            Ok(Err(e)) => last = format!("{} 连接失败（{e}）", a.ip()),
            Err(_) => last = format!("{} 连接超时", a.ip()),
        }
    }
    Err(format!("直连失败：{last}"))
}

async fn respond_error(client: &mut TcpStream, code: u16, reason: &str, detail: &str) -> std::io::Result<()> {
    let body = format!("GitGate 本地隧道代理\n{code} {reason}\n{detail}\n");
    let resp = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    client.write_all(resp.as_bytes()).await?;
    let _ = client.shutdown().await;
    Ok(())
}

async fn respond_pac(client: &mut TcpStream, port: &u16, head_only: bool) {
    let body = crate::pac::pac_script(&format!("127.0.0.1:{port}"));
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig; charset=utf-8\r\n\
         Content-Length: {}\r\nCache-Control: no-cache, no-store, must-revalidate\r\n\
         Pragma: no-cache\r\nConnection: close\r\n\r\n",
        body.len()
    );
    if head_only {
        let _ = client.write_all(head.as_bytes()).await;
    } else {
        let mut resp = Vec::with_capacity(head.len() + body.len());
        resp.extend_from_slice(head.as_bytes());
        resp.extend_from_slice(body.as_bytes());
        let _ = client.write_all(&resp).await;
    }
    let _ = client.shutdown().await;
}

async fn respond_info(client: &mut TcpStream, port: &u16) {
    let body = format!(
        "GitGate 本地隧道代理运行中\n\n\
         代理地址：http://127.0.0.1:{port}\n\
         非全局模式 PAC：http://127.0.0.1:{port}/pac （只有 GitHub 域名走隧道，其余直连）\n\n\
         git 仅 GitHub 走隧道：\n  git config --global http.https://github.com.proxy http://127.0.0.1:{port}\n\
         撤销：\n  git config --global --unset http.https://github.com.proxy\n\n\
         原理：CONNECT 隧道把 GitHub 域名接到优选 IP，TLS 仍由客户端与 GitHub 服务器端到端握手（代理不解密）。\n"
    );
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = client.write_all(resp.as_bytes()).await;
    let _ = client.shutdown().await;
}

fn starts_with_ci(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix)
}

// ---------------------------------------------------------------------------
// 双向转发（带半关闭与空闲超时）
// ---------------------------------------------------------------------------

async fn copy_dir(mut r: OwnedReadHalf, mut w: OwnedWriteHalf, activity: Arc<AtomicU64>) -> std::io::Result<u64> {
    let mut buf = vec![0u8; 32 * 1024];
    let mut total = 0u64;
    loop {
        let n = r.read(&mut buf).await?;
        if n == 0 {
            let _ = w.shutdown().await;
            return Ok(total);
        }
        w.write_all(&buf[..n]).await?;
        total += n as u64;
        activity.store(util::now_ms().max(0) as u64, Ordering::Relaxed);
    }
}

/// 双向拷贝 `client` ↔ `upstream`，返回 (client→upstream 字节数, upstream→client 字节数)。
/// 任一方向 EOF 后对另一侧做写半关闭并等待另一方向结束；两个方向都无流量超过 `idle` 则强制断开。
pub async fn pipe_streams(client: TcpStream, upstream: TcpStream, idle: Duration) -> (u64, u64) {
    pipe_streams_inner(client, upstream, idle, None).await
}

/// `half_close_grace`：任一方向结束后，最多再等另一方向这么久就收尾。
/// 明文 HTTP 转发用短宽限（上游回完 `Connection: close` 后不必等客户端先关）；
/// CONNECT 隧道传 `None`，保留完整的半关闭语义（如客户端发完 close_notify 后继续读）。
async fn pipe_streams_inner(
    client: TcpStream,
    upstream: TcpStream,
    idle: Duration,
    half_close_grace: Option<Duration>,
) -> (u64, u64) {
    let (cr, cw) = client.into_split();
    let (ur, uw) = upstream.into_split();
    let activity = Arc::new(AtomicU64::new(util::now_ms().max(0) as u64));
    let mut up = Box::pin(copy_dir(cr, uw, activity.clone())); // client → upstream
    let mut down = Box::pin(copy_dir(ur, cw, activity.clone())); // upstream → client
    let mut up_done = false;
    let mut down_done = false;
    let (mut up_bytes, mut down_bytes) = (0u64, 0u64);
    let idle_ms = idle.as_millis() as u64;
    let mut grace_deadline: Option<tokio::time::Instant> = None;

    loop {
        if up_done && down_done {
            break;
        }
        let now = util::now_ms().max(0) as u64;
        let last = activity.load(Ordering::Relaxed);
        if now >= last.saturating_add(idle_ms) {
            break;
        }
        let mut wait_ms = (last + idle_ms - now).min(60_000).max(1);
        if let Some(grace) = half_close_grace.filter(|_| up_done || down_done) {
            let dl = *grace_deadline.get_or_insert_with(|| tokio::time::Instant::now() + grace);
            let left = dl.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                break;
            }
            wait_ms = wait_ms.min(left.as_millis().max(1) as u64);
        }
        let wait = Duration::from_millis(wait_ms);
        let sleep = tokio::time::sleep(wait);
        tokio::pin!(sleep);
        tokio::select! {
            r = &mut up, if !up_done => {
                up_done = true;
                match r {
                    Ok(n) => up_bytes = n,
                    Err(_) => break,
                }
            }
            r = &mut down, if !down_done => {
                down_done = true;
                match r {
                    Ok(n) => down_bytes = n,
                    Err(_) => break,
                }
            }
            _ = &mut sleep => {}
        }
    }
    (up_bytes, down_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_with_ci_works() {
        assert!(starts_with_ci("HTTP://example.com/", "http://"));
        assert!(starts_with_ci("http://example.com/", "http://"));
        assert!(!starts_with_ci("https://example.com/", "http://"));
        assert!(!starts_with_ci("http:/", "http://"));
    }
}
