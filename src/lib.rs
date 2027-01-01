//! GitGate —— GitHub 本地隧道代理核心库。
//!
//! 模块划分：
//! - [`config`]：配置读写与范围钳制
//! - [`domains`]：GitHub 域名分类与内置线路组（种子 IP）
//! - [`doh`]：DoH 解析真实 A 记录
//! - [`tls_http`]：最小 TLS + HTTP/1.1 客户端（健康探测 / DoH）
//! - [`pool`]：候选 IP 池与评分排序
//! - [`engine`]：线路组管理、探测、运行时学习、统计与日志
//! - [`proxy`]：本地 HTTP 代理（CONNECT 隧道 + 明文转发 + 失败换线）
//! - [`pac`]：非全局模式（PAC 分流脚本）生成，由本地代理的 `/pac` 端点提供
//! - [`sysproxy`]：Windows 系统代理开关与恢复
//! - [`state`]：应用状态、隧道生命周期、系统代理与崩溃恢复
//! - [`ui`]：CPUI 原生桌面界面

pub mod config;
pub mod domains;
pub mod doh;
pub mod engine;
pub mod pac;
pub mod pool;
pub mod proxy;
pub mod state;
pub mod sysproxy;
pub mod tls_http;
pub mod ui;
pub mod util;
