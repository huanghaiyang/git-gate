//! 配置：持久化到数据目录的 `config.json`，字段全部带默认值与范围钳制。

use std::path::Path;

use serde::{Deserialize, Serialize};

pub const DEFAULT_PORT: u16 = 17890;
pub const DEFAULT_DOH: &str = "https://doh.pub/dns-query";

/// 追加到某个内置线路组的自定义种子 IP。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ExtraSeed {
    pub group: String,
    pub ip: String,
}

impl Default for ExtraSeed {
    fn default() -> Self {
        Self {
            group: String::new(),
            ip: String::new(),
        }
    }
}

/// 强制指定某个域名使用的候选 IP（优先级高于内置规则与 DoH）。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct CustomHost {
    pub domain: String,
    #[serde(default)]
    pub ips: Vec<String>,
}

/// 系统代理接管方式。
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default, Hash)]
#[serde(rename_all = "snake_case")]
pub enum SystemProxyMode {
    /// 全局模式：把 Windows 系统代理（ProxyServer / ProxyEnable=1）指向 GitGate，所有遵循系统代理的流量都先到 GitGate。
    #[default]
    Global,
    /// 非全局模式（PAC 分流）：只设置自动配置脚本（AutoConfigURL = http://127.0.0.1:端口/pac），
    /// 仅 GitHub 域名走 GitGate，其余网站由系统直连、不经过 GitGate；手动代理保持关闭。
    Pac,
}

impl SystemProxyMode {
    pub fn label(self) -> &'static str {
        match self {
            SystemProxyMode::Global => "全局模式",
            SystemProxyMode::Pac => "非全局模式",
        }
    }
    pub fn short(self) -> &'static str {
        match self {
            SystemProxyMode::Global => "全局",
            SystemProxyMode::Pac => "非全局 · 仅 GitHub",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// 本地代理监听端口（只绑定 127.0.0.1）。
    pub port: u16,
    /// 启动软件时自动开启隧道。
    pub auto_start: bool,
    /// 单个候选 IP 的 TCP 连接超时（毫秒）。
    pub connect_timeout_ms: u64,
    /// 单次健康探测（TCP + TLS + HTTP 首包）的总超时（毫秒）。
    pub probe_timeout_ms: u64,
    /// 自动健康探测间隔（秒）。
    pub probe_interval_secs: u64,
    /// DoH 解析结果刷新间隔（秒）。
    pub doh_refresh_secs: u64,
    /// 隧道空闲超时（秒）：两个方向都没有流量超过该时长即关闭连接。
    pub idle_timeout_secs: u64,
    /// 最大并发连接数。
    pub max_connections: usize,
    /// 非 GitHub 域名是否原样直连（关闭后这些请求返回 403）。
    pub direct_non_github: bool,
    /// 系统代理接管方式：全局（ProxyServer 指向本机）/ 非全局（PAC 只分流 GitHub 域名）。
    pub system_proxy_mode: SystemProxyMode,
    /// DoH 服务器（JSON 接口，如 https://doh.pub/dns-query）。
    pub doh_url: String,
    /// 追加到内置线路组的种子 IP。
    pub extra_seeds: Vec<ExtraSeed>,
    /// 被禁用的候选 IP：`组ID/IP` 或单独的 `IP`（对所有组生效）。
    pub disabled_ips: Vec<String>,
    /// 自定义域名 → 候选 IP 映射。
    pub custom_hosts: Vec<CustomHost>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            auto_start: true,
            connect_timeout_ms: 2000,
            probe_timeout_ms: 8000,
            probe_interval_secs: 90,
            doh_refresh_secs: 300,
            idle_timeout_secs: 600,
            max_connections: 512,
            direct_non_github: true,
            system_proxy_mode: SystemProxyMode::Global,
            doh_url: DEFAULT_DOH.to_string(),
            extra_seeds: Vec::new(),
            disabled_ips: Vec::new(),
            custom_hosts: Vec::new(),
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Config {
        match std::fs::read_to_string(path) {
            Ok(text) => match serde_json::from_str::<Config>(&text) {
                Ok(cfg) => cfg.sanitized(),
                Err(_) => Config::default(),
            },
            Err(_) => Config::default(),
        }
    }

    /// 原子写入：先写同目录临时文件再重命名（临时文件也在数据目录内，不写系统盘）。
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| format!("序列化失败：{e}"))?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text).map_err(|e| format!("写入失败：{e}"))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("保存失败：{e}"))?;
        Ok(())
    }

    /// 把明显越界的值拉回安全范围。
    pub fn sanitized(mut self) -> Config {
        if self.port == 0 {
            self.port = DEFAULT_PORT;
        }
        self.connect_timeout_ms = self.connect_timeout_ms.clamp(300, 30_000);
        self.probe_timeout_ms = self.probe_timeout_ms.clamp(1000, 30_000);
        self.probe_interval_secs = self.probe_interval_secs.clamp(15, 3600);
        self.doh_refresh_secs = self.doh_refresh_secs.clamp(30, 3600);
        self.idle_timeout_secs = self.idle_timeout_secs.clamp(10, 7200);
        self.max_connections = self.max_connections.clamp(8, 4096);
        let doh = self.doh_url.trim().to_string();
        self.doh_url = if doh.is_empty() { DEFAULT_DOH.to_string() } else { doh };
        self.extra_seeds.retain(|s| !s.group.trim().is_empty() && !s.ip.trim().is_empty());
        self.custom_hosts.retain(|c| !c.domain.trim().is_empty());
        for c in &mut self.custom_hosts {
            c.domain = c.domain.trim().to_ascii_lowercase();
            c.ips = c
                .ips
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
        }
        self.disabled_ips = self
            .disabled_ips
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        self
    }

    pub fn is_disabled(&self, group: &str, ip: &str) -> bool {
        let key = format!("{group}/{ip}");
        self.disabled_ips.iter().any(|d| d == &key || d == ip)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_sane() {
        let c = Config::default().sanitized();
        assert_eq!(c.port, DEFAULT_PORT);
        assert!(c.auto_start);
        assert!(c.direct_non_github);
        assert_eq!(c.system_proxy_mode, SystemProxyMode::Global);
        assert_eq!(c.doh_url, DEFAULT_DOH);
    }

    #[test]
    fn sanitize_clamps_values() {
        let c = Config {
            port: 0,
            connect_timeout_ms: 1,
            probe_timeout_ms: 999_999,
            probe_interval_secs: 1,
            doh_refresh_secs: 1,
            idle_timeout_secs: 0,
            max_connections: 0,
            doh_url: "   ".into(),
            ..Config::default()
        }
        .sanitized();
        assert_eq!(c.port, DEFAULT_PORT);
        assert_eq!(c.connect_timeout_ms, 300);
        assert_eq!(c.probe_timeout_ms, 30_000);
        assert_eq!(c.probe_interval_secs, 15);
        assert_eq!(c.doh_refresh_secs, 30);
        assert_eq!(c.idle_timeout_secs, 10);
        assert_eq!(c.max_connections, 8);
        assert_eq!(c.doh_url, DEFAULT_DOH);
    }

    #[test]
    fn legacy_config_without_proxy_mode_defaults_to_global() {
        // 旧版 config.json 没有 system_proxy_mode 字段，必须仍能正常加载且保持原有全局行为
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".runtime")
            .join("test-config-legacy");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        std::fs::write(&path, r#"{"port": 18081, "auto_start": false, "direct_non_github": true}"#).unwrap();
        let loaded = Config::load(&path);
        assert_eq!(loaded.port, 18081);
        assert!(!loaded.auto_start);
        assert_eq!(loaded.system_proxy_mode, SystemProxyMode::Global);

        // 非全局模式可持久化并往返
        let mut c = Config::default();
        c.system_proxy_mode = SystemProxyMode::Pac;
        c.save(&path).unwrap();
        let again = Config::load(&path);
        assert_eq!(again.system_proxy_mode, SystemProxyMode::Pac);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"system_proxy_mode\": \"pac\""), "枚举应序列化为小写 pac：{text}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".runtime")
            .join("test-config");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let mut c = Config::default();
        c.port = 18080;
        c.custom_hosts.push(CustomHost {
            domain: "Docs.GitHub.com ".into(),
            ips: vec![" 1.2.3.4 ".into(), "".into()],
        });
        c.disabled_ips.push("github/20.1.1.1".into());
        c.save(&path).unwrap();
        let loaded = Config::load(&path);
        assert_eq!(loaded.port, 18080);
        assert_eq!(loaded.custom_hosts[0].domain, "docs.github.com");
        assert_eq!(loaded.custom_hosts[0].ips, vec!["1.2.3.4".to_string()]);
        assert!(loaded.is_disabled("github", "20.1.1.1"));
        assert!(!loaded.is_disabled("api", "20.1.1.1"));
        assert!(loaded.is_disabled("api", "20.1.1.1") == false);
        let _ = std::fs::remove_file(&path);
    }
}
