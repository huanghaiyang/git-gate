//! 最小的 TLS + HTTP/1.1 客户端：只用于两件事——健康探测（TCP + TLS + HTTP 首包）
//! 和 DoH 的 HTTPS GET。代理隧道本身只转发字节流，绝不解密用户流量。

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use rustls::pki_types::ServerName;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::pool::ProbeOutcome;

pub const USER_AGENT: &str = concat!("GitGate/", env!("CARGO_PKG_VERSION"));

/// 内置 Mozilla 根证书（webpki-roots），不依赖系统证书库。
pub fn tls_config() -> Arc<rustls::ClientConfig> {
    static CFG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    CFG.get_or_init(|| {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let cfg = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("rustls 默认协议版本")
            .with_root_certificates(roots)
            .with_no_client_auth();
        Arc::new(cfg)
    })
    .clone()
}

fn server_name(host: &str) -> Result<ServerName<'static>, String> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(ServerName::IpAddress(ip.into()));
    }
    ServerName::try_from(host.to_string()).map_err(|e| format!("非法主机名 {host}: {e}"))
}

/// 连接 `ip:port` 并完成 TLS 握手（SNI = `host`）。返回 TLS 流与 (tcp_ms, tls_ms)。
async fn tls_connect(
    ip: IpAddr,
    host: &str,
    port: u16,
    timeout: Duration,
) -> Result<(tokio_rustls::client::TlsStream<TcpStream>, u32, u32), (Option<u32>, String)> {
    let t0 = Instant::now();
    let sock = SocketAddr::new(ip, port);
    let tcp = match tokio::time::timeout(timeout, TcpStream::connect(sock)).await {
        Err(_) => return Err((None, "TCP 连接超时".into())),
        Ok(Err(e)) => return Err((None, format!("TCP 连接失败：{e}"))),
        Ok(Ok(s)) => s,
    };
    let _ = tcp.set_nodelay(true);
    let tcp_ms = t0.elapsed().as_millis() as u32;
    let sni = server_name(host).map_err(|e| (Some(tcp_ms), e))?;
    let connector = TlsConnector::from(tls_config());
    let t1 = Instant::now();
    match tokio::time::timeout(timeout, connector.connect(sni, tcp)).await {
        Err(_) => Err((Some(tcp_ms), "TLS 握手超时".into())),
        Ok(Err(e)) => Err((Some(tcp_ms), format!("TLS 握手失败：{e}"))),
        Ok(Ok(stream)) => Ok((stream, tcp_ms, t1.elapsed().as_millis() as u32)),
    }
}

/// 健康探测：对 `ip:port` 用 `host` 做 SNI 发起 TLS，发送 `HEAD {path}` 并等待响应头。
pub async fn probe(ip: IpAddr, host: &str, path: &str, port: u16, timeout: Duration) -> ProbeOutcome {
    let t0 = Instant::now();
    let (mut stream, tcp_ms, tls_ms) = match tls_connect(ip, host, port, timeout).await {
        Ok(v) => v,
        Err((tcp_ms, err)) => {
            return ProbeOutcome {
                ok: false,
                tcp_ms,
                tls_ms: None,
                total_ms: Some(t0.elapsed().as_millis() as u32),
                status: None,
                error: Some(err),
            };
        }
    };
    let req = format!(
        "HEAD {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: {USER_AGENT}\r\nAccept: */*\r\nConnection: close\r\n\r\n"
    );
    if let Err(e) = stream.write_all(req.as_bytes()).await {
        return ProbeOutcome {
            ok: false,
            tcp_ms: Some(tcp_ms),
            tls_ms: Some(tls_ms),
            total_ms: Some(t0.elapsed().as_millis() as u32),
            status: None,
            error: Some(format!("发送请求失败：{e}")),
        };
    }
    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];
    let mut status = None;
    let deadline = Instant::now() + timeout;
    loop {
        let remain = deadline.saturating_duration_since(Instant::now());
        if remain.is_zero() {
            break;
        }
        match tokio::time::timeout(remain, stream.read(&mut tmp)).await {
            Ok(Ok(0)) | Err(_) => break,
            Ok(Err(_)) => break,
            Ok(Ok(n)) => {
                buf.extend_from_slice(&tmp[..n]);
                if find_header_end(&buf).is_some() {
                    status = parse_status(&buf);
                    break;
                }
                if buf.len() > 16 * 1024 {
                    status = parse_status(&buf);
                    break;
                }
            }
        }
    }
    let total_ms = t0.elapsed().as_millis() as u32;
    match status {
        Some(code) => ProbeOutcome {
            ok: true,
            tcp_ms: Some(tcp_ms),
            tls_ms: Some(tls_ms),
            total_ms: Some(total_ms),
            status: Some(code),
            error: None,
        },
        None => ProbeOutcome {
            ok: false,
            tcp_ms: Some(tcp_ms),
            tls_ms: Some(tls_ms),
            total_ms: Some(total_ms),
            status: None,
            error: Some("TLS 已握手但未收到 HTTP 响应".into()),
        },
    }
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// 通过系统解析拿到 `host` 的地址列表。
pub async fn resolve_system(host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| format!("解析 {host} 失败：{e}"))?
        .collect();
    let mut v4: Vec<SocketAddr> = addrs.iter().copied().filter(|a| a.is_ipv4()).collect();
    v4.extend(addrs.iter().copied().filter(|a| a.is_ipv6()));
    if v4.is_empty() {
        return Err(format!("解析 {host} 没有结果"));
    }
    Ok(v4)
}

/// HTTPS GET（用于 DoH）：系统解析 `host`，逐个地址尝试连接并完成 TLS。
pub async fn https_get(host: &str, port: u16, path: &str, timeout: Duration) -> Result<HttpResponse, String> {
    let addrs = resolve_system(host, port).await?;
    let mut last_err = String::new();
    for addr in addrs.iter().take(4) {
        let mut stream = match tls_connect(addr.ip(), host, port, timeout).await {
            Ok((s, _, _)) => s,
            Err((_, e)) => {
                last_err = e;
                continue;
            }
        };
        let host_header = if port == 443 {
            host.to_string()
        } else {
            format!("{host}:{port}")
        };
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: {host_header}\r\nUser-Agent: {USER_AGENT}\r\nAccept: application/dns-json, application/json, */*\r\nConnection: close\r\n\r\n"
        );
        if let Err(e) = stream.write_all(req.as_bytes()).await {
            last_err = format!("发送请求失败：{e}");
            continue;
        }
        let mut raw = Vec::with_capacity(4096);
        let mut tmp = [0u8; 4096];
        let deadline = Instant::now() + timeout;
        let mut read_ok = true;
        loop {
            let remain = deadline.saturating_duration_since(Instant::now());
            if remain.is_zero() {
                read_ok = !raw.is_empty();
                break;
            }
            match tokio::time::timeout(remain, stream.read(&mut tmp)).await {
                Ok(Ok(0)) => break,
                Ok(Ok(n)) => raw.extend_from_slice(&tmp[..n]),
                Ok(Err(e)) => {
                    last_err = format!("读取响应失败：{e}");
                    read_ok = false;
                    break;
                }
                Err(_) => {
                    read_ok = !raw.is_empty();
                    break;
                }
            }
        }
        if !read_ok {
            continue;
        }
        match parse_http_response(&raw) {
            Ok(resp) => return Ok(resp),
            Err(e) => {
                last_err = e;
                continue;
            }
        }
    }
    Err(if last_err.is_empty() {
        "连接 DoH 服务器失败".into()
    } else {
        last_err
    })
}

/// 解析一个完整的 HTTP/1.1 响应（支持 Content-Length 与 chunked）。
pub fn parse_http_response(raw: &[u8]) -> Result<HttpResponse, String> {
    let Some(end) = find_header_end(raw) else {
        return Err("响应头不完整".into());
    };
    let head = String::from_utf8_lossy(&raw[..end]);
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status = parse_status(status_line.as_bytes()).ok_or_else(|| "无法解析状态行".to_string())?;
    let mut headers = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let body_raw = &raw[end + 4..];
    let chunked = headers
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked"));
    let mut body = if chunked {
        decode_chunked(body_raw)
    } else {
        body_raw.to_vec()
    };
    if !chunked {
        if let Some((_, cl)) = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-length")) {
            if let Ok(n) = cl.trim().parse::<usize>() {
                if body.len() > n {
                    body.truncate(n);
                }
            }
        }
    }
    Ok(HttpResponse { status, headers, body })
}

pub fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

pub fn parse_status(first_line: &[u8]) -> Option<u16> {
    let line = String::from_utf8_lossy(first_line);
    let mut parts = line.split_whitespace();
    let proto = parts.next()?;
    if !proto.to_ascii_uppercase().starts_with("HTTP/") {
        return None;
    }
    parts.next()?.parse::<u16>().ok()
}

/// 解码 HTTP/1.1 chunked 响应体（容错：尾部不完整时返回已解出的部分）。
pub fn decode_chunked(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0usize;
    loop {
        // 找本行结尾 \r\n
        let Some(rel) = data[i..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let line = String::from_utf8_lossy(&data[i..i + rel]);
        let size_hex = line.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size_hex, 16) else {
            break;
        };
        i += rel + 2;
        if size == 0 {
            break;
        }
        if i + size > data.len() {
            out.extend_from_slice(&data[i..]);
            break;
        }
        out.extend_from_slice(&data[i..i + size]);
        i += size;
        if data[i..].starts_with(b"\r\n") {
            i += 2;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_line_parsing() {
        assert_eq!(parse_status(b"HTTP/1.1 200 OK"), Some(200));
        assert_eq!(parse_status(b"HTTP/1.1 404 Not Found"), Some(404));
        assert_eq!(parse_status(b"HTTP/2 301"), Some(301));
        assert_eq!(parse_status(b"BOGUS 200"), None);
        assert_eq!(parse_status(b""), None);
    }

    #[test]
    fn chunked_decoding() {
        let data = b"4\r\nWiki\r\n5\r\npedia\r\nE\r\n in\r\n\r\nchunks.\r\n0\r\n\r\n";
        assert_eq!(decode_chunked(data), b"Wikipedia in\r\n\r\nchunks.".to_vec());
    }

    #[test]
    fn parse_response_with_content_length_and_chunked() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 12\r\n\r\n{\"Status\":0}";
        let r = parse_http_response(raw).unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.body, b"{\"Status\":0}");
        assert_eq!(r.header("content-type"), Some("application/json"));

        let raw2 = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{\"\r\n1\r\n}\r\n0\r\n\r\n";
        let r2 = parse_http_response(raw2).unwrap();
        assert_eq!(r2.body, b"{\"}");
    }
}
