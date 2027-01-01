# GitGate · GitHub 本地隧道代理

> 基于 **Rust + CPUI** 的本机 HTTP 代理：只接管 GitHub 域名，把它接到**实测最快的真实边缘 IP**，连接失败**自动换下一个候选**；TLS 由你的浏览器 / git 与 GitHub 端到端完成，代理**不解密、不装证书、不改 hosts**。自带 CPUI 原生桌面界面，一键开关 Windows 系统代理，支持**全局 / 非全局（PAC 仅分流 GitHub 域名）**两种接管模式。

| 项目 | 说明 |
| --- | --- |
| 版本 | 1.1.0 |
| 技术栈 | Rust 2024（edition 2024）· tokio · rustls 0.23 · CPUI 0.4.3（自绘原生 GUI） |
| 平台 | Windows 10/11 x64（系统代理一键开关仅 Windows；其余平台可编译运行 CLI / 手动配置代理） |
| 产物 | `gitgate.exe`（桌面端）· `gitgate-cli.exe`（命令行）· `GitGate-1.1.0-win64.zip` |
| 默认端口 | `17890`（只监听 `127.0.0.1`，可改） |
| 数据目录 | 发布版：exe 同级 `data\`；调试版：项目 `.runtime\data\`；可用 `--data-dir` 或 `GITGATE_DATA_DIR` 覆盖 |

---

## 1. 它解决什么问题

在部分网络环境下，GitHub 的域名会被解析到**不可达或极慢的地址**（本机实测：系统 DNS 把 `github.com` 解析成 `57.155.223.240`、`raw.githubusercontent.com` 解析成 `0.0.0.0`；公共 DNS 里 `1.1.1.1` 超时、`dns.alidns.com` 返回的也是污染值，只有加密的 DoH 能拿到真实解析）。直接访问时表现为 `git clone` 卡住、`curl github.com` 超时、下载 release 失败。

GitGate 的做法：

1. 在本机开一个标准 HTTP 代理（`127.0.0.1:17890`）；
2. 只把 **GitHub 体系域名**分流到「域名 → 线路组 → 候选 IP 池」，**非 GitHub 域名默认按系统 DNS 原样直连透传**；
3. 候选 IP 来自 **DoH 真实解析 + 内置实测种子 IP + 手动映射**，后台对每个 IP 做 **TCP + TLS（原域名 SNI）+ HTTP HEAD** 探测，按健康度与延迟排序；
4. 客户端发来 `CONNECT github.com:443` 时，按评分从快到慢依次尝试直连候选 IP，失败立刻换下一个并记一次「换线」，坏 IP 进入冷却；
5. 隧道建立后代理只做加密字节流转发 —— **客户端与 GitHub 直接完成 TLS 握手**，证书由 GitHub 原站签发，浏览器 / git 不需要任何额外信任设置。

不修改 `hosts`、不安装根证书、不提供局域网开放代理；停止隧道、关闭开关或退出程序时，系统代理自动恢复原状。

---

## 2. 快速开始

### 2.1 桌面端（推荐）

```text
dist\GitGate\
├─ gitgate.exe           桌面端：CPUI 原生界面 + 内置本地隧道代理（双击运行）
├─ gitgate-cli.exe       命令行：run / probe / test
├─ README.md  LICENSE
└─ docs\                 架构文档
```

1. 双击 `gitgate.exe`：默认自动启动隧道并开始探测候选 IP（`auto_start = true`），概览页实时显示各线路组健康数与最佳 IP。
2. 选择系统代理的接管方式，再打开概览页的「Windows 系统代理」开关：
   - **全局模式**（默认）：系统代理（`ProxyServer`）指向 `127.0.0.1:17890`，遵循系统代理的程序都会先到 GitGate，非 GitHub 域名由 GitGate 直连透传；
   - **非全局模式**：只写入 PAC 自动配置（`AutoConfigURL = http://127.0.0.1:17890/proxy.pac?v=<一次性参数>`，同时兼容 `/pac`）并保持手动代理关闭，**只有 GitHub 相关域名走 GitGate，其余网站由系统直连、不经过 GitGate**。
   两种模式下关闭开关、停止隧道或退出程序都会恢复原设置。
3. 不想动系统代理时，也可以只在单个程序里配置代理，例如：

```powershell
# git 只让 GitHub 走隧道（推荐，不影响其他仓库）
git config --global http.https://github.com.proxy http://127.0.0.1:17890

# 用一次 / 临时：
git -c http.proxy=http://127.0.0.1:17890 clone https://github.com/用户名/仓库.git

# PowerShell 当前窗口 / curl 验证：
$env:HTTPS_PROXY = "http://127.0.0.1:17890"
curl.exe -x http://127.0.0.1:17890 -I https://github.com/
```

> 说明：`git@github.com:...` 的 SSH 方式不走 HTTP 代理，请使用 `https://github.com/...` 形式的仓库地址。Firefox 默认不使用系统代理，需要在其网络设置里选择「使用系统代理设置」。

### 2.2 命令行

```powershell
# 前台运行本地隧道代理（仅绑定 127.0.0.1），控制台实时打印每次请求走了哪个 IP、是否换线
.\gitgate-cli.exe run --port 17890

# 做一轮 DoH 解析 + 健康探测并打印每条线路组的候选 IP 与延迟（--json 输出机器可读快照）
.\gitgate-cli.exe probe
.\gitgate-cli.exe probe --json

# 端到端自检：在本机临时端口起代理，探测后通过代理访问 github.com / api.github.com / codeload.github.com
.\gitgate-cli.exe test

# 任何子命令都可指定数据目录（默认：发布版 exe 同级 data\，调试版项目 .runtime\data\）
.\gitgate-cli.exe run --data-dir D:\GitGateData
```

`gitgate.exe` 桌面端同样支持 `--port N` 与 `--data-dir <目录>`。

### 2.3 从源码构建

```powershell
# 环境：Rust 1.89+（edition 2024）、PowerShell 7
pwsh -File scripts\build.ps1                  # 测试 → release → dist\GitGate + zip
pwsh -File scripts\build.ps1 -SkipTests       # 跳过测试
cargo run --bin gitgate-cli -- probe          # 直接跑 CLI 探测
cargo run --bin gitgate                       # 直接跑桌面端（调试版数据目录为 .runtime\data\）
```

构建脚本把 `TEMP/TMP`、Cargo target 全部指向项目内的 `.runtime\` 与 `target\`，不向 C 盘临时目录写文件；程序运行时也会把进程 `TEMP/TMP` 指向数据目录下的 `tmp\`。

---

## 3. 功能一览

### 3.1 本地代理

| 能力 | 说明 |
| --- | --- |
| `CONNECT host:port` 隧道 | GitHub 域名用优选 IP 建立 TCP 隧道（上游仍按原域名做 SNI，端到端 TLS）；非 GitHub 域名默认用系统 DNS 直连透传 |
| 明文 HTTP 转发 | `GET http://github.com/...` 改写为 origin-form 后转发到优选 IP 并回传响应；`Proxy-Connection` 等逐跳头会被清理，`Host` 保持 |
| 失败自动换线 | 单次连接最多依次尝试 8 个候选 IP；某个 IP 连接失败 / 超时立刻换下一个，日志记 `换线=N`，全部失败返回 502 并说明「已尝试 N 个候选 IP 均失败（最近：…）」 |
| 冷却与重探 | 运行时连接失败进入冷却（基础 45 秒，连续失败指数增长，最长 10 分钟），冷却中的 IP 排序靠后但不彻底禁用；同一组出现连续失败会触发后台立即重新探测 |
| 本机信息页 | 浏览器 / curl 直接访问 `http://127.0.0.1:17890/` 返回中文说明页（当前状态、git 命令），不计入请求统计 |
| 并发与空闲保护 | 最大并发连接数（默认 512，超出直接丢弃）；双向都无流量超过空闲超时（默认 600 秒）自动断开；`CONNECT` 保留半关闭语义 |

### 3.2 线路组（域名分类）

| 组 ID | 覆盖域名 | 探测地址 | 可接受状态码 |
| --- | --- | --- | --- |
| `github` | `github.com`、`www.github.com`、`*.github.com`（如 gist、uploads 等未单独建组的子域） | `github.com/` | 200, 301, 302, 307, 308 |
| `api` | `api.github.com` | `api.github.com/rate_limit` | 200, 404 |
| `codeload` | `codeload.github.com`（源码 zip / tar.gz 归档下载） | `codeload.github.com/github/gitignore/zip/refs/heads/main` | 200 |
| `raw` | `raw.githubusercontent.com` | `raw.githubusercontent.com/github/gitignore/main/README.md` | 200 |
| `assets` | `github.githubassets.com`（页面 CSS / JS / 图标） | `github.githubassets.com/favicons/favicon.svg` | 200, 301, 302, 304 |
| `objects` | `*.githubusercontent.com`（objects / release-assets / gist / avatars） | `objects.githubusercontent.com/` | 200, 301, 302, 307, 308, 400, 403, 404 |
| `pages` | `github.io`、`*.github.io` | `github.io/` | 200, 301, 302, 307, 308 |
| `ghcr` | `ghcr.io` | `ghcr.io/v2/` | 200, 401, 405 |
| 动态组 | `docs.github.com`、`pkg-containers.githubusercontent.com`、`github.blog`、`github.dev`、`githubstatus.com` 等 GitHub 自有域名 | 首次访问时按域名 DoH 解析并懒探测 | 默认集合（200/204/3xx/401/403/404） |
| 自定义组 | 设置页手动添加的「域名 → IP 列表」映射 | 同左 | 默认集合 |

**为什么探测要带「可接受状态码」**：实机发现两类「IP 能连上但不能用」的情况——

- 部分 GitHub 边缘 IP 对 `github.com` 的 HTTPS 请求**稳定返回 HTTP 400**（`Bad request · GitHub` 页面），但 TCP + TLS 握手完全正常。只看握手会把它当健康 IP 选中，结果经代理访问 github.com 得到 400。
- `codeload.github.com` 的真实归档节点是 `20.247.166.65` / `140.82.112.9` / `140.82.113.9` 等少数几个；而 `github.com` 的前端 IP（如 `20.27.177.113`）对 codeload 的请求会 **301 跳回 github.com**（再访问是 404）。所以 codeload 组用真实归档路径探测并只接受 200，把前端 IP 全部排除。
- `api.github.com` 的 `HEAD /rate_limit` 在部分边缘返回 404（`GET` 却是 200），因此 `api` 组 404 也算健康；`ghcr.io` 的 `HEAD /v2/` 返回 405，也纳入可接受范围。

不满足可接受状态码的 IP 会被标为「超时 / 失败 · HTTP xxx：该 IP 不适合作为本组出口」，不再被选作该组出口。

### 3.3 DoH 与候选 IP 来源

- **DoH**：默认 `https://doh.pub/dns-query`（JSON 接口，`accept: application/dns-json`），解析真实 A 记录补充每组候选；每 `doh_refresh_secs`（默认 300 秒）刷新一次。实测本机 `1.1.1.1` 超时、`dns.alidns.com` 返回污染值、`doh.pub` 可用。
- **内置种子**：每组内置一批实测可用的 GitHub 官方网段 IP（来自 `api.github.com/meta` 与本机实测），即使 DoH 暂时不可用也能工作。
- **手动映射**：设置页可为任意域名指定 IP 列表（优先级最高，命中后不再用内置规则与 DoH）；也可在 `config.json` 的 `extra_seeds` / `disabled_ips` 中增减。
- 每个 IP 的来源标签（内置 / DoH / 手动）会显示在线路池中；每个 IP 都可单独启用 / 禁用。

### 3.4 健康探测、评分与换线

| 项 | 说明 |
| --- | --- |
| 探测内容 | 对每个启用的候选：TCP 连接 → TLS 握手（带原域名 SNI）→ HTTP HEAD 请求探测路径，记录 `tcp_ms` / `tls_ms` / `probe_ms` / `http_status`；总超时 `probe_timeout_ms`（默认 8000 毫秒） |
| 探测时机 | 启动后立即探测全部线路组；之后每 `probe_interval_secs`（默认 90 秒）后台重探；引擎收到换线失败触发的重新探测请求时约 1.5 秒后重探；界面可「立即探测」「刷新 DoH 并探测」「探测本组」 |
| 评分排序（越小越优先） | `健康(0) / 未探测(40k) / 失败(400k)` + `冷却惩罚(900k + 剩余冷却)` + `探测总延迟` + `连续失败次数×1200` + 来源优先级 − 近期运行成功加分（600） |
| 换线 | 按评分顺序逐个尝试候选 IP，单个 IP 的 TCP 连接超时 `connect_timeout_ms`（默认 2000 毫秒），最多 8 个候选；成功后记录实际使用的 IP、握手耗时与换线次数 |
| 冷却 | 失败 IP 进入冷却：45 秒起，连续失败每次翻倍，最长 10 分钟；冷却期内排序靠后（但仍可被尝试） |
| 运行时学习 | 成功清零连续失败并累加成功次数；失败累加失败次数并记录错误原因 |

### 3.5 Windows 系统代理一键开关（全局 / 非全局）

- 只改当前用户注册表 `HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings` 下的 `ProxyEnable` / `ProxyServer` / `ProxyOverride` / `AutoConfigURL`，修改后通知 WinINet 立即生效（`InternetSetOption` 的 `SETTINGS_CHANGED` + `REFRESH`）。
- 开启前先把原有设置备份到 `data\system_proxy_backup.json`（含原来的代理开关、代理地址、绕过列表、自动配置脚本地址，以及 GitGate 写入的网关 / PAC 地址），关闭开关、停止隧道、修改端口、退出程序时都会**原样恢复**；若程序异常退出（备份文件仍存在），下次启动会自动检测（`ProxyServer` 指向我们的网关，或 `AutoConfigURL` 等于我们写入的 PAC 地址）并恢复，然后删除备份文件。
- **全局模式（`system_proxy_mode = "global"`，默认）**：`ProxyEnable = 1`、`ProxyServer = 127.0.0.1:<端口>`、`ProxyOverride` 追加默认绕过列表（`localhost;127.*;10.*;172.16-31.*;192.168.*;<local>`）、清除 `AutoConfigURL`。所有遵循系统代理的流量都会先到 GitGate，非 GitHub 域名由 GitGate 直连透传。
- **非全局模式（`system_proxy_mode = "pac"`）**：只写 `AutoConfigURL = http://127.0.0.1:<端口>/proxy.pac?v=<一次性参数>`，同时 `ProxyEnable = 0` 并删除 `ProxyServer`。PAC 脚本由本地代理的 `GET /pac`（别名 `/proxy.pac`，均忽略查询串）端点动态生成，`Content-Type: application/x-ns-proxy-autoconfig`、禁止缓存；脚本里只有 GitHub 域名规则（与 `domains::classify` 的一致性由单元测试守护）返回 `PROXY 127.0.0.1:<端口>`，其余一律 `DIRECT`，且不调用任何会触发 DNS 的 PAC 辅助函数（`isPlainHostName` / `dnsDomainIs` 等）。不读取 PAC 的程序（WinHTTP 等）因手动代理已关闭而直接直连，不会把全部流量交给 GitGate。
- **为什么 PAC 地址带 `?v=...` 一次性参数**：实机确认 Windows 的 WinHTTP 自动代理服务会给 PAC 结果做**按完整 URL 的缓存**：同一个地址只要在 GitGate 未就绪时被抓取过一次（失败 / 得到 DIRECT），之后即使代理已正常监听也会长期沿用旧的失败缓存，看起来就是「非全局模式不生效」。因此 GitGate 每次接管（开启开关、全局 ↔ 非全局热切换、端口变化重写）都用 `sysproxy::fresh_pac_url()` 生成新的 `?v=<毫秒>-<序号>` 查询串，强制 WinHTTP 重新抓取；`/pac` 与 `/proxy.pac` 端点忽略查询串、内容一致，界面「复制 PAC 地址」和说明文案仍展示稳定的 `http://127.0.0.1:<端口>/pac`。备份文件里的 `pac_url` 记录实际写入的完整地址，崩溃恢复按它精确匹配。
- 两种模式可在概览页系统代理卡片的「接管方式」或设置页随时切换：写入 `config.json` 并热生效；若系统代理当前由 GitGate 接管，立即重写注册表并更新备份，无需先关开关；端口变化时同样按当前模式重写。
- 界面会区分「系统代理未开启 / 当前为其他代理设置（含外部 PAC） / 已由 GitGate 接管（全局或非全局）」状态；若系统原本开着别的代理或 PAC，开启 GitGate 时会接管并在关闭时恢复为那份原有设置。
- 说明：PAC 只对遵循系统自动配置脚本的程序生效（Edge / Chrome 等浏览器、系统 WebView、.NET Framework 程序；Firefox 需选「使用系统代理设置」）。git（libcurl）、curl 等命令行工具不读取 PAC，仍需在程序内配置 `http.proxy` / `HTTPS_PROXY`（见 2.1 第 3 步），在非全局模式下二者互不影响。

### 3.6 桌面端界面（CPUI 自绘，GitHub 深色主题）

侧栏 5 个页签 + 底部隧道状态卡（运行状态、本地代理地址一键复制、系统代理 pill）；顶栏显示当前页标题、隧道开关按钮与运行状态。每 250 ms 刷新实时数据。

1. **概览**：主视觉（4 枚特性标签 + 本地代理地址复制 / 打开 GitHub / 启动·停止隧道 / 立即探测 / 刷新 DoH 并探测）、Windows 系统代理开关卡（标题 pill 显示已接管模式、按模式变化的说明文字、**接管方式**分段控件「全局 / 非全局」）、4 张统计卡（代理请求数 / 下行·上行流量与换线次数 / 健康候选 IP / 隧道运行时长）、线路组状态表（每组健康数、最佳 IP、延迟、候选数、探测本组、查看线路池）。
2. **线路池**：按线路组列出每个候选 IP 的来源、状态标签（健康 / 超时·失败 / 冷却中 / 已禁用 / 未探测）、TCP / TLS / 总延迟、HTTP 状态码、探测时间与错误原因；支持单个 IP 启用 / 禁用、探测本组；自定义组可删除映射。
3. **请求日志**：每一次经过本地代理的连接（CONNECT / HTTP）：时间、线路组、实际 IP、状态码、建立耗时、总耗时、上下行流量、是否换线、详情；支持清空日志与打开日志目录。
4. **设置**：监听端口、随程序启动隧道、非 GitHub 域名直连开关、系统代理接管方式（全局 / 非全局，分段控件立即生效，附「复制 PAC 地址」）；6 项连接与探测参数（连接超时 / 健康探测超时 / 后台探测间隔 / DoH 刷新间隔 / 空闲连接超时 / 最大并发连接）+ DoH 解析地址；自定义域名映射（添加 / 删除）；数据目录路径；系统代理与安全边界说明。保存时校验输入并写入 `config.json` 热生效；若端口变更且隧道运行中，会先试绑新端口、成功则自动重启隧道并按当前模式重新接管系统代理；若只切换接管方式且系统代理由 GitGate 接管，会立即重写注册表。
5. **用法帮助**：git / PowerShell / curl 的 6 条可复制命令、工作原理 7 条说明、常见问题 6 条（含非全局模式适用范围与不经过 GitGate 的解释）。

### 3.7 命令行 `gitgate-cli`

| 子命令 | 说明 |
| --- | --- |
| `run [--port N] [--data-dir D] [--quiet]` | 前台运行本地代理（仅 127.0.0.1），后台探测循环与 GUI 一致（启动即探测，之后按间隔或失败触发重探），实时打印每次请求日志 |
| `probe [--data-dir D] [--json]` | 做一轮 DoH + 探测，打印每组健康数、最佳 IP 以及每个候选的 tcp / tls / 总耗时、状态码与错误原因；`--json` 输出完整快照 |
| `test [--port N] [--data-dir D]` | 在临时端口起代理并探测，然后经代理向 `github.com` / `api.github.com` / `codeload.github.com` 发 `CONNECT`、做完整 TLS 握手（rustls，校验证书）并请求一次；`api` 与 `codeload` 为必需项，`github.com` 因晚间高峰波动仅作参考项（不通过只给 ⚠ 警告，退出码仍为 0） |

通用参数：`--no-doh` 禁用 DoH（把 DoH 地址指向不可达地址，仅用内置种子，便于离线 / 内网测试）；`GITGATE_DATA_DIR` 环境变量覆盖数据目录。

---

## 4. 配置与数据目录

```text
data\
├─ config.json                 设置（保存后热生效）
├─ system_proxy_backup.json    开启系统代理时的原设置备份（关闭 / 退出 / 下次启动自动恢复后删除）
├─ logs\
│   ├─ app.log                 桌面端 / CLI 应用日志
│   └─ requests.log            请求日志（每条连接一行中文可读记录）
└─ tmp\                        进程 TEMP/TMP 指向此目录
```

`config.json` 字段（括号内为默认值，保存时钳制到安全范围）：

| 字段 | 说明 |
| --- | --- |
| `port` (17890) | 本地代理端口，只监听 127.0.0.1 |
| `auto_start` (true) | 桌面端启动时是否自动开启隧道 |
| `connect_timeout_ms` (2000) | 单个候选 IP 的 TCP 连接超时（300 – 30000） |
| `probe_timeout_ms` (8000) | 单个 IP 健康探测总超时（1000 – 30000） |
| `probe_interval_secs` (90) | 后台重新探测间隔（15 – 3600） |
| `doh_refresh_secs` (300) | DoH 刷新间隔（30 – 3600） |
| `idle_timeout_secs` (600) | 隧道空闲断开时间（10 – 7200） |
| `max_connections` (512) | 最大并发连接数（8 – 4096） |
| `direct_non_github` (true) | 非 GitHub 域名是否按系统 DNS 直连透传（关闭后只代理 GitHub，其余域名 502） |
| `system_proxy_mode` (`"global"`) | 系统代理接管方式：`"global"` 全局（`ProxyServer` 指向 GitGate）/ `"pac"` 非全局（只写 `AutoConfigURL = http://127.0.0.1:<端口>/proxy.pac?v=<一次性参数>`，仅 GitHub 域名走 GitGate，其余网站系统直连）。旧版配置文件缺少该字段时按 `"global"` 加载 |
| `doh_url` (`https://doh.pub/dns-query`) | DoH JSON 端点，必须 `https://` |
| `extra_seeds` | 额外种子：`[{ "group": "github", "ip": "1.2.3.4" }]` |
| `disabled_ips` | 全局禁用的 IP 列表 |
| `custom_hosts` | 自定义域名映射：`[{ "domain": "raw.githubusercontent.com", "ips": ["185.199.108.133"] }]` |

数据目录解析顺序：`--data-dir` 参数 > `GITGATE_DATA_DIR` 环境变量 > 调试构建 `.runtime\data` / 发布构建 `exe 同级\data`。

---

## 5. 测试与实机验证

```powershell
cargo test            # 29 项单元测试 + 6 项代理集成测试
cargo check --all-targets
```

- **单元测试（29 项）**：配置钳制与存取、旧版配置缺省字段兼容与 `system_proxy_mode` 序列化往返、域名分类（静态组 / 动态组 / 非 GitHub / 易混淆域名如 `github.com.evil.example`）、`host:port` 解析（含 IPv6）、种子 IP 合法性、候选池来源合并与评分排序 / 冷却（`pool`）、DoH JSON 解析、TLS HTTP 响应解析（Content-Length / chunked）、探测状态码过滤、引擎候选生成与路由类型、**非全局模式 PAC 脚本生成（含网关地址、精确域名 / 后缀规则齐全、不使用 DNS 类 PAC 函数）与 PAC 规则 ≡ `domains::classify` 一致性（40+ 个域名正反例）**、系统代理网关 / PAC 地址匹配与备份 JSON 往返（含旧版备份缺 `pac_url` 兼容）、`fresh_pac_url` 格式与每次调用唯一（防 WinHTTP 按 URL 命中旧缓存）等。
- **集成测试（6 项，`tests/proxy_integration.rs`，真实 TCP + tokio 代理端到端）**：
  - `connect_tunnel_echo_with_failover`：首个候选 `127.0.0.1` 拒绝连接，自动换到 `127.0.0.2` 回显服务器，断言隧道 200、字节回显、日志 `ip=127.0.0.2` / `failover=1`、坏 IP 进入冷却、`stats.failovers=1` / `bytes_down=13` / `active=0`；
  - `connect_all_candidates_failed_returns_502`：全部候选失败返回 502 并说明尝试了几个 IP；
  - `plain_http_request_is_rewritten_and_forwarded`：明文 `GET http://github.com/...` 被改写为 origin-form 转发，`Host` 保留、`Proxy-Connection` 被移除、`Connection: close` 注入、上下行字节统计正确；
  - `non_github_direct_can_be_disabled`：关闭 `direct_non_github` 后访问 example.com 返回 502 且含「非 GitHub 域名」；
  - `pac_endpoint_serves_non_global_rules`：`GET /pac` 返回 200、`application/x-ns-proxy-autoconfig`、禁止缓存头、写入实际监听端口、`github.com` 精确规则与 `.githubusercontent.com` 后缀规则、`DIRECT` 兜底；`HEAD /proxy.pac?t=1`（带查询串）只回头部；PAC 请求不计入代理统计；
  - `plain_request_to_proxy_root_returns_info`：访问代理根路径返回中文说明页，且不计入请求统计。
  - 测试通过自定义 `custom_hosts` 指向本机回环地址、DoH 指向不可达地址，**不依赖外网**。
- **实机验证（本机 Windows 11，2026-12-31 晚间网络高峰，直连 github.com 经系统 DNS 不可用）**：
  - 探测：`gitgate-cli probe` 显示 github 组排除 400 IP 后健康 10/17、最佳 `20.27.177.113`（351 ms）；codeload 组改用真实归档路径后健康 4/4；ghcr 组 6/8（405 被接受）；raw 组网络正常时健康（受时段影响）。
  - `curl -x http://127.0.0.1:17890 https://github.com/` → **HTTP 200，0.76 秒，533 KB**；
  - `curl -L -x ... https://codeload.github.com/huanghaiyang/link-drop/zip/refs/heads/main` → **HTTP 200，1.34 MB，1.44 秒**；
  - `git -c http.proxy=http://127.0.0.1:17890 ls-remote https://github.com/huanghaiyang/link-drop.git` → 正常列出 `HEAD` 与 `refs/heads/main`（`fe4e068bfa11dc0e2e8898908494ca8c58abbacf`）；
  - `api.github.com/rate_limit` → 200（0.30 秒）；非 GitHub 域名 `example.com` 直连透传 200；`http://github.com/` 明文转发返回 301 跳转 HTTPS。
  - 线路全部失败时日志明确记录「已尝试 N 个候选 IP 均失败（最近：…）」。
- **非全局模式（PAC）实机验证（2027-01-01 上午，Windows 11，release v1.1.0）**：
  - 概览分段控件切到「非全局（仅 GitHub 域名）」后 `config.json` 写入 `"system_proxy_mode": "pac"`；打开系统代理开关后注册表为 `ProxyEnable=0`、`ProxyServer` 已删除、`AutoConfigURL=http://127.0.0.1:17890/proxy.pac?v=1a2ceec3de3-0`，同时写入 `system_proxy_backup.json` 记录原始四项设置与该 `pac_url`。
  - 用 `curl` 请求注册表里的实际 PAC 地址 → HTTP 200、`Content-Type: application/x-ns-proxy-autoconfig; charset=utf-8`、`Content-Length: 1295`，脚本含 `PROXY 127.0.0.1:17890`、16 条精确域名与 11 条后缀规则。
  - WinINET 实测（`InternetOpenW` + `InternetOpenUrlW` 访问 HTTPS）：`api.github.com` → 200，`requests.log` 新增 `CONNECT api.github.com:443 via 20.27.177.116 (api) status=200 setup=70ms`；`github.com` → 经 GitGate 隧道（`CONNECT github.com:443 ... status=200`，首个候选慢时自动换线 3 次）；`example.com`、`www.baidu.com` → 200 且 `requests.log` **无记录**（系统直连，不经过 GitGate）。复测时 `github.com` 曾遇到部分边缘 IP 返回 HTTP 400 或 8 个候选短时全部失败（502），属已知线路波动，连接确实由 GitGate 接管。
  - **定位并修复 WinHTTP PAC 缓存问题**：对照实验发现同字节 PAC 由其他端口提供时 WinINET 立刻按 PAC 分流；而固定 URL `http://127.0.0.1:<端口>/pac` 一旦在 GitGate 未就绪时被 WinHTTP 自动代理服务抓取失败，之后就一直命中坏缓存（请求后 `requests.log` 无新增，api 的 200 其实是直连）。改为每次接管写入带一次性查询串的 `http://127.0.0.1:<端口>/proxy.pac?v=<毫秒>-<序号>` 后，WinINET 立即按 PAC 把 GitHub 域名交给 GitGate（`?v=...` 与 `/proxy.pac?t=fresh1` 均验证生效）。
  - 模式热切换：非全局开启状态下切到全局 → 注册表变为 `ProxyEnable=1`、`ProxyServer=127.0.0.1:17890`、`AutoConfigURL` 删除；WinINET 访问 `example.com`、`www.baidu.com` 也开始出现在 `requests.log`（全局模式全部流量先到 GitGate）。切回非全局 → 写入新的 `?v=1a2ceee5518-1`、`ProxyEnable=0`、无 `ProxyServer`，再次探测仅 2 条 GitHub CONNECT 进入日志，`example.com` / `www.baidu.com` 不在日志中。
  - 关闭与恢复：点击开关关闭和直接关窗退出都恢复基线（`ProxyEnable=0`、无 `ProxyServer`、无 `AutoConfigURL`、`ProxyOverride` 恢复 191 字符原值），删除备份并记 `app.log`；强杀 GUI 后注册表仍指向 PAC、备份文件保留，重新启动 GitGate 自动恢复基线并记录「检测到上次异常退出遗留的系统代理，已恢复原设置」。
  - 新截图：`shots\07-non-global-on.png`（概览：已接管 · 非全局模式 + 已开启）、`shots\08-settings-nonglobal.png`（设置：系统代理接管方式 + 复制 PAC 地址）。

---

## 6. 已知限制与安全说明

- **只监听 `127.0.0.1`**：代理端口不对局域网或公网开放，其他设备无法借它上网；程序不提供任何修改系统 hosts / 安装证书的操作。
- **不做 TLS 中间人**：代理只转发加密字节流，不安装根证书、不解密内容；TLS 由客户端与 GitHub 原站端到端握手（SNI 为原域名）。因此对客户端透明、不会产生证书告警，也无法看到 HTTPS 内容。
- **系统代理只接管当前用户**：不修改 HKLM、不修改 WinHTTP 机器级代理；某些不读取系统代理的程序（如部分 Electron 应用、游戏启动器、Firefox 默认配置、SSH 方式的 git）需要单独配置或改用 HTTPS 地址。
- **非全局模式（PAC）只对读取自动配置脚本的程序生效**：Edge / Chrome 等浏览器、系统 WebView、.NET Framework 程序会按 PAC 分流；git（libcurl）、curl 与多数命令行工具不读取 PAC，仍需在程序内配置 `http.proxy` / `HTTPS_PROXY`。PAC 由本机 `http://127.0.0.1:<端口>/pac`（别名 `/proxy.pac`）提供，隧道停止时脚本也随之不可用。切换模式或端口后，部分程序会缓存旧 PAC 几分钟（重新打开浏览器或切换系统代理开关即可刷新）。Windows 的 WinHTTP 自动代理服务会按 PAC 的完整 URL 缓存抓取结果，GitGate 写入注册表时每次都带一次性 `?v=` 查询串以强制重新抓取；若你手动把固定 `/pac` 地址填进其他程序，遇到抓取失败后需要重新设置或刷新一次。
- **线路质量受时段影响**：GitHub 部分域名（尤其是 `raw.githubusercontent.com` 与 `objects.githubusercontent.com`，由境外 Fastly CDN 提供）在晚间高峰会出现整段 IP 丢包或限速。GitGate 能做的是选出当下实测可用的候选并在失败时换线，**带宽上限取决于运营商到该 IP 的国际线路**，软件无法突破。实测中曾出现某几分钟内 `github.com` 全部候选握手后无响应、随后自动恢复的情况：此时首次请求可能返回 502 并注明已尝试的候选，稍后重试或等待后台重探即可。
- **`api.github.com` 无凭据时受 GitHub 匿名限流**（每 IP 每小时 60 次），GitGate 只负责连通，不改变 GitHub 的鉴权与限流策略。
- **内置种子 IP 会过时**：GitHub 会调整边缘 IP，DoH 仍会补充最新解析；也可在 `config.json` 的 `extra_seeds` 或设置页自定义映射中手动加入实测可用的 IP。
- **仅面向 Windows 10/11 x64**：核心库、CLI 与代理逻辑为跨平台 Rust 代码，但系统代理读写与通知使用 Win32 API（`windows-sys`）；非 Windows 平台编译时系统代理功能会提示不支持。

---

## 7. 文档

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)：模块划分、请求处理流程、探测与评分、状态管理、系统代理备份恢复与持久化设计。

---

## 8. 目录结构

```text
gitgate\
├─ Cargo.toml / build.rs            Rust 工程与 Windows 图标嵌入
├─ src\
│  ├─ lib.rs                        库入口（供两个 bin 与测试复用）
│  ├─ main.rs                       桌面端入口（CPUI + tokio 运行时 + 应用日志）
│  ├─ bin\gitgate-cli.rs            命令行：run / probe / test
│  ├─ ui.rs                         CPUI 原生界面（约 1650 行，5 个页签）
│  ├─ state.rs                      应用状态：启停隧道、配置热更新、系统代理接管、关闭清理
│  ├─ engine.rs                     线路引擎：分组、候选生成、DoH 刷新、并发探测、请求日志与统计
│  ├─ domains.rs                    域名分类规则与 8 个内置线路组的种子 IP / 探测路径 / 可接受状态码
│  ├─ pool.rs                       候选 IP 池：来源合并、健康状态、评分排序、冷却
│  ├─ proxy.rs                      本地 HTTP 代理：CONNECT 隧道、明文转发、换线、/pac 与说明页、字节转发与统计
│  ├─ pac.rs                        非全局模式 PAC 脚本生成与规则一致性测试
│  ├─ tls_http.rs                   TLS 探测客户端（rustls）、HTTP HEAD 响应解析、DoH 之外的系统解析
│  ├─ doh.rs                        DoH（JSON）客户端
│  ├─ sysproxy.rs                   Windows 系统代理注册表读写（全局 ProxyServer / 非全局 AutoConfigURL）、备份与通知
│  ├─ config.rs / util.rs           配置模型（含 SystemProxyMode）与工具函数
├─ tests\proxy_integration.rs       6 项端到端代理集成测试
├─ assets\                          图标（png / ico / rgba）
├─ scripts\make-icon.ps1 · build.ps1
├─ docs\ARCHITECTURE.md
├─ shots\                           实机截图
└─ dist\                            GitGate\ 发布目录与 GitGate-1.1.0-win64.zip
```
