//! DoH（DNS over HTTPS）解析：绕开可能被污染的系统 DNS，拿到 GitHub 域名的真实 A 记录。
//! 默认服务器为 `doh.pub`（腾讯 DNSPod，本机实测可用），可配置成任意返回 JSON 的 DoH 接口。

use std::net::IpAddr;
use std::time::Duration;

use crate::tls_http;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedUrl {
    pub host: String,
    pub port: u16,
    /// 以 `/` 开头的路径（含查询串）。
    pub path: String,
}

/// 解析 `https://host[:port]/path?query`（只支持 https）。
pub fn parse_https_url(raw: &str) -> Option<ParsedUrl> {
    let s = raw.trim();
    let rest = if let Some(r) = s.strip_prefix("https://") {
        r
    } else if let Some(r) = s.strip_prefix("HTTPS://") {
        r
    } else {
        return None;
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return None;
    }
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        let close = stripped.find(']')?;
        let host = &stripped[..close];
        let after = &stripped[close + 1..];
        let port = match after.strip_prefix(':') {
            Some(p) => p.parse::<u16>().ok()?,
            None if after.is_empty() => 443,
            _ => return None,
        };
        (host.to_string(), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        if h.contains(':') {
            return None;
        }
        (h.to_string(), p.parse::<u16>().ok()?)
    } else {
        (authority.to_string(), 443)
    };
    if host.is_empty() || port == 0 {
        return None;
    }
    Some(ParsedUrl {
        host,
        port,
        path: path.to_string(),
    })
}

/// 解析 DoH JSON 响应：`{"Answer":[{"name":"github.com","type":1,"TTL":30,"data":"140.82.114.4"}]}`。
pub fn parse_doh_ips(json: &str) -> Vec<IpAddr> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    let mut out: Vec<IpAddr> = Vec::new();
    if let Some(ans) = v.get("Answer").and_then(|a| a.as_array()) {
        for item in ans {
            // type 1 = A 记录；CNAME（5）等跳过
            if item.get("type").and_then(|t| t.as_u64()) != Some(1) {
                continue;
            }
            if let Some(data) = item.get("data").and_then(|d| d.as_str()) {
                if let Ok(ip) = data.trim().parse::<IpAddr>() {
                    if !out.contains(&ip) {
                        out.push(ip);
                    }
                }
            }
        }
    }
    out
}

/// 用 DoH 查询 `host` 的 A 记录。`doh_url` 形如 `https://doh.pub/dns-query`。
pub async fn resolve_a(doh_url: &str, host: &str, timeout: Duration) -> Result<Vec<IpAddr>, String> {
    let url = parse_https_url(doh_url).ok_or_else(|| format!("DoH 地址不合法：{doh_url}"))?;
    let host = host.trim().trim_end_matches('.');
    if host.is_empty() {
        return Err("主机名为空".into());
    }
    let sep = if url.path.contains('?') { '&' } else { '?' };
    let path = format!("{}{sep}name={host}&type=A", url.path);
    let resp = tls_http::https_get(&url.host, url.port, &path, timeout).await?;
    if resp.status != 200 {
        return Err(format!("DoH 返回 HTTP {}", resp.status));
    }
    let body = String::from_utf8_lossy(&resp.body);
    let ips = parse_doh_ips(&body);
    if ips.is_empty() {
        Err(format!("DoH 未返回 {host} 的 A 记录"))
    } else {
        Ok(ips)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_parsing() {
        let u = parse_https_url("https://doh.pub/dns-query").unwrap();
        assert_eq!(u.host, "doh.pub");
        assert_eq!(u.port, 443);
        assert_eq!(u.path, "/dns-query");
        let u2 = parse_https_url("https://1.12.12.12:8443/dns-query?x=1").unwrap();
        assert_eq!(u2.host, "1.12.12.12");
        assert_eq!(u2.port, 8443);
        assert_eq!(u2.path, "/dns-query?x=1");
        assert!(parse_https_url("http://doh.pub/dns-query").is_none());
        assert!(parse_https_url("https:///x").is_none());
    }

    #[test]
    fn doh_json_parsing() {
        let json = r#"{"Status":0,"TC":false,"Question":[{"name":"raw.githubusercontent.com.","type":1}],"Answer":[
            {"name":"raw.githubusercontent.com.","type":5,"data":"cname.example."},
            {"name":"raw.githubusercontent.com.","type":1,"TTL":1904,"data":"185.199.108.133"},
            {"name":"raw.githubusercontent.com.","type":1,"TTL":1904,"data":"185.199.109.133"},
            {"name":"raw.githubusercontent.com.","type":1,"TTL":1904,"data":"185.199.108.133"},
            {"name":"raw.githubusercontent.com.","type":1,"data":"not-an-ip"}
        ]}"#;
        let ips = parse_doh_ips(json);
        assert_eq!(ips.len(), 2);
        assert_eq!(ips[0].to_string(), "185.199.108.133");
        assert_eq!(ips[1].to_string(), "185.199.109.133");
        assert!(parse_doh_ips("not json").is_empty());
        assert!(parse_doh_ips("{}").is_empty());
    }
}
