# DSH Desktop

Windows 桌面客户端，用 Tauri 2 薄壳封装 [DeepSeek Harness (DSH)](https://www.npmjs.com/package/@deepseek-ai/dsh)：双击图标即启动 `dsh web`，关窗可选托盘驻留，退出时杀干净整个进程树。

## 设计

- **薄壳路线**：WebView 就绪后导航到 dsh 打印的认证 URL（`http://<绑定地址>:3080/?token=...`），不内嵌任何 DSH UI，SSH/任务看板等插件生态免费继承。
- **全局 npm 安装 dsh**（不走 npx）：npx 按 spec 分哈希缓存，"裸包名"会永停旧版、手动更新喂不到客户端；全局安装使"当前版本"成为唯一事实。
- 生命周期：解析绑定地址（局域网访问开启且有私有 IPv4 时用局域网 IP，否则 `127.0.0.1`）→ 把 host/port 写进 `~/.dsh/profiles/web/cordis.patch.yml` 的 webserver 条目（写不了时回退为 `--patch` overlay）→ 端口预检 → `dsh web --host <绑定地址> --port 3080 --no-open`（CREATE_NO_WINDOW；`--no-open` 阻止 dsh 拉起默认浏览器，否则会出现 WebView 与浏览器双窗口）→ TCP 轮询就绪（300ms × 30s）→ 导航；退出统一 `taskkill /PID <pid> /T /F` 杀进程树。
- 托盘菜单：显示主窗口 / 局域网访问（勾选开关，默认开，切换自动重启服务） / 复制局域网地址 / 检查更新 / 重置关闭行为 / 退出。
- 关窗确认页：最小化到托盘 / 退出程序 / 重启服务（重启 dsh 并回主界面） / 右上角 ×（返回主页面） / 局域网访问地址展示与复制。
- 更新检查：后台比对 `dsh --version` 与 `npm view @deepseek-ai/dsh version`，用户确认后**先停掉 dsh 服务**（等端口释放，避免 Windows 下运行中的 `dsh-cua-windows.exe` 锁住 npm 要替换的包目录）→ `npm i -g`（捕获 stdout/stderr/退出码，遇 EBUSY/EPERM 文件锁最多重试 2 次）→ 重启服务；失败时按 npm 输出区分「文件被占用 / 无权限 / 网络 / 版本不存在 / 磁盘不足 / 超时」等原因并把 npm 错误摘要显示在失败页，不再一律提示网络。断网静默跳过。
 - 服务日志：dsh 的 stdout/stderr 全程写入 `%LOCALAPPDATA%\com.dsh.desktop\logs\dsh-service.log`（每次启动把上一次的轮转为 `dsh-service.prev.log`，token 参数已打码）；`dsh 服务意外退出` 页面会显示退出码、stderr 末尾与最近一条错误摘要，并提供「打开日志」按钮。
- 单实例：tauri-plugin-single-instance，二次启动聚焦已有窗口。

## 局域网访问

默认开启：启动时按默认路由网卡发现局域网私有 IPv4（RFC1918），把 `~/.dsh/profiles/web/cordis.patch.yml` 里 webserver 的 `host`/`port` 改成该地址和 `3080`（旧 `remote-web-ui` 残留的固定 `127.0.0.1` 块会被原地更新并改标记；其余配置保留），然后 dsh 绑定 `http://<局域网IP>:3080`。

- **访问方式**：同一局域网里的手机/其他电脑浏览器打开退出页面或托盘「复制局域网地址」给出的完整地址 `http://<局域网IP>:3080/?token=<token>`。token 每次启动都会变，所以要用当前运行实例给出的地址。
- **本机地址变化**：局域网访问开启时 dsh 只监听局域网 IP，`http://127.0.0.1:3080` 不再可用，桌面窗口也改用局域网地址；从托盘取消勾选「局域网访问」会自动重启 dsh 并恢复 `127.0.0.1:3080`。
- **安全提示**：绑定局域网地址意味着同一网络内拿到带 token 地址的人可以完整使用 DSH（含执行能力）；只在你信任的网络里开启，公共 Wi-Fi 下请从托盘关闭。传输是明文 HTTP。
- **回退**：关闭开关、或找不到可用私有 IPv4（如只有 169.254 链路本地地址/公网地址/VPN 默认路由）时回退 `127.0.0.1:3080`。配置文件缺失或不可写时，本次启动改用应用配置目录下的 `--patch` overlay 兜底。
- **防火墙**：局域网设备要连进来，需要 Windows 防火墙允许运行 dsh 的 `node.exe` 入站 TCP 3080（本机已有 Node.js JavaScript Runtime 的 Private/Public 放行规则）。
- **多网卡/VPN**：以系统默认路由的网卡地址为准；如果默认路由是 VPN 或地址不是 RFC1918 私有地址，会回退到回环。换网后重启服务（退出页「重启服务」或托盘开关）即可重新绑定。

## 开发

前置：Node 18+、npm、Rust stable-msvc、Visual Studio Build Tools（C++ 工作负载）、Windows WebView2。

```bash
npm install
npm run tauri dev      # 开发模式（前端 Vite 在 1420）
```

## 打包

本机网络直连 GitHub release 资产会被重置（WiX/NSIS 下载超时），打包时走镜像：

```bash
TAURI_BUNDLER_TOOLS_GITHUB_MIRROR=https://gh-proxy.com/https://github.com npm run tauri build
```

产物：`src-tauri/target/release/bundle/` 下的 NSIS exe 与 MSI。

## 测试

```bash
cd src-tauri && cargo test   # 33 个测试：版本比较 ×3、局域网 IPv4 选择、profile 绑定改写、overlay、LAN URL 派生、启动参数、偏好默认值、按地址端口预检、进程树杀死、服务日志/打码/ANSI 清理/错误摘要、命令输出捕获与超时终止、升级失败原因归类（EBUSY/权限/网络/版本/磁盘/超时）
```

## 验收（DoD）

1. 双击安装 → 启动「DSH Desktop」→ loading → 进入 DSH UI（需 3080 空闲）。
2. 点 X → 询问【退出程序 / 最小化到托盘 / 重启服务】，右上角 × 可返回主页面；勾选「不再询问」后行为被记忆；托盘菜单「重置关闭行为」可恢复询问。
3. 退出后 `tasklist` 无残留 node/dsh，3080 已释放。
4. 二次启动时聚焦已有窗口（单实例）。
5. 托盘「检查更新」：最新版提示"已是最新"；断网时静默跳过不影响启动。
6. 局域网访问默认开启：dsh 监听 `<局域网IP>:3080`，退出页显示带 token 的局域网地址并可复制，托盘「复制局域网地址」同样可用；同网设备浏览器能打开该地址。
7. 退出页「重启服务」重启 dsh 后回到主界面；托盘取消「局域网访问」后 dsh 回到 `127.0.0.1:3080` 且偏好跨重启保留。

## 变更管理

OpenSpec（spec-driven）：提案与任务见 `openspec/changes/add-lan-access-and-exit-page-actions/`。
