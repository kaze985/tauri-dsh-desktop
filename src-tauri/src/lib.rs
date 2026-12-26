mod prefs;
mod service;
mod state;
mod update;

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use prefs::CloseAction;
use serde::Serialize;
use state::{AppState, StoppedInfo};
use tauri::menu::{CheckMenuItem, Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, RunEvent, WindowEvent};
use tauri_plugin_dialog::DialogExt;

pub enum StartKind {
    Boot,
    Retry,
    Upgrade,
}

#[derive(Clone, Serialize)]
struct ShellStatus {
    phase: &'static str,
    code: Option<&'static str>,
    message: Option<String>,
    detail: Option<String>,
    log_path: Option<String>,
}

/// Push a shell state (with optional crash detail and log path) to the local
/// frontend page.
fn emit_full(
    app: &AppHandle,
    phase: &'static str,
    code: Option<&'static str>,
    message: Option<String>,
    detail: Option<String>,
    log_path: Option<String>,
) {
    let payload = ShellStatus {
        phase,
        code,
        message,
        detail,
        log_path,
    };
    eprintln!(
        "[shell] phase={phase}{}",
        code.map(|c| format!(" code={c}")).unwrap_or_default()
    );
    let _ = app.emit("shell://status", payload);
}

/// Push a shell state to the local frontend page.
fn emit(app: &AppHandle, phase: &'static str, code: Option<&'static str>, message: Option<String>) {
    emit_full(app, phase, code, message, None, None);
}

fn log_path_of(log: &service::ServiceLog) -> Option<String> {
    log.path().map(|p| p.to_string_lossy().into_owned())
}

fn pct(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Navigate the main window back to the local shell page with a state hash.
/// In dev this is the Vite dev server; in release it is the bundled assets
/// served on the tauri.localhost origin.
fn navigate_shell(app: &AppHandle, hash: &str) {
    if let Some(w) = app.get_webview_window("main") {
        let url = if cfg!(debug_assertions) {
            app.config()
                .build
                .dev_url
                .clone()
                .map(|d| format!("{d}/#{hash}"))
        } else {
            Some(format!("http://tauri.localhost/#{hash}"))
        };
        if let Some(u) = url.and_then(|s| tauri::Url::parse(&s).ok()) {
            let _ = w.navigate(u);
        }
    }
}

/// Navigate to the shell error page. `detail` (optional diagnostic output)
/// travels in the hash so it survives the navigation and is shown in the
/// error card's log area.
fn navigate_shell_error(app: &AppHandle, code: &str, message: &str, detail: Option<&str>) {
    let mut hash = format!("error?code={}&message={}", pct(code), pct(message));
    if let Some(detail) = detail.filter(|d| !d.is_empty()) {
        hash.push_str(&format!("&detail={}", pct(detail)));
    }
    navigate_shell(app, &hash);
}

fn show_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        restore_content(app, &w);
    }
}

/// When the window returns from the tray it may still be showing a local
/// shell page (close dialog etc.). Route it back to the service UI when the
/// service is alive, otherwise to the stopped page.
fn restore_content(app: &AppHandle, w: &tauri::WebviewWindow) {
    let Ok(url) = w.url() else { return };
    let url = url.to_string();
    let is_shell = if cfg!(debug_assertions) {
        app.config()
            .build
            .dev_url
            .clone()
            .map(|d| url.starts_with(&d.to_string()))
            .unwrap_or(false)
    } else {
        url.starts_with("http://tauri.localhost")
    };
    if !is_shell {
        return;
    }
    let alive = app.state::<AppState>().pid.lock().unwrap().is_some();
    if alive {
        // Navigate to the authenticated URL (with ?token=) when we have it,
        // falling back to the clean URL otherwise.
        let target = app
            .state::<AppState>()
            .web_url
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| {
                let bind = *app.state::<AppState>().bind_addr.lock().unwrap();
                service::service_url(bind, service::PORT)
            });
        if let Ok(url) = tauri::Url::parse(&target) {
            let _ = w.navigate(url);
        }
    } else {
        navigate_shell(app, "stopped");
    }
}

/// Kill the tracked dsh process tree (idempotent; called on every exit path).
fn shutdown_service(app: &AppHandle) {
    let state = app.state::<AppState>();
    let pid = {
        let mut g = state.pid.lock().unwrap();
        g.take()
    };
    if let Some(pid) = pid {
        service::kill_tree_by_pid(pid);
    }
}

fn exit_app_impl(app: &AppHandle) {
    let state = app.state::<AppState>();
    state.shutting_down.store(true, Ordering::SeqCst);
    shutdown_service(app);
    app.exit(0);
}

/// Full startup sequence: dsh check -> bind address selection -> profile sync
/// -> port precheck -> spawn -> readiness poll -> navigate to the service UI.
/// Emits shell states along the way.
pub async fn startup_sequence(app: &AppHandle, _kind: StartKind) {
    emit(app, "loading", None, Some("正在启动 dsh 服务…".to_string()));

    if service::dsh_version().is_none() {
        emit(app, "setup", None, None);
        return;
    }

    // Resolve the bind address for this run: LAN IPv4 when enabled and
    // available, otherwise loopback.
    let lan_enabled = app.state::<AppState>().prefs.lock().unwrap().lan_access;
    let bind_addr = if lan_enabled {
        service::discover_lan_ipv4().unwrap_or(service::LOOPBACK)
    } else {
        service::LOOPBACK
    };
    {
        let state = app.state::<AppState>();
        *state.bind_addr.lock().unwrap() = bind_addr;
        *state.lan_url.lock().unwrap() = None;
    }
    if bind_addr != service::LOOPBACK {
        eprintln!(
            "[shell] LAN access on: binding dsh web to {bind_addr}:{}",
            service::PORT
        );
    } else if lan_enabled {
        eprintln!("[shell] LAN access on but no usable LAN IPv4 found; falling back to 127.0.0.1");
    }

    // Apply the bind address to the dsh web profile (a stale lan-bind block
    // there pins host/port). Fall back to a --patch overlay only when the
    // profile file cannot be edited.
    let overlay = if service::apply_profile_bind(bind_addr, service::PORT) {
        None
    } else {
        eprintln!("[shell] could not update dsh web profile; using --patch overlay fallback");
        app.path()
            .app_config_dir()
            .ok()
            .and_then(|dir| service::write_overlay(&dir, bind_addr, service::PORT))
    };

    if service::port_busy_at(bind_addr) {
        emit(
            app,
            "error",
            Some("port-occupied"),
            Some(format!(
                "{bind_addr}:{} 端口已被占用。请先关闭占用该端口的程序，然后重试。",
                service::PORT
            )),
        );
        return;
    }

    // Capture dsh stdout/stderr for the whole run, rotating the previous run
    // to dsh-service.prev.log. Without this the shell discarded the only copy
    // of a fatal diagnostic (dsh's fail-loud handler writes to stderr).
    let log = service::ServiceLog::create(
        app.path()
            .app_log_dir()
            .ok()
            .map(|dir| dir.join("dsh-service.log")),
    );
    log.note(&format!(
        "launch: {}",
        service::spawn_args(bind_addr, service::PORT, overlay.as_deref()).join(" ")
    ));
    {
        let state = app.state::<AppState>();
        *state.service_log.lock().unwrap() = Some(log.clone());
        *state.last_stopped.lock().unwrap() = None;
    }

    let mut child = match service::spawn_dsh_on(bind_addr, service::PORT, overlay.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            log.note(&format!("spawn failed: {e}"));
            emit(
                app,
                "error",
                Some("spawn-failed"),
                Some(format!("无法启动 dsh：{e}")),
            );
            return;
        }
    };

    // Capture dsh web's authenticated URL (with ?token=) from its stdout and
    // tee both streams into the service log. Newer dsh versions require the
    // token query param to load the UI.
    {
        let state = app.state::<AppState>();
        *state.web_url.lock().unwrap() = None;
        if let Some(out) = child.stdout.take() {
            service::spawn_stdout_reader(out, state.web_url.clone(), log.clone());
        }
        if let Some(err) = child.stderr.take() {
            service::spawn_stderr_reader(err, log.clone());
        }
    }

    let deadline = Instant::now() + Duration::from_secs(service::READY_TIMEOUT_SECS);
    let mut ready = false;
    while Instant::now() < deadline {
        if service::port_busy_at(bind_addr) {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(service::POLL_INTERVAL_MS)).await;
    }

    if !ready {
        service::kill_child_tree(&mut child);
        // Give the reader threads a moment to drain whatever dsh printed.
        tokio::time::sleep(Duration::from_millis(150)).await;
        log.note("dsh did not open its port within 30s; process killed");
        let tail = log.tail();
        let detail = if tail.is_empty() { None } else { Some(tail.join("\n")) };
        let mut message = "dsh 在 30 秒内未能就绪，请重试。".to_string();
        if let Some(summary) = service::summarize_failure(&tail) {
            message.push_str(&format!("\n{summary}"));
        }
        emit_full(
            app,
            "error",
            Some("startup-timeout"),
            Some(message),
            detail,
            log_path_of(&log),
        );
        return;
    }

    {
        let state = app.state::<AppState>();
        let mut g = state.pid.lock().unwrap();
        *g = Some(child.id());
        *state.last_stopped.lock().unwrap() = None;
    }

    emit(app, "ready", None, None);
    // Newer dsh authenticates the Web UI via ?token= in its printed URL;
    // wait briefly for it, then navigate there (fall back to the clean URL).
    let auth_url = {
        let state = app.state::<AppState>();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut found = None;
        loop {
            if let Some(u) = state.web_url.lock().unwrap().clone() {
                found = Some(u);
                break;
            }
            if Instant::now() > deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(service::POLL_INTERVAL_MS)).await;
        }
        found
    };
    let lan_url = if bind_addr != service::LOOPBACK {
        auth_url
            .as_deref()
            .filter(|u| u.contains("token="))
            .and_then(|u| service::lan_url_from_auth_url(u, bind_addr))
    } else {
        None
    };
    *app.state::<AppState>().lan_url.lock().unwrap() = lan_url;
    let target = auth_url.unwrap_or_else(|| service::service_url(bind_addr, service::PORT));
    if let Some(w) = app.get_webview_window("main") {
        if let Ok(url) = tauri::Url::parse(&target) {
            let _ = w.navigate(url);
        }
    }

    spawn_watchdog(app.clone(), child);
}

/// Watch the dsh process; on unexpected exit (not shutdown, not upgrade),
/// bring the window back to the local stopped page.
fn spawn_watchdog(app: AppHandle, mut child: std::process::Child) {
    let pid = child.id();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if let Ok(Some(status)) = child.try_wait() {
                let state = app.state::<AppState>();
                {
                    let mut g = state.pid.lock().unwrap();
                    // Only clear if it is still OUR child: a restart may have
                    // already replaced the pid with the new process.
                    if *g == Some(pid) {
                        *g = None;
                    }
                }
                let shutting = state.shutting_down.load(Ordering::SeqCst);
                let upgrading = state.upgrading.load(Ordering::SeqCst);
                let restarting = state.restarting.load(Ordering::SeqCst);
                if !shutting && !upgrading && !restarting {
                    let code = status.code();
                    let log = state.service_log.lock().unwrap().clone();
                    let tail = log.as_ref().map(|l| l.tail()).unwrap_or_default();
                    let summary = service::summarize_failure(&tail);
                    let log_path = log.as_ref().and_then(|l| log_path_of(l));
                    if let Some(log) = &log {
                        log.note(&format!(
                            "dsh exited unexpectedly (exit code {}); last error: {}",
                            code.map(|c| c.to_string()).unwrap_or_else(|| "unknown".into()),
                            summary.as_deref().unwrap_or("(none)")
                        ));
                    }
                    let mut message = match code {
                        Some(c) => format!("dsh 服务意外退出（退出码 {c}）。"),
                        None => "dsh 服务意外退出。".to_string(),
                    };
                    if let Some(c) = code {
                        if let Some(hint) = service::exit_code_hint(c) {
                            message.push_str(&format!("\n{hint}"));
                        }
                    }
                    if let Some(summary) = &summary {
                        message.push_str(&format!("\n{summary}"));
                    }
                    let detail = if tail.is_empty() {
                        None
                    } else {
                        Some(tail.join("\n"))
                    };
                    let info = StoppedInfo {
                        message: message.clone(),
                        detail: detail.clone(),
                        log_path: log_path.clone(),
                    };
                    *state.last_stopped.lock().unwrap() = Some(info);
                    emit_full(
                        &app,
                        "stopped",
                        Some("service-exited"),
                        Some(message),
                        detail,
                        log_path,
                    );
                    navigate_shell(&app, "stopped");
                }
                break;
            }
        }
    });
}

/// Restart the dsh service through the full startup sequence. Returns false
/// when a restart is already in flight (the request is ignored). A `loading_hash`
/// first routes the shell to a loading page; `delay_ms` gives that page time to
/// load and register its status listener before events start flowing.
fn begin_restart(app: &AppHandle, loading_hash: Option<&str>, delay_ms: u64) -> bool {
    let state = app.state::<AppState>();
    if state.restarting.swap(true, Ordering::SeqCst) {
        return false;
    }
    if let Some(hash) = loading_hash {
        navigate_shell(app, hash);
    }
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        if delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        }
        shutdown_service(&handle);
        startup_sequence(&handle, StartKind::Retry).await;
        handle
            .state::<AppState>()
            .restarting
            .store(false, Ordering::SeqCst);
    });
    true
}

#[tauri::command]
fn retry_startup(app: AppHandle) {
    begin_restart(&app, None, 0);
}

/// Current tokenized LAN access URL, if LAN access is active this run.
#[tauri::command]
fn get_lan_url(app: AppHandle) -> Option<String> {
    app.state::<AppState>().lan_url.lock().unwrap().clone()
}

/// Copy the current LAN access URL to the clipboard; false when unavailable.
#[tauri::command]
fn copy_lan_url(app: AppHandle) -> bool {
    let url = app.state::<AppState>().lan_url.lock().unwrap().clone();
    match url {
        Some(u) => service::set_clipboard(&u),
        None => false,
    }
}

/// Dismiss the close confirmation page and return to the main page
/// (service UI when alive, service-stopped page otherwise).
#[tauri::command]
fn dismiss_close(app: AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        restore_content(&app, &w);
    }
}

/// Report of the last unexpected dsh exit, for the stopped page after navigation.
#[tauri::command]
fn get_stopped_info(app: AppHandle) -> Option<StoppedInfo> {
    app.state::<AppState>().last_stopped.lock().unwrap().clone()
}

/// Open the current dsh service log in Notepad (fallback: default handler).
#[tauri::command]
fn open_service_log(app: AppHandle) -> bool {
    let path = app
        .state::<AppState>()
        .service_log
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|l| l.path().map(|p| p.to_path_buf()));
    let Some(path) = path else {
        return false;
    };
    if std::process::Command::new("notepad").arg(&path).spawn().is_ok() {
        return true;
    }
    std::process::Command::new("cmd")
        .args(["/C", "start", ""])
        .arg(&path)
        .spawn()
        .is_ok()
}

#[tauri::command]
fn exit_app(app: AppHandle) {
    exit_app_impl(&app);
}

#[tauri::command]
fn choose_close(app: AppHandle, action: String, remember: bool) {
    let state = app.state::<AppState>();
    let act = match action.as_str() {
        "exit" => CloseAction::Exit,
        "tray" => CloseAction::Tray,
        _ => CloseAction::Ask,
    };
    if remember {
        let mut p = state.prefs.lock().unwrap();
        p.close_action = act;
        prefs::save(&app, &p);
    }
    match act {
        CloseAction::Exit => exit_app_impl(&app),
        CloseAction::Tray => {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.hide();
            }
        }
        CloseAction::Ask => {}
    }
}

#[tauri::command]
fn install_dsh(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        emit(
            &app,
            "loading",
            None,
            Some("正在安装 dsh，可能需要几分钟…".to_string()),
        );
        let ok = service::run_wait("npm", &["i", "-g", "@deepseek-ai/dsh@latest"], 600);
        if ok {
            startup_sequence(&app, StartKind::Retry).await;
        } else {
            emit(
                &app,
                "error",
                Some("install-failed"),
                Some("dsh 安装失败，请检查网络后重试。".to_string()),
            );
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            show_window(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            retry_startup,
            exit_app,
            choose_close,
            install_dsh,
            get_lan_url,
            copy_lan_url,
            dismiss_close,
            get_stopped_info,
            open_service_log
        ])
        .setup(|app| {
            // Load persisted close behavior.
            let loaded = prefs::load(app.handle());
            {
                let state = app.state::<AppState>();
                *state.prefs.lock().unwrap() = loaded;
            }

            // Tray: show window / LAN access switch / copy LAN address /
            // check update / reset close behavior / exit.
            let lan_enabled = app.state::<AppState>().prefs.lock().unwrap().lan_access;
            let show_i = MenuItem::with_id(app, "show", "显示主窗口", true, None::<&str>)?;
            let lan_i = CheckMenuItem::with_id(
                app,
                "lan-access",
                "局域网访问",
                true,
                lan_enabled,
                None::<&str>,
            )?;
            let copy_lan_i =
                MenuItem::with_id(app, "copy-lan-url", "复制局域网地址", true, None::<&str>)?;
            let check_i = MenuItem::with_id(app, "check-update", "检查更新", true, None::<&str>)?;
            let reset_i =
                MenuItem::with_id(app, "reset-close", "重置关闭行为", true, None::<&str>)?;
            let quit_i = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
            let menu = Menu::with_items(
                app,
                &[&show_i, &lan_i, &copy_lan_i, &check_i, &reset_i, &quit_i],
            )?;
            let lan_item = lan_i.clone();
            let tray = TrayIconBuilder::with_id("main-tray")
                .icon(app.default_window_icon().expect("window icon").clone())
                .tooltip("DSH Desktop")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(move |app, event| match event.id.as_ref() {
                    "show" => show_window(app),
                    "lan-access" => {
                        let enabled = {
                            let state = app.state::<AppState>();
                            let mut p = state.prefs.lock().unwrap();
                            p.lan_access = !p.lan_access;
                            prefs::save(app, &p);
                            p.lan_access
                        };
                        let _ = lan_item.set_checked(enabled);
                        // Show the loading page, then re-run the startup
                        // sequence so the new bind address takes effect.
                        begin_restart(app, Some("restarting"), 600);
                    }
                    "copy-lan-url" => {
                        let url = app.state::<AppState>().lan_url.lock().unwrap().clone();
                        match url {
                            Some(u) => {
                                service::set_clipboard(&u);
                            }
                            None => {
                                app.dialog()
                                    .message("当前没有可用的局域网访问地址：局域网访问已关闭，或未检测到局域网 IPv4。")
                                    .show(|_| {});
                            }
                        }
                    }
                    "quit" => exit_app_impl(app),
                    "check-update" => {
                        let a = app.clone();
                        tauri::async_runtime::spawn(async move {
                            update::check_and_maybe_notify(a, true).await;
                        });
                    }
                    "reset-close" => {
                        let state = app.state::<AppState>();
                        {
                            let mut p = state.prefs.lock().unwrap();
                            p.close_action = CloseAction::Ask;
                            prefs::save(app, &p);
                        }
                        app.dialog()
                            .message("已重置：下次关闭窗口时将再次询问。")
                            .show(|_| {});
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_window(tray.app_handle());
                    }
                })
                .build(app)?;
            // The TrayIcon handle must stay alive for the app's lifetime,
            // otherwise dropping it (end of setup) may remove the icon.
            std::mem::forget(tray);

            // Startup sequence (slight delay lets the shell page register its
            // event listener before the first state is pushed).
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_millis(500)).await;
                startup_sequence(&handle, StartKind::Boot).await;
            });

            // Background update check (auto mode: silent on failure).
            let h2 = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_secs(8)).await;
                update::check_and_maybe_notify(h2, false).await;
            });

            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let state = window.state::<AppState>();
                if state.shutting_down.load(Ordering::SeqCst) {
                    return;
                }
                api.prevent_close();
                let action = state.prefs.lock().unwrap().close_action;
                match action {
                    CloseAction::Ask => navigate_shell(window.app_handle(), "close-dialog"),
                    CloseAction::Tray => {
                        let _ = window.hide();
                    }
                    CloseAction::Exit => exit_app_impl(window.app_handle()),
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            if let RunEvent::ExitRequested { .. } = event {
                shutdown_service(app_handle);
            }
        });
}
