//! Windows 系统代理（当前用户 Internet Settings）读写与恢复。
//! 只改 HKCU 下的注册表项，并在修改后通知 WinINet 立即生效；备份原始设置以便关闭或退出时恢复。

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProxyBackup {
    pub proxy_enable: u32,
    pub proxy_server: String,
    pub proxy_override: String,
    pub auto_config_url: String,
    /// 我们写入的系统代理地址，例如 `127.0.0.1:17890`。
    #[serde(default)]
    pub gateway: String,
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

pub fn restore(backup: &ProxyBackup) -> Result<(), String> {
    imp::restore(backup)
}

/// 注册表里的代理地址是否等于我们的本地网关（大小写不敏感）。
pub fn points_to(server: &str, gateway: &str) -> bool {
    server.trim().eq_ignore_ascii_case(gateway.trim())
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
    fn backup_roundtrip_json() {
        let b = ProxyBackup {
            proxy_enable: 1,
            proxy_server: "127.0.0.1:7890".into(),
            proxy_override: "localhost".into(),
            auto_config_url: "http://x/pac".into(),
            gateway: "127.0.0.1:17890".into(),
        };
        let text = serde_json::to_string(&b).unwrap();
        let back: ProxyBackup = serde_json::from_str(&text).unwrap();
        assert_eq!(b, back);
    }
}
