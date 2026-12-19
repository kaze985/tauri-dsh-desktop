## Context

- 现状：`service.rs` 通过 `cmd /C dsh web --host 127.0.0.1 --port 3080 --no-open` 启动 dsh，`port_busy_on(port)` 只探测 `127.0.0.1:3080`；`lib.rs` 从 stdout 捕获 `dsh web: <url>`（含 `?token=`）后导航，`navigate_shell` 负责本地状态页（loading/error/setup/stopped/close-dialog）；`prefs.rs` 把 `close_action` 存到 `%APPDATA%` 下的 `prefs.json`；`index.html` 的 `#view-close` 是「关闭 DSH Desktop？」确认页。
- dsh 0.3.0-rc.4 事实（已在本机验证）：`dsh web --help` 明确拒绝通配符 `--host`，只接受一个本机网卡 IPv4；`--patch <path>` 覆盖层在 profile 层之后应用（`--dump-config` 验证）；本机用户 profile `~/.dsh/profiles/web/cordis.patch.yml` 顶部有已卸载插件 `remote-web-ui` 残留的 lan-bind 块，把 `webserver.config.host/port` 钉在 `127.0.0.1:3080`，会覆盖 CLI 的 `--host/--port`。用户确认直接改 `~/.dsh` 配置绑定局域网 IP。
- 已实测：把 dsh 绑到 `192.168.7.210:3099` 时输出 `dsh web: http://192.168.7.210:3099/?token=...`；`curl` 访问 `http://192.168.7.210:3099/` 得 401，带 token 得 303 → 200；本机 Windows 防火墙对 `D:\nvm\v24.15.0\node.exe` 已有 Private/Public 入站 TCP 允许规则。
- 应用进程 `tauri-dsh-desktop.exe` 没有任何防火墙入站允许规则，因此不宜在应用内做 LAN 转发器（会被入站防火墙静默拦截）。

## Goals / Non-Goals

**Goals:**
- 默认开启局域网访问：dsh 自身绑定默认路由网卡的局域网 IPv4；无可用地址时回退 `127.0.0.1`。
- 通过更新 `~/.dsh/profiles/web/cordis.patch.yml` 的 webserver host/port 来改绑定地址（含清理旧 `remote-web-ui` 块里的固定值）；配置文件不可用时用临时 `--patch` 覆盖层兜底。
- 托盘可开关并持久化；切换后重启 dsh 使绑定生效。
- 退出页面（关窗确认页）新增重启、× 返回主页面、局域网地址展示与复制。
- 可测的 Rust 纯逻辑配 TDD 单测。

**Non-Goals:**
- 不在 Tauri 进程内做 TCP/HTTP 反向代理（防火墙限制），不做 HTTPS/TLS。
- 不改 dsh-remote-bridge（`/ios/v1` 手机 App 通道）及其 `lanBind`。
- 不做公网暴露、UPnP、防火墙规则管理。
- 不把 127.0.0.1 与局域网地址同时暴露（dsh 拒绝通配符绑定）。

## Decisions

1. **由 dsh 自身绑定 LAN IPv4，而不是应用内转发。** `dsh web --host <lan-ip>` 是 dsh 官方支持的方式，且 node.exe 已有防火墙入站规则；应用内转发器虽可用 `--trusted-host` 方案（已实测 3096 端口通过），但 `tauri-dsh-desktop.exe` 无入站放行规则，局域网设备会连不上。
2. **绑定地址写进 `~/.dsh` profile 配置（用户指定）。** 定位 `DSH_HOME`（环境变量，否则 `%USERPROFILE%\.dsh`）下的 `profiles/web/cordis.patch.yml`，对 `- id: webserver` 条目的 `config.host`/`config.port` 做最小行级更新（保留 compression 等其他配置）；文件里没有 webserver 条目时在文件顶部插入 `dsh-desktop lan-bind block`；旧 `remote-web-ui lan-bind block` 的注释标记改名为 `dsh-desktop` 标记。不整体重写文件、不动其他条目。配置文件缺失/不可写/结构无法识别时，回退为在应用配置目录写临时 overlay 并给 dsh 传 `--patch <file>`（已实测有效）。
3. **局域网 IPv4 发现用 std-only UDP 默认路由探测**：`UdpSocket::bind("0.0.0.0:0")` → `connect(("8.8.8.8", 80))` → `local_addr()`；只接受 RFC1918 私有 IPv4（10/8、172.16/12、192.168/16），拒绝回环、链路本地、公网、未指定地址；失败则 `None` 回退 loopback。选择逻辑抽成纯函数 `pick_lan_ipv4(candidates)` 便于单测。已知限制：VPN 改默认路由时会选到 VPN 网卡地址（非私有则直接回退）。
4. **每次启动尝试（Boot/Retry/Upgrade/托盘切换/退出页重启）重新计算绑定地址**并写入 `AppState.bind_addr` 与 `AppState.lan_url`；`service::port_busy_on(host, port)` 泛化为按绑定地址探测；就绪轮询与导航 URL 使用同一地址。`spawn_dsh_on(host, port, overlay)` 统一构造参数：`cmd /C dsh web [--patch <overlay>] --host <host> --port 3080 --no-open`。
5. **LAN URL 派生为纯函数** `lan_url_from_auth_url(auth_url, lan_ip)`：仅替换 host，保留端口、路径与 `?token=`；`lan_url` 只在绑定地址是 LAN IPv4 且拿到带 token 的认证 URL 时写入 `AppState`，否则为 `None`。`web_url`（导航用）直接取 dsh 打印的认证 URL。
6. **退出页动作**：`×` 调用新命令 `dismiss_close`（服务存活 → 导航到 `web_url`；否则 `#stopped`），不退出、不隐藏窗口；「重启服务」复用现有 `retry_startup`（杀旧进程树 → 完整 `startup_sequence` → 就绪后导航）；「复制」调用新命令 `copy_lan_url`。
7. **剪贴板写入放在 Rust 侧**：用 `cmd /C clip` 的标准输入写入（Windows 自带，不新增依赖）；供退出页复制按钮与托盘「复制局域网地址」共用；无 LAN 地址时托盘弹出提示且不覆盖剪贴板。
8. **托盘开关**：`CheckMenuItem`「局域网访问」，初始勾选读 `prefs.lan_access`；点击后写偏好、更新勾选状态并调用 `retry_startup`（切回 loopback 或 LAN）。
9. **偏好兼容**：`Prefs` 增加 `#[serde(default = "default_true")] pub lan_access: bool`，旧 `prefs.json` 缺字段时读为 `true`。
10. **TDD 策略**：先写失败测试再实现。测试命令：`cd src-tauri && cargo test`。覆盖：`pick_lan_ipv4` 过滤/回退、`apply_bind_to_profile_patch` 改写 host/port/插入/保留其余配置/旧块标记、`build_overlay` 内容、`lan_url_from_auth_url` 替换主机并保留 token、`spawn_args` 构造（含/不含 overlay）、`Prefs` 缺字段默认 `true`、`port_busy_on(host, port)` 对 loopback 与局域网地址两种绑定。

## Risks / Trade-offs

- [改 `~/.dsh` 配置会影响手动运行的 `dsh web`] → 这是用户明确选择；关闭托盘开关会把 host/port 写回 `127.0.0.1:3080`。只改 webserver 的 host/port 两个字段，其余配置原样保留。
- [LAN 模式下 `127.0.0.1:3080` 不再可用，依赖回环的 DSH 插件（如 remote-bridge 的仅回环路由）可能不可用] → 托盘开关可一键切回 127.0.0.1；README 说明该行为变化。
- [DHCP 换 IP / 切网卡后运行中的绑定失效] → 每次启动/重启重新发现地址并写回 profile；退出页重启与托盘开关都能重新绑定。
- [其他机器 Windows 防火墙可能拦 node.exe 入站] → README 提示首次使用需放行 node.exe/3080；本机已验证已有放行规则。
- [dsh 版本不支持 `--patch`] → 仅回退路径使用；当前 0.3.0-rc.4 已验证；README 标注。
- [多网卡/VPN 默认路由选择非期望网卡] → 以默认路由网卡为准，且只接受 RFC1918 私有地址；局限记录在 README。
- [profile 文件结构异常导致行级更新失败] → `apply_bind_to_profile_patch` 返回 `None` 时走 `--patch` overlay 回退，启动不被阻塞。
- [token 出现在退出页/剪贴板] → 仅本地 shell 页面显示，复制是用户显式动作；token 每次启动轮换。

## Migration Plan

- 无数据迁移：旧 `prefs.json` 缺 `lan_access` 自动视为 `true`；`cordis.patch.yml` 的旧 `remote-web-ui` 块在首次启动时被更新为当前地址并改标记。
- 回滚：取消勾选托盘「局域网访问」即回到 127.0.0.1；或回退到上一版本（会忽略 `lan_access` 字段，旧块保持最后写入的地址）。
