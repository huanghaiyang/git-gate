//! CPUI 原生界面：概览 / 线路池 / 请求日志 / 设置 / 用法帮助，共五个页面。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use cpui::{
    App, Color, ColorStop, GradientShape, IconName, Painter, Rect, Scrollbar, Theme, Ui, Waker,
};

use crate::config::{Config, SystemProxyMode};
use crate::engine::RequestLog;
use crate::state::{AppState, UiSnapshot};
use crate::util;

pub const BG: u32 = 0x080C12;
pub const SIDEBAR: u32 = 0x0C121B;
pub const SURFACE: u32 = 0x111925;
pub const SURFACE_2: u32 = 0x17212F;
pub const LINE: u32 = 0x1F2C3E;
pub const LINE_STRONG: u32 = 0x30445F;
pub const TEXT: u32 = 0xEAF1FB;
pub const TEXT_SOFT: u32 = 0xC2D0E3;
pub const MUTED: u32 = 0x7F93AE;
pub const ACCENT: u32 = 0x4C9AFF;
pub const ACCENT_HOVER: u32 = 0x6FB0FF;
pub const ACCENT_ACTIVE: u32 = 0x2E7FE6;
pub const GREEN: u32 = 0x3FB950;
pub const AMBER: u32 = 0xF2B33D;
pub const RED: u32 = 0xFF6B7A;
pub const VIOLET: u32 = 0xA78BFA;
pub const CYAN: u32 = 0x39C5CF;
pub const INK: u32 = 0x06121F;

const SIDEBAR_W: i32 = 236;
const TOPBAR_H: i32 = 70;

pub fn c(hex: u32) -> Color {
    Color::hex(hex)
}

pub fn gitgate_theme() -> Theme {
    let mut t = Theme::dark();
    t.background = c(BG);
    t.foreground = c(TEXT);
    t.surface = c(SURFACE);
    t.muted = c(SURFACE_2);
    t.muted_foreground = c(MUTED);
    t.border = c(LINE);
    t.border_strong = c(LINE_STRONG);
    t.accent = c(ACCENT);
    t.accent_hover = c(ACCENT_HOVER);
    t.accent_active = c(ACCENT_ACTIVE);
    t.accent_foreground = c(INK);
    t.secondary = c(0x18263A);
    t.secondary_foreground = c(0xD8E5F8);
    t.ring = c(ACCENT);
    t.selection = c(0x16345E);
    t.danger = c(RED);
    t.success = c(GREEN);
    t.warning = c(AMBER);
    t.font_size = 14.0;
    t.font_size_sm = 12.0;
    t.font_size_heading = 20.0;
    t.font_size_title = 24.0;
    t.radius_sm = 8.0;
    t.radius = 10.0;
    t.radius_lg = 14.0;
    t.spacing = 10.0;
    t
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Overview,
    Pools,
    Logs,
    Settings,
    Help,
}

#[derive(Clone, Copy)]
enum ToastKind {
    Info,
    Success,
    Error,
}

pub struct GitApp {
    state: Arc<AppState>,
    waker_slot: Arc<Mutex<Option<Waker>>>,

    tab: Tab,
    nav_sel: Tab,
    snap: Option<UiSnapshot>,

    // 请求日志
    logs_cache: Vec<RequestLog>,
    logs_sig: (u64, usize),
    log_filter: String,
    log_fail_only: bool,

    // 设置（输入框草稿，点击「保存并应用」后生效）
    in_port: String,
    in_connect_timeout: String,
    in_probe_timeout: String,
    in_probe_interval: String,
    in_doh_refresh: String,
    in_idle: String,
    in_max_conn: String,
    in_doh_url: String,
    in_auto_start: bool,
    in_direct: bool,

    // 自定义域名映射
    new_domain: String,
    new_ips: String,

    // 首帧尺寸校正（高 DPI 下窗口首次创建可能偏小，只校正一次）
    did_initial_size: bool,
}

impl GitApp {
    pub fn new(state: Arc<AppState>, waker_slot: Arc<Mutex<Option<Waker>>>) -> Self {
        let cfg = state.engine.cfg();
        let mut app = Self {
            state,
            waker_slot,
            tab: Tab::Overview,
            nav_sel: Tab::Overview,
            snap: None,
            logs_cache: Vec::new(),
            logs_sig: (u64::MAX, 0),
            log_filter: String::new(),
            log_fail_only: false,
            in_port: String::new(),
            in_connect_timeout: String::new(),
            in_probe_timeout: String::new(),
            in_probe_interval: String::new(),
            in_doh_refresh: String::new(),
            in_idle: String::new(),
            in_max_conn: String::new(),
            in_doh_url: String::new(),
            in_auto_start: true,
            in_direct: true,
            new_domain: String::new(),
            new_ips: String::new(),
            did_initial_size: false,
        };
        app.fill_from_cfg(&cfg);
        app
    }

    fn fill_from_cfg(&mut self, cfg: &Config) {
        self.in_port = cfg.port.to_string();
        self.in_connect_timeout = cfg.connect_timeout_ms.to_string();
        self.in_probe_timeout = cfg.probe_timeout_ms.to_string();
        self.in_probe_interval = cfg.probe_interval_secs.to_string();
        self.in_doh_refresh = cfg.doh_refresh_secs.to_string();
        self.in_idle = cfg.idle_timeout_secs.to_string();
        self.in_max_conn = cfg.max_connections.to_string();
        self.in_doh_url = cfg.doh_url.clone();
        self.in_auto_start = cfg.auto_start;
        self.in_direct = cfg.direct_non_github;
    }

    fn toast(ui: &mut Ui<'_>, text: impl Into<String>, kind: ToastKind) {
        let toast = ui.toast(text.into());
        match kind {
            ToastKind::Info => {
                toast.primary();
            }
            ToastKind::Success => {
                toast.success();
            }
            ToastKind::Error => {
                toast.danger();
            }
        }
    }

    // ------------------------------------------------------------------
    // 操作
    // ------------------------------------------------------------------

    /// 启动 / 停止隧道，返回提示文案。
    fn toggle_tunnel(&mut self) -> (String, ToastKind) {
        if self.state.is_running() {
            self.state.stop_tunnel();
            ("隧道已停止".to_string(), ToastKind::Info)
        } else {
            match self.state.start_tunnel() {
                Ok(port) => (format!("隧道已启动：127.0.0.1:{port}"), ToastKind::Success),
                Err(e) => (e, ToastKind::Error),
            }
        }
    }

    /// 切换系统代理接管方式（全局 / 非全局 PAC）：写入 config.json 并热生效；
    /// 若系统代理当前由 GitGate 接管，state.apply_config 会立即按新模式重写注册表。
    fn apply_proxy_mode(&mut self, ui: &mut Ui<'_>, mode: SystemProxyMode) {
        let mut cfg = self.state.engine.cfg();
        if cfg.system_proxy_mode == mode {
            return;
        }
        cfg.system_proxy_mode = mode;
        match self.state.apply_config(cfg) {
            Ok(_) => {
                let owned = self.snap.as_ref().map(|s| s.sysproxy.owned).unwrap_or(false);
                let msg = match (mode, owned) {
                    (SystemProxyMode::Global, true) => "已切换为全局模式：系统代理已指向 GitGate".to_string(),
                    (SystemProxyMode::Pac, true) => "已切换为非全局模式：仅 GitHub 域名走 GitGate，其余网站直连".to_string(),
                    (SystemProxyMode::Global, false) => "已选择全局模式，下次开启系统代理时生效".to_string(),
                    (SystemProxyMode::Pac, false) => "已选择非全局模式，下次开启系统代理时生效".to_string(),
                };
                Self::toast(ui, msg, ToastKind::Success);
            }
            Err(e) => Self::toast(ui, format!("切换系统代理模式失败：{e}"), ToastKind::Error),
        }
    }

    fn render(&mut self, ui: &mut Ui<'_>) {
        ui.row().w_fill().h_fill().bg(c(BG)).gap(0).children(|ui| {
            self.render_sidebar(ui);
            ui.column().w_fill().h_fill().gap(0).children(|ui| {
                self.render_topbar(ui);
                ui.column().w_fill().h_fill().p(22).gap(0).children(|ui| {
                    let Some(snap) = self.snap.clone() else {
                        return;
                    };
                    ui.scroll()
                        .w_fill()
                        .h_fill()
                        .scrollbar(Scrollbar::Auto)
                        .children(|ui| {
                            ui.column().w_fill().gap(14).pr(6).pb(10).children(|ui| match self.tab {
                                Tab::Overview => self.render_overview(ui, &snap),
                                Tab::Pools => self.render_pools(ui, &snap),
                                Tab::Logs => self.render_logs(ui, &snap),
                                Tab::Settings => self.render_settings(ui, &snap),
                                Tab::Help => self.render_help(ui, &snap),
                            });
                        });
                });
            });
        });
    }

    // ------------------------------------------------------------------
    // 侧栏
    // ------------------------------------------------------------------

    fn render_sidebar(&mut self, ui: &mut Ui<'_>) {
        let Some(snap) = self.snap.clone() else {
            return;
        };
        let running = snap.status.running;
        let port = snap.status.port;
        let proxy_addr = snap.proxy_addr.clone();
        let owned = snap.sysproxy.owned;
        let enabled = snap.sysproxy.enabled;
        let foreign_proxy = !owned && (enabled || !snap.sysproxy.auto_config_url.trim().is_empty());
        let owned_mode = snap.cfg.system_proxy_mode;
        let healthy_groups = snap.engine.groups.iter().filter(|g| g.healthy > 0).count();
        let group_count = snap.engine.groups.len();

        self.nav_sel = self.tab;
        ui.column()
            .w(SIDEBAR_W)
            .h_fill()
            .bg(c(SIDEBAR))
            .gap(0)
            .children(|ui| {
                ui.row()
                    .w_fill()
                    .h(78)
                    .px(16)
                    .items_center()
                    .gap(11)
                    .children(|ui| {
                        ui.canvas(40.0, 40.0).paint(|p| paint_logo(p, 40.0));
                        ui.column().gap(1).children(|ui| {
                            ui.text("GitGate").text_size(17.5).font_bold();
                            ui.text("GitHub 本地隧道代理").text_size(10.5).muted();
                        });
                    });
                ui.column().w_fill().h(1).bg(c(LINE)).children(|_| {});
                ui.scroll()
                    .w_fill()
                    .h_fill()
                    .scrollbar(Scrollbar::Auto)
                    .px(10)
                    .py(12)
                    .children(|ui| {
                        ui.column().w_fill().gap(2).children(|ui| {
                            ui.sidebar_label("工作台");
                            ui.sidebar_item(&mut self.nav_sel, Tab::Overview, "概览").icon(IconName::Layers);
                            ui.sidebar_item(&mut self.nav_sel, Tab::Pools, "线路池")
                                .icon(IconName::Globe)
                                .badge(format!("{healthy_groups}/{group_count}"));
                            ui.sidebar_item(&mut self.nav_sel, Tab::Logs, "请求日志").icon(IconName::History);
                            ui.sidebar_label("系统");
                            ui.sidebar_item(&mut self.nav_sel, Tab::Settings, "设置").icon(IconName::Settings);
                            ui.sidebar_item(&mut self.nav_sel, Tab::Help, "用法帮助").icon(IconName::Terminal);
                        });
                    });
                ui.column().w_fill().h(1).bg(c(LINE)).children(|_| {});
                ui.column().w_fill().p(12).children(|ui| {
                    ui.column()
                        .w_fill()
                        .p(12)
                        .rounded(12)
                        .bg(c(SURFACE))
                        .gap(8)
                        .children(|ui| {
                            ui.row().w_fill().items_center().gap(8).children(|ui| {
                                dot(ui, if running { c(GREEN) } else { c(MUTED) }, 8.0);
                                ui.column().w_fill().gap(1).children(|ui| {
                                    ui.text(if running { "隧道运行中" } else { "隧道未启动" })
                                        .text_size(12.0)
                                        .font_semibold();
                                    ui.text(format!("监听 127.0.0.1:{port}")).text_size(10.5).muted();
                                });
                            });
                            ui.row().w_fill().items_center().gap(6).children(|ui| {
                                ui.column().w_fill().children(|ui| {
                                    ui.text(proxy_addr.clone())
                                        .text_size(11.0)
                                        .text_color(c(ACCENT))
                                        .truncate();
                                });
                                if ui.button("复制").small().ghost().clicked() {
                                    ui.copy_text(proxy_addr.clone());
                                    ui.toast("已复制代理地址").success();
                                }
                            });
                            if owned {
                                let text = match owned_mode {
                                    SystemProxyMode::Global => "系统代理 · 已开启（全局）",
                                    SystemProxyMode::Pac => "系统代理 · 已开启（非全局）",
                                };
                                pill(ui, text, c(GREEN));
                            } else if foreign_proxy {
                                pill(ui, "系统代理 · 外部设置", c(AMBER));
                            } else {
                                pill(ui, "系统代理 · 未开启", c(MUTED));
                            }
                        });
                });
            });

        if self.nav_sel != self.tab {
            self.tab = self.nav_sel;
            if self.tab == Tab::Logs {
                self.logs_sig = (u64::MAX, 0);
            }
        }
    }

    // ------------------------------------------------------------------
    // 顶栏
    // ------------------------------------------------------------------

    fn render_topbar(&mut self, ui: &mut Ui<'_>) {
        let Some(snap) = self.snap.clone() else {
            return;
        };
        let (title, subtitle) = page_meta(self.tab);
        let running = snap.status.running;
        let probing = snap.engine.probing;
        ui.row()
            .w_fill()
            .h(TOPBAR_H)
            .px(24)
            .gap(10)
            .items_center()
            .bg(c(SIDEBAR))
            .children(|ui| {
                ui.column().w_fill().gap(2).children(|ui| {
                    ui.text(title).text_size(19.0).font_bold().truncate();
                    ui.text(subtitle).text_size(11.5).muted().truncate();
                });
                ui.row()
                    .h(30)
                    .px(10)
                    .gap(6)
                    .items_center()
                    .rounded(15)
                    .bg(c(SURFACE))
                    .children(|ui| {
                        dot(ui, if running { c(GREEN) } else { c(MUTED) }, 7.0);
                        ui.text(if running { "隧道运行中" } else { "隧道未启动" }).text_size(11.5).muted();
                    });
                pill(ui, &format!("端口 {}", snap.status.port), c(ACCENT));
                if probing {
                    pill(ui, "探测中…", c(VIOLET));
                }
                if ui
                    .button(if probing { "探测中…" } else { "立即探测" })
                    .icon(IconName::Refresh)
                    .small()
                    .outline()
                    .clicked()
                {
                    self.state.probe_now(false);
                    Self::toast(ui, "已开始探测全部候选 IP", ToastKind::Info);
                }
                if running {
                    if ui.button("停止隧道").icon(IconName::Stop).small().outline().clicked() {
                        let (msg, kind) = self.toggle_tunnel();
                        Self::toast(ui, msg, kind);
                    }
                } else if ui.button("启动隧道").icon(IconName::Play).small().primary().clicked() {
                    let (msg, kind) = self.toggle_tunnel();
                    Self::toast(ui, msg, kind);
                }
            });
    }

    // ------------------------------------------------------------------
    // 概览
    // ------------------------------------------------------------------

    fn render_overview(&mut self, ui: &mut Ui<'_>, snap: &UiSnapshot) {
        let running = snap.status.running;
        let proxy_addr = snap.proxy_addr.clone();
        let port = snap.status.port;
        let stats = &snap.engine.stats;
        let groups = &snap.engine.groups;

        // 主视觉
        ui.row()
            .w_fill()
            .p(22)
            .rounded(18)
            .bg(c(0x0E1A2B))
            .gap(18)
            .children(|ui| {
                ui.column().w_fill().gap(10).children(|ui| {
                    ui.row().gap(8).items_center().children(|ui| {
                        pill(ui, "SNI 端到端直连", c(ACCENT));
                        pill(ui, "多 IP 自动择优", c(GREEN));
                        pill(ui, "失败自动换线", c(VIOLET));
                        pill(ui, "不修改 hosts", c(AMBER));
                    });
                    ui.text("让 GitHub 稳定可达，本机一键开启。").text_size(22.0).font_bold();
                    ui.text(
                        "GitHub 的域名在当前网络常被解析到不可达或极慢的地址。GitGate 在本机开一个 HTTP 代理，只接管 GitHub 域名并把它接到实测最快的候选 IP；\
                         TLS 仍由浏览器 / git 与 GitHub 服务器端到端握手，代理不解密、不装证书。连接失败会自动换下一个候选并短暂冷却坏线路。",
                    )
                    .text_size(12.5)
                    .text_color(c(TEXT_SOFT));
                    ui.row().w_fill().items_center().gap(8).children(|ui| {
                        ui.text("本地代理").text_size(11.0).muted().w(64.0);
                        ui.column().w_fill().children(|ui| {
                            ui.text(format!("http://{proxy_addr}"))
                                .text_size(13.5)
                                .font_semibold()
                                .text_color(c(ACCENT))
                                .truncate();
                        });
                        if ui.button("复制").small().outline().icon(IconName::Copy).clicked() {
                            ui.copy_text(format!("http://{proxy_addr}"));
                            ui.toast("已复制本地代理地址").success();
                        }
                        if ui.button("打开 GitHub").small().primary().icon(IconName::ExternalLink).clicked() {
                            util::open_url("https://github.com/");
                        }
                    });
                    ui.row().gap(8).items_center().children(|ui| {
                        if running {
                            if ui.button("停止隧道").outline().icon(IconName::Stop).clicked() {
                                let (msg, kind) = self.toggle_tunnel();
                                Self::toast(ui, msg, kind);
                            }
                        } else if ui.button("启动隧道").primary().icon(IconName::Play).clicked() {
                            let (msg, kind) = self.toggle_tunnel();
                            Self::toast(ui, msg, kind);
                        }
                        if ui.button("立即探测").outline().icon(IconName::Refresh).clicked() {
                            self.state.probe_now(false);
                            Self::toast(ui, "已开始探测全部候选 IP", ToastKind::Info);
                        }
                        if ui.button("刷新 DoH 并探测").ghost().icon(IconName::Globe).clicked() {
                            self.state.probe_now(true);
                            Self::toast(ui, "已开始刷新 DoH 并重新探测", ToastKind::Info);
                        }
                    });
                });
                ui.canvas(248.0, 168.0).paint(|p| paint_hero(p));
            });

        // 系统代理
        let sp = &snap.sysproxy;
        ui.row()
            .w_fill()
            .p(18)
            .rounded(16)
            .bg(c(SURFACE))
            .gap(14)
            .items_center()
            .children(|ui| {
                ui.row()
                    .w(38)
                    .h(38)
                    .items_center()
                    .justify_center()
                    .rounded(10)
                    .bg(c(GREEN).alpha(0.14))
                    .children(|ui| {
                        ui.icon(IconName::ShieldCheck).size(19.0).text_color(c(GREEN));
                    });
                ui.column().w_fill().gap(4).children(|ui| {
                    let mode = snap.cfg.system_proxy_mode;
                    let foreign = !sp.owned && (sp.enabled || !sp.auto_config_url.trim().is_empty());
                    ui.row().items_center().gap(8).children(|ui| {
                        ui.text("Windows 系统代理").text_size(15.0).font_bold();
                        if sp.owned {
                            pill(ui, &format!("已由 GitGate 接管 · {}", mode.label()), c(GREEN));
                        } else if foreign {
                            pill(ui, "当前为其他代理设置", c(AMBER));
                        } else {
                            pill(ui, "系统代理未开启", c(MUTED));
                        }
                    });
                    let desc = if !sp.supported {
                        "系统代理一键开关仅支持 Windows；当前系统请手动把 HTTPS 代理设为下方本地代理地址。".to_string()
                    } else if sp.owned {
                        match mode {
                            SystemProxyMode::Global => format!(
                                "全局模式：系统代理已指向 {proxy_addr}，遵循系统代理的浏览器、git、curl 等程序都会先到 GitGate（非 GitHub 域名由 GitGate 直连透传）。关闭开关、停止隧道或退出程序时都会恢复原始设置。"
                            ),
                            SystemProxyMode::Pac => format!(
                                "非全局模式：已写入 PAC 自动配置 {}，只有 GitHub 域名走 GitGate（{proxy_addr}），其余网站由系统直连、不经过 GitGate；手动代理保持关闭。关闭开关、停止隧道或退出程序时都会恢复原始设置。",
                                sp.pac_url
                            ),
                        }
                    } else if foreign {
                        format!(
                            "检测到系统当前开启了其他代理（{}）。打开右侧开关将接管为 GitGate，关闭开关或退出程序时恢复为现在这份设置。",
                            current_proxy_desc(sp)
                        )
                    } else {
                        match mode {
                            SystemProxyMode::Global => format!(
                                "打开右侧开关后，Windows 系统代理会指向 {proxy_addr}（全局模式）；关闭开关、停止隧道或退出程序时自动恢复原设置。"
                            ),
                            SystemProxyMode::Pac => format!(
                                "打开右侧开关后，将写入 PAC 自动配置 {}（非全局模式：仅 GitHub 域名走 GitGate，其余网站直连、不经过 GitGate）；关闭开关、停止隧道或退出程序时自动恢复原设置。",
                                sp.pac_url
                            ),
                        }
                    };
                    ui.text(desc).text_size(11.5).muted();
                    ui.row().items_center().gap(8).children(|ui| {
                        ui.text("接管方式").text_size(11.0).muted();
                        let mut sel = mode;
                        let changed = ui
                            .segmented(&mut sel)
                            .small()
                            .aria_label("系统代理模式")
                            .children(|group| {
                                group.item(SystemProxyMode::Global, "全局（全部流量经 GitGate）");
                                group.item(SystemProxyMode::Pac, "非全局（仅 GitHub 域名）");
                            });
                        if changed {
                            self.apply_proxy_mode(ui, sel);
                        }
                        ui.text(if sel == SystemProxyMode::Global {
                            "所有系统流量先到 GitGate 分流"
                        } else {
                            "其余网站系统直连，不经过 GitGate"
                        })
                        .text_size(10.5)
                        .muted();
                    });
                });
                let mut on = sp.owned;
                let label = if on { "已开启" } else { "未开启" };
                if ui.switch(&mut on, label).changed() {
                    if on {
                        match self.state.enable_system_proxy() {
                            Ok(_) => Self::toast(ui, format!("系统代理已指向 GitGate（{proxy_addr}）"), ToastKind::Success),
                            Err(e) => Self::toast(ui, e, ToastKind::Error),
                        }
                    } else {
                        match self.state.disable_system_proxy() {
                            Ok(_) => Self::toast(ui, "已恢复原系统代理设置", ToastKind::Success),
                            Err(e) => Self::toast(ui, e, ToastKind::Error),
                        }
                    }
                }
            });

        // 统计卡
        let total_healthy: usize = groups.iter().map(|g| g.healthy).sum();
        let total_enabled: usize = groups.iter().map(|g| g.enabled).sum();
        let total_entries: usize = groups.iter().map(|g| g.entries.len()).sum();
        let success_rate = if stats.total > 0 {
            format!("{:.1}%", stats.ok as f64 * 100.0 / stats.total as f64)
        } else {
            "—".to_string()
        };
        let elapsed = if running && snap.status.since_ms > 0 {
            util::format_elapsed((util::now_ms() - snap.status.since_ms) / 1000)
        } else {
            "未运行".to_string()
        };
        ui.row().w_fill().gap(12).children(|ui| {
            stat_card(
                ui,
                IconName::Send,
                c(ACCENT),
                "代理请求",
                format!("{} 次", stats.total),
                format!("成功 {} · 失败 {} · 成功率 {} · 活跃 {}", stats.ok, stats.failed, success_rate, stats.active),
            );
            stat_card(
                ui,
                IconName::DownloadLine,
                c(GREEN),
                "下行流量",
                util::format_size(stats.bytes_down),
                format!("上行 {} · 自动换线 {} 次", util::format_size(stats.bytes_up), stats.failovers),
            );
            stat_card(
                ui,
                IconName::ShieldCheck,
                c(VIOLET),
                "健康候选 IP",
                format!("{total_healthy} / {total_enabled}"),
                format!("候选 {} 个 · DoH 查询 {} 次 · 健康探测 {} 次", total_entries, stats.doh_queries, stats.probes),
            );
            stat_card(
                ui,
                IconName::Timer,
                c(AMBER),
                "隧道运行时长",
                elapsed,
                if running {
                    format!("监听 127.0.0.1:{port} · 只监听本机")
                } else {
                    "点击「启动隧道」开始接管 GitHub 流量".to_string()
                },
            );
        });

        // 线路组状态
        let healthy_groups = groups.iter().filter(|g| g.healthy > 0).count();
        ui.column()
            .w_fill()
            .p(16)
            .rounded(16)
            .bg(c(SURFACE))
            .gap(10)
            .children(|ui| {
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    ui.text("线路组状态").text_size(15.5).font_bold();
                    pill(ui, &format!("{healthy_groups} / {} 组有健康候选", groups.len()), c(GREEN));
                    if !snap.status.last_error.is_empty() {
                        pill(ui, &format!("启动失败：{}", snap.status.last_error), c(RED));
                    }
                    ui.spacer();
                    if ui.button("查看线路池").small().ghost().icon(IconName::ArrowRight).clicked() {
                        self.tab = Tab::Pools;
                        self.nav_sel = Tab::Pools;
                    }
                    if ui.button("探测全部").small().outline().icon(IconName::Refresh).clicked() {
                        self.state.probe_now(false);
                        Self::toast(ui, "已开始探测全部候选 IP", ToastKind::Info);
                    }
                });
                ui.row().w_fill().items_center().gap(8).px(4).children(|ui| {
                    col_head(ui, "线路组", 0);
                    ui.spacer();
                    col_head(ui, "最佳 IP", 132);
                    col_head(ui, "延迟", 76);
                    col_head(ui, "健康 / 启用", 88);
                    col_head(ui, "候选", 52);
                    col_head(ui, "操作", 86);
                });
                for g in groups {
                    ui.column().w_fill().h(1).bg(c(LINE)).children(|_| {});
                    ui.row().w_fill().items_center().gap(8).px(4).py(2).children(|ui| {
                        ui.row().w_fill().items_center().gap(8).children(|ui| {
                            dot(ui, if g.healthy > 0 { c(GREEN) } else { c(AMBER) }, 7.0);
                            ui.column().gap(1).children(|ui| {
                                ui.text(g.name.clone()).text_size(12.5).font_semibold().truncate();
                                ui.text(format!("探测目标 {}{}", g.probe_host, group_probe_hint(g)))
                                    .text_size(10.5)
                                    .muted()
                                    .truncate();
                            });
                        });
                        ui.column().w(132).gap(1).children(|ui| {
                            ui.text(g.best_ip.clone().unwrap_or_else(|| "—".into()))
                                .text_size(12.0)
                                .text_color(c(TEXT_SOFT))
                                .tabular_nums(true)
                                .truncate();
                        });
                        ui.row().w(76).children(|ui| {
                            ui.text(util::format_ms(g.best_ms)).text_size(12.0).text_color(c(TEXT_SOFT)).tabular_nums(true);
                        });
                        ui.row().w(88).items_center().children(|ui| {
                            let col = if g.healthy == 0 {
                                c(RED)
                            } else if g.healthy * 2 >= g.enabled.max(1) {
                                c(GREEN)
                            } else {
                                c(AMBER)
                            };
                            pill(ui, &format!("{} / {}", g.healthy, g.enabled), col);
                        });
                        ui.row().w(52).children(|ui| {
                            ui.text(g.entries.len().to_string()).text_size(12.0).muted().tabular_nums(true);
                        });
                        ui.row().w(86).children(|ui| {
                            if ui.button("探测本组").small().ghost().clicked() {
                                self.state.probe_group_id(&g.id);
                                Self::toast(ui, format!("已开始探测：{}", g.name), ToastKind::Info);
                            }
                        });
                    });
                }
                if !snap.engine.probing {
                    hint_box(
                        ui,
                        IconName::Info,
                        "后台每 90 秒（可调）自动重新探测，失败两次的候选会触发即时重探",
                        "探测会按 TCP 握手、TLS 握手、首个 HTTP 响应三段计时，健康且更快的 IP 自动排到最前；运行时连接失败或超时的 IP 会进入冷却，并立即换下一个候选。",
                    );
                }
            });
    }

    // ------------------------------------------------------------------
    // 线路池
    // ------------------------------------------------------------------

    fn render_pools(&mut self, ui: &mut Ui<'_>, snap: &UiSnapshot) {
        let now = util::now_ms();
        let groups = snap.engine.groups.clone();
        let total_entries: usize = groups.iter().map(|g| g.entries.len()).sum();
        let total_healthy: usize = groups.iter().map(|g| g.healthy).sum();

        ui.row().w_fill().items_center().gap(8).children(|ui| {
            pill(ui, &format!("{} 组线路", groups.len()), c(ACCENT));
            pill(ui, &format!("{total_entries} 个候选 IP"), c(VIOLET));
            pill(ui, &format!("{total_healthy} 个健康"), c(GREEN));
            if snap.engine.probing {
                pill(ui, "探测进行中…", c(AMBER));
            }
            ui.spacer();
            if ui.button("立即探测全部").small().outline().icon(IconName::Refresh).clicked() {
                self.state.probe_now(false);
                Self::toast(ui, "已开始探测全部候选 IP", ToastKind::Info);
            }
            if ui.button("刷新 DoH 并探测").small().primary().icon(IconName::Globe).clicked() {
                self.state.probe_now(true);
                Self::toast(ui, "已开始刷新 DoH 并重新探测", ToastKind::Info);
            }
        });

        for g in &groups {
            ui.column()
                .w_fill()
                .p(16)
                .rounded(16)
                .bg(c(SURFACE))
                .gap(9)
                .children(|ui| {
                    ui.row().w_fill().items_center().gap(8).children(|ui| {
                        ui.column().gap(2).children(|ui| {
                            ui.row().items_center().gap(8).children(|ui| {
                                ui.text(g.name.clone()).text_size(15.0).font_bold();
                                let src_col = match g.source.as_str() {
                                    "动态" => c(VIOLET),
                                    "自定义" => c(AMBER),
                                    _ => c(ACCENT),
                                };
                                pill(ui, &g.source, src_col);
                            });
                            ui.text(format!(
                                "探测目标 {}:443{} · 最近探测 {} · 最近 DoH 刷新 {}",
                                g.probe_host,
                                group_probe_hint(g),
                                clock_or_never(g.last_probe_ms),
                                clock_or_never(g.last_doh_ms)
                            ))
                            .text_size(10.5)
                            .muted();
                        });
                        ui.spacer();
                        let col = if g.healthy == 0 {
                            c(RED)
                        } else if g.healthy * 2 >= g.enabled.max(1) {
                            c(GREEN)
                        } else {
                            c(AMBER)
                        };
                        pill(ui, &format!("健康 {} / 启用 {}", g.healthy, g.enabled), col);
                        if ui.button("探测本组").small().outline().icon(IconName::Refresh).clicked() {
                            self.state.probe_group_id(&g.id);
                            Self::toast(ui, format!("已开始探测：{}", g.name), ToastKind::Info);
                        }
                    });
                    if !g.doh_error.is_empty() {
                        ui.row().w_fill().items_center().gap(6).children(|ui| {
                            ui.icon(IconName::Warning).size(13.0).text_color(c(AMBER));
                            ui.text(format!("DoH 解析失败：{}", g.doh_error))
                                .text_size(11.0)
                                .text_color(c(AMBER))
                                .truncate();
                        });
                    }
                    if g.entries.is_empty() {
                        hint_box(
                            ui,
                            IconName::Globe,
                            "这组还没有候选 IP",
                            "该域名在第一次被访问时会触发 DoH 解析并加入候选；也可以点「刷新 DoH 并探测」，或在「设置」里为它添加自定义 IP 映射。",
                        );
                        return;
                    }
                    ui.row().w_fill().items_center().gap(8).px(4).children(|ui| {
                        col_head(ui, "候选 IP", 140);
                        col_head(ui, "来源", 52);
                        col_head(ui, "TCP / TLS / 总耗时", 196);
                        col_head(ui, "状态", 106);
                        col_head(ui, "运行 成/败", 84);
                        ui.spacer();
                        col_head(ui, "备注", 0);
                        col_head(ui, "操作", 72);
                    });
                    for e in &g.entries {
                        let ip_text = e.ip.to_string();
                        let status = e.status_label(now);
                        let status_col = match status {
                            "健康" => c(GREEN),
                            "冷却中" => c(AMBER),
                            "已禁用" => c(MUTED),
                            "未探测" => c(MUTED),
                            _ => c(RED),
                        };
                        let latency = format!(
                            "{} / {} / {}",
                            util::format_ms(e.tcp_ms),
                            util::format_ms(e.tls_ms),
                            util::format_ms(e.probe_ms)
                        );
                        let mut remark = String::new();
                        if !e.last_error.is_empty() {
                            remark = e.last_error.clone();
                        } else if let Some(st) = e.http_status {
                            remark = format!("HTTP {st}");
                        }
                        let ewma = if e.ewma_connect_ms > 0.0 {
                            format!(" · 实测 {:.0} ms", e.ewma_connect_ms)
                        } else {
                            String::new()
                        };
                        ui.column().w_fill().h(1).bg(c(LINE).alpha(0.7)).children(|_| {});
                        ui.row().w_fill().items_center().gap(8).px(4).children(|ui| {
                            ui.row().w(140).children(|ui| {
                                ui.text(ip_text.clone())
                                    .text_size(12.5)
                                    .font_semibold()
                                    .text_color(if e.enabled { c(TEXT) } else { c(MUTED) })
                                    .tabular_nums(true)
                                    .truncate();
                            });
                            ui.row().w(52).children(|ui| {
                                ui.text(e.source.clone()).text_size(11.5).muted();
                            });
                            ui.row().w(196).children(|ui| {
                                ui.text(latency)
                                    .text_size(11.5)
                                    .text_color(c(TEXT_SOFT))
                                    .tabular_nums(true)
                                    .truncate();
                            });
                            ui.row().w(106).items_center().children(|ui| {
                                pill(ui, status, status_col);
                            });
                            ui.row().w(84).children(|ui| {
                                ui.text(format!("{} / {}", e.success_count, e.fail_count))
                                    .text_size(11.5)
                                    .muted()
                                    .tabular_nums(true);
                            });
                            ui.row().w_fill().children(|ui| {
                                ui.text(format!("{remark}{ewma}")).text_size(10.5).muted().truncate();
                            });
                            ui.row().w(72).children(|ui| {
                                if e.enabled {
                                    if ui.button("禁用").small().ghost().clicked() {
                                        self.state.set_ip_enabled(&g.id, &ip_text, false);
                                        Self::toast(ui, format!("已禁用候选 {ip_text}（{g_id}）", g_id = g.id), ToastKind::Info);
                                    }
                                } else if ui.button("启用").small().outline().clicked() {
                                    self.state.set_ip_enabled(&g.id, &ip_text, true);
                                    Self::toast(ui, format!("已启用候选 {ip_text}（{g_id}）", g_id = g.id), ToastKind::Info);
                                }
                            });
                        });
                    }
                });
        }
    }

    // ------------------------------------------------------------------
    // 请求日志
    // ------------------------------------------------------------------

    fn render_logs(&mut self, ui: &mut Ui<'_>, snap: &UiSnapshot) {
        let logs_dir = util::display_path(&self.state.data_dir.join("logs"));
        ui.row().w_fill().items_center().gap(10).children(|ui| {
            ui.text_input(&mut self.log_filter)
                .placeholder("按域名 / IP / 线路组 / 状态码 / 说明过滤…")
                .w(320.0);
            let mut fail_only = self.log_fail_only;
            if ui.checkbox(&mut fail_only, "只看失败").changed() {
                self.log_fail_only = fail_only;
            }
            ui.spacer();
            pill(
                ui,
                &format!("最近 {} 条", snap.engine.log_count),
                c(ACCENT),
            );
            if ui.button("清空列表").small().outline().icon(IconName::Trash).clicked() {
                self.state.engine.clear_logs();
                self.logs_sig = (u64::MAX, 0);
                Self::toast(ui, "已清空内存中的请求列表（logs/requests.log 文件保留）", ToastKind::Info);
            }
            if ui.button("打开日志目录").small().ghost().icon(IconName::FolderOpen).clicked() {
                util::open_folder(&logs_dir);
            }
        });

        let filter = self.log_filter.trim().to_lowercase();
        let fail_only = self.log_fail_only;
        let logs = self.logs_cache.clone();
        let shown: Vec<&RequestLog> = logs
            .iter()
            .rev()
            .filter(|l| {
                if fail_only && l.ok {
                    return false;
                }
                if filter.is_empty() {
                    return true;
                }
                let hay = format!(
                    "{} {} {} {} {} {} {}",
                    l.kind, l.host, l.ip, l.group, l.status, l.detail, l.port
                )
                .to_lowercase();
                hay.contains(&filter)
            })
            .collect();

        ui.column()
            .w_fill()
            .p(16)
            .rounded(16)
            .bg(c(SURFACE))
            .gap(8)
            .children(|ui| {
                ui.row().w_fill().items_center().gap(8).px(4).children(|ui| {
                    col_head(ui, "时间", 68);
                    col_head(ui, "类型", 66);
                    ui.spacer();
                    col_head(ui, "主机 · 线路 · 说明", 0);
                    col_head(ui, "耗时", 104);
                    col_head(ui, "流量 ↑ / ↓", 124);
                    col_head(ui, "状态", 132);
                });
                ui.column().w_fill().h(1).bg(c(LINE)).children(|_| {});
                if logs.is_empty() {
                    hint_box(
                        ui,
                        IconName::History,
                        "还没有代理请求",
                        "启动隧道并把程序（浏览器 / git / curl 或系统代理）指向本地代理后，每一次 GitHub 连接都会实时出现在这里：走了哪条线路、哪个 IP、是否换线、耗时与流量。",
                    );
                } else if shown.is_empty() {
                    hint_box(
                        ui,
                        IconName::Search,
                        "没有符合当前过滤条件的请求",
                        "试试清空过滤关键字，或取消勾选「只看失败」。",
                    );
                } else {
                    for l in shown {
                        let (st_text, st_col) = if !l.ok {
                            ("失败", c(RED))
                        } else if !l.closed {
                            ("进行中", c(ACCENT))
                        } else {
                            ("成功", c(GREEN))
                        };
                        ui.row().w_fill().items_center().gap(8).px(4).py(3).children(|ui| {
                            ui.row().w(68).children(|ui| {
                                ui.text(util::format_clock_time(l.ts_ms)).text_size(11.5).muted().tabular_nums(true);
                            });
                            ui.row().w(66).children(|ui| {
                                let col = if l.kind == "CONNECT" { c(ACCENT) } else { c(CYAN) };
                                pill(ui, &l.kind, col);
                            });
                            ui.column().w_fill().gap(2).children(|ui| {
                                ui.row().w_fill().items_center().gap(6).children(|ui| {
                                    ui.text(format!("{}:{}", l.host, l.port))
                                        .text_size(12.5)
                                        .font_semibold()
                                        .truncate();
                                    pill(ui, &l.group, c(VIOLET));
                                    if l.failover > 0 {
                                        pill(ui, &format!("换线 ×{}", l.failover), c(AMBER));
                                    }
                                });
                                let sub = if l.detail.is_empty() {
                                    format!("IP {}", l.ip)
                                } else {
                                    format!("IP {} · {}", l.ip, l.detail)
                                };
                                ui.text(sub).text_size(10.5).muted().truncate();
                            });
                            ui.column().w(104).gap(2).children(|ui| {
                                ui.text(format!("建立 {}", util::format_ms(Some(l.setup_ms))))
                                    .text_size(11.5)
                                    .text_color(c(TEXT_SOFT))
                                    .tabular_nums(true);
                                ui.text(if l.closed {
                                    format!("总计 {}", util::format_ms(Some(l.total_ms)))
                                } else {
                                    "总计 …".to_string()
                                })
                                .text_size(10.5)
                                .muted()
                                .tabular_nums(true);
                            });
                            ui.row().w(124).children(|ui| {
                                ui.text(format!(
                                    "{} / {}",
                                    util::format_size(l.up_bytes),
                                    util::format_size(l.down_bytes)
                                ))
                                .text_size(11.5)
                                .text_color(c(TEXT_SOFT))
                                .tabular_nums(true)
                                .truncate();
                            });
                            ui.row().w(132).items_center().gap(6).children(|ui| {
                                pill(ui, st_text, st_col);
                                ui.text(l.status.to_string()).text_size(11.5).muted().tabular_nums(true);
                            });
                        });
                        ui.column().w_fill().h(1).bg(c(LINE).alpha(0.6)).children(|_| {});
                    }
                }
            });
    }

    // ------------------------------------------------------------------
    // 设置
    // ------------------------------------------------------------------

    fn render_settings(&mut self, ui: &mut Ui<'_>, snap: &UiSnapshot) {
        let default_url = crate::config::DEFAULT_DOH.to_string();
        let custom_hosts = snap.cfg.custom_hosts.clone();

        // 隧道与端口
        ui.column()
            .w_fill()
            .p(18)
            .rounded(16)
            .bg(c(SURFACE))
            .gap(12)
            .children(|ui| {
                ui.row().items_center().gap(8).children(|ui| {
                    ui.text("隧道与端口").text_size(16.0).font_bold();
                    pill(ui, &format!("当前端口 {} · 仅监听 127.0.0.1", snap.status.port), c(ACCENT));
                    if snap.status.running {
                        pill(ui, "隧道运行中", c(GREEN));
                    } else {
                        pill(ui, "隧道未启动", c(MUTED));
                    }
                });
                field_row(ui, "监听端口", "本地 HTTP 代理端口，只绑定 127.0.0.1，不对局域网开放。保存后若隧道正在运行会自动重启。", &mut self.in_port, "17890", "", 120.0);
                ui.column().w_fill().h(1).bg(c(LINE)).children(|_| {});
                ui.row().w_fill().items_center().gap(14).children(|ui| {
                    ui.column().w(250).gap(2).children(|ui| {
                        ui.text("随程序启动隧道").text_size(13.5).font_semibold();
                        ui.text("打开软件时自动开始监听并探测候选 IP；关闭后需手动点击「启动隧道」。").text_size(11.5).muted();
                    });
                    let mut on = self.in_auto_start;
                    let label = if on { "已开启 · 启动即运行" } else { "已关闭 · 手动启动" };
                    if ui.switch(&mut on, label).changed() {
                        self.in_auto_start = on;
                    }
                });
                ui.row().w_fill().items_center().gap(14).children(|ui| {
                    ui.column().w(250).gap(2).children(|ui| {
                        ui.text("非 GitHub 域名直连").text_size(13.5).font_semibold();
                        ui.text("开启后非 GitHub 域名按系统 DNS 原样透传；关闭后只代理 GitHub，其余域名一律拒绝。").text_size(11.5).muted();
                    });
                    let mut on = self.in_direct;
                    let label = if on { "已开启 · 直连透传" } else { "已关闭 · 仅代理 GitHub" };
                    if ui.switch(&mut on, label).changed() {
                        self.in_direct = on;
                    }
                });
                ui.column().w_fill().h(1).bg(c(LINE)).children(|_| {});
                ui.row().w_fill().items_center().gap(14).children(|ui| {
                    ui.column().w(250).gap(2).children(|ui| {
                        ui.text("系统代理接管方式").text_size(13.5).font_semibold();
                        ui.text("全局：系统代理指向 GitGate，所有流量先经 GitGate 分流；非全局：只写 PAC 自动配置，仅 GitHub 域名走 GitGate，其余网站系统直连。切换后立即生效并写入 config.json，系统代理已开启时自动重写。")
                            .text_size(11.5)
                            .muted();
                    });
                    let mut mode = self.state.engine.cfg().system_proxy_mode;
                    let changed = ui
                        .segmented(&mut mode)
                        .small()
                        .aria_label("系统代理模式")
                        .children(|group| {
                            group.item(SystemProxyMode::Global, "全局模式");
                            group.item(SystemProxyMode::Pac, "非全局（仅 GitHub）");
                        });
                    if changed {
                        self.apply_proxy_mode(ui, mode);
                    }
                    if ui.button("复制 PAC 地址").small().ghost().icon(IconName::Copy).clicked() {
                        ui.copy_text(format!("http://127.0.0.1:{}/pac", snap.status.port));
                        ui.toast("已复制 PAC 地址").success();
                    }
                });
            });

        // 自动探测参数
        ui.column()
            .w_fill()
            .p(18)
            .rounded(16)
            .bg(c(SURFACE))
            .gap(12)
            .children(|ui| {
                ui.row().items_center().gap(8).children(|ui| {
                    ui.text("连接与探测参数").text_size(16.0).font_bold();
                    pill(ui, "数值越界时会被自动钳制到安全范围", c(MUTED));
                });
                field_row(ui, "连接超时", "单个候选 IP 的 TCP 连接超时；超时立即换下一个候选。范围 300 – 30000。", &mut self.in_connect_timeout, "2000", "毫秒", 120.0);
                field_row(ui, "健康探测超时", "对单个 IP 做 TCP + TLS + HTTP 探测的最长等待。范围 1000 – 30000。", &mut self.in_probe_timeout, "8000", "毫秒", 120.0);
                field_row(ui, "后台探测间隔", "隧道运行期间每隔这么久重新探测全部候选并按需刷新 DoH。范围 15 – 3600。", &mut self.in_probe_interval, "90", "秒", 120.0);
                field_row(ui, "DoH 刷新间隔", "每个线路组重新向 DoH 查询真实 IP 的周期。范围 30 – 3600。", &mut self.in_doh_refresh, "300", "秒", 120.0);
                field_row(ui, "空闲连接超时", "双向都没有流量超过该时长则断开隧道连接。范围 10 – 7200。", &mut self.in_idle, "600", "秒", 120.0);
                field_row(ui, "最大并发连接", "超出后新连接直接丢弃，避免异常程序耗尽本机端口。范围 8 – 4096。", &mut self.in_max_conn, "512", "条", 120.0);
                field_row(ui, "DoH 解析地址", "返回 JSON 的 DoH 端点；留空恢复默认。", &mut self.in_doh_url, &default_url, "", 360.0);
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    if ui.button("保存并应用").primary().icon(IconName::Check).clicked() {
                        let base = self.state.engine.cfg();
                        match build_config_from_inputs(self, &base) {
                            Ok(cfg) => {
                                let old_port = base.port;
                                let custom_hosts_kept = base.custom_hosts.len();
                                let _ = custom_hosts_kept;
                                match self.state.apply_config(cfg) {
                                    Ok(saved) => {
                                        self.fill_from_cfg(&saved);
                                        let msg = if saved.port != old_port {
                                            format!("设置已保存：端口改为 {}，隧道已重启并生效", saved.port)
                                        } else {
                                            "设置已保存并立即生效".to_string()
                                        };
                                        Self::toast(ui, msg, ToastKind::Success);
                                    }
                                    Err(e) => Self::toast(ui, format!("应用失败：{e}"), ToastKind::Error),
                                }
                            }
                            Err(e) => Self::toast(ui, e, ToastKind::Error),
                        }
                    }
                    if ui.button("填入默认值").outline().icon(IconName::RotateCcw).clicked() {
                        let mut d = Config::default();
                        // 保留端口、自定义映射与禁用列表，只重置参数类字段
                        let cur = self.state.engine.cfg();
                        d.port = cur.port;
                        d.auto_start = cur.auto_start;
                        d.custom_hosts = cur.custom_hosts.clone();
                        d.disabled_ips = cur.disabled_ips.clone();
                        d.extra_seeds = cur.extra_seeds.clone();
                        d.port = cur.port;
                        self.fill_from_cfg(&d);
                        Self::toast(ui, "已填入默认参数，点击「保存并应用」后生效", ToastKind::Info);
                    }
                    if ui.button("重新读取当前配置").ghost().icon(IconName::Refresh).clicked() {
                        let cur = self.state.engine.cfg();
                        self.fill_from_cfg(&cur);
                        Self::toast(ui, "已恢复为当前生效的配置", ToastKind::Info);
                    }
                    ui.text("修改后点击「保存并应用」写入 data/config.json 并热生效。").text_size(11.5).muted();
                });
            });

        // 自定义域名映射
        ui.column()
            .w_fill()
            .p(18)
            .rounded(16)
            .bg(c(SURFACE))
            .gap(10)
            .children(|ui| {
                ui.row().items_center().gap(8).children(|ui| {
                    ui.text("自定义域名映射").text_size(16.0).font_bold();
                    pill(ui, "优先级最高：命中后不再使用内置规则与 DoH", c(AMBER));
                });
                ui.text("为任意域名强制指定候选 IP（例如给 raw.githubusercontent.com 指定一个你实测较快的 IP）。支持 IPv4 / IPv6，多个 IP 用逗号或空格分隔；同一域名重复添加会合并 IP。")
                    .text_size(11.5)
                    .muted();
                ui.row().w_fill().items_center().gap(10).children(|ui| {
                    ui.text_input(&mut self.new_domain)
                        .placeholder("域名，例如 raw.githubusercontent.com")
                        .w(280.0);
                    ui.text_input(&mut self.new_ips)
                        .placeholder("IP 列表，例如 185.199.108.133, 185.199.111.133")
                        .w(340.0);
                    if ui.button("添加映射").small().primary().icon(IconName::Plus).clicked() {
                        let domain = self.new_domain.trim().to_string();
                        if domain.is_empty() {
                            Self::toast(ui, "请先填写域名", ToastKind::Error);
                        } else {
                            let ips: Vec<String> = self
                                .new_ips
                                .split(|ch: char| ch == ',' || ch == '，' || ch == ';' || ch == '；' || ch.is_whitespace())
                                .map(|s| s.trim().to_string())
                                .filter(|s| !s.is_empty())
                                .collect();
                            match self.state.add_custom_host(&domain, ips) {
                                Ok(saved) => {
                                    self.fill_from_cfg(&saved);
                                    self.new_domain.clear();
                                    self.new_ips.clear();
                                    Self::toast(ui, "自定义映射已保存并生效", ToastKind::Success);
                                }
                                Err(e) => Self::toast(ui, e, ToastKind::Error),
                            }
                        }
                    }
                });
                if custom_hosts.is_empty() {
                    hint_box(
                        ui,
                        IconName::Pin,
                        "还没有自定义映射",
                        "一般不需要手动映射：GitGate 会通过 DoH 查到真实 IP，并用内置种子与健康探测自动择优。只有在你想固定某个域名走特定 IP 时才需要添加。",
                    );
                } else {
                    for ch in &custom_hosts {
                        let domain = ch.domain.clone();
                        ui.row().w_fill().items_center().gap(8).p(10).rounded(10).bg(c(SURFACE_2)).children(|ui| {
                            pill(ui, "自定义", c(AMBER));
                            ui.column().gap(1).children(|ui| {
                                ui.text(domain.clone()).text_size(12.5).font_semibold();
                                ui.text(format!("组 ID custom:{domain}（在线路池中可逐 IP 启用 / 禁用）")).text_size(10.5).muted();
                            });
                            ui.column().w_fill().children(|ui| {
                                ui.text(ch.ips.join("  ·  ")).text_size(12.0).text_color(c(TEXT_SOFT)).truncate();
                            });
                            if ui.button("删除").small().ghost().icon(IconName::Trash).clicked() {
                                match self.state.remove_custom_host(&domain) {
                                    Ok(saved) => {
                                        self.fill_from_cfg(&saved);
                                        Self::toast(ui, format!("已删除 {domain} 的自定义映射"), ToastKind::Info);
                                    }
                                    Err(e) => Self::toast(ui, e, ToastKind::Error),
                                }
                            }
                        });
                    }
                }
            });

        // 数据目录
        let data_dir = util::display_path(&self.state.data_dir);
        let cfg_path = util::display_path(&self.state.cfg_path);
        let logs_dir = util::display_path(&self.state.data_dir.join("logs"));
        ui.column()
            .w_fill()
            .p(18)
            .rounded(16)
            .bg(c(SURFACE))
            .gap(8)
            .children(|ui| {
                ui.row().items_center().gap(8).children(|ui| {
                    ui.text("数据目录").text_size(16.0).font_bold();
                    pill(ui, "不向 C 盘临时目录写文件：配置、日志、备份都在数据目录内", c(GREEN));
                });
                path_row(ui, "数据目录", &data_dir, true, "打开数据目录");
                path_row(ui, "配置文件", &cfg_path, false, "");
                path_row(ui, "请求日志", &format!("{logs_dir}\\requests.log"), true, "打开日志目录");
                path_row(ui, "应用日志", &format!("{logs_dir}\\app.log"), false, "");
                ui.text("发布版默认使用 exe 同级的 data\\ 目录；可用环境变量 GITGATE_DATA_DIR 覆盖。")
                    .text_size(11.0)
                    .muted();
            });

        // 安全边界
        ui.column()
            .w_fill()
            .p(18)
            .rounded(16)
            .bg(c(SURFACE))
            .gap(9)
            .children(|ui| {
                ui.text("系统代理与安全边界").text_size(16.0).font_bold();
                for line in [
                    "只监听 127.0.0.1：代理端口不对局域网或公网开放，别的设备无法借它上网。",
                    "不做 TLS 中间人：代理只转发加密字节流，不安装任何根证书；GitHub 域名直连候选 IP，握手时仍用原域名做 SNI，由你的程序端到端校验证书。",
                    "不修改 hosts：所有 GitHub 域名按「域名规则 → 候选 IP」在代理内部完成分流，卸载 / 退出后系统无残留。",
                    "系统代理一键开关：开启前备份原有注册表设置（ProxyEnable / ProxyServer / ProxyOverride / AutoConfigURL），关闭开关、停止隧道或退出程序时原样恢复；若程序异常退出，下次启动会自动检测并恢复。",
                    "全局 / 非全局模式：全局模式把 ProxyServer 指向 127.0.0.1:端口；非全局模式只写 AutoConfigURL=http://127.0.0.1:端口/pac 并关闭手动代理，其余网站由系统直连、不经过 GitGate。PAC 脚本由本机 /pac 端点动态生成，不联网、不解析 DNS。",
                ] {
                    ui.row().w_fill().gap(8).children(|ui| {
                        dot(ui, c(ACCENT), 5.0);
                        ui.text(line).text_size(12.0).text_color(c(TEXT_SOFT));
                    });
                }
            });
    }

    // ------------------------------------------------------------------
    // 用法帮助
    // ------------------------------------------------------------------

    fn render_help(&mut self, ui: &mut Ui<'_>, snap: &UiSnapshot) {
        let port = snap.status.port;
        let proxy = format!("http://127.0.0.1:{port}");
        ui.column()
            .w_fill()
            .p(18)
            .rounded(16)
            .bg(c(SURFACE))
            .gap(10)
            .children(|ui| {
                ui.row().items_center().gap(8).children(|ui| {
                    ui.text("在终端里使用").text_size(16.0).font_bold();
                    pill(ui, &format!("本地代理 {proxy}"), c(ACCENT));
                    pill(ui, "系统代理开启后 git / 浏览器 / curl 自动生效", c(GREEN));
                });
                let rows: [(&str, String); 6] = [
                    (
                        "git · 仅 GitHub 走隧道（推荐，不影响其他仓库）",
                        format!("git config --global http.https://github.com.proxy {proxy}"),
                    ),
                    (
                        "git · 撤销上面的设置",
                        "git config --global --unset http.https://github.com.proxy".to_string(),
                    ),
                    (
                        "git · 所有仓库都走隧道",
                        format!("git config --global http.proxy {proxy}"),
                    ),
                    (
                        "PowerShell · 当前窗口的 HTTPS 流量走隧道",
                        format!("$env:HTTPS_PROXY = \"{proxy}\""),
                    ),
                    (
                        "curl · 验证 GitHub 是否可达",
                        format!("curl -x {proxy} https://github.com"),
                    ),
                    (
                        "git · 只让一次 clone 走隧道",
                        format!("git -c http.proxy={proxy} clone https://github.com/用户名/仓库.git"),
                    ),
                ];
                for (desc, cmd) in rows {
                    ui.row().w_fill().items_center().gap(10).p(10).rounded(10).bg(c(SURFACE_2)).children(|ui| {
                        ui.column().w_fill().gap(3).children(|ui| {
                            ui.text(desc).text_size(11.0).muted();
                            ui.text(cmd.clone()).text_size(12.5).text_color(c(CYAN)).truncate();
                        });
                        if ui.button("复制").small().outline().icon(IconName::Copy).clicked() {
                            ui.copy_text(cmd.clone());
                            ui.toast("已复制命令").success();
                        }
                    });
                }
                ui.text("注意：git 只支持 http proxy 配置，所以 GitHub 的 HTTPS 仓库地址会通过 CONNECT 隧道走本地代理；SSH 方式的 git@github.com 不走 HTTP 代理。")
                    .text_size(11.0)
                    .muted();
            });

        ui.column()
            .w_fill()
            .p(18)
            .rounded(16)
            .bg(c(SURFACE))
            .gap(10)
            .children(|ui| {
                ui.text("工作原理").text_size(16.0).font_bold();
                for (title, desc) in [
                    ("HTTP 代理 + CONNECT 隧道", "GitGate 在 127.0.0.1 上开一个标准 HTTP 代理：HTTPS 请求走 CONNECT，明文 http:// 请求会改写为 origin-form 后转发。"),
                    ("域名分类", "github.com、api.github.com、codeload.github.com、raw.githubusercontent.com、ghcr.io、*.github.io 等各自成组；其他 *.github.com / *.githubusercontent.com 按动态组走 DoH 解析；非 GitHub 域名默认直连透传。"),
                    ("候选 IP 从哪来", "每个组内置一批实测可用的种子 IP；同时通过 DoH（默认 doh.pub）查真实 A 记录补充；还可以在设置里加自定义映射，在线路池里手动启用 / 禁用单个 IP。"),
                    ("健康探测与评分", "后台对每个启用的候选做 TCP + TLS（带原域名 SNI）+ HTTP HEAD 探测，按总延迟、健康状态、连续失败次数、运行时成功记录综合评分排序；健康且更快的排最前。"),
                    ("失败自动换线", "建立连接时按评分依次尝试，某个 IP 连接失败或超时立刻换下一个并记一次「换线」；失败 IP 进入冷却（45 秒起，连续失败最长 10 分钟），连续失败两次会触发后台重新探测。"),
                    ("TLS 端到端", "代理只做 TCP 转发，不解密也不重签证书；TLS 握手由客户端和 GitHub 服务器直接完成，所以浏览器地址栏仍是合法证书，git 也不需要关闭 SSL 校验。"),
                    ("系统代理", "支持两种接管方式：全局模式把系统代理（ProxyServer）指向 127.0.0.1:端口，所有遵循系统代理的流量先到 GitGate；非全局模式只写 PAC 自动配置 http://127.0.0.1:端口/pac，仅 GitHub 域名走 GitGate、其余网站直连。退出或停止隧道时自动恢复原设置，异常退出下次启动自动恢复。"),
                ] {
                    ui.row().w_fill().gap(8).children(|ui| {
                        dot(ui, c(GREEN), 5.0);
                        ui.column().w_fill().gap(2).children(|ui| {
                            ui.text(title).text_size(12.5).font_semibold().text_color(c(TEXT_SOFT));
                            ui.text(desc).text_size(11.5).muted();
                        });
                    });
                }
            });

        ui.column()
            .w_fill()
            .p(18)
            .rounded(16)
            .bg(c(SURFACE))
            .gap(10)
            .children(|ui| {
                ui.text("常见问题").text_size(16.0).font_bold();
                for (q, a) in [
                    ("为什么 raw.githubusercontent.com / release 下载有时还是很慢？", "这些域名在部分地区由境外 CDN 提供，线路本身限速或丢包严重。GitGate 能做的是选出实测最快、可用的候选 IP 并在失败时换线；带宽上限取决于运营商到该 IP 的国际线路，软件无法突破。"),
                    ("开启系统代理后浏览器还是不生效？", "Firefox 默认使用自己的代理设置，请在「设置 → 网络设置」里选「使用系统代理设置」或手动填 127.0.0.1 与端口；部分命令行程序需要设置 HTTPS_PROXY 环境变量；某些带内置网络栈的应用（如部分 Electron 应用、游戏启动器）不读取系统代理。"),
                    ("git clone 报证书错误或弹登录框？", "GitGate 不做 TLS 解密，证书由 GitHub 原站签发，正常不会报证书错误；若曾为旧代理安装过自签证书或设置过 http.sslVerify=false，请恢复 git 的 SSL 校验设置。"),
                    ("端口被占用怎么办？", "在「设置」里换一个端口并保存，隧道会自动重启；也可以带启动参数 --port 17890 启动。"),
                    ("非全局模式对哪些程序生效？", "遵循 Windows 自动配置脚本（PAC）的程序生效：Edge / Chrome 等浏览器与系统 WebView、.NET Framework 程序等；Firefox 需在「网络设置」里选「使用系统代理设置」。git（libcurl）、curl 与多数命令行工具不读取 PAC，请继续用 git config 的 http.proxy 或环境变量 HTTPS_PROXY 指定 127.0.0.1:端口；在非全局模式下给 git 单独配置 GitHub 专属代理，二者互不影响。"),
                    ("为什么非全局模式下有些非 GitHub 网站仍然访问正常？", "非全局模式只把 GitHub 相关域名指向 GitGate，其余网站由 Windows 直接连接、根本不经过 GitGate，所以不受隧道状态与 GitHub 线路波动影响，也不会经过 GitGate 的请求日志。"),
                    ("如何确认当前走的是哪个 IP？", "在「请求日志」里每条请求都会显示线路组、实际连接的 IP、是否发生换线、建立耗时与上下行流量；也可以在「线路池」里看每个 IP 的探测延迟和健康状态。"),
                ] {
                    ui.column().w_fill().gap(3).children(|ui| {
                        ui.text(q).text_size(12.5).font_semibold().text_color(c(TEXT_SOFT));
                        ui.text(a).text_size(11.5).muted();
                    });
                }
            });
    }
}

impl App for GitApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let waker = ui.waker();
        if let Ok(mut slot) = self.waker_slot.lock() {
            *slot = Some(waker);
        }
        if !self.did_initial_size {
            self.did_initial_size = true;
            // 高 DPI（如 150%）下，窗口首次创建时可能按物理像素落成 1280×840，而 CPUI 按 1.5 倍缩放绘制，
            // 逻辑宽度只剩 ~853，整个界面会被裁切。首帧主动按逻辑像素请求一次 1280×840（不超过工作区），
            // 之后完全交给用户自由拖动窗口，不再干预。
            let scale = ui.scale_factor().max(1.0);
            let (mut target_w, mut target_h) = (1280.0f32, 840.0f32);
            if let Some(m) = ui.window_monitor() {
                let wa = m.work_area;
                // 工作区可能按物理像素给出，统一除以缩放系数换算到逻辑像素后再留边距
                let logical_w = wa.w / scale;
                let logical_h = wa.h / scale;
                target_w = target_w.min((logical_w - 40.0).max(1080.0));
                target_h = target_h.min((logical_h - 40.0).max(700.0));
            }
            ui.set_window_size(target_w, target_h);
        }
        let snap = self.state.snapshot();
        let sig = (snap.engine.log_seq, snap.engine.log_count);
        if sig != self.logs_sig {
            self.logs_cache = self.state.engine.logs();
            self.logs_sig = sig;
        }
        self.snap = Some(snap);

        self.render(ui);
        ui.request_repaint_after(Duration::from_millis(250));
    }
}

// ---------------------------------------------------------------------------
// 页面级辅助
// ---------------------------------------------------------------------------

fn page_meta(tab: Tab) -> (&'static str, &'static str) {
    match tab {
        Tab::Overview => ("概览", "隧道状态、系统代理开关、线路组健康度与实时统计，一眼掌握。"),
        Tab::Pools => ("线路池", "每条线路组的候选 IP、探测延迟、健康状态与启用开关；可单独探测某一组。"),
        Tab::Logs => ("请求日志", "每一次经过本地代理的 GitHub 连接：走了哪条线路、哪个 IP、是否换线、耗时与流量。"),
        Tab::Settings => ("设置", "端口、探测参数、自定义域名映射与数据目录；保存后写入 config.json 并热生效。"),
        Tab::Help => ("用法帮助", "git / PowerShell / curl 的代理命令，以及 GitGate 的工作原理与常见问题。"),
    }
}

fn group_probe_hint(g: &crate::engine::GroupSnapshot) -> &'static str {
    if g.source == "自定义" {
        " · 手动映射"
    } else if g.source == "动态" {
        " · 首次访问时 DoH 解析"
    } else {
        ""
    }
}

fn clock_or_never(ms: i64) -> String {
    if ms <= 0 {
        "从未".to_string()
    } else {
        util::format_clock_time(ms)
    }
}

fn current_proxy_desc(sp: &crate::state::SystemProxySnapshot) -> String {
    if !sp.server.trim().is_empty() {
        format!("代理服务器 {}", sp.server)
    } else if !sp.auto_config_url.trim().is_empty() {
        format!("自动配置脚本 {}", sp.auto_config_url)
    } else {
        "未记录具体服务器".to_string()
    }
}

fn dot(ui: &mut Ui<'_>, color: Color, size: f32) {
    ui.canvas(size, size).paint(move |p| {
        p.rounded(Rect::new(0.0, 0.0, size, size), size * 0.5, color);
    });
}

fn pill(ui: &mut Ui<'_>, text: &str, color: Color) {
    ui.row()
        .px(8)
        .h(21)
        .items_center()
        .rounded(10)
        .bg(color.alpha(0.16))
        .children(|ui| {
            ui.text(text).text_size(10.5).font_medium().text_color(color);
        });
}

fn col_head(ui: &mut Ui<'_>, text: &str, width: i32) {
    if width > 0 {
        ui.row().w(width).children(|ui| {
            ui.text(text).text_size(10.5).font_semibold().muted();
        });
    } else {
        ui.row().children(|ui| {
            ui.text(text).text_size(10.5).font_semibold().muted();
        });
    }
}

fn stat_card(ui: &mut Ui<'_>, icon: IconName, color: Color, label: &str, value: String, sub: String) {
    ui.column()
        .w_fill()
        .p(15)
        .rounded(14)
        .bg(c(SURFACE))
        .gap(7)
        .children(|ui| {
            ui.row().w_fill().items_center().gap(8).children(|ui| {
                ui.row()
                    .w(28)
                    .h(28)
                    .items_center()
                    .justify_center()
                    .rounded(8)
                    .bg(color.alpha(0.14))
                    .children(|ui| {
                        ui.icon(icon).size(15.0).text_color(color);
                    });
                ui.text(label).text_size(12.0).muted();
            });
            ui.text(value).text_size(22.0).font_bold().tabular_nums(true);
            ui.text(sub).text_size(11.0).muted().truncate();
        });
}

fn hint_box(ui: &mut Ui<'_>, icon: IconName, title: &str, desc: &str) {
    ui.row()
        .w_fill()
        .p(14)
        .rounded(12)
        .bg(c(0x0E192B))
        .gap(10)
        .items_center()
        .children(|ui| {
            ui.icon(icon).size(20.0).text_color(c(MUTED));
            ui.column().w_fill().gap(2).children(|ui| {
                ui.text(title).text_size(12.5).font_semibold().text_color(c(TEXT_SOFT));
                ui.text(desc).text_size(11.0).muted();
            });
        });
}

fn field_row(ui: &mut Ui<'_>, title: &str, desc: &str, value: &mut String, placeholder: &str, unit: &str, width: f32) {
    ui.row().w_fill().items_center().gap(14).children(|ui| {
        ui.column().w(250).gap(2).children(|ui| {
            ui.text(title).text_size(13.5).font_semibold();
            ui.text(desc).text_size(11.5).muted();
        });
        ui.text_input(value).placeholder(placeholder).w(width);
        if !unit.is_empty() {
            ui.text(unit).text_size(11.5).muted();
        }
    });
}

fn path_row(ui: &mut Ui<'_>, label: &str, path: &str, openable: bool, open_label: &str) {
    ui.row().w_fill().items_center().gap(8).children(|ui| {
        ui.text(label).text_size(11.5).muted().w(74.0);
        ui.column().w_fill().children(|ui| {
            ui.text(path.to_string())
                .text_size(12.0)
                .text_color(c(TEXT_SOFT))
                .truncate();
        });
        if ui.button("复制").small().outline().icon(IconName::Copy).clicked() {
            ui.copy_text(path.to_string());
            ui.toast("已复制路径").success();
        }
        if openable && ui.button(open_label).small().outline().icon(IconName::FolderOpen).clicked() {
            util::open_folder(path);
        }
    });
}

/// 把设置页输入框里的草稿解析成配置；任何一项不合法都返回中文错误。
fn build_config_from_inputs(app: &GitApp, base: &Config) -> Result<Config, String> {
    let port: u16 = app
        .in_port
        .trim()
        .parse()
        .map_err(|_| "监听端口需为 1 – 65535 之间的整数".to_string())?;
    if port == 0 {
        return Err("监听端口需为 1 – 65535 之间的整数".to_string());
    }
    let num = |raw: &str, label: &str, min: u32, max: u32| -> Result<u32, String> {
        match raw.trim().parse::<u32>() {
            Ok(v) if v >= min && v <= max => Ok(v),
            _ => Err(format!("「{label}」需为 {min} – {max} 之间的整数")),
        }
    };
    let connect_timeout_ms = num(&app.in_connect_timeout, "连接超时（毫秒）", 300, 30_000)?;
    let probe_timeout_ms = num(&app.in_probe_timeout, "健康探测超时（毫秒）", 1000, 30_000)?;
    let probe_interval_secs = num(&app.in_probe_interval, "后台探测间隔（秒）", 15, 3600)?;
    let doh_refresh_secs = num(&app.in_doh_refresh, "DoH 刷新间隔（秒）", 30, 3600)?;
    let idle_timeout_secs = num(&app.in_idle, "空闲连接超时（秒）", 10, 7200)?;
    let max_connections = num(&app.in_max_conn, "最大并发连接", 8, 4096)?;
    let mut doh_url = app.in_doh_url.trim().to_string();
    if doh_url.is_empty() {
        doh_url = crate::config::DEFAULT_DOH.to_string();
    }
    if !doh_url.starts_with("https://") {
        return Err("DoH 解析地址需以 https:// 开头（例如 https://doh.pub/dns-query）".to_string());
    }
    let mut cfg = base.clone();
    cfg.port = port;
    cfg.auto_start = app.in_auto_start;
    cfg.direct_non_github = app.in_direct;
    cfg.connect_timeout_ms = connect_timeout_ms as u64;
    cfg.probe_timeout_ms = probe_timeout_ms as u64;
    cfg.probe_interval_secs = probe_interval_secs as u64;
    cfg.doh_refresh_secs = doh_refresh_secs as u64;
    cfg.idle_timeout_secs = idle_timeout_secs as u64;
    cfg.max_connections = max_connections as usize;
    cfg.doh_url = doh_url;
    Ok(cfg)
}

// ---------------------------------------------------------------------------
// 自绘图形
// ---------------------------------------------------------------------------

fn paint_logo(p: &mut Painter<'_>, s: f32) {
    let stops = [
        ColorStop::new(c(0x2E7FE6), 0.0),
        ColorStop::new(c(0x123A70), 1.0),
    ];
    p.fill_gradient(
        Rect::new(0.0, 0.0, s, s),
        s * 0.28,
        GradientShape::Linear(135.0),
        &stops,
    );
    let col = Color::hex(0xF2F8FF);
    // 闸门：顶梁 + 两根立柱
    p.rounded(Rect::new(s * 0.24, s * 0.22, s * 0.52, s * 0.11), s * 0.055, col);
    p.rounded(Rect::new(s * 0.24, s * 0.22, s * 0.11, s * 0.54), s * 0.055, col);
    p.rounded(Rect::new(s * 0.65, s * 0.22, s * 0.11, s * 0.54), s * 0.055, col);
    // 穿过闸门的数据流 + 箭头
    let y = s * 0.52;
    p.line((s * 0.07, y), (s * 0.72, y), s * 0.07, col);
    p.line((s * 0.78, y - s * 0.12), (s * 0.93, y), s * 0.07, col);
    p.line((s * 0.78, y + s * 0.12), (s * 0.93, y), s * 0.07, col);
}

fn paint_hero(p: &mut Painter<'_>) {
    let (w, h) = p.size();
    let stops = [
        ColorStop::new(c(0x14345A), 0.0),
        ColorStop::new(c(0x0A1626), 1.0),
    ];
    p.fill_gradient(
        Rect::new(0.0, 0.0, w, h),
        22.0,
        GradientShape::Linear(135.0),
        &stops,
    );
    // 中央柔光
    p.circle((w * 0.50, h * 0.46), 52.0, 16.0, c(ACCENT).alpha(0.08));
    p.circle((w * 0.50, h * 0.46), 34.0, 9.0, c(ACCENT).alpha(0.14));

    // 左侧：客户端（浏览器 / git）
    let lx = w * 0.06;
    let ly = h * 0.24;
    p.rounded(Rect::new(lx, ly, 58.0, 40.0), 8.0, c(0x0E2238));
    p.rounded(Rect::new(lx + 8.0, ly + 9.0, 40.0, 4.0), 2.0, c(ACCENT).alpha(0.9));
    p.rounded(Rect::new(lx + 8.0, ly + 19.0, 28.0, 4.0), 2.0, c(TEXT).alpha(0.35));
    p.rounded(Rect::new(lx + 8.0, ly + 28.0, 34.0, 4.0), 2.0, c(TEXT).alpha(0.22));
    p.rounded(Rect::new(lx + 15.0, ly + 40.0, 28.0, 4.0), 2.0, c(0x0E2238));

    // 右侧：GitHub 服务器候选节点
    for (i, y) in [0.16f32, 0.42, 0.68].iter().enumerate() {
        let rx = w * 0.79;
        let ry = h * y;
        p.rounded(Rect::new(rx, ry, 44.0, 24.0), 6.0, c(GREEN).alpha(0.14));
        p.circle((rx + 12.0, ry + 12.0), 4.0, 2.5, if i == 1 { c(GREEN) } else { c(GREEN).alpha(0.45) });
        p.rounded(Rect::new(rx + 21.0, ry + 10.0, 15.0, 4.0), 2.0, c(TEXT).alpha(0.35));
    }

    // 中央：隧道闸门
    let cx = w * 0.50;
    let gy = h * 0.42;
    let col = c(0xEAF4FF);
    p.rounded(Rect::new(cx - 27.0, gy - 26.0, 54.0, 9.0), 4.0, col.alpha(0.92));
    p.rounded(Rect::new(cx - 27.0, gy - 26.0, 9.0, 54.0), 4.0, col.alpha(0.92));
    p.rounded(Rect::new(cx + 18.0, gy - 26.0, 9.0, 54.0), 4.0, col.alpha(0.92));
    p.rounded(Rect::new(cx - 7.0, gy - 2.0, 14.0, 14.0), 7.0, c(ACCENT));

    // 路径：客户端 → 闸门 → 候选节点（虚线）
    let pts: [(f32, f32); 4] = [
        (lx + 62.0, ly + 20.0),
        (cx - 30.0, gy + 5.0),
        (cx + 30.0, gy + 5.0),
        (w * 0.785, h * 0.54),
    ];
    for seg in pts.windows(2) {
        let (ax, ay) = seg[0];
        let (bx, by) = seg[1];
        let steps = 10;
        for k in (1..steps).step_by(2) {
            let t0 = k as f32 / steps as f32;
            let t1 = (k as f32 + 0.55) / steps as f32;
            p.line(
                (ax + (bx - ax) * t0, ay + (by - ay) * t0),
                (ax + (bx - ax) * t1, ay + (by - ay) * t1),
                2.0,
                c(ACCENT).alpha(0.5),
            );
        }
    }

    // 底部：链路质量条
    let by = h * 0.86;
    p.rounded(Rect::new(w * 0.09, by, w * 0.82, 16.0), 8.0, c(TEXT).alpha(0.07));
    p.rounded(Rect::new(w * 0.09 + 5.0, by + 5.0, w * 0.44, 6.0), 3.0, c(GREEN).alpha(0.85));
    p.rounded(Rect::new(w * 0.09 + 5.0 + w * 0.44 + 8.0, by + 5.0, w * 0.14, 6.0), 3.0, c(ACCENT).alpha(0.6));
}
