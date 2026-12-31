//! 引擎：线路组与候选 IP 池、DoH 解析、健康探测、运行时学习、统计与请求日志。
//! 这是无界面的核心，GUI 与命令行工具共用。

use std::collections::VecDeque;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::Serialize;
use tokio::sync::Notify;

use crate::config::Config;
use crate::domains::{self, RouteKind, GROUPS};
use crate::pool::{IpEntry, Pool, ProbeOutcome};
use crate::{doh, tls_http, util};

pub const LOG_CAP: usize = 600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupSource {
    Static,
    Dynamic,
    Custom,
}

impl GroupSource {
    pub fn label(self) -> &'static str {
        match self {
            GroupSource::Static => "内置",
            GroupSource::Dynamic => "动态",
            GroupSource::Custom => "自定义",
        }
    }
}

pub struct GroupEntry {
    pub id: String,
    pub name: String,
    pub probe_host: String,
    pub probe_path: String,
    pub source: GroupSource,
    /// 探测时视为健康可用的 HTTP 状态码。
    pub accept: &'static [u16],
    /// 已从配置中删除的自定义组：保留占位（索引稳定）但不再展示与路由。
    pub retired: bool,
    pub pool: Pool,
    pub last_doh_ms: i64,
    pub last_probe_ms: i64,
    pub doh_error: String,
}

impl GroupEntry {
    fn new(
        id: String,
        name: String,
        probe_host: String,
        probe_path: String,
        source: GroupSource,
        accept: &'static [u16],
    ) -> Self {
        Self {
            id,
            name,
            probe_host,
            probe_path,
            source,
            accept,
            retired: false,
            pool: Pool::default(),
            last_doh_ms: 0,
            last_probe_ms: 0,
            doh_error: String::new(),
        }
    }
}

/// 一次代理请求的线路选择结果。
#[derive(Clone, Debug)]
pub struct Candidates {
    pub group_idx: Option<usize>,
    pub group_id: String,
    pub group_name: String,
    pub ips: Vec<IpAddr>,
    pub direct: bool,
}

/// 请求日志条目（建立连接时写入，关闭连接后回填流量与总耗时）。
#[derive(Clone, Debug, Serialize)]
pub struct RequestLog {
    pub seq: u64,
    pub ts_ms: i64,
    /// `CONNECT`（HTTPS 隧道）或 `HTTP`（明文代理请求）。
    pub kind: String,
    pub host: String,
    pub port: u16,
    pub group: String,
    pub ip: String,
    pub ok: bool,
    /// 返回给客户端的 HTTP 状态（成功隧道为 200，失败为 502 等）。
    pub status: u16,
    /// 建立隧道 / 收到失败结果的耗时（毫秒）。
    pub setup_ms: u32,
    /// 连接总耗时（毫秒，关闭时回填）。
    pub total_ms: u32,
    pub up_bytes: u64,
    pub down_bytes: u64,
    pub detail: String,
    pub failover: u32,
    pub closed: bool,
}

impl Default for RequestLog {
    fn default() -> Self {
        Self {
            seq: 0,
            ts_ms: 0,
            kind: String::new(),
            host: String::new(),
            port: 0,
            group: String::new(),
            ip: String::new(),
            ok: false,
            status: 0,
            setup_ms: 0,
            total_ms: 0,
            up_bytes: 0,
            down_bytes: 0,
            detail: String::new(),
            failover: 0,
            closed: false,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct StatsSnapshot {
    pub total: u64,
    pub ok: u64,
    pub failed: u64,
    pub active: u64,
    pub bytes_up: u64,
    pub bytes_down: u64,
    pub failovers: u64,
    pub doh_queries: u64,
    pub probes: u64,
}

#[derive(Default)]
pub struct Stats {
    total: AtomicU64,
    ok: AtomicU64,
    failed: AtomicU64,
    active: AtomicU64,
    bytes_up: AtomicU64,
    bytes_down: AtomicU64,
    failovers: AtomicU64,
    doh_queries: AtomicU64,
    probes: AtomicU64,
}

impl Stats {
    pub fn snapshot(&self) -> StatsSnapshot {
        StatsSnapshot {
            total: self.total.load(Ordering::Relaxed),
            ok: self.ok.load(Ordering::Relaxed),
            failed: self.failed.load(Ordering::Relaxed),
            active: self.active.load(Ordering::Relaxed),
            bytes_up: self.bytes_up.load(Ordering::Relaxed),
            bytes_down: self.bytes_down.load(Ordering::Relaxed),
            failovers: self.failovers.load(Ordering::Relaxed),
            doh_queries: self.doh_queries.load(Ordering::Relaxed),
            probes: self.probes.load(Ordering::Relaxed),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct GroupSnapshot {
    pub id: String,
    pub name: String,
    pub probe_host: String,
    pub source: String,
    pub entries: Vec<IpEntry>,
    pub best_ip: Option<String>,
    pub best_ms: Option<u32>,
    pub healthy: usize,
    pub enabled: usize,
    pub last_probe_ms: i64,
    pub last_doh_ms: i64,
    pub doh_error: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct EngineSnapshot {
    pub groups: Vec<GroupSnapshot>,
    pub stats: StatsSnapshot,
    pub log_seq: u64,
    pub log_count: usize,
    pub probing: bool,
}

pub struct Engine {
    cfg: RwLock<Config>,
    groups: RwLock<Vec<GroupEntry>>,
    pub stats: Stats,
    logs: Mutex<VecDeque<RequestLog>>,
    log_seq: AtomicU64,
    probing: AtomicU64,
    log_writes: AtomicU64,
    log_path: PathBuf,
    /// 当运行时连续失败需要尽快重新探测时唤醒后台探测循环。
    pub reprobe: Notify,
    doh_lock: tokio::sync::Mutex<()>,
}

fn apply_disabled(groups: &mut [GroupEntry], cfg: &Config) {
    for g in groups.iter_mut() {
        for e in g.pool.entries.iter_mut() {
            let ip = e.ip.to_string();
            e.enabled = !cfg.is_disabled(&g.id, &ip);
        }
    }
}

/// 探测中的计数守卫：即使探测 future 被取消（停止隧道），计数也会正确回落。
struct ProbeGuard<'a>(&'a AtomicU64);

impl Drop for ProbeGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Engine {
    pub fn new(cfg: Config, data_dir: &Path) -> Arc<Self> {
        let cfg = cfg.sanitized();
        let mut groups: Vec<GroupEntry> = Vec::new();
        for def in GROUPS {
            let mut g = GroupEntry::new(
                def.id.to_string(),
                def.name.to_string(),
                def.probe_host.to_string(),
                def.probe_path.to_string(),
                GroupSource::Static,
                def.accept,
            );
            let seeds: Vec<IpAddr> = def.seeds.iter().filter_map(|s| s.parse::<IpAddr>().ok()).collect();
            g.pool.merge(&seeds, "内置", 1);
            groups.push(g);
        }
        let engine = Arc::new(Self {
            cfg: RwLock::new(cfg.clone()),
            groups: RwLock::new(groups),
            stats: Stats::default(),
            logs: Mutex::new(VecDeque::with_capacity(LOG_CAP)),
            log_seq: AtomicU64::new(0),
            probing: AtomicU64::new(0),
            log_writes: AtomicU64::new(0),
            log_path: data_dir.join("logs").join("requests.log"),
            reprobe: Notify::new(),
            doh_lock: tokio::sync::Mutex::new(()),
        });
        engine.apply_config_overrides(&cfg);
        engine
    }

    pub fn cfg(&self) -> Config {
        self.cfg.read().unwrap().clone()
    }

    pub fn update_cfg(&self, cfg: Config) {
        let cfg = cfg.sanitized();
        *self.cfg.write().unwrap() = cfg.clone();
        self.apply_config_overrides(&cfg);
    }

    fn apply_config_overrides(&self, cfg: &Config) {
        let mut guard = self.groups.write().unwrap();
        let groups = &mut *guard;

        // 1) 追加种子 → 内置组
        for seed in &cfg.extra_seeds {
            let Ok(ip) = seed.ip.trim().parse::<IpAddr>() else { continue };
            let gid = seed.group.trim();
            if let Some(g) = groups.iter_mut().find(|g| g.id == gid) {
                g.pool.merge(&[ip], "手动", 0);
            }
        }

        // 2) 自定义域名 → 专用组
        for ch in &cfg.custom_hosts {
            let host = domains::normalize_host(&ch.domain);
            if host.is_empty() {
                continue;
            }
            let gid = format!("custom:{host}");
            let idx = match groups.iter().position(|g| g.id == gid) {
                Some(i) => i,
                None => {
                    groups.push(GroupEntry::new(
                        gid,
                        format!("自定义 · {host}"),
                        host.clone(),
                        "/".into(),
                        GroupSource::Custom,
                        domains::DEFAULT_ACCEPT,
                    ));
                    groups.len() - 1
                }
            };
            let g = &mut groups[idx];
            g.retired = false;
            let ips: Vec<IpAddr> = ch.ips.iter().filter_map(|s| s.trim().parse::<IpAddr>().ok()).collect();
            g.pool.merge(&ips, "手动", 0);
        }

        // 3) 配置里已删除的自定义组标记为 retired
        let live: Vec<String> = cfg
            .custom_hosts
            .iter()
            .map(|c| format!("custom:{}", domains::normalize_host(&c.domain)))
            .collect();
        for g in groups.iter_mut() {
            if g.source == GroupSource::Custom && !live.contains(&g.id) {
                g.retired = true;
            }
        }

        // 4) 禁用列表
        apply_disabled(groups, cfg);
    }

    /// 找到或新建线路组（索引一旦分配就保持不变）。
    fn ensure_group(
        &self,
        id: &str,
        name: &str,
        probe_host: &str,
        probe_path: &str,
        source: GroupSource,
        accept: &'static [u16],
    ) -> usize {
        if let Some(i) = self.groups.read().unwrap().iter().position(|g| g.id == id) {
            return i;
        }
        let mut groups = self.groups.write().unwrap();
        if let Some(i) = groups.iter().position(|g| g.id == id) {
            return i;
        }
        groups.push(GroupEntry::new(
            id.to_string(),
            name.to_string(),
            probe_host.to_string(),
            probe_path.to_string(),
            source,
            accept,
        ));
        groups.len() - 1
    }

    /// 为请求主机挑选候选：自定义映射 > 内置组 > GitHub 动态组 > 直连。
    pub async fn candidates_for_host(&self, raw_host: &str) -> Candidates {
        let h = domains::normalize_host(raw_host);
        let cfg = self.cfg();

        if let Some(ch) = cfg
            .custom_hosts
            .iter()
            .find(|c| domains::normalize_host(&c.domain) == h && !h.is_empty())
        {
            let gid = format!("custom:{h}");
            let name = format!("自定义 · {h}");
            let idx = self.ensure_group(&gid, &name, &h, "/", GroupSource::Custom, domains::DEFAULT_ACCEPT);
            let ips: Vec<IpAddr> = ch.ips.iter().filter_map(|s| s.trim().parse::<IpAddr>().ok()).collect();
            {
                let mut groups = self.groups.write().unwrap();
                let g = &mut groups[idx];
                g.retired = false;
                g.pool.merge(&ips, "手动", 0);
                apply_disabled(std::slice::from_mut(g), &cfg);
            }
            return self.candidates_of(idx);
        }

        match domains::classify(&h) {
            RouteKind::Static(id) => {
                let def = domains::group_by_id(id).expect("内置线路组定义缺失");
                let idx = self.ensure_group(def.id, def.name, def.probe_host, def.probe_path, GroupSource::Static, def.accept);
                self.ensure_doh(idx, false).await;
                self.candidates_of(idx)
            }
            RouteKind::Dynamic => {
                let gid = format!("dyn:{h}");
                let name = format!("动态解析 · {h}");
                let idx = self.ensure_group(&gid, &name, &h, "/", GroupSource::Dynamic, domains::DEFAULT_ACCEPT);
                self.ensure_doh(idx, false).await;
                self.candidates_of(idx)
            }
            RouteKind::Direct => Candidates {
                group_idx: None,
                group_id: "direct".into(),
                group_name: "直连（非 GitHub 域名）".into(),
                ips: Vec::new(),
                direct: true,
            },
        }
    }

    fn candidates_of(&self, idx: usize) -> Candidates {
        let now = util::now_ms();
        let groups = self.groups.read().unwrap();
        let g = &groups[idx];
        Candidates {
            group_idx: Some(idx),
            group_id: g.id.clone(),
            group_name: g.name.clone(),
            ips: g.pool.ranked(now),
            direct: false,
        }
    }

    /// 若该组需要（或强制）刷新 DoH 解析，则查询并合并新 IP。返回是否发起了刷新。
    pub async fn ensure_doh(&self, idx: usize, force: bool) -> bool {
        let cfg = self.cfg();
        let (host, source, last_doh) = {
            let groups = self.groups.read().unwrap();
            let Some(g) = groups.get(idx) else { return false };
            (g.probe_host.clone(), g.source, g.last_doh_ms)
        };
        if source == GroupSource::Custom || host.is_empty() {
            return false;
        }
        let now = util::now_ms();
        let stale = force || last_doh == 0 || now - last_doh > (cfg.doh_refresh_secs as i64) * 1000;
        if !stale {
            return false;
        }
        let _guard = self.doh_lock.lock().await;
        // 拿到锁后复查：可能已被其它任务刷新
        let (last_doh, source) = {
            let groups = self.groups.read().unwrap();
            let Some(g) = groups.get(idx) else { return false };
            (g.last_doh_ms, g.source)
        };
        if source == GroupSource::Custom {
            return false;
        }
        if !force && last_doh != 0 && util::now_ms() - last_doh <= (cfg.doh_refresh_secs as i64) * 1000 {
            return false;
        }

        let timeout = Duration::from_millis(cfg.probe_timeout_ms.clamp(1500, 15_000));
        let res = doh::resolve_a(&cfg.doh_url, &host, timeout).await;
        self.stats.doh_queries.fetch_add(1, Ordering::Relaxed);
        let now = util::now_ms();
        match res {
            Ok(ips) => {
                let mut groups = self.groups.write().unwrap();
                if let Some(g) = groups.get_mut(idx) {
                    g.pool.merge(&ips, "DoH", 0);
                    g.last_doh_ms = now;
                    g.doh_error.clear();
                }
                apply_disabled(&mut groups, &cfg);
                true
            }
            Err(e) => {
                let mut groups = self.groups.write().unwrap();
                if let Some(g) = groups.get_mut(idx) {
                    // 半程后重试，避免 DoH 暂时不可用时每次请求都去查
                    g.last_doh_ms = now - (cfg.doh_refresh_secs as i64) * 500;
                    g.doh_error = e;
                }
                false
            }
        }
    }

    /// 对某组所有启用的候选 IP 并发做一次 TLS + HTTP 健康探测。
    pub async fn probe_group(&self, idx: usize) {
        let cfg = self.cfg();
        let (host, path, ips, accept) = {
            let groups = self.groups.read().unwrap();
            let Some(g) = groups.get(idx) else { return };
            if g.retired {
                return;
            }
            let ips: Vec<IpAddr> = g.pool.entries.iter().filter(|e| e.enabled).map(|e| e.ip).collect();
            (g.probe_host.clone(), g.probe_path.clone(), ips, g.accept)
        };
        if ips.is_empty() || host.is_empty() {
            return;
        }
        let timeout = Duration::from_millis(cfg.probe_timeout_ms.clamp(1000, 30_000));
        self.probing.fetch_add(1, Ordering::Relaxed);
        let _probe_guard = ProbeGuard(&self.probing);
        let futs = ips.iter().map(|ip| {
            let ip = *ip;
            let host = host.clone();
            let path = path.clone();
            async move { (ip, tls_http::probe(ip, &host, &path, 443, timeout).await) }
        });
        let results = futures_util::future::join_all(futs).await;
        self.stats.probes.fetch_add(results.len() as u64, Ordering::Relaxed);
        let now = util::now_ms();
        let mut all_bad = true;
        {
            let mut groups = self.groups.write().unwrap();
            if let Some(g) = groups.get_mut(idx) {
                for (ip, res) in &results {
                    // TCP + TLS 通只是前提：HTTP 状态码也要符合该组的预期才算健康。
                    // 实测有部分边缘 IP 对 github.com 稳定返回 400，必须排除，否则会选到「连得上但打不开」的线路。
                    let mut res: ProbeOutcome = (*res).clone();
                    if res.ok {
                        if let Some(st) = res.status {
                            if !accept.contains(&st) {
                                res.ok = false;
                                res.error = Some(format!("HTTP {st}：该 IP 不适合作为本组出口"));
                            }
                        }
                    }
                    g.pool.apply_probe(*ip, &res, now);
                    if res.ok {
                        all_bad = false;
                    }
                }
                g.last_probe_ms = now;
                if all_bad {
                    // 全部不可用：下一轮强制刷新 DoH 找新 IP
                    g.last_doh_ms = 0;
                }
            }
        }
    }

    pub fn group_index_by_id(&self, id: &str) -> Option<usize> {
        self.groups.read().unwrap().iter().position(|g| g.id == id)
    }

    /// 刷新所有组的 DoH（按需）并并发探测所有组。
    pub async fn refresh_and_probe_all(&self, force_doh: bool) {
        let n = self.groups.read().unwrap().len();
        let doh_futs: Vec<_> = (0..n).map(|idx| self.ensure_doh(idx, force_doh)).collect();
        futures_util::future::join_all(doh_futs).await;
        let probe_futs: Vec<_> = (0..n).map(|idx| self.probe_group(idx)).collect();
        futures_util::future::join_all(probe_futs).await;
    }

    pub fn note_success(&self, idx: usize, ip: IpAddr, connect_ms: u32) {
        let now = util::now_ms();
        let mut groups = self.groups.write().unwrap();
        if let Some(g) = groups.get_mut(idx) {
            g.pool.record_success(ip, connect_ms, now);
        }
    }

    pub fn note_failure(&self, idx: usize, ip: IpAddr, reason: &str) {
        let now = util::now_ms();
        let streak = {
            let mut groups = self.groups.write().unwrap();
            let Some(g) = groups.get_mut(idx) else { return };
            g.pool.record_failure(ip, reason, now);
            g.pool.get(ip).map(|e| e.fail_streak).unwrap_or(0)
        };
        if streak >= 2 {
            self.reprobe.notify_one();
        }
    }

    pub fn set_ip_enabled(&self, group_id: &str, ip: IpAddr, enabled: bool) {
        let mut groups = self.groups.write().unwrap();
        if let Some(g) = groups.iter_mut().find(|g| g.id == group_id) {
            g.pool.set_enabled(ip, enabled);
        }
    }

    // ------------------------------------------------------------------
    // 统计与日志
    // ------------------------------------------------------------------

    pub fn request_begin(&self) {
        self.stats.total.fetch_add(1, Ordering::Relaxed);
        self.stats.active.fetch_add(1, Ordering::Relaxed);
    }

    pub fn request_end(&self) {
        self.stats.active.fetch_sub(1, Ordering::Relaxed);
    }

    pub fn request_established(&self) {
        self.stats.ok.fetch_add(1, Ordering::Relaxed);
    }

    pub fn request_failed(&self) {
        self.stats.failed.fetch_add(1, Ordering::Relaxed);
    }

    pub fn add_bytes(&self, up: u64, down: u64) {
        self.stats.bytes_up.fetch_add(up, Ordering::Relaxed);
        self.stats.bytes_down.fetch_add(down, Ordering::Relaxed);
    }

    pub fn add_failover(&self, n: u64) {
        self.stats.failovers.fetch_add(n, Ordering::Relaxed);
    }

    /// 写入内存环形缓冲与 `logs/requests.log`，返回序号（用于关闭后回填）。
    pub fn log_request(&self, mut e: RequestLog) -> u64 {
        let seq = self.log_seq.fetch_add(1, Ordering::Relaxed) + 1;
        e.seq = seq;
        if e.ts_ms == 0 {
            e.ts_ms = util::now_ms();
        }
        {
            let mut logs = self.logs.lock().unwrap();
            logs.push_back(e.clone());
            while logs.len() > LOG_CAP {
                logs.pop_front();
            }
        }
        self.write_log_line(&e);
        seq
    }

    pub fn finish_log(&self, seq: u64, up: u64, down: u64, total_ms: u32) {
        let mut logs = self.logs.lock().unwrap();
        if let Some(e) = logs.iter_mut().rev().find(|e| e.seq == seq) {
            e.up_bytes = up;
            e.down_bytes = down;
            e.total_ms = total_ms;
            e.closed = true;
        }
    }

    fn write_log_line(&self, e: &RequestLog) {
        use std::io::Write;
        let writes = self.log_writes.fetch_add(1, Ordering::Relaxed);
        if let Some(dir) = self.log_path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // 每 64 条检查一次大小并轮转（> 4 MiB → requests.log.1）
        if writes % 64 == 0 {
            if let Ok(meta) = std::fs::metadata(&self.log_path) {
                if meta.len() > 4 * 1024 * 1024 {
                    let _ = std::fs::rename(&self.log_path, self.log_path.with_extension("log.1"));
                }
            }
        }
        let line = format!(
            "[{}] {} {} {}:{} via {} ({}) status={} setup={}ms{} | ↑{} ↓{} | 总耗时 {}ms{}\n",
            util::format_datetime(e.ts_ms),
            if e.ok { "OK  " } else { "FAIL" },
            e.kind,
            e.host,
            e.port,
            if e.ip.is_empty() { "-" } else { &e.ip },
            e.group,
            e.status,
            e.setup_ms,
            if e.failover > 0 { format!(" 换线={}", e.failover) } else { String::new() },
            util::format_size(e.up_bytes),
            util::format_size(e.down_bytes),
            e.total_ms,
            if e.detail.is_empty() { String::new() } else { format!(" {}", e.detail) },
        );
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.log_path) {
            let _ = f.write_all(line.as_bytes());
        }
    }

    pub fn logs(&self) -> Vec<RequestLog> {
        self.logs.lock().unwrap().iter().cloned().collect()
    }

    pub fn clear_logs(&self) {
        self.logs.lock().unwrap().clear();
    }

    pub fn snapshot(&self) -> EngineSnapshot {
        let now = util::now_ms();
        let groups = {
            let guard = self.groups.read().unwrap();
            guard
                .iter()
                .filter(|g| !g.retired)
                .map(|g| {
                    let (healthy, enabled) = g.pool.healthy_count();
                    let best = g.pool.best(now);
                    GroupSnapshot {
                        id: g.id.clone(),
                        name: g.name.clone(),
                        probe_host: g.probe_host.clone(),
                        source: g.source.label().to_string(),
                        entries: g.pool.entries.clone(),
                        best_ip: best.map(|e| e.ip.to_string()),
                        best_ms: best.and_then(|e| e.probe_ms),
                        healthy,
                        enabled,
                        last_probe_ms: g.last_probe_ms,
                        last_doh_ms: g.last_doh_ms,
                        doh_error: g.doh_error.clone(),
                    }
                })
                .collect::<Vec<_>>()
        };
        EngineSnapshot {
            groups,
            stats: self.stats.snapshot(),
            log_seq: self.log_seq.load(Ordering::Relaxed),
            log_count: self.logs.lock().unwrap().len(),
            probing: self.probing.load(Ordering::Relaxed) > 0,
        }
    }
}

/// 把一次探测结果构造为 `ProbeOutcome` 的辅助（测试用）。
#[allow(dead_code)]
pub fn ok_outcome(total_ms: u32) -> ProbeOutcome {
    ProbeOutcome {
        ok: true,
        total_ms: Some(total_ms),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::CustomHost;

    fn test_dir(tag: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".runtime")
            .join("test-engine")
            .join(tag);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn static_groups_have_seeds_and_candidates() {
        let dir = test_dir("static");
        let engine = Engine::new(Config::default(), &dir);
        let snap = engine.snapshot();
        assert_eq!(snap.groups.len(), GROUPS.len());
        assert!(snap.groups.iter().all(|g| !g.entries.is_empty()));
        let gh = snap.groups.iter().find(|g| g.id == "github").unwrap();
        assert!(gh.entries.iter().any(|e| e.ip.to_string() == "20.205.243.166"));
        assert_eq!(gh.source, "内置");
    }

    #[test]
    fn custom_hosts_and_disabled_ips() {
        let dir = test_dir("custom");
        let mut cfg = Config::default();
        cfg.custom_hosts.push(CustomHost {
            domain: "github.com".into(),
            ips: vec!["127.0.0.1".into(), "127.0.0.2".into()],
        });
        cfg.disabled_ips.push("custom:github.com/127.0.0.1".into());
        let engine = Engine::new(cfg.clone(), &dir);
        let snap = engine.snapshot();
        let g = snap.groups.iter().find(|g| g.id == "custom:github.com").unwrap();
        assert_eq!(g.entries.len(), 2);
        assert!(!g.entries.iter().find(|e| e.ip.to_string() == "127.0.0.1").unwrap().enabled);
        assert!(g.entries.iter().find(|e| e.ip.to_string() == "127.0.0.2").unwrap().enabled);

        // 删除自定义映射后组被标记 retired（不再展示），原静态组不受影响
        let mut cfg2 = cfg.clone();
        cfg2.custom_hosts.clear();
        engine.update_cfg(cfg2);
        let snap2 = engine.snapshot();
        assert!(snap2.groups.iter().all(|g| g.id != "custom:github.com"));
        assert!(snap2.groups.iter().any(|g| g.id == "github"));
    }

    #[tokio::test]
    async fn candidates_route_kinds() {
        let dir = test_dir("route");
        let mut cfg = Config::default();
        // 非 https 的 DoH 地址：单元测试不依赖外网，resolve_a 会立刻报“地址不合法”并沿用内置种子
        cfg.doh_url = "http://127.0.0.1:1/dns-query".into();
        cfg.probe_timeout_ms = 1000;
        let engine = Engine::new(cfg, &dir);
        let gh = engine.candidates_for_host("github.com").await;
        assert!(!gh.direct);
        assert_eq!(gh.group_id, "github");
        assert!(!gh.ips.is_empty());
        let api = engine.candidates_for_host("api.github.com").await;
        assert_eq!(api.group_id, "api");
        let raw = engine.candidates_for_host("raw.githubusercontent.com").await;
        assert_eq!(raw.group_id, "raw");
        let direct = engine.candidates_for_host("example.com").await;
        assert!(direct.direct);
        let dyn_g = engine.candidates_for_host("docs.github.com").await;
        assert_eq!(dyn_g.group_id, "dyn:docs.github.com");
        let dyn2 = engine.candidates_for_host("docs.github.com").await;
        assert_eq!(dyn_g.group_idx, dyn2.group_idx);
    }

    #[test]
    fn request_logs_and_stats() {
        let dir = test_dir("logs");
        let engine = Engine::new(Config::default(), &dir);
        engine.request_begin();
        engine.request_established();
        let seq = engine.log_request(RequestLog {
            kind: "CONNECT".into(),
            host: "github.com".into(),
            port: 443,
            group: "github".into(),
            ip: "20.27.177.113".into(),
            ok: true,
            status: 200,
            setup_ms: 85,
            ..Default::default()
        });
        engine.finish_log(seq, 100, 2048, 320);
        engine.add_bytes(100, 2048);
        engine.request_end();
        let logs = engine.logs();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].seq, seq);
        assert_eq!(logs[0].down_bytes, 2048);
        assert!(logs[0].closed);
        let s = engine.stats.snapshot();
        assert_eq!(s.total, 1);
        assert_eq!(s.ok, 1);
        assert_eq!(s.active, 0);
        assert_eq!(s.bytes_down, 2048);
        assert!(engine.log_path.exists(), "请求日志文件应写入数据目录");
        assert!(std::fs::read_to_string(&engine.log_path).unwrap().contains("github.com:443"));
    }
}
