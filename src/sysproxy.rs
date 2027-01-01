//! Windows 系统代理（当前用户 Internet Settings）读写与恢复。
//! 只改 HKCU 下的注册表项，并在修改后通知 WinINet 立即生效；备份原始设置以便关闭或退出时恢复。

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config::SystemProxyMode;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProxyBackup {
    pub proxy_enable: u32,
    pub proxy_server: String,
    pub proxy_override: String,
    pub auto_config_url: String,
    /// 我们写入的系统代理地址，例如 `127.0.0.1:17890`。
    #[serde(default)]
    pub gateway: String,
    /// 非全局模式下我们实际写入 `AutoConfigURL` 的 PAC 地址（形如 `http://127.0.0.1:17890/proxy.pac?v=...`，
    /// 每次接管都带不同的查询串防缓存）；全局模式为空。
    #[serde(default)]
    pub pac_url: String,
}

#[derive(Clone, Debug, Default)]
pub struct SystemProxyInfo {
    pub enabled: bool,
    pub server: String,
    pub auto_config_url: String,
    pub override_list: String,
}

pub const DEFAULT_BYPASS: &str = "localhost;127.*;10.*;172.16.*;172.17.*;172.18.*;172.19.*;172.20.*;172.21.*;172.22.*;172.23.*;172.24.*;172.25.*;172.26.*;172.27.*;172.28.*;172.29.*;172.30.*;172.31.*;192.168.*;<local>";

#[cfg(windows)]
mod imp {
    use super::{ProxyBackup, SystemProxyInfo};
    use windows_sys::Win32::Networking::WinInet::{
        INTERNET_OPTION_REFRESH, INTERNET_OPTION_SETTINGS_CHANGED, InternetSetOptionW,
    };
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_DWORD, REG_SZ, RegCloseKey, RegDeleteValueW,
        RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    };

    const SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct Key(HKEY);

    impl Drop for Key {
        fn drop(&mut self) {
            unsafe { RegCloseKey(self.0) };
        }
    }

    fn open() -> Result<Key, String> {
        let sub = wide(SUBKEY);
        let mut hkey: HKEY = std::ptr::null_mut();
        let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ | KEY_SET_VALUE, &mut hkey) };
        if rc != 0 {
            return Err(format!("打开注册表项失败（错误码 {rc}）"));
        }
        Ok(Key(hkey))
    }

    fn query_raw(hkey: HKEY, name: &str) -> Option<(u32, Vec<u8>)> {
        let nw = wide(name);
        let mut ty: u32 = 0;
        let mut len: u32 = 0;
        let rc = unsafe {
            RegQueryValueExW(hkey, nw.as_ptr(), std::ptr::null(), &mut ty, std::ptr::null_mut(), &mut len)
        };
        if rc != 0 {
            return None;
        }
        let mut buf = vec![0u8; (len as usize).max(1)];
        let mut ty2: u32 = 0;
        let mut len2 = buf.len() as u32;
        let rc = unsafe {
            RegQueryValueExW(hkey, nw.as_ptr(), std::ptr::null(), &mut ty2, buf.as_mut_ptr(), &mut len2)
        };
        if rc != 0 {
            return None;
        }
        buf.truncate(len2 as usize);
        Some((ty2, buf))
    }

    fn get_string(hkey: HKEY, name: &str) -> String {
        match query_raw(hkey, name) {
            Some((ty, buf)) if ty == REG_SZ => {
                let w: Vec<u16> = buf.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
                String::from_utf16_lossy(&w[..end])
            }
            _ => String::new(),
        }
    }

    fn get_dword(hkey: HKEY, name: &str) -> u32 {
        match query_raw(hkey, name) {
            Some((ty, buf)) if ty == REG_DWORD && buf.len() >= 4 => u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]),
            _ => 0,
        }
    }

    fn set_dword(hkey: HKEY, name: &str, value: u32) -> Result<(), String> {
        let nw = wide(name);
        let bytes = value.to_le_bytes();
        let rc = unsafe { RegSetValueExW(hkey, nw.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), bytes.len() as u32) };
        if rc != 0 {
            return Err(format!("写注册表 {name} 失败（错误码 {rc}）"));
        }
        Ok(())
    }

    fn set_string(hkey: HKEY, name: &str, value: Option<&str>) -> Result<(), String> {
        let nw = wide(name);
        match value {
            Some(v) => {
                let w = wide(v);
                let rc = unsafe {
                    RegSetValueExW(
                        hkey,
                        nw.as_ptr(),
                        0,
                        REG_SZ,
                        w.as_ptr() as *const u8,
                        (w.len() * 2) as u32,
                    )
                };
                if rc != 0 {
                    return Err(format!("写注册表 {name} 失败（错误码 {rc}）"));
                }
                Ok(())
            }
            None => {
                let rc = unsafe { RegDeleteValueW(hkey, nw.as_ptr()) };
                // 值原本就不存在不算错误
                if rc != 0 && rc != 2 {
                    return Err(format!("删除注册表 {name} 失败（错误码 {rc}）"));
                }
                Ok(())
            }
        }
    }

    fn notify() {
        unsafe {
            InternetSetOptionW(std::ptr::null(), INTERNET_OPTION_SETTINGS_CHANGED, std::ptr::null(), 0);
            InternetSetOptionW(std::ptr::null(), INTERNET_OPTION_REFRESH, std::ptr::null(), 0);
        }
    }

    pub fn get_system_proxy() -> SystemProxyInfo {
        match open() {
            Ok(key) => SystemProxyInfo {
                enabled: get_dword(key.0, "ProxyEnable") != 0,
                server: get_string(key.0, "ProxyServer"),
                auto_config_url: get_string(key.0, "AutoConfigURL"),
                override_list: get_string(key.0, "ProxyOverride"),
            },
            Err(_) => SystemProxyInfo::default(),
        }
    }

    pub fn read_backup() -> Result<ProxyBackup, String> {
        let key = open()?;
        Ok(ProxyBackup {
            proxy_enable: get_dword(key.0, "ProxyEnable"),
            proxy_server: get_string(key.0, "ProxyServer"),
            proxy_override: get_string(key.0, "ProxyOverride"),
            auto_config_url: get_string(key.0, "AutoConfigURL"),
            gateway: String::new(),
            pac_url: String::new(),
        })
    }

    /// 把系统代理指向 `gateway`（`127.0.0.1:port`）。会清除 AutoConfigURL（PAC 优先于手动代理）。
    pub fn apply_gateway(gateway: &str) -> Result<(), String> {
        let key = open()?;
        let override_value = {
            let cur = get_string(key.0, "ProxyOverride");
            if cur.trim().is_empty() {
                super::DEFAULT_BYPASS.to_string()
            } else {
                cur
            }
        };
        set_dword(key.0, "ProxyEnable", 1)?;
        set_string(key.0, "ProxyServer", Some(gateway))?;
        set_string(key.0, "ProxyOverride", Some(&override_value))?;
        set_string(key.0, "AutoConfigURL", None)?;
        notify();
        Ok(())
    }

    /// 非全局模式：只写 AutoConfigURL（PAC 地址），同时把手动代理关掉（ProxyEnable=0、删除 ProxyServer）。
    /// 这样遵循 PAC 的程序只把 GitHub 域名交给 GitGate、其余直连；不遵循 PAC 的程序（如 WinHTTP）直接走直连。
    pub fn apply_pac(pac_url: &str) -> Result<(), String> {
        let key = open()?;
        set_string(key.0, "AutoConfigURL", Some(pac_url))?;
        set_dword(key.0, "ProxyEnable", 0)?;
        set_string(key.0, "ProxyServer", None)?;
        notify();
        Ok(())
    }

    pub fn restore(backup: &ProxyBackup) -> Result<(), String> {
        let key = open()?;
        set_dword(key.0, "ProxyEnable", backup.proxy_enable)?;
        set_string(key.0, "ProxyServer", if backup.proxy_server.is_empty() { None } else { Some(backup.proxy_server.as_str()) })?;
        set_string(key.0, "ProxyOverride", if backup.proxy_override.is_empty() { None } else { Some(backup.proxy_override.as_str()) })?;
        set_string(key.0, "AutoConfigURL", if backup.auto_config_url.is_empty() { None } else { Some(backup.auto_config_url.as_str()) })?;
        notify();
        Ok(())
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{ProxyBackup, SystemProxyInfo};

    pub fn get_system_proxy() -> SystemProxyInfo {
        SystemProxyInfo::default()
    }

    pub fn read_backup() -> Result<ProxyBackup, String> {
        Err("系统代理一键开关目前仅支持 Windows".into())
    }

    pub fn apply_gateway(_gateway: &str) -> Result<(), String> {
        Err("系统代理一键开关目前仅支持 Windows".into())
    }

    pub fn apply_pac(_pac_url: &str) -> Result<(), String> {
        Err("系统代理一键开关目前仅支持 Windows".into())
    }

    pub fn restore(_backup: &ProxyBackup) -> Result<(), String> {
        Err("系统代理一键开关目前仅支持 Windows".into())
    }
}

pub fn get_system_proxy() -> SystemProxyInfo {
    imp::get_system_proxy()
}

pub fn read_backup() -> Result<ProxyBackup, String> {
    imp::read_backup()
}

pub fn apply_gateway(gateway: &str) -> Result<(), String> {
    imp::apply_gateway(gateway)
}

/// 生成一次性的 PAC 地址：`http://<gateway>/proxy.pac?v=<毫秒>-<序号>`。
///
/// WinHTTP 自动代理服务（`WinHttp-Autoproxy-Service`）会按 PAC 的完整 URL 缓存抓取结果：
/// 只要某个 URL 在服务尚未就绪时被抓取过一次（失败 / 拿到 DIRECT），之后即使 GitGate 已经
/// 在监听，同一个 URL 仍会一直命中坏缓存，整机看起来「非全局模式不生效」。每次接管都换一个
/// 查询串，强制 WinHTTP 重新抓取；`/pac` 与 `/proxy.pac` 端点本来就忽略查询串。
pub fn fresh_pac_url(gateway: &str) -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("http://{gateway}/proxy.pac?v={ms:x}-{seq:x}")
}

/// 按模式把系统代理指向 GitGate。返回实际写入的 PAC 地址（全局模式返回空串）。
pub fn apply_mode(mode: SystemProxyMode, gateway: &str) -> Result<String, String> {
    match mode {
        SystemProxyMode::Global => {
            imp::apply_gateway(gateway)?;
            Ok(String::new())
        }
        SystemProxyMode::Pac => {
            let url = fresh_pac_url(gateway);
            imp::apply_pac(&url)?;
            Ok(url)
        }
    }
}

pub fn restore(backup: &ProxyBackup) -> Result<(), String> {
    imp::restore(backup)
}

/// 注册表里的代理地址是否等于我们的本地网关（大小写不敏感）。
pub fn points_to(server: &str, gateway: &str) -> bool {
    server.trim().eq_ignore_ascii_case(gateway.trim())
}

/// 注册表里的 AutoConfigURL 是否等于我们写入的 PAC 地址（大小写不敏感；空串不匹配）。
pub fn points_to_pac(auto_config_url: &str, pac_url: &str) -> bool {
    !pac_url.trim().is_empty() && auto_config_url.trim().eq_ignore_ascii_case(pac_url.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gateway_matching() {
        assert!(points_to("127.0.0.1:17890", "127.0.0.1:17890"));
        assert!(points_to(" 127.0.0.1:17890 ", "127.0.0.1:17890"));
        assert!(!points_to("127.0.0.1:8080", "127.0.0.1:17890"));
        assert!(!points_to("", "127.0.0.1:17890"));
    }

    #[test]
    fn pac_matching() {
        assert!(points_to_pac("http://127.0.0.1:17890/pac", "http://127.0.0.1:17890/pac"));
        assert!(points_to_pac(" HTTP://127.0.0.1:17890/PAC ", "http://127.0.0.1:17890/pac"));
        assert!(!points_to_pac("", "http://127.0.0.1:17890/pac"));
        assert!(!points_to_pac("http://127.0.0.1:17890/pac", ""));
        assert!(!points_to_pac("http://example.com/proxy.pac", "http://127.0.0.1:17890/pac"));
        assert!(!points_to_pac("http://127.0.0.1:17891/pac", "http://127.0.0.1:17890/pac"));
    }

    #[test]
    fn fresh_pac_url_is_unique_and_cache_busting() {
        let a = fresh_pac_url("127.0.0.1:17890");
        let b = fresh_pac_url("127.0.0.1:17890");
        assert!(a.starts_with("http://127.0.0.1:17890/proxy.pac?v="), "{a}");
        assert!(b.starts_with("http://127.0.0.1:17890/proxy.pac?v="), "{b}");
        // 每次接管都换查询串，避免 WinHTTP 按 URL 命中旧的坏缓存
        assert_ne!(a, b);
        assert!(points_to_pac(&a, &a));
        assert!(!points_to_pac(&b, &a));
    }

    #[test]
    fn backup_roundtrip_json() {
        let b = ProxyBackup {
            proxy_enable: 1,
            proxy_server: "127.0.0.1:7890".into(),
            proxy_override: "localhost".into(),
            auto_config_url: "http://x/pac".into(),
            gateway: "127.0.0.1:17890".into(),
            pac_url: String::new(),
        };
        let text = serde_json::to_string(&b).unwrap();
        let back: ProxyBackup = serde_json::from_str(&text).unwrap();
        assert_eq!(b, back);
        // 旧版本写下的备份文件没有 pac_url 字段，仍可反序列化
        let legacy = r#"{"proxy_enable":0,"proxy_server":"","proxy_override":"localhost","auto_config_url":"","gateway":"127.0.0.1:17890"}"#;
        let old: ProxyBackup = serde_json::from_str(legacy).unwrap();
        assert_eq!(old.gateway, "127.0.0.1:17890");
        assert!(old.pac_url.is_empty());
    }
}
