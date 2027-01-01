# GitGate 架构说明

GitGate 是单进程的 Windows 桌面程序（`gitgate.exe`，CPUI 自绘界面）与命令行工具（`gitgate-cli.exe`），两者共用同一个库 `gitgate`。整个程序由一个 tokio 多线程运行时驱动网络与后台探测，CPUI 在进程主线程自绘界面；界面与网络层通过 `AppState`（`state.rs`）与 `Engine`（`engine.rs`）共享状态。

```text
┌────────────────────────── gitgate.exe（主线程 CPUI）─────────────────────────┐
│  ui.rs: GitApp ──每 250ms 读取──> AppState::snapshot() ──> UiSnapshot          │
│     │ 按钮 / 开关                                                     ▲        │
│     ▼                                                                │        │
│  AppState（state.rs）：启停隧道、apply_config、系统代理接管、关闭清理   │        │
└─────┬────────────────────────────────────────────────────────────────┼────────┘
      │ 创建 / 持有 Arc<Engine>、tokio Handle、oneshot 停止信号           │
      ▼                                                                 │
┌──────────────────────────── 网络层（tokio 运行时）─────────────────────┴────────┐
│  proxy.rs    TcpListener(127.0.0.1:port) → handle_client → CONNECT 隧道 / 明文转发  │
│                 │ 需要「域名 → 候选列表」                     │ 记录 RequestLog / 统计   │
│                 ▼                                            ▼                        │
│  engine.rs   Engine：groups(Vec<GroupEntry>)、stats、logs、reprobe(Notify)          │
│                 │ refresh_and_probe_all / probe_group / ensure_doh                  │
│        ┌────────┼─────────────────┐                                                  │
│        ▼        ▼                 ▼                                                  │
│  domains.rs   doh.rs          tls_http.rs       pool.rs                              │
│  分类+种子    DoH JSON 解析   TCP+TLS+HEAD 探测   IpEntry / 评分 / 冷却               │
│  config.rs（Config 读写与钳制）   sysproxy.rs（HKCU 注册表系统代理读写 / 备份 / 通知）  │
└─────────────────────────────────────────────────────────────────────────────────────┘
```

---

## 1. 模块职责

| 模块 | 职责 |
| --- | --- |
| `lib.rs` | 导出各模块；`pub mod ui` 使 GUI 与 CLI 共用同一套库代码 |
| `util.rs` | 数据目录解析（`--data-dir` > `GITGATE_DATA_DIR` > 调试 `.runtime/data` / 发布 `exe 同级 data`）、毫秒时间戳、时钟与耗时 / 大小格式化、`open_url` / 打开目录 |
| `config.rs` | `Config`（端口、超时、间隔、开关、`system_proxy_mode`、DoH 地址、`extra_seeds`、`disabled_ips`、`custom_hosts`）、`SystemProxyMode { Global, Pac }`（serde 小写 `global` / `pac`，缺省 Global）、`load` / `save` / `sanitized` 钳制与 `is_disabled` |
| `domains.rs` | 8 个内置 `GroupDef`（`id`、`name`、`probe_host`、`probe_path`、`seeds`、`accept`）、`DEFAULT_ACCEPT`、`DYNAMIC_SUFFIXES`、`PAC_EXACT` / `PAC_SUFFIXES`（供 PAC 脚本使用，与 `classify` 一致由测试守护）、`classify()`、`normalize_host()`、`parse_host_port()`、`group_by_id()` |
| `pac.rs` | `pac_script(gateway)` 生成非全局模式 PAC 脚本（`FindProxyForURL`：精确域名表 + 后缀表命中返回 `PROXY <gateway>`，其余 `DIRECT`；不调用任何会触发 DNS 的 PAC 函数）；`pac_matches(host)` 作为测试对照 |
| `doh.rs` | HTTPS 访问 DoH JSON 接口（默认 `https://doh.pub/dns-query?name=..&type=A`，`accept: application/dns-json`），解析 A / AAAA 记录；使用 `tls_http` 的 rustls 客户端 |
| `tls_http.rs` | 基于 `tokio-rustls` + `webpki-roots` 的极简 HTTPS 客户端与 `probe(ip, host, path, port, timeout)`：直连指定 IP、按原域名 SNI 握手、发 `HEAD` 请求，输出 `ProbeOutcome { ok, tcp_ms, tls_ms, total_ms, status, error }`；另含 HTTP 响应解析 `parse_http_response` 与系统 DNS 解析 `resolve_system` |
| `pool.rs` | `IpEntry`（来源、来源优先级、入池顺序、启用、探测三段耗时、探测状态码、健康三态、连续失败、成功 / 失败次数、冷却截止、运行时连接 EWMA）、`score(now)` 排序、`status_label(now)`、来源合并（`merge` 类逻辑：同 IP 保留更优来源） |
| `engine.rs` | `Engine`：线路组集合、`candidates_for_host()`、`ensure_doh()`、`refresh_and_probe_all(force_doh)`、`probe_group(idx)`、`note_success` / `note_failure`、`set_ip_enabled`、`clear_logs`、`logs()`、`snapshot()`、持久化请求日志（`logs/requests.log`）、`reprobe: Notify` |
| `proxy.rs` | 本地 HTTP 代理：`serve()` 接受循环（记录监听套接字真实端口供 `/pac` 使用）与并发上限、`handle_client()` 读取请求头、`handle_connect()`（CONNECT 隧道）、`handle_plain()`（明文转发）、`respond_pac()`（`/pac` / `/proxy.pac` 返回 PAC 脚本）、`respond_info()`（说明页）、`open_upstream()`（按评分依次尝试最多 8 个候选）、`pipe_streams()` / `pipe_streams_inner()`（双向字节转发与统计） |
| `sysproxy.rs` | Windows 当前用户系统代理：读取 `SystemProxyInfo`、`apply_gateway(gateway)`（全局：`ProxyEnable=1` + `ProxyServer` + 保留 / 补全 `ProxyOverride` + 清 `AutoConfigURL`）、`apply_pac(url)`（非全局：写 `AutoConfigURL` + `ProxyEnable=0` + 删除 `ProxyServer`）、`fresh_pac_url(gateway)`（生成带一次性查询串的 `/proxy.pac?v=...` 地址，避开 WinHTTP 按 URL 缓存的旧 PAC 结果）、`apply_mode(mode, gateway)`、`restore(backup)`、`read_backup()`；`points_to()` / `points_to_pac()` 判定注册表是否仍指向 GitGate；`ProxyBackup { proxy_enable, proxy_server, proxy_override, auto_config_url, gateway, pac_url }`；`DEFAULT_BYPASS` 绕过列表 |
| `state.rs` | `AppState`：持有 `Engine`、tokio `Handle`、`data_dir` / `cfg_path` / `backup_path`、系统代理归属状态、waker 回调；提供界面调用的全部动作；`shutdown_cleanup()` 在退出时恢复系统代理 |
| `ui.rs` | `GitApp`（5 个页签）+ `gitgate_theme()` + 绘制辅助（`paint_logo`、`paint_hero`、`pill`、`stat_card`、`hint_box`、`field_row`、`path_row` 等） |
| `main.rs` | 解析 `--port` / `--data-dir`，将进程 TEMP/TMP 指向 `<data_dir>/tmp`，建 4 线程 tokio 运行时，`AppState::new`，写 `logs/app.log`，注册 waker，`cpui::run` 后 `shutdown_cleanup()` 并限时关闭运行时 |
| `bin/gitgate-cli.rs` | `run`（代理 + 探测循环 + 控制台日志打印）、`probe`（一轮 DoH + 探测并打印 / `--json`）、`test`（临时端口代理 + 探测，再经代理 CONNECT 隧道用 rustls 做真实 TLS 握手并 `HEAD` 请求 api / codeload / github） |

---

## 2. 请求处理流程

### 2.1 接入

`proxy::serve` 在 `127.0.0.1:<port>` 上 `accept`；活跃连接数达到 `max_connections` 时直接丢弃新连接；每条连接 `tokio::spawn(handle_client)`。`handle_client` 读取至多 64 KiB 的请求头（超时 15 秒），解析首行方法、目标与 `Host` 头。

### 2.2 `CONNECT host:port`

1. `domains::classify(host)` 得到 `RouteKind`：
   - `Static(group_id)`：使用内置线路组；
   - `Dynamic`：按域名建 / 复用动态组（DoH 解析 + 懒探测）；
   - `Direct`：非 GitHub 域名，若 `direct_non_github = true` 则用系统 DNS 解析后直连（按原主机名建立 TCP，再由客户端端到端 TLS）；否则返回 502「非 GitHub 域名」。
2. GitHub 路由调用 `engine.candidates_for_host(host)` 得到按 `score` 升序排列的候选 IP 列表（只含启用且非全局禁用的 IP）。
3. `open_upstream` 依次尝试前 `MAX_ATTEMPTS = 8` 个候选：每个候选的 `TcpStream::connect` 受 `connect_timeout_ms` 限制；失败则 `engine.note_failure(group, ip, err)`（`fail_streak += 1`、进入 `45s × 2^(n-1)` 最长 600s 的冷却、写 `last_error`），并继续下一个候选；连续失败达到阈值时通知 `engine.reprobe`。全部失败 → 返回 502，正文说明「已尝试 N 个候选 IP 均失败（最近：<原因>）」。
4. 成功则 `engine.note_success`（清零 `fail_streak`、`success_count += 1`、更新 `ewma_connect_ms`），向客户端回 `HTTP/1.1 200 Connection Established`，把客户端已读到的多余字节（`leftover`）先写入上游，然后 `pipe_streams` 双向转发（`idle_timeout_secs` 空闲断开；保留半关闭语义：一端 EOF 后 `shutdown(Write)`，另一端继续直到 EOF）。
5. 记录 `RequestLog`：`kind="CONNECT"`、`host`、`port`、`group`、`ip`、`ok`、`status`、`setup_ms`、`total_ms`、`up_bytes`、`down_bytes`、`detail`（如「首选 IP · 握手 89ms」或「换线第 2 个候选 · …」）、`failover`、`closed`。

### 2.3 明文 HTTP 代理请求与本机控制面端点

- 目标为代理自身路径（origin-form，如 `GET /`、`GET /pac`）时不走上游：
  - `GET /pac` 或 `GET /proxy.pac`（忽略大小写与 `?query`）：返回 `pac::pac_script("127.0.0.1:<监听端口>")`，`200 OK`、`Content-Type: application/x-ns-proxy-autoconfig; charset=utf-8`、`Cache-Control: no-cache, no-store, must-revalidate`、`Pragma: no-cache`、`Connection: close`；`HEAD` 只回头部。端口取自 `serve()` 时 `listener.local_addr()` 的真实端口。属于本机控制面，不写请求日志、不计入统计。
  - 其它路径（如 `GET /`）：返回中文说明页（当前状态、代理地址、PAC 地址、git 命令），同样不计入统计。
- 其它 `GET http://host/path`：
  - GitHub 域名：目标 IP 由候选池给出（同样最多 8 个候选）；请求行改写为 origin-form（`GET /path HTTP/1.1`），保留 `Host`，去掉 `Proxy-Connection` 等逐跳头，强制 `Connection: close`，把 `leftover` 与改写后请求头一起发给上游；上游响应原样回传，按 `Connection: close` + 1.5 秒半关闭宽限结束（`pipe_streams_inner` 的 `half_close_grace = Some(1500ms)`）。
  - 非 GitHub 域名：`direct_non_github = true` 时用系统 DNS 直连转发，否则 502。
- 统计：上行字节 = 客户端原始字节 + 改写后的请求长度；下行 = 上游响应字节；与 CONNECT 共用 `stats`。

### 2.4 字节转发

`pipe_streams_inner(client, upstream, idle, half_close_grace)`：

- 两个方向各自 `copy` 循环，用 `tokio::time::timeout(idle, read)` 实现空闲超时；各自累加 `up_bytes` / `down_bytes`（`AtomicU64` 统计 + 本地计数）。
- 无宽限期（CONNECT）：一侧 EOF 时 `shutdown(Write)` 另一侧，等待另一侧也 EOF。
- 有宽限期（明文）：一侧 EOF 后至多再等 `half_close_grace`，超时即结束，避免上游 `Connection: close` 回完后干等。

---

## 3. 线路组、DoH 与探测

### 3.1 分组与候选来源

`Engine.groups: Vec<RwLock<GroupEntry>>` 在启动时按 `domains::GROUPS` 顺序建立 8 个静态组；动态组与自定义组按需追加（`ensure_group`）。每组的候选 IP 来自：

1. `GroupDef.seeds`（静态组）或 `extra_seeds`（配置）；
2. DoH 解析 `probe_host`（或动态组 / 自定义组对应域名）得到的 A 记录（`source = "DoH"`）；
3. `custom_hosts` 指定的 IP（`source = "手动"`，自定义组同名 `custom:<domain>`）；
4. 排除 `disabled_ips` 与已被用户禁用（`enabled = false`）的 IP。

同一 IP 多个来源时保留优先级更高者（`priority`：手动 / DoH = 0，内置种子 = 1；同分按入池顺序稳定排序）。

### 3.2 DoH 刷新

`ensure_doh(force)`：每组的 `last_doh_ms` 超过 `doh_refresh_secs`（或 `force`）时，调用 `doh::resolve(probe_host)` 并合并结果；失败记录 `doh_error` 与 `last_doh_ms`，原有种子与旧解析保留。`stats.doh_queries` 累加。动态组首次被访问时按需 DoH 解析并探测。

### 3.3 探测与状态码过滤

`probe_group(idx)` 对该组所有启用候选**并发**调用 `tls_http::probe(ip, probe_host, probe_path, 443, probe_timeout_ms)`：

- 探测结果 `ProbeOutcome` 含 `tcp_ms` / `tls_ms` / `total_ms` / `status` / `error`；
- **可接受状态码过滤**：若 `outcome.ok` 但 `status` 不在该组的 `accept` 列表内，则改判失败：`ok = false`，`error = "HTTP {status}：该 IP 不适合作为本组出口"`。`accept` 对静态组取 `GroupDef.accept`，动态组与自定义组取 `domains::DEFAULT_ACCEPT`；
- 把结果写入 `IpEntry`（`healthy = Some(ok)`、`probe_ms`、`http_status`、`last_probe_ms`、`last_error`），并累加 `stats.probes`。

`refresh_and_probe_all(force_doh)`：先对所有组并发 `ensure_doh(force_doh)`，再并发 `probe_group`。由 GUI 的探测循环或 CLI 的探测循环触发：启动后立即执行一轮；之后 `sleep(probe_interval_secs)` 或被 `engine.reprobe.notified()` 唤醒（再等 1.5 秒合并抖动）后执行，整体 150 秒超时。

### 3.4 评分（`IpEntry::score`，越小越优先）

```text
score = health_pen       // 健康 0 / 未探测 40_000 / 失败 400_000
      + cooldown_pen     // 冷却中 900_000 + min(剩余冷却, 600_000)，否则 0
      + latency          // probe_ms（未探测按 6000，上限 30000）
      + fail_pen         // min(fail_streak, 10) × 1200
      + runtime_bonus    // success_count > fail_count 时 −600
      + priority × 10    // 手动 / DoH 0，内置种子 1
```

禁用（`enabled = false`）返回 `i64::MAX`。冷却期中 IP 排序靠后但仍可被尝试（防止全部 IP 同时在冷却导致完全不通）。

### 3.5 运行时学习

- 成功（`note_success`）：`fail_streak = 0`、`success_count += 1`、`healthy = Some(true)`（若之前为失败）、`last_error` 清空、EWMA 更新。
- 失败（`note_failure`）：`fail_streak += 1`、`fail_count += 1`、`cooldown_until_ms = now + min(45s × 2^(fail_streak-1), 600s)`、`last_error = 原因`；组内候选连续失败达到阈值时 `engine.reprobe.notify_one()` 触发重探。

---

## 4. 状态与界面

### 4.1 `AppState`（`state.rs`）

| 方法 | 行为 |
| --- | --- |
| `new(data_dir, rt)` | 加载 / 清洗配置、建 `Engine`、检查遗留的系统代理备份（若存在则自动恢复并删除） |
| `start_tunnel()` | 绑定 `127.0.0.1:port`（失败返回中文错误）、启动 `proxy::serve`、启动后台探测循环（首轮 `refresh_and_probe_all(true)`，之后按间隔或 `reprobe` 唤醒）、记录 `since_ms` |
| `stop_tunnel()` | 若系统代理由 GitGate 接管，先 `disable_system_proxy()` 恢复原设置；再发停止信号、等待代理任务退出 |
| `apply_config(cfg)` | 校验并钳制配置；若端口将变且隧道运行中，先 `TcpListener::bind` 试绑新端口，被占用直接返回错误不保存；保存 `config.json`、`engine.update_cfg`；若端口变且运行中：停隧道 → 以新端口启动 → 若原本由 GitGate 接管系统代理则按当前模式重新接管；若端口未变、仅 `system_proxy_mode` 变化且系统代理由 GitGate 接管：立即调 `enable_system_proxy()` 重写注册表（全局 ↔ PAC）并更新备份 |
| `enable_system_proxy()` / `disable_system_proxy()` | 调 `sysproxy`：读取当前 `system_proxy_mode`；首次开启时把原四项值备份到内存与 `system_proxy_backup.json`，再按模式写入（全局：`apply_gateway`；非全局：`apply_pac(fresh_pac_url(gateway))` 得到一次性 `pac_url`）并把 `gateway` / `pac_url` 记入备份；已接管时按键重新写入并刷新备份（写失败回退原设置并清除归属）；关闭时按备份恢复并删除备份文件 |
| `probe_now(force_doh)` / `probe_group_id(id)` | 通知引擎探测（GUI 的按钮） |
| `add_custom_host` / `remove_custom_host` / `set_ip_enabled` | 修改配置（`custom_hosts`、`disabled_ips`）并保存生效；返回新配置 |
| `shutdown_cleanup()` | 退出前若系统代理由 GitGate 接管则恢复原设置并删除备份文件 |
| `snapshot()` | 组装 `UiSnapshot { status, sysproxy, engine, cfg, proxy_addr, data_dir }` 供界面每帧读取 |

`UiSnapshot` 每次 `snapshot()` 都是新克隆（`#[derive(Clone)]`），界面不持有引擎锁。

`SystemProxySnapshot.pac_url` 是给界面展示与「复制 PAC 地址」用的稳定地址 `http://127.0.0.1:<port>/pac`（`/pac` 与 `/proxy.pac` 同内容）；真正写入注册表的是 `sysproxy::fresh_pac_url` 生成的带一次性查询串的 `/proxy.pac?v=...`，两者的区别见第 5 节。

### 4.2 界面刷新

`GitApp::ui()` 每帧：保存 CPUI `Waker` 到共享槽（后台线程通过 `state.set_waker(...)` 注册的回调唤醒重绘）、调用 `state.snapshot()`、按 `(log_seq, log_count)` 签名在日志变化时重载 `engine.logs()`；请求 `request_repaint_after(250ms)`。所有按钮动作（探测、启停隧道、系统代理开关、切换接管方式、保存设置、自定义映射增删）调用 `AppState` 方法后立即 `toast` 提示并由下一帧快照反映结果。`SystemProxySnapshot { supported, enabled, server, auto_config_url, pac_url, owned }`，其中 `pac_url = http://127.0.0.1:<port>/pac`；界面以 `cfg.system_proxy_mode` 作为分段控件（`ui.segmented`）的当前值，切换时调 `GitApp::apply_proxy_mode`（保存配置 + 热应用）。

---

## 5. 系统代理（`sysproxy.rs`）与 PAC 分流

- 读取：`HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings` 的 `ProxyEnable`（DWORD）、`ProxyServer`、`ProxyOverride`、`AutoConfigURL`（SZ）→ `SystemProxyInfo { enabled, server, auto_config_url, override_list }`。
- 备份：首次开启时把当前四项值读入 `ProxyBackup` 并落盘 `data\system_proxy_backup.json`，再追加 `gateway = "127.0.0.1:<port>"` 与 `pac_url`（全局模式为空串）。旧版备份缺少 `pac_url` 时按空串反序列化。
- 全局模式 `apply_gateway(gateway)`：`ProxyEnable = 1`、`ProxyServer = gateway`、`ProxyOverride` 为空时补 `DEFAULT_BYPASS`、删除 `AutoConfigURL`（避免 PAC 干扰）；随后 `InternetSetOptionW(INTERNET_OPTION_SETTINGS_CHANGED)` 与 `INTERNET_OPTION_REFRESH` 通知 WinINet 立即生效。
- 非全局模式 `apply_mode(Pac, gateway)`：先用 `fresh_pac_url(gateway)` 生成 `http://127.0.0.1:<port>/proxy.pac?v=<毫秒十六进制>-<序号十六进制>`，再 `apply_pac(url)` 写 `AutoConfigURL = url`、`ProxyEnable = 0` 并删除 `ProxyServer`，随后通知 WinINet。这样遵循 PAC 的程序仅对 GitHub 域名走 GitGate，其余直连；不读取 PAC 的程序（WinHTTP 等）因手动代理关闭而直连。
- **为什么要带一次性查询串**：实机对照确认 WinHTTP 自动代理服务（`WinHttp-Autoproxy-Service`）按 PAC 的完整 URL 缓存抓取/求值结果——同一 URL 一旦在 GitGate 未监听或刚启动的瞬间被抓取失败，之后即使代理已就绪也会长期命中「无代理」缓存，表现为非全局模式不生效；换成同内容的 `?v=...` 新 URL 立即恢复。因此每次接管（开启、模式热切换、端口变化重写）都生成新的查询串；`proxy.rs` 的 `/pac` 与 `/proxy.pac` 路由本来就忽略查询串，备份里的 `pac_url` 保存实际写入的完整地址，崩溃恢复用 `points_to_pac` 做等值匹配。
- PAC 内容：由 `proxy.rs` 的 `respond_pac()` 调 `pac::pac_script()` 现场生成；域名规则来自 `domains::PAC_EXACT`（github.com、www.github.com、api.github.com、codeload.github.com、raw.githubusercontent.com、github.githubassets.com、githubusercontent.com、githubassets.com、ghcr.io、github.io、git.io、github.blog、github.dev、githubstatus.com、githubcopilot.com、githubnext.com）与 `domains::PAC_SUFFIXES`（`.github.com`、`.githubusercontent.com`、`.githubassets.com`、`.github.io`、`.ghcr.io`、`.github.blog`、`.github.dev`、`.githubstatus.com`、`.githubcopilot.com`、`.githubnext.com`、`.git.io`），与 `domains::classify` 的判定一致（`pac::tests::pac_rules_match_classifier` 守护）。
- 关闭 / 恢复：读备份文件（或内存备份），按原值写回四项（原 `ProxyEnable = 0` 时写 0；空字符串值删除或写空），通知 WinINet，删除备份文件。
- 崩溃恢复：启动时 `AppState::new` 读取 `system_proxy_backup.json`，若 `ProxyEnable=1` 且 `ProxyServer` 等于备份的 `gateway`（全局），或 `AutoConfigURL` 等于备份的 `pac_url`（非全局），判定为上次异常退出遗留，立即按备份写回并删除文件。

---

## 6. 持久化

| 文件 | 写入方 | 内容 |
| --- | --- | --- |
| `data\config.json` | `Config::save`（`AppState::apply_config` / 自定义映射 / 禁用 IP） | 全部设置（含 `system_proxy_mode`）；加载时 `sanitized()` 钳制越界值 |
| `data\system_proxy_backup.json` | `sysproxy` 开启系统代理时 | 原系统代理四项值 + 写入的 `gateway` 地址 + 非全局模式的 `pac_url` |
| `data\logs\app.log` | `AppState::log_app` | 启动、系统代理变更、端口切换、错误等应用日志（带时间戳） |
| `data\logs\requests.log` | `Engine` 记录 `RequestLog` 时追加 | 每次连接一行中文可读记录（时间、OK/FAIL、CONNECT/HTTP、主机、IP、线路组、状态、建立耗时、换线数、↑↓字节、总耗时、详情） |

请求日志内存中保留最近若干条（`logs()` 返回克隆）；界面「清空日志」清空内存与序列。`requests.log` 只追加不截断。

---

## 7. 并发与生命周期

- tokio 运行时 4 个 worker 线程（`gitgate-net`）；CPUI 事件循环在进程主线程。
- `Engine` 内部使用 `RwLock` 保护各组与配置、`Mutex` 保护日志与统计、`AtomicU64` 做计数；`stats` 为公开原子结构。无跨 `await` 持锁的阻塞操作。
- 退出顺序（`main.rs`）：`cpui::run` 返回 → `state.shutdown_cleanup()`（恢复系统代理、删除备份）→ `rt.shutdown_timeout(600ms)`；`gitgate-cli run` 在 Ctrl+C 后发停止信号，等待代理任务退出（800 毫秒超时）并中止探测 / 打印任务。
- 端口变更：`apply_config` 先试绑新端口再停旧监听，随后以新端口启动并重新接管系统代理（若原本由 GitGate 接管）。

---

## 8. 测试设计

- `tests/proxy_integration.rs` 用 `tokio::test` 在回环地址上起真实的 `proxy::serve` 与测试用回显 / HTTP 上游服务器；`Engine` 使用临时数据目录（`CARGO_MANIFEST_DIR/.runtime/test-proxy/<tag>`）与 `custom_hosts` 注入回环 IP、`doh_url = "http://127.0.0.1:1/dns-query"`（非法 scheme 让 DoH 立即失败，不访问外网）。
- 断言覆盖：CONNECT 换线（首候选连接拒绝 → 次候选成功）、日志字段、冷却状态、统计计数、全失败 502 文案、明文转发改写规则与字节统计、关闭直连拒绝非 GitHub 域名、`/pac` 与 `/proxy.pac` 的 PAC 响应（头、正文规则、实际监听端口、`HEAD`、不计统计）、代理根信息页不计入统计。
- 单元测试另覆盖：PAC 脚本内容与「PAC 规则 ≡ `domains::classify`」一致性、旧版 `config.json` 缺 `system_proxy_mode` 默认 Global 及 `pac` 值往返、`ProxyBackup` 含 / 不含 `pac_url` 的反序列化、`points_to_pac` 匹配、`fresh_pac_url` 的格式 / 前缀与「每次调用都不同」的防缓存性质。
- 单元测试与集成测试都可在无外网环境运行。
