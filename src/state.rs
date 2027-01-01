//! 应用状态与隧道生命周期（GUI 使用）：启动/停止隧道、后台探测循环、系统代理开关与崩溃恢复、配置读写。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::config::{Config, CustomHost, SystemProxyMode};
use crate::engine::{Engine, EngineSnapshot};
use crate::sysproxy::{self, ProxyBackup};
use crate::util;
use crate::proxy;

#[derive(Clone, Debug, Serialize)]
pub struct StatusSnapshot {
    pub running: bool,
    pub port: u16,
    pub since_ms: i64,
    pub last_error: String,
    pub version: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct SystemProxySnapshot {
    pub supported: bool,
    pub enabled: bool,
    pub server: String,
    pub auto_config_url: String,
    /// 非全局模式下 GitGate 提供的 PAC 地址（`http://127.0.0.1:端口/pac`）。
    pub pac_url: String,
    /// 是否由 GitGate 开启（退出时负责恢复）。
    pub owned: bool,
}

#[derive(Clone)]
pub struct UiSnapshot {
    pub status: StatusSnapshot,
    pub sysproxy: SystemProxySnapshot,
    pub engine: EngineSnapshot,
    pub cfg: Config,
    /// `127.0.0.1:端口`
    pub proxy_addr: String,
    pub data_dir: String,
}

struct Runtime {
    accept_shutdown: Option<oneshot::Sender<()>>,
    probe_shutdown: Option<oneshot::Sender<()>>,
    accept_task: JoinHandle<()>,
    prober_task: JoinHandle<()>,
    port: u16,
    since_ms: i64,
}

struct Inner {
    runtime: Option<Runtime>,
    last_error: String,
    sys_backup: Option<ProxyBackup>,
}

type WakerFn = Arc<dyn Fn() + Send + Sync>;

pub struct AppState {
    pub engine: Arc<Engine>,
    pub data_dir: PathBuf,
    pub cfg_path: PathBuf,
    pub backup_path: PathBuf,
    pub rt: tokio::runtime::Handle,
    inner: Mutex<Inner>,
    waker: Mutex<Option<WakerFn>>,
}

impl AppState {
    pub fn new(data_dir: PathBuf, rt: tokio::runtime::Handle) -> Arc<Self> {
        let _ = std::fs::create_dir_all(&data_dir);
        let cfg_path = data_dir.join("config.json");
        let cfg = Config::load(&cfg_path);
        if !cfg_path.exists() {
            let _ = cfg.save(&cfg_path);
        }
        let engine = Engine::new(cfg, &data_dir);
        let state = Arc::new(Self {
            engine,
            backup_path: data_dir.join("system_proxy_backup.json"),
            cfg_path,
            data_dir,
            rt,
            inner: Mutex::new(Inner {
                runtime: None,
                last_error: String::new(),
                sys_backup: None,
            }),
            waker: Mutex::new(None),
        });
        state.recover_stale_system_proxy();
        state
    }

    // ------------------------------------------------------------------
    // UI 唤醒
    // ------------------------------------------------------------------

    pub fn set_waker(&self, f: WakerFn) {
        if let Ok(mut slot) = self.waker.lock() {
            *slot = Some(f);
        }
    }

    pub fn wake(&self) {
        let f = self.waker.lock().ok().and_then(|g| g.clone());
        if let Some(f) = f {
            f();
        }
    }

    pub fn log_app(&self, msg: &str) {
        use std::io::Write;
        let logs = self.data_dir.join("logs");
        let _ = std::fs::create_dir_all(&logs);
        let line = format!("[{}] {msg}\n", util::format_datetime(util::now_ms()));
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(logs.join("app.log")) {
            let _ = f.write_all(line.as_bytes());
        }
    }

    // ------------------------------------------------------------------
    // 隧道生命周期
    // ------------------------------------------------------------------

    pub fn is_running(&self) -> bool {
        self.inner.lock().map(|i| i.runtime.is_some()).unwrap_or(false)
    }

    pub fn start_tunnel(&self) -> Result<u16, String> {
        let mut inner = self.inner.lock().unwrap();
        if let Some(rt) = &inner.runtime {
            return Ok(rt.port);
        }
        let cfg = self.engine.cfg();
        let port = cfg.port;
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let listener = match self.rt.block_on(async { TcpListener::bind(addr).await }) {
            Ok(l) => l,
            Err(e) => {
                let msg = format!("端口 {port} 绑定失败（可能被占用）：{e}");
                inner.last_error = msg.clone();
                drop(inner);
                self.wake();
                return Err(msg);
            }
        };
        let (acc_tx, acc_rx) = oneshot::channel();
        let (probe_tx, probe_rx) = oneshot::channel();
        let accept_task = self.rt.spawn(proxy::serve(self.engine.clone(), listener, acc_rx));
        let prober_task = self.rt.spawn(prober_loop(self.engine.clone(), probe_rx));
        let since_ms = util::now_ms();
        inner.runtime = Some(Runtime {
            accept_shutdown: Some(acc_tx),
            probe_shutdown: Some(probe_tx),
            accept_task,
            prober_task,
            port,
            since_ms,
        });
        inner.last_error.clear();
        drop(inner);
        self.log_app(&format!("隧道已启动：127.0.0.1:{port}"));
        self.wake();
        Ok(port)
    }

    pub fn stop_tunnel(&self) {
        // 停隧道前先恢复由 GitGate 开启的系统代理：否则全机流量会打到一个已关闭的端口。
        let owned = self.inner.lock().map(|i| i.sys_backup.is_some()).unwrap_or(false);
        if owned {
            let _ = self.disable_system_proxy();
        }
        let rt = match self.inner.lock() {
            Ok(mut inner) => inner.runtime.take(),
            Err(_) => None,
        };
        let Some(mut rt) = rt else { return };
        if let Some(tx) = rt.accept_shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(tx) = rt.probe_shutdown.take() {
            let _ = tx.send(());
        }
        self.rt.block_on(async {
            let _ = tokio::time::timeout(Duration::from_millis(800), rt.accept_task).await;
            let _ = tokio::time::timeout(Duration::from_millis(800), rt.prober_task).await;
        });
        self.log_app("隧道已停止");
        self.wake();
    }

    /// 保存配置并热应用；端口变化且隧道正在运行时自动重启隧道（系统代理若由我们接管则一并切到新端口）。
    pub fn apply_config(&self, cfg: Config) -> Result<Config, String> {
        let cfg = cfg.sanitized();
        let old_cfg = self.engine.cfg();
        let old_port = old_cfg.port;
        let old_mode = old_cfg.system_proxy_mode;
        let mode_changed = cfg.system_proxy_mode != old_mode;
        let was_running = self.is_running();
        let was_owned = self.inner.lock().map(|i| i.sys_backup.is_some()).unwrap_or(false);
        if was_running && cfg.port != old_port {
            // 先试绑新端口，占用则原样保留旧配置与正在运行的隧道
            if let Err(e) = std::net::TcpListener::bind(("127.0.0.1", cfg.port)) {
                return Err(format!("端口 {} 不可用（可能被占用）：{e}", cfg.port));
            }
        }
        cfg.save(&self.cfg_path)?;
        self.engine.update_cfg(cfg.clone());
        let port_changed = cfg.port != old_port;
        if was_running && port_changed {
            self.stop_tunnel();
            self.start_tunnel()?;
            if was_owned {
                if let Err(e) = self.enable_system_proxy() {
                    self.log_app(&format!("系统代理切换到新端口失败：{e}"));
                }
            }
        } else if was_owned && mode_changed {
            // 系统代理仍由 GitGate 接管时切换全局 / 非全局模式：立即重写注册表并更新备份
            if let Err(e) = self.enable_system_proxy() {
                self.log_app(&format!("切换系统代理模式失败：{e}"));
            }
        }
        self.wake();
        Ok(cfg)
    }

    pub fn probe_now(&self, force_doh: bool) {
        let engine = self.engine.clone();
        self.rt.spawn(async move {
            engine.refresh_and_probe_all(force_doh).await;
        });
    }

    pub fn probe_group_id(&self, id: &str) {
        let engine = self.engine.clone();
        let id = id.to_string();
        self.rt.spawn(async move {
            if let Some(idx) = engine.group_index_by_id(&id) {
                engine.probe_group(idx).await;
            }
        });
    }

    // ------------------------------------------------------------------
    // 自定义映射与候选 IP 开关
    // ------------------------------------------------------------------

    pub fn add_custom_host(&self, domain: &str, ips: Vec<String>) -> Result<Config, String> {
        let domain = crate::domains::normalize_host(domain);
        if domain.is_empty() {
            return Err("域名不能为空".into());
        }
        let mut ips: Vec<String> = ips
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        ips.dedup();
        if ips.is_empty() {
            return Err("请至少填写一个 IP 地址".into());
        }
        for ip in &ips {
            if ip.parse::<std::net::IpAddr>().is_err() {
                return Err(format!("「{ip}」不是合法的 IPv4 / IPv6 地址"));
            }
        }
        let mut cfg = self.engine.cfg();
        if let Some(existing) = cfg.custom_hosts.iter_mut().find(|c| c.domain == domain) {
            for ip in &ips {
                if !existing.ips.contains(ip) {
                    existing.ips.push(ip.clone());
                }
            }
        } else {
            cfg.custom_hosts.push(CustomHost { domain: domain.clone(), ips });
        }
        self.apply_config(cfg)
    }

    pub fn remove_custom_host(&self, domain: &str) -> Result<Config, String> {
        let domain = crate::domains::normalize_host(domain);
        let mut cfg = self.engine.cfg();
        cfg.custom_hosts.retain(|c| c.domain != domain);
        self.apply_config(cfg)
    }

    pub fn set_ip_enabled(&self, group_id: &str, ip: &str, enabled: bool) -> Config {
        let mut cfg = self.engine.cfg();
        let key = format!("{group_id}/{ip}");
        if enabled {
            cfg.disabled_ips.retain(|d| d != &key && d != ip);
        } else if !cfg.disabled_ips.contains(&key) {
            cfg.disabled_ips.push(key);
        }
        if let Err(e) = cfg.save(&self.cfg_path) {
            self.log_app(&format!("保存禁用列表失败：{e}"));
        }
        self.engine.update_cfg(cfg.clone());
        self.wake();
        cfg
    }

    // ------------------------------------------------------------------
    // 系统代理
    // ------------------------------------------------------------------

    fn persist_backup(&self, backup: &ProxyBackup) -> Result<(), String> {
        let text = serde_json::to_string_pretty(backup).map_err(|e| e.to_string())?;
        std::fs::write(&self.backup_path, text).map_err(|e| format!("写入系统代理备份失败：{e}"))
    }

    fn gateway_for_running(&self) -> Option<String> {
        self.inner
            .lock()
            .ok()
            .and_then(|i| i.runtime.as_ref().map(|r| format!("127.0.0.1:{}", r.port)))
    }

    pub fn enable_system_proxy(&self) -> Result<(), String> {
        let Some(gateway) = self.gateway_for_running() else {
            return Err("请先启动隧道，再开启系统代理".into());
        };
        if !cfg!(windows) {
            return Err("系统代理一键开关目前仅支持 Windows".into());
        }
        let mode = self.engine.cfg().system_proxy_mode;
        let mut inner = self.inner.lock().unwrap();
        if let Some(mut backup) = inner.sys_backup.clone() {
            // 已由本程序接管：按当前模式重新写入（端口或模式可能变了）
            let pac_url = match sysproxy::apply_mode(mode, &gateway) {
                Ok(u) => u,
                Err(e) => {
                    let _ = sysproxy::restore(&backup);
                    inner.sys_backup = None;
                    let _ = std::fs::remove_file(&self.backup_path);
                    drop(inner);
                    self.wake();
                    return Err(e);
                }
            };
            backup.gateway = gateway;
            backup.pac_url = pac_url;
            let _ = self.persist_backup(&backup);
            inner.sys_backup = Some(backup);
            drop(inner);
            self.wake();
            return Ok(());
        }
        let mut backup = sysproxy::read_backup()?;
        let pac_url = match sysproxy::apply_mode(mode, &gateway) {
            Ok(u) => u,
            Err(e) => {
                let _ = sysproxy::restore(&backup);
                return Err(e);
            }
        };
        backup.gateway = gateway.clone();
        backup.pac_url = pac_url.clone();
        if let Err(e) = self.persist_backup(&backup) {
            // 备份写不进去就退回原始设置，避免无法恢复
            let _ = sysproxy::restore(&backup);
            return Err(e);
        }
        inner.sys_backup = Some(backup);
        drop(inner);
        match mode {
            SystemProxyMode::Global => self.log_app(&format!("已开启系统代理（全局模式）→ {gateway}")),
            SystemProxyMode::Pac => {
                self.log_app(&format!("已开启系统代理（非全局模式 · 仅 GitHub 域名走代理）→ {pac_url}"))
            }
        }
        self.wake();
        Ok(())
    }

    pub fn disable_system_proxy(&self) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap();
        let Some(backup) = inner.sys_backup.take() else {
            drop(inner);
            return Err("系统代理不是由 GitGate 开启的，未做修改".into());
        };
        let res = sysproxy::restore(&backup);
        let _ = std::fs::remove_file(&self.backup_path);
        drop(inner);
        self.log_app("已恢复系统代理设置");
        self.wake();
        match res {
            Ok(()) => Ok(()),
            Err(e) => Err(format!("恢复系统代理失败：{e}")),
        }
    }

    /// 启动时检查上次是否异常退出留下了系统代理：若注册表仍指向我们的网关，自动恢复原始设置。
    fn recover_stale_system_proxy(&self) {
        let Ok(text) = std::fs::read_to_string(&self.backup_path) else {
            return;
        };
        let parsed = serde_json::from_str::<ProxyBackup>(&text).ok();
        let cur = sysproxy::get_system_proxy();
        if let Some(backup) = parsed {
            let stale_manual =
                cur.enabled && sysproxy::points_to(&cur.server, &backup.gateway) && !backup.gateway.is_empty();
            let stale_pac = sysproxy::points_to_pac(&cur.auto_config_url, &backup.pac_url);
            if stale_manual || stale_pac {
                let _ = sysproxy::restore(&backup);
                self.log_app("检测到上次异常退出遗留的系统代理，已恢复原设置");
            }
        }
        let _ = std::fs::remove_file(&self.backup_path);
    }

    /// 退出前清理：恢复系统代理（若由我们开启）并停止隧道。
    pub fn shutdown_cleanup(&self) {
        let owned = self.inner.lock().map(|i| i.sys_backup.is_some()).unwrap_or(false);
        if owned {
            let _ = self.disable_system_proxy();
        }
        self.stop_tunnel();
    }

    // ------------------------------------------------------------------
    // 快照
    // ------------------------------------------------------------------

    pub fn snapshot(&self) -> UiSnapshot {
        let (status, owned) = {
            let inner = self.inner.lock().unwrap();
            let status = match &inner.runtime {
                Some(r) => StatusSnapshot {
                    running: true,
                    port: r.port,
                    since_ms: r.since_ms,
                    last_error: String::new(),
                    version: env!("CARGO_PKG_VERSION").into(),
                },
                None => StatusSnapshot {
                    running: false,
                    port: self.engine.cfg().port,
                    since_ms: 0,
                    last_error: inner.last_error.clone(),
                    version: env!("CARGO_PKG_VERSION").into(),
                },
            };
            (status, inner.sys_backup.is_some())
        };
        let cur = sysproxy::get_system_proxy();
        let proxy_addr = format!("127.0.0.1:{}", status.port);
        let pac_url = format!("http://{proxy_addr}/pac");
        UiSnapshot {
            status,
            sysproxy: SystemProxySnapshot {
                supported: cfg!(windows),
                enabled: cur.enabled,
                server: cur.server,
                auto_config_url: cur.auto_config_url,
                pac_url,
                owned,
            },
            engine: self.engine.snapshot(),
            cfg: self.engine.cfg(),
            proxy_addr,
            data_dir: util::display_path(&self.data_dir),
        }
    }
}

/// 后台探测循环：启动后立即探测一轮；之后按间隔重探，或被运行时失败（`engine.reprobe`）唤醒。
async fn prober_loop(engine: Arc<Engine>, mut shutdown: oneshot::Receiver<()>) {
    tokio::select! {
        _ = &mut shutdown => return,
        _ = engine.refresh_and_probe_all(true) => {}
    }
    loop {
        let interval = Duration::from_secs(engine.cfg().probe_interval_secs.clamp(15, 3600));
        tokio::select! {
            _ = &mut shutdown => return,
            _ = tokio::time::sleep(interval) => {
                let _ = tokio::time::timeout(Duration::from_secs(150), engine.refresh_and_probe_all(false)).await;
            }
            _ = engine.reprobe.notified() => {
                tokio::select! {
                    _ = &mut shutdown => return,
                    _ = tokio::time::sleep(Duration::from_millis(1500)) => {}
                }
                let _ = tokio::time::timeout(Duration::from_secs(150), engine.refresh_and_probe_all(false)).await;
            }
        }
    }
}
