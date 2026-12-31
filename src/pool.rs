//! 候选 IP 池：来源合并、健康状态、评分排序、运行时成功/失败学习。

use std::net::IpAddr;

use serde::Serialize;

/// 运行时失败的基础冷却时长（连续失败按指数增长，最长 10 分钟）。
const COOLDOWN_BASE_MS: i64 = 45_000;
const COOLDOWN_MAX_MS: i64 = 600_000;

/// 一次 TLS + HTTP 健康探测的结果。
#[derive(Clone, Debug, Default)]
pub struct ProbeOutcome {
    pub ok: bool,
    pub tcp_ms: Option<u32>,
    pub tls_ms: Option<u32>,
    pub total_ms: Option<u32>,
    pub status: Option<u16>,
    pub error: Option<String>,
}

/// 池中的一个候选 IP。
#[derive(Clone, Debug, Serialize)]
pub struct IpEntry {
    pub ip: IpAddr,
    /// 来源标签：内置 / DoH / 手动。
    pub source: String,
    /// 同分时的小优先级（0 手动、DoH；1 内置种子）。
    pub priority: u8,
    /// 入池顺序（稳定排序用）。
    pub order: u32,
    pub enabled: bool,
    /// TCP 握手耗时（毫秒）。
    pub tcp_ms: Option<u32>,
    /// TLS 握手耗时（毫秒）。
    pub tls_ms: Option<u32>,
    /// 探测总耗时（毫秒，TCP + TLS + 首个 HTTP 响应）。
    pub probe_ms: Option<u32>,
    /// 探测时的 HTTP 状态码。
    pub http_status: Option<u16>,
    /// None = 尚未探测；Some(true) = 健康；Some(false) = 探测失败。
    pub healthy: Option<bool>,
    pub last_probe_ms: i64,
    /// 最近一次错误描述（探测或运行时连接失败）。
    pub last_error: String,
    /// 连续失败次数（运行时连接失败 +1，成功清零）。
    pub fail_streak: u32,
    pub success_count: u64,
    pub fail_count: u64,
    /// 冷却截止时间（毫秒时间戳）：冷却期内排序靠后，但不彻底禁用。
    pub cooldown_until_ms: i64,
    /// 运行时连接耗时 EWMA（毫秒）。
    pub ewma_connect_ms: f32,
}

impl IpEntry {
    pub fn new(ip: IpAddr, source: &str, priority: u8, order: u32) -> Self {
        Self {
            ip,
            source: source.to_string(),
            priority,
            order,
            enabled: true,
            tcp_ms: None,
            tls_ms: None,
            probe_ms: None,
            http_status: None,
            healthy: None,
            last_probe_ms: 0,
            last_error: String::new(),
            fail_streak: 0,
            success_count: 0,
            fail_count: 0,
            cooldown_until_ms: 0,
            ewma_connect_ms: 0.0,
        }
    }

    pub fn in_cooldown(&self, now: i64) -> bool {
        now < self.cooldown_until_ms
    }

    /// 排序分数：越小越优先。健康的、延迟低的、没有失败记录的排在前面；冷却中的排到最后。
    pub fn score(&self, now: i64) -> i64 {
        if !self.enabled {
            return i64::MAX;
        }
        let health_pen = match self.healthy {
            Some(true) => 0,
            Some(false) => 400_000,
            None => 40_000,
        };
        let cooldown_pen = if self.in_cooldown(now) {
            900_000 + (self.cooldown_until_ms - now).min(COOLDOWN_MAX_MS)
        } else {
            0
        };
        let latency = self.probe_ms.unwrap_or(6_000).min(30_000) as i64;
        let fail_pen = (self.fail_streak.min(10) as i64) * 1_200;
        // 运行时成功过的 IP 略微加分（有实证），失败过的略减
        let runtime_bonus = if self.success_count > self.fail_count { -600 } else { 0 };
        health_pen + cooldown_pen + latency + fail_pen + runtime_bonus + i64::from(self.priority) * 10
    }

    /// 界面上的状态标签。
    pub fn status_label(&self, now: i64) -> &'static str {
        if !self.enabled {
            "已禁用"
        } else if self.in_cooldown(now) {
            "冷却中"
        } else {
            match self.healthy {
                Some(true) => "健康",
                Some(false) => "超时 / 失败",
                None => "未探测",
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Pool {
    pub entries: Vec<IpEntry>,
    next_order: u32,
}

impl Pool {
    /// 合并一批 IP；返回新增数量。已存在的 IP 只更新来源优先级（不重复入池）。
    pub fn merge(&mut self, ips: &[IpAddr], source: &str, priority: u8) -> usize {
        let mut added = 0;
        for ip in ips {
            if self.entries.iter().any(|e| e.ip == *ip) {
                if let Some(e) = self.entries.iter_mut().find(|e| e.ip == *ip) {
                    if priority < e.priority {
                        e.priority = priority;
                        e.source = source.to_string();
                    }
                }
                continue;
            }
            let order = self.next_order;
            self.next_order += 1;
            self.entries.push(IpEntry::new(*ip, source, priority, order));
            added += 1;
        }
        added
    }

    pub fn add(&mut self, ip: IpAddr, source: &str, priority: u8) -> bool {
        self.merge(&[ip], source, priority) > 0
    }

    pub fn get(&self, ip: IpAddr) -> Option<&IpEntry> {
        self.entries.iter().find(|e| e.ip == ip)
    }

    pub fn get_mut(&mut self, ip: IpAddr) -> Option<&mut IpEntry> {
        self.entries.iter_mut().find(|e| e.ip == ip)
    }

    /// 按评分排好序的可用候选（已排除禁用项）。
    pub fn ranked(&self, now: i64) -> Vec<IpAddr> {
        let mut list: Vec<&IpEntry> = self.entries.iter().filter(|e| e.enabled).collect();
        list.sort_by_key(|e| (e.score(now), e.order));
        list.into_iter().map(|e| e.ip).collect()
    }

    pub fn best(&self, now: i64) -> Option<&IpEntry> {
        self.entries
            .iter()
            .filter(|e| e.enabled)
            .min_by_key(|e| (e.score(now), e.order))
    }

    /// (健康数, 启用数)
    pub fn healthy_count(&self) -> (usize, usize) {
        let healthy = self.entries.iter().filter(|e| e.enabled && e.healthy == Some(true)).count();
        let enabled = self.entries.iter().filter(|e| e.enabled).count();
        (healthy, enabled)
    }

    pub fn apply_probe(&mut self, ip: IpAddr, res: &ProbeOutcome, now: i64) {
        let Some(e) = self.get_mut(ip) else { return };
        e.tcp_ms = res.tcp_ms;
        e.tls_ms = res.tls_ms;
        e.probe_ms = res.total_ms;
        e.http_status = res.status;
        e.healthy = Some(res.ok);
        e.last_probe_ms = now;
        if res.ok {
            e.fail_streak = 0;
            e.cooldown_until_ms = 0;
            e.last_error.clear();
        } else {
            e.last_error = res.error.clone().unwrap_or_else(|| "探测失败".into());
            // 探测失败但还在冷却期外时，先别给冷却（评分已把不健康项排在后面），
            // 只有运行时实际连接失败才进入冷却，避免网络抖动时把候选全部“冷却”。
        }
    }

    pub fn record_success(&mut self, ip: IpAddr, connect_ms: u32, now: i64) {
        let Some(e) = self.get_mut(ip) else { return };
        e.success_count += 1;
        e.fail_streak = 0;
        e.cooldown_until_ms = 0;
        e.healthy = Some(true);
        e.last_error.clear();
        let sample = connect_ms as f32;
        e.ewma_connect_ms = if e.ewma_connect_ms <= 0.0 {
            sample
        } else {
            e.ewma_connect_ms * 0.7 + sample * 0.3
        };
        let _ = now;
    }

    pub fn record_failure(&mut self, ip: IpAddr, reason: &str, now: i64) {
        let Some(e) = self.get_mut(ip) else { return };
        e.fail_count += 1;
        e.fail_streak = e.fail_streak.saturating_add(1);
        let exp = (e.fail_streak - 1).min(4);
        let cd = (COOLDOWN_BASE_MS << exp).min(COOLDOWN_MAX_MS);
        e.cooldown_until_ms = now + cd;
        e.last_error = reason.to_string();
    }

    pub fn set_enabled(&mut self, ip: IpAddr, enabled: bool) {
        if let Some(e) = self.get_mut(ip) {
            e.enabled = enabled;
        }
    }

    pub fn remove(&mut self, ip: IpAddr) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.ip != ip);
        before != self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn merge_dedupes_and_keeps_order() {
        let mut p = Pool::default();
        assert_eq!(p.merge(&[ip("1.1.1.1"), ip("2.2.2.2")], "内置", 1), 2);
        assert_eq!(p.merge(&[ip("2.2.2.2"), ip("3.3.3.3")], "DoH", 0), 1);
        assert_eq!(p.entries.len(), 3);
        let e2 = p.get(ip("2.2.2.2")).unwrap();
        assert_eq!(e2.priority, 0);
        assert_eq!(e2.source, "DoH");
    }

    #[test]
    fn ranking_prefers_healthy_and_fast() {
        let mut p = Pool::default();
        p.merge(&[ip("1.1.1.1"), ip("2.2.2.2"), ip("3.3.3.3")], "内置", 1);
        let now = 1_000_000;
        p.apply_probe(ip("1.1.1.1"), &ProbeOutcome { ok: true, total_ms: Some(300), ..Default::default() }, now);
        p.apply_probe(ip("2.2.2.2"), &ProbeOutcome { ok: true, total_ms: Some(80), ..Default::default() }, now);
        p.apply_probe(ip("3.3.3.3"), &ProbeOutcome { ok: false, error: Some("超时".into()), ..Default::default() }, now);
        let ranked = p.ranked(now);
        assert_eq!(ranked[0], ip("2.2.2.2"));
        assert_eq!(ranked[1], ip("1.1.1.1"));
        assert_eq!(ranked[2], ip("3.3.3.3"));
        assert_eq!(p.best(now).unwrap().ip, ip("2.2.2.2"));
        assert_eq!(p.healthy_count(), (2, 3));
    }

    #[test]
    fn failure_enters_cooldown_then_recovers() {
        let mut p = Pool::default();
        p.merge(&[ip("1.1.1.1"), ip("2.2.2.2")], "内置", 1);
        let now = 5_000_000;
        p.apply_probe(ip("1.1.1.1"), &ProbeOutcome { ok: true, total_ms: Some(50), ..Default::default() }, now);
        p.apply_probe(ip("2.2.2.2"), &ProbeOutcome { ok: true, total_ms: Some(100), ..Default::default() }, now);
        p.record_failure(ip("1.1.1.1"), "连接超时", now);
        assert!(p.get(ip("1.1.1.1")).unwrap().in_cooldown(now));
        assert_eq!(p.ranked(now)[0], ip("2.2.2.2"));
        // 连续失败冷却增长
        let cd1 = p.get(ip("1.1.1.1")).unwrap().cooldown_until_ms - now;
        p.record_failure(ip("1.1.1.1"), "连接超时", now);
        let cd2 = p.get(ip("1.1.1.1")).unwrap().cooldown_until_ms - now;
        assert!(cd2 > cd1);
        // 成功一次即恢复
        p.record_success(ip("1.1.1.1"), 30, now + 1000);
        let e = p.get(ip("1.1.1.1")).unwrap();
        assert_eq!(e.fail_streak, 0);
        assert!(!e.in_cooldown(now + 1000));
        assert_eq!(e.success_count, 1);
        assert!(e.ewma_connect_ms > 0.0);
        assert_eq!(p.ranked(now + 1000)[0], ip("1.1.1.1"));
    }

    #[test]
    fn disabled_entries_are_excluded() {
        let mut p = Pool::default();
        p.merge(&[ip("1.1.1.1")], "内置", 1);
        p.set_enabled(ip("1.1.1.1"), false);
        assert!(p.ranked(1).is_empty());
        assert!(p.best(1).is_none());
        assert_eq!(p.get(ip("1.1.1.1")).unwrap().status_label(1), "已禁用");
    }
}
