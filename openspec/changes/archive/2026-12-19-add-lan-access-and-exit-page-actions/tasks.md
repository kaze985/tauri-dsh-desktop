## 1. Rust 可测逻辑（TDD：先红后绿）

- [x] 1.1 先写失败测试：局域网 IPv4 选择 `pick_lan_ipv4` 只接受 RFC1918 私有地址，过滤回环/链路本地/公网/未指定，无候选返回 `None`；`cargo test` 确认失败（E0425）
- [x] 1.2 实现局域网 IPv4 发现（UDP 默认路由探测）与选择，`cargo test` 通过
- [x] 1.3 先写失败测试：`apply_bind_to_profile_patch`（更新现有 webserver 条目的 host/port 且保留 compression 等其余行；无 webserver 条目时在顶部插入 `dsh-desktop lan-bind block`；识别并重命名旧 `remote-web-ui` 块标记；结构不可识别返回 `None`）、`build_overlay(host, port)` 生成 `--patch` YAML、`lan_url_from_auth_url(auth_url, lan_ip)` 替换主机并保留端口/token/路径、`spawn_args` 含 `--patch/--host/--port/--no-open`；`cargo test` 确认失败（E0425）
- [x] 1.4 实现 profile 配置更新（含按 `DSH_HOME` 定位文件与失败回退 overlay）、LAN URL 派生、启动参数构造；`cargo test` 通过
- [x] 1.5 先写失败测试：`Prefs` 旧 JSON 缺 `lan_access` 字段时反序列化为 `true`，显式 `false` 保持 `false`；`cargo test` 确认失败（E0609）
- [x] 1.6 实现 `Prefs.lan_access` 与默认值；`cargo test` 通过
- [x] 1.7 先写失败测试：`port_busy_on(host, port)` 对 `127.0.0.1` 与局域网地址两种监听都能正确探测；`cargo test` 确认失败（E0061）
- [x] 1.8 泛化端口探测到 `(host, port)`；`cargo test` 通过

## 2. 服务生命周期与开关接线（Rust）

- [x] 2.1 `AppState` 增加 `bind_addr`、`lan_url`；启动序列每轮计算绑定地址（`prefs.lan_access` + `pick_lan_ipv4`，无则 `127.0.0.1`），把绑定地址写进 `~/.dsh` profile 配置（失败则 overlay 回退），预检/就绪/导航均用绑定地址
- [x] 2.2 托盘菜单加 `CheckMenuItem`「局域网访问」（初始勾选读 prefs；点击持久化并重启服务）与「复制局域网地址」（写剪贴板；无地址时提示且不覆盖剪贴板）
- [x] 2.3 新增命令 `copy_lan_url`、`get_lan_url` 与 `dismiss_close`（服务存活回 `web_url`，否则回 `#stopped`）；退出页重启复用 `retry_startup`
- [x] 2.4 确认升级/重试/崩溃恢复路径仍使用当前绑定地址并保持原有语义（`update.rs` 走 `startup_sequence`，watchdog 未变）

## 3. 退出页面 UI

- [x] 3.1 `index.html` 的 `#view-close` 增加右上角 × 按钮、「重启服务」按钮、局域网地址行 + 「复制地址」按钮（无 LAN 地址时该行隐藏）
- [x] 3.2 `main.ts` 绑定：× → `dismiss_close`；重启 → `retry_startup`；复制 → `copy_lan_url` 并给“已复制”反馈；打开关闭页时 invoke `get_lan_url` 刷新地址行
- [x] 3.3 `styles.css` 增加 × 按钮（绝对定位在卡片右上角，`aria-label="返回主页面"`）与地址行/复制按钮样式，保持现有深色风格
- [x] 3.4 `cargo test` 全绿（21 passed）、`npm run build`（tsc + vite）通过、`cargo build` 通过

## 4. 文档与实机验证

- [x] 4.1 README 更新：局域网访问默认开启与托盘开关、退出页新按钮、局域网 URL 需带 token、开启时 127.0.0.1:3080 不可用、防火墙与多网卡说明、`~/.dsh` 配置改动说明
- [x] 4.2 隔离 `DSH_HOME` 实机验证：真实 `cordis.patch.yml` 经 `apply_bind_to_profile_patch` 改写后由 `dsh web --dump-config` 识别为 `host: 192.168.7.210, port: 3097`（compression 保留）；起 dsh 后仅监听 `192.168.7.210:3097`，输出带 token 的 LAN URL，`/?token=` 认证 303→200，`127.0.0.1:3097` 不可达
- [x] 4.3 退出页布局验证：构建产物 `dist` 打开 `#close-dialog`，运行时填入局域网地址行，尺寸检查（卡片 480px 无横向溢出、三按钮/地址行/× 均在卡片内、× 位于右上角 32×32），After 截图确认
- [ ] 4.4 重启已安装的 DSH Desktop（重新打包/安装）后完整实机验证：托盘开关切换绑定地址与偏好跨重启保留、退出页「重启服务」/×/复制在真实 Tauri 进程中生效（当前会话正运行在旧版已安装应用的 dsh 进程上，无法在本会话内重启该应用，留给用户重启后确认）
