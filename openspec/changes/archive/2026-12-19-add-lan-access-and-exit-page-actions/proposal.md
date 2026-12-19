## Why

DSH Desktop 目前只把 `dsh web` 绑定在回环地址 `127.0.0.1:3080`，同一局域网里的手机、平板和其他电脑无法打开 DSH Web UI。同时，关窗确认页只有“退出程序 / 最小化到托盘”：误触关窗后想回到主界面只能退出重开，想重启 dsh 服务也只能退出整个应用，或绕到托盘再操作。

## What Changes

- 新增 **局域网访问**（默认开启，托盘可开关）：
  - 启动时发现本机默认路由网卡的局域网 IPv4，并把该地址写入用户 `~/.dsh/profiles/web/cordis.patch.yml` 中 webserver 的绑定配置（把旧 `remote-web-ui` 残留的固定 `127.0.0.1` 块改成当前地址）；配置文件缺失或无法写入时回退到临时 `--patch` 覆盖层。
  - 端口预检、就绪探测与窗口导航都以当前绑定地址为准；找不到可用局域网 IPv4 时自动回退到 `127.0.0.1:3080`。
  - **行为变化**：局域网访问开启时 dsh 只监听局域网 IPv4，`http://127.0.0.1:3080` 不再可用，桌面窗口改用局域网地址；关闭开关后恢复回环绑定。
  - 托盘菜单新增可勾选的「局域网访问」（偏好持久化，切换自动重启服务）与「复制局域网地址」。
- 关窗确认页（退出页面）：
  - 新增「重启服务」按钮：重启 dsh 服务，就绪后回到主界面。
  - 新增右上角 ×：关闭确认页并回到主页面（服务存活回 DSH Web UI，服务不可用回“服务已停止”页）。
  - 显示当前带 token 的局域网访问地址与「复制」按钮（局域网访问未生效时隐藏）。
- 偏好文件新增 `lan_access`（默认 `true`，旧偏好文件缺该字段时同样视为 `true`）。

## Capabilities

### New Capabilities

- `lan-access`: 局域网访问的地址发现、绑定选择、持久化开关、访问地址派生与复制。

### Modified Capabilities

- `server-lifecycle`: 端口预检与就绪探测改为针对当前绑定地址；新增关窗确认页重启服务的生命周期行为。
- `tray-and-close`: 关窗确认页新增重启、返回主页面与局域网地址展示；托盘菜单新增局域网访问开关与复制局域网地址。

## Impact

- 代码：`src-tauri/src/service.rs`、`src-tauri/src/lib.rs`、`src-tauri/src/state.rs`、`src-tauri/src/prefs.rs`、`index.html`、`src/main.ts`、`src/styles.css`、`README.md`。
- 依赖：无新增 npm/Cargo 依赖（局域网 IPv4 发现用标准库 UDP 路由探测；剪贴板用 Windows 自带 `clip.exe`）。
- 运行环境：主路径直接改 `~/.dsh/profiles/web/cordis.patch.yml`；仅当该文件缺失或不可写时才需要 dsh 支持 `--patch` 回退（当前 0.3.0-rc.4 已验证）。绑定局域网地址要求 Windows 防火墙放行 `node.exe` 入站 TCP（本机已有 Node.js JavaScript Runtime 规则）。
- 用户数据：应用偏好 JSON 增加 `lan_access` 字段；每次启动/切换时把当前绑定地址写回 `~/.dsh/profiles/web/cordis.patch.yml` 的 webserver host/port（保留其余配置项）；不删除用户其他 DSH 配置。