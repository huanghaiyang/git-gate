//! 代理端到端集成测试：用本地回显 / 明文 HTTP 服务器模拟上游，验证
//! 隧道转发、候选 IP 失败换线、明文代理改写、非 GitHub 拒绝与该闭行为。

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gitgate::config::{Config, CustomHost};
use gitgate::engine::Engine;
use gitgate::proxy;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

fn test_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(".runtime")
        .join("test-proxy")
        .join(tag);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn base_cfg(custom_ips: Vec<&str>) -> Config {
    let mut cfg = Config::default();
    cfg.connect_timeout_ms = 400;
    cfg.probe_timeout_ms = 1000;
    cfg.doh_url = "http://127.0.0.1:1/dns-query".into();
    cfg.custom_hosts.push(CustomHost {
        domain: "github.com".into(),
        ips: custom_ips.into_iter().map(|s| s.to_string()).collect(),
    });
    cfg
}

async fn start_proxy(engine: Arc<Engine>) -> (u16, oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = oneshot::channel();
    let task = tokio::spawn(proxy::serve(engine, listener, rx));
    (port, tx, task)
}

async fn read_until(stream: &mut TcpStream, needle: &[u8]) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    loop {
        if buf.windows(needle.len()).any(|w| w == needle) {
            return buf;
        }
        let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut tmp))
            .await
            .expect("read_until 超时")
            .unwrap();
        if n == 0 {
            return buf;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
}

/// 回显服务器：把收到的字节原样写回，客户端半关闭后关闭连接。
async fn spawn_echo(ip: &str) -> SocketAddr {
    let listener = TcpListener::bind((ip, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else { break };
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                loop {
                    match s.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if s.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                        }
                    }
                }
                let _ = s.shutdown().await;
            });
        }
    });
    addr
}

#[tokio::test]
async fn connect_tunnel_echo_with_failover() {
    let echo = spawn_echo("127.0.0.2").await;
    let dir = test_dir("failover");
    // 第一个候选 127.0.0.1 在该端口上没有监听（连接失败），第二个 127.0.0.2 才会成功
    let engine = Engine::new(base_cfg(vec!["127.0.0.1", "127.0.0.2"]), &dir);
    let (proxy_port, _shutdown, _task) = start_proxy(engine.clone()).await;

    let mut client = TcpStream::connect(("127.0.0.1", proxy_port)).await.unwrap();
    let req = format!("CONNECT github.com:{} HTTP/1.1\r\nHost: github.com:{}\r\n\r\n", echo.port(), echo.port());
    client.write_all(req.as_bytes()).await.unwrap();
    let head = read_until(&mut client, b"\r\n\r\n").await;
    let head = String::from_utf8_lossy(&head);
    assert!(head.starts_with("HTTP/1.1 200"), "代理应返回 200，实际：{head}");

    client.write_all(b"hello-gitgate").await.unwrap();
    let mut got = [0u8; 13];
    tokio::time::timeout(Duration::from_secs(5), client.read_exact(&mut got)).await.unwrap().unwrap();
    assert_eq!(&got, b"hello-gitgate");

    client.shutdown().await.unwrap();
    let mut tail = [0u8; 8];
    let n = tokio::time::timeout(Duration::from_secs(5), client.read(&mut tail)).await.unwrap().unwrap();
    assert_eq!(n, 0, "半关闭后对端应正常结束并关闭");

    // 等后台任务把日志回填完
    tokio::time::sleep(Duration::from_millis(120)).await;
    let logs = engine.logs();
    assert_eq!(logs.len(), 1);
    let l = &logs[0];
    assert!(l.ok);
    assert_eq!(l.kind, "CONNECT");
    assert_eq!(l.host, "github.com");
    assert_eq!(l.port, echo.port());
    assert_eq!(l.group, "custom:github.com");
    assert_eq!(l.ip, "127.0.0.2");
    assert_eq!(l.failover, 1);
    assert_eq!(l.down_bytes, 13);
    assert_eq!(l.up_bytes, 13);
    assert!(l.closed);

    let snap = engine.snapshot();
    let g = snap.groups.iter().find(|g| g.id == "custom:github.com").unwrap();
    let failed = g.entries.iter().find(|e| e.ip.to_string() == "127.0.0.1").unwrap();
    let ok = g.entries.iter().find(|e| e.ip.to_string() == "127.0.0.2").unwrap();
    assert!(failed.fail_count >= 1, "第一个候选应记录失败");
    assert!(failed.in_cooldown(gitgate::util::now_ms()), "失败候选应进入冷却");
    assert_eq!(ok.success_count, 1);
    assert_eq!(ok.fail_streak, 0);
    assert_eq!(snap.stats.total, 1);
    assert_eq!(snap.stats.ok, 1);
    assert_eq!(snap.stats.failed, 0);
    assert_eq!(snap.stats.failovers, 1);
    assert_eq!(snap.stats.bytes_down, 13);
    assert_eq!(snap.stats.active, 0);
}

#[tokio::test]
async fn connect_all_candidates_failed_returns_502() {
    // 先占一个端口再释放，得到一个确定没有监听的端口
    let l = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let closed_port = l.local_addr().unwrap().port();
    drop(l);

    let dir = test_dir("fail");
    let engine = Engine::new(base_cfg(vec!["127.0.0.1"]), &dir);
    let (proxy_port, _shutdown, _task) = start_proxy(engine.clone()).await;

    let mut client = TcpStream::connect(("127.0.0.1", proxy_port)).await.unwrap();
    let req = format!("CONNECT github.com:{closed_port} HTTP/1.1\r\nHost: github.com\r\n\r\n");
    client.write_all(req.as_bytes()).await.unwrap();
    let mut resp = Vec::new();
    tokio::time::timeout(Duration::from_secs(8), client.read_to_end(&mut resp)).await.unwrap().unwrap();
    let resp = String::from_utf8_lossy(&resp);
    assert!(resp.starts_with("HTTP/1.1 502"), "应返回 502，实际：{resp}");
    assert!(resp.contains("已尝试 1 个候选 IP"), "应说明尝试过的候选数：{resp}");

    let logs = engine.logs();
    assert_eq!(logs.len(), 1);
    assert!(!logs[0].ok);
    assert_eq!(logs[0].status, 502);
    assert_eq!(logs[0].ip, "-");
    let s = engine.stats.snapshot();
    assert_eq!(s.failed, 1);
    assert_eq!(s.ok, 0);
    assert_eq!(s.active, 0);
}

#[tokio::test]
async fn plain_http_request_is_rewritten_and_forwarded() {
    let listener = TcpListener::bind(("127.0.0.2", 0)).await.unwrap();
    let upstream_port = listener.local_addr().unwrap().port();
    let seen: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let seen2 = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else { break };
            let seen = seen2.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 1024];
                loop {
                    let Ok(n) = s.read(&mut tmp).await else { break };
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                *seen.lock().unwrap() = String::from_utf8_lossy(&buf).to_string();
                let _ = s
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello")
                    .await;
                let _ = s.shutdown().await;
            });
        }
    });

    let dir = test_dir("plain");
    let engine = Engine::new(base_cfg(vec!["127.0.0.2"]), &dir);
    let (proxy_port, _shutdown, _task) = start_proxy(engine.clone()).await;

    let mut client = TcpStream::connect(("127.0.0.1", proxy_port)).await.unwrap();
    let req = format!(
        "GET http://github.com:{upstream_port}/hello?x=1 HTTP/1.1\r\nHost: github.com:{upstream_port}\r\nProxy-Connection: keep-alive\r\nX-Test: 1\r\n\r\n"
    );
    client.write_all(req.as_bytes()).await.unwrap();
    let mut resp = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut resp)).await.unwrap().unwrap();
    let resp = String::from_utf8_lossy(&resp);
    assert!(resp.starts_with("HTTP/1.1 200 OK"), "应转发上游响应：{resp}");
    assert!(resp.ends_with("hello"), "响应体应完整：{resp}");
    let _ = client.shutdown().await;

    let seen = seen.lock().unwrap().clone();
    assert!(seen.starts_with("GET /hello?x=1 HTTP/1.1\r\n"), "请求行应改写为 origin-form：{seen}");
    assert!(seen.contains("X-Test: 1"), "普通头应保留：{seen}");
    assert!(seen.contains("Connection: close"), "应设置 Connection: close：{seen}");
    assert!(!seen.contains("Proxy-Connection"), "代理专用头应剥离：{seen}");
    assert!(seen.contains(&format!("Host: github.com:{upstream_port}")), "Host 应保留：{seen}");

    tokio::time::sleep(Duration::from_millis(120)).await;
    let logs = engine.logs();
    assert_eq!(logs.len(), 1);
    let l = &logs[0];
    assert!(l.ok);
    assert_eq!(l.kind, "HTTP");
    assert_eq!(l.ip, "127.0.0.2");
    assert_eq!(l.down_bytes as usize, resp.len(), "下行字节应等于完整响应长度");
    assert!(l.up_bytes > 0);
    assert!(l.total_ms < 5000);
}

#[tokio::test]
async fn non_github_direct_can_be_disabled() {
    let dir = test_dir("blocked");
    let mut cfg = base_cfg(vec!["127.0.0.2"]);
    cfg.direct_non_github = false;
    let engine = Engine::new(cfg, &dir);
    let (proxy_port, _shutdown, _task) = start_proxy(engine.clone()).await;

    let mut client = TcpStream::connect(("127.0.0.1", proxy_port)).await.unwrap();
    client
        .write_all(b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n")
        .await
        .unwrap();
    let mut resp = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut resp)).await.unwrap().unwrap();
    let resp = String::from_utf8_lossy(&resp);
    assert!(resp.starts_with("HTTP/1.1 502"), "{resp}");
    assert!(resp.contains("非 GitHub 域名"), "{resp}");
    let logs = engine.logs();
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].group, "direct");
    assert!(!logs[0].ok);
}

#[tokio::test]
async fn pac_endpoint_serves_non_global_rules() {
    let dir = test_dir("pac");
    let engine = Engine::new(base_cfg(vec!["127.0.0.2"]), &dir);
    let (proxy_port, _shutdown, _task) = start_proxy(engine.clone()).await;

    // GET /pac：系统 / 浏览器直接来本机取 PAC 脚本
    let mut client = TcpStream::connect(("127.0.0.1", proxy_port)).await.unwrap();
    client.write_all(b"GET /pac HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").await.unwrap();
    let mut resp = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut resp)).await.unwrap().unwrap();
    let resp = String::from_utf8_lossy(&resp);
    assert!(resp.starts_with("HTTP/1.1 200 OK"), "{resp}");
    assert!(resp.contains("Content-Type: application/x-ns-proxy-autoconfig"), "{resp}");
    assert!(resp.contains("Cache-Control: no-cache"), "{resp}");
    assert!(resp.contains("function FindProxyForURL(url, host)"), "{resp}");
    assert!(resp.contains(&format!("\"PROXY 127.0.0.1:{proxy_port}\"")), "{resp}");
    assert!(resp.contains("\"github.com\": 1"), "{resp}");
    assert!(resp.contains("\".githubusercontent.com\""), "{resp}");
    assert!(resp.contains("return \"DIRECT\";"), "{resp}");
    assert_eq!(engine.stats.snapshot().total, 0, "PAC 请求属于本机控制面，不计入代理统计");

    // /proxy.pac 带查询串也可用；HEAD 只回头部不带正文
    let mut client = TcpStream::connect(("127.0.0.1", proxy_port)).await.unwrap();
    client
        .write_all(b"HEAD /proxy.pac?t=1 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
        .await
        .unwrap();
    let mut resp = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut resp)).await.unwrap().unwrap();
    let resp = String::from_utf8_lossy(&resp);
    assert!(resp.starts_with("HTTP/1.1 200 OK"), "{resp}");
    assert!(resp.contains("application/x-ns-proxy-autoconfig"), "{resp}");
    assert!(!resp.contains("FindProxyForURL"), "HEAD 响应不应包含 PAC 正文：{resp}");
}

#[tokio::test]
async fn plain_request_to_proxy_root_returns_info() {
    let dir = test_dir("info");
    let engine = Engine::new(base_cfg(vec!["127.0.0.2"]), &dir);
    let (proxy_port, _shutdown, _task) = start_proxy(engine.clone()).await;

    let mut client = TcpStream::connect(("127.0.0.1", proxy_port)).await.unwrap();
    client.write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").await.unwrap();
    let mut resp = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut resp)).await.unwrap().unwrap();
    let resp = String::from_utf8_lossy(&resp);
    assert!(resp.starts_with("HTTP/1.1 200 OK"), "{resp}");
    assert!(resp.contains("GitGate 本地隧道代理运行中"), "{resp}");
    assert!(resp.contains("git config --global http.https://github.com.proxy"), "{resp}");
    // 这类本机说明请求不进入代理统计
    assert_eq!(engine.stats.snapshot().total, 0);
}
