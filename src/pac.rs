//! 非全局模式（PAC 分流）脚本生成。
//!
//! GitGate 在本机 `http://127.0.0.1:<端口>/pac` 提供一份静态 PAC 脚本：
//! 只有 [`crate::domains::classify`] 判定为 GitHub 的域名才返回 `PROXY 127.0.0.1:<端口>`，
//! 其余域名一律 `DIRECT`。脚本不使用任何 DNS 函数（`isPlainHostName` / `dnsDomainIs` 等），
//! 所以浏览器 / 系统解析 PAC 时不会产生额外 DNS 查询，判定结果也与代理内部的分流完全一致。

use crate::domains::{PAC_EXACT, PAC_SUFFIXES};

/// 生成 PAC 脚本。`gateway` 形如 `127.0.0.1:17890`。
pub fn pac_script(gateway: &str) -> String {
    let mut exact = String::new();
    for (i, d) in PAC_EXACT.iter().enumerate() {
        if i > 0 {
            exact.push_str(", ");
        }
        exact.push_str(&format!("\"{d}\": 1"));
    }
    let mut suffixes = String::new();
    for (i, s) in PAC_SUFFIXES.iter().enumerate() {
        if i > 0 {
            suffixes.push_str(", ");
        }
        suffixes.push_str(&format!("\"{s}\""));
    }
    format!(
        "// GitGate 非全局模式 PAC：只有 GitHub 域名走本地隧道，其余域名全部直连。\n\
         // 由 GitGate 本机动态生成（不联网、不解析 DNS），勿手动修改。\n\
         var GITGATE_PROXY = \"PROXY {gateway}\";\n\
         var GITGATE_EXACT = {{ {exact} }};\n\
         var GITGATE_SUFFIXES = [{suffixes}];\n\
         function FindProxyForURL(url, host) {{\n\
         \x20 if (!host) return \"DIRECT\";\n\
         \x20 host = host.toLowerCase();\n\
         \x20 while (host.length > 0 && host.charAt(host.length - 1) === \".\") host = host.slice(0, -1);\n\
         \x20 if (GITGATE_EXACT[host] === 1) return GITGATE_PROXY;\n\
         \x20 for (var i = 0; i < GITGATE_SUFFIXES.length; i++) {{\n\
         \x20   var suffix = GITGATE_SUFFIXES[i];\n\
         \x20   if (host.length > suffix.length && host.lastIndexOf(suffix) === host.length - suffix.length) return GITGATE_PROXY;\n\
         \x20 }}\n\
         \x20 return \"DIRECT\";\n\
         }}\n"
    )
}

/// 与 PAC 脚本等价的 Rust 判定（仅用于单元测试与文档校验）。
pub fn pac_matches(raw_host: &str) -> bool {
    let mut host = raw_host.trim().to_ascii_lowercase();
    while host.ends_with('.') {
        host.pop();
    }
    if host.is_empty() {
        return false;
    }
    if PAC_EXACT.contains(&host.as_str()) {
        return true;
    }
    PAC_SUFFIXES
        .iter()
        .any(|s| host.len() > s.len() && host.ends_with(s))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domains::{self, RouteKind};

    #[test]
    fn pac_contains_gateway_and_rules() {
        let js = pac_script("127.0.0.1:17890");
        assert!(js.contains("var GITGATE_PROXY = \"PROXY 127.0.0.1:17890\";"));
        assert!(js.contains("function FindProxyForURL(url, host)"));
        assert!(js.contains("return \"DIRECT\";"));
        for d in PAC_EXACT {
            assert!(js.contains(&format!("\"{d}\": 1")), "PAC 缺少精确域名 {d}");
        }
        for s in PAC_SUFFIXES {
            assert!(js.contains(&format!("\"{s}\"")), "PAC 缺少后缀 {s}");
        }
        // 不使用任何会触发 DNS 的 PAC 辅助函数
        for banned in ["isPlainHostName", "dnsDomainIs", "dnsResolve", "isInNet", "shExpMatch"] {
            assert!(!js.contains(banned), "PAC 不应调用 {banned}");
        }
    }

    #[test]
    fn pac_rules_match_classifier() {
        let mut hosts: Vec<String> = Vec::new();
        hosts.extend(PAC_EXACT.iter().map(|s| s.to_string()));
        for s in PAC_SUFFIXES {
            hosts.push(s[1..].to_string()); // 裸后缀域名
            hosts.push(format!("sub{}", s)); // 子域名
            hosts.push(format!("deep.sub{}", s));
        }
        hosts.extend(
            [
                "example.com",
                "notgithub.com",
                "github.com.evil.example",
                "mygithub.io",
                "1.1.1.1",
                "localhost",
                "",
                "www.GitHub.com.",
                "API.GITHUB.COM",
                "raw.githubusercontent.com",
                "objects.githubusercontent.com",
                "release-assets.githubusercontent.com",
                "avatars.githubusercontent.com",
                "gist.githubusercontent.com",
                "pkg-containers.githubusercontent.com",
                "docs.github.com",
                "github.githubassets.com",
                "codeload.github.com",
                "gist.github.com",
                "ghcr.io",
                "evil.io",
                "foo.github.io",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        for h in &hosts {
            let expect = domains::classify(h) != RouteKind::Direct;
            assert_eq!(pac_matches(h), expect, "PAC 规则与 classify 对 {h:?} 不一致");
        }
        // 明确的正例与反例
        assert!(pac_matches("github.com"));
        assert!(pac_matches("raw.githubusercontent.com"));
        assert!(!pac_matches("example.com"));
        assert!(!pac_matches("github.com.evil.example"));
    }
}
