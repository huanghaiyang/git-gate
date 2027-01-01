//! GitHub 域名分类与内置线路组（种子 IP 来自 GitHub 官方 `api.github.com/meta` 网段与本机实测）。

use std::net::IpAddr;

/// 一个内置线路组：同一组域名共用一份候选 IP 池与健康探测。
#[derive(Clone, Copy, Debug)]
pub struct GroupDef {
    pub id: &'static str,
    pub name: &'static str,
    pub probe_host: &'static str,
    pub probe_path: &'static str,
    pub seeds: &'static [&'static str],
    /// 健康探测时视为「这个 IP 对该组可用」的 HTTP 状态码。
    /// 实测发现：部分 GitHub 边缘 IP 对 github.com 会稳定返回 400（不适合当该组出口）；
    /// 而 api.github.com 对 HEAD /rate_limit 在部分边缘返回 404、GET 却是 200，所以 404 也算健康。
    pub accept: &'static [u16],
}

/// 动态组 / 自定义组的默认可接受状态码（目标主机未知，只看是否是正常 HTTP 应答）。
pub const DEFAULT_ACCEPT: &[u16] = &[200, 204, 301, 302, 303, 307, 308, 401, 403, 404];

/// 静态线路组（顺序即界面展示顺序；`api`/`codeload` 等精确域名在分类里优先匹配）。
pub static GROUPS: &[GroupDef] = &[
    GroupDef {
        id: "github",
        name: "github.com · 网页与 Git",
        probe_host: "github.com",
        probe_path: "/",
        seeds: &[
            "20.205.243.166",
            "20.205.243.161",
            "20.27.177.113",
            "20.27.177.119",
            "20.200.245.247",
            "20.200.245.244",
            "20.6.7.17",
            "20.6.7.16",
            "20.87.245.0",
            "20.87.245.2",
            "4.237.22.38",
            "4.228.31.150",
            "140.82.112.3",
            "140.82.113.3",
            "140.82.114.3",
            "140.82.121.3",
        ],
        accept: &[200, 301, 302, 307, 308],
    },
    GroupDef {
        id: "api",
        name: "api.github.com · API",
        probe_host: "api.github.com",
        probe_path: "/rate_limit",
        seeds: &[
            "20.205.243.168",
            "20.205.243.169",
            "20.27.177.116",
            "20.87.245.6",
            "4.237.22.34",
            "4.228.31.149",
            "20.207.73.85",
            "140.82.112.6",
            "140.82.113.6",
            "140.82.114.6",
        ],
        accept: &[200, 404],
    },
    GroupDef {
        id: "codeload",
        name: "codeload.github.com · 源码归档下载",
        probe_host: "codeload.github.com",
        // 用真实公开仓库的归档地址做探测：只有真正的 codeload 节点会返回 200；
        // github.com 的网页节点对 codeload 的域名会 301 回 github.com（再访问是 404），必须排除。
        probe_path: "/github/gitignore/zip/refs/heads/main",
        seeds: &[
            "20.247.166.65",
            "140.82.112.9",
            "140.82.113.9",
        ],
        accept: &[200],
    },
    GroupDef {
        id: "raw",
        name: "raw.githubusercontent.com · 原始文件",
        probe_host: "raw.githubusercontent.com",
        // 用真实存在的小文件探测，只接受 200
        probe_path: "/github/gitignore/main/README.md",
        seeds: &[
            "185.199.108.133",
            "185.199.109.133",
            "185.199.110.133",
            "185.199.111.133",
        ],
        accept: &[200],
    },
    GroupDef {
        id: "assets",
        name: "github.githubassets.com · 页面静态资源",
        probe_host: "github.githubassets.com",
        probe_path: "/favicons/favicon.svg",
        seeds: &[
            "185.199.108.215",
            "185.199.109.215",
            "185.199.110.215",
            "185.199.111.215",
        ],
        accept: &[200, 301, 302, 304],
    },
    GroupDef {
        id: "objects",
        name: "objects / release-assets / gist / avatars · CDN",
        probe_host: "objects.githubusercontent.com",
        probe_path: "/",
        seeds: &[
            "185.199.108.133",
            "185.199.109.133",
            "185.199.110.133",
            "185.199.111.133",
        ],
        accept: &[200, 301, 302, 307, 308, 400, 403, 404],
    },
    GroupDef {
        id: "pages",
        name: "*.github.io · GitHub Pages",
        probe_host: "github.io",
        probe_path: "/",
        seeds: &[
            "185.199.108.153",
            "185.199.109.153",
            "185.199.110.153",
            "185.199.111.153",
        ],
        accept: &[200, 301, 302, 307, 308],
    },
    GroupDef {
        id: "ghcr",
        name: "ghcr.io · 容器镜像仓库",
        probe_host: "ghcr.io",
        probe_path: "/v2/",
        seeds: &[
            "20.205.243.164",
            "20.87.245.1",
            "4.237.22.32",
            "140.82.112.33",
            "140.82.113.33",
            "140.82.114.33",
            "192.30.255.164",
            "192.30.255.165",
        ],
        accept: &[200, 401, 405],
    },
];

/// GitHub 自有、但未单独建组的域名后缀：走 DoH 动态解析 + 懒探测。
pub const DYNAMIC_SUFFIXES: &[&str] = &[
    ".github.com",
    ".githubusercontent.com",
    ".githubassets.com",
    ".github.io",
    ".github.blog",
    ".github.dev",
    ".githubstatus.com",
    ".githubcopilot.com",
    ".githubnext.com",
    ".ghcr.io",
    ".git.io",
];

/// 非全局模式 PAC 脚本使用的精确域名列表（必须与 [`classify`] 的判定一致，由单元测试守护）。
pub const PAC_EXACT: &[&str] = &[
    "github.com",
    "www.github.com",
    "api.github.com",
    "codeload.github.com",
    "raw.githubusercontent.com",
    "github.githubassets.com",
    "githubusercontent.com",
    "githubassets.com",
    "ghcr.io",
    "github.io",
    "git.io",
    "github.blog",
    "github.dev",
    "githubstatus.com",
    "githubcopilot.com",
    "githubnext.com",
];

/// 非全局模式 PAC 脚本使用的后缀列表（以 `.` 开头，匹配其下所有子域名）。
pub const PAC_SUFFIXES: &[&str] = &[
    ".github.com",
    ".githubusercontent.com",
    ".githubassets.com",
    ".github.io",
    ".ghcr.io",
    ".github.blog",
    ".github.dev",
    ".githubstatus.com",
    ".githubcopilot.com",
    ".githubnext.com",
    ".git.io",
];

/// 归类结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteKind {
    /// 使用内置线路组（组 ID）。
    Static(&'static str),
    /// GitHub 自有域名，但使用按域名动态解析的 IP 池。
    Dynamic,
    /// 非 GitHub 域名：按设置直连（使用系统 DNS）。
    Direct,
}

pub fn group_by_id(id: &str) -> Option<&'static GroupDef> {
    GROUPS.iter().find(|g| g.id == id)
}

/// 小写、去掉首尾空白与末尾的点。
pub fn normalize_host(raw: &str) -> String {
    let mut h = raw.trim().to_ascii_lowercase();
    while h.ends_with('.') {
        h.pop();
    }
    h
}

/// 解析 `host:port` / `[v6]:port` / `host`（缺省端口用 `default_port`）。
pub fn parse_host_port(authority: &str, default_port: u16) -> Option<(String, u16)> {
    let a = authority.trim();
    if a.is_empty() {
        return None;
    }
    if let Some(rest) = a.strip_prefix('[') {
        let close = rest.find(']')?;
        let host = &rest[..close];
        let after = &rest[close + 1..];
        let port = if let Some(p) = after.strip_prefix(':') {
            p.parse::<u16>().ok()?
        } else if after.is_empty() {
            default_port
        } else {
            return None;
        };
        if host.parse::<std::net::Ipv6Addr>().is_err() {
            return None;
        }
        return Some((host.to_ascii_lowercase(), port));
    }
    match a.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => {
            let p: u16 = port.parse().ok()?;
            if host.is_empty() || p == 0 {
                return None;
            }
            Some((normalize_host(host), p))
        }
        _ => Some((normalize_host(a), default_port)),
    }
}

/// 判断主机是否属于 GitHub 体系（含动态后缀）。
pub fn classify(raw_host: &str) -> RouteKind {
    let host = normalize_host(raw_host);
    if host.is_empty() || host.parse::<IpAddr>().is_ok() {
        return RouteKind::Direct;
    }
    match host.as_str() {
        "github.com" | "www.github.com" => return RouteKind::Static("github"),
        "api.github.com" => return RouteKind::Static("api"),
        "codeload.github.com" => return RouteKind::Static("codeload"),
        "raw.githubusercontent.com" => return RouteKind::Static("raw"),
        "github.githubassets.com" => return RouteKind::Static("assets"),
        "ghcr.io" => return RouteKind::Static("ghcr"),
        "github.io" => return RouteKind::Static("pages"),
        // 由 Fastly 托管、与 github.com 边缘 IP 不同的域名：动态解析更可靠
        "docs.github.com" | "pkg-containers.githubusercontent.com" => return RouteKind::Dynamic,
        _ => {}
    }
    if host.ends_with(".github.com") {
        return RouteKind::Static("github");
    }
    if host.ends_with(".githubusercontent.com") {
        return RouteKind::Static("objects");
    }
    if host.ends_with(".github.io") {
        return RouteKind::Static("pages");
    }
    for suf in DYNAMIC_SUFFIXES {
        let bare = &suf[1..];
        if host == bare || host.ends_with(suf) {
            return RouteKind::Dynamic;
        }
    }
    RouteKind::Direct
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_known_hosts() {
        assert_eq!(classify("github.com"), RouteKind::Static("github"));
        assert_eq!(classify("WWW.GitHub.com."), RouteKind::Static("github"));
        assert_eq!(classify("gist.github.com"), RouteKind::Static("github"));
        assert_eq!(classify("api.github.com"), RouteKind::Static("api"));
        assert_eq!(classify("codeload.github.com"), RouteKind::Static("codeload"));
        assert_eq!(classify("raw.githubusercontent.com"), RouteKind::Static("raw"));
        assert_eq!(classify("github.githubassets.com"), RouteKind::Static("assets"));
        assert_eq!(classify("objects.githubusercontent.com"), RouteKind::Static("objects"));
        assert_eq!(classify("release-assets.githubusercontent.com"), RouteKind::Static("objects"));
        assert_eq!(classify("avatars.githubusercontent.com"), RouteKind::Static("objects"));
        assert_eq!(classify("gist.githubusercontent.com"), RouteKind::Static("objects"));
        assert_eq!(classify("github.io"), RouteKind::Static("pages"));
        assert_eq!(classify("foo.github.io"), RouteKind::Static("pages"));
        assert_eq!(classify("ghcr.io"), RouteKind::Static("ghcr"));
        assert_eq!(classify("docs.github.com"), RouteKind::Dynamic);
        assert_eq!(classify("github.blog"), RouteKind::Dynamic);
        assert_eq!(classify("pkg-containers.githubusercontent.com"), RouteKind::Dynamic);
        assert_eq!(classify("github.dev"), RouteKind::Dynamic);
        assert_eq!(classify("githubstatus.com"), RouteKind::Dynamic);
    }

    #[test]
    fn classify_non_github() {
        assert_eq!(classify("example.com"), RouteKind::Direct);
        assert_eq!(classify("notgithub.com"), RouteKind::Direct);
        assert_eq!(classify("github.com.evil.example"), RouteKind::Direct);
        assert_eq!(classify("1.1.1.1"), RouteKind::Direct);
        assert_eq!(classify(""), RouteKind::Direct);
    }

    #[test]
    fn parse_authority() {
        assert_eq!(parse_host_port("github.com:443", 443), Some(("github.com".into(), 443)));
        assert_eq!(parse_host_port("github.com", 443), Some(("github.com".into(), 443)));
        assert_eq!(parse_host_port("[::1]:8080", 443), Some(("::1".into(), 8080)));
        assert_eq!(parse_host_port("[::1]", 443), Some(("::1".into(), 443)));
        assert_eq!(parse_host_port("", 443), None);
        assert_eq!(parse_host_port("github.com:0", 443), None);
        assert_eq!(parse_host_port("github.com:abc", 443), None);
        assert_eq!(parse_host_port("a:b:c", 443), Some(("a:b:c".into(), 443)));
    }

    #[test]
    fn seeds_are_valid_ips() {
        for g in GROUPS {
            assert!(!g.seeds.is_empty(), "组 {} 缺种子 IP", g.id);
            for s in g.seeds {
                assert!(s.parse::<IpAddr>().is_ok(), "组 {} 的种子 {s} 不是合法 IP", g.id);
            }
        }
    }
}
