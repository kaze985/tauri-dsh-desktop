//! Version management: registry check and user-confirmed upgrade.

use std::cmp::Ordering;
use std::net::Ipv4Addr;
use std::time::Duration;

use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};
use tokio::sync::oneshot;

use crate::service::{self, CommandOutput};

/// Per-attempt budget for `npm i -g` (the previous single-run limit).
const INSTALL_TIMEOUT_SECS: u64 = 600;
/// Extra attempts allowed when npm fails on a Windows file lock (EBUSY/EPERM):
/// one initial attempt plus up to this many retries.
const MAX_LOCK_RETRIES: u32 = 2;
const LOCK_RETRY_DELAY_MS: u64 = 1500;
/// How long to wait for the old dsh service to release its port (and with it
/// the package files it keeps mapped) after its process tree has been killed.
const SHUTDOWN_WAIT_MS: u64 = 10_000;
const SHUTDOWN_POLL_MS: u64 = 150;
/// Longest npm output excerpt shown on the failure page (characters).
const DETAIL_MAX_CHARS: usize = 800;
/// Most npm error lines kept for the failure detail.
const DETAIL_MAX_LINES: usize = 10;

/// Parse a dsh version string like "0.1.0-rc.7" into a comparable tuple.
/// The fourth element is true for a release and false for a prerelease;
/// per semver, a release sorts after prereleases of the same core version.
fn parse(s: &str) -> Option<(u64, u64, u64, bool, u64)> {
    let s = s.trim().trim_start_matches('v');
    let (core, pre) = match s.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (s, None),
    };
    let mut it = core.split('.');
    let maj: u64 = it.next()?.parse().ok()?;
    let min: u64 = it.next()?.parse().ok()?;
    let pat: u64 = it.next()?.parse().ok()?;
    let (is_release, pre_num) = match pre {
        None => (true, 0),
        Some(p) => {
            let digits: String = p.chars().filter(|c| c.is_ascii_digit()).collect();
            (false, digits.parse().ok()?)
        }
    };
    Some((maj, min, pat, is_release, pre_num))
}

pub fn compare(a: &str, b: &str) -> Ordering {
    match (parse(a), parse(b)) {
        (Some(x), Some(y)) => x.cmp(&y),
        _ => a.trim().cmp(b.trim()),
    }
}

/// Latest version published to the npm registry (None on any failure).
pub fn registry_latest() -> Option<String> {
    service::run_out("npm", &["view", "@deepseek-ai/dsh", "version"], 30)
}

pub fn installed_version() -> Option<String> {
    service::dsh_version()
}

/// Notify only when a newer version exists; silent on failure (auto mode),
/// or report the outcome (manual mode, invoked from the tray menu).
pub async fn check_and_maybe_notify(app: AppHandle, manual: bool) {
    let Some(installed) = installed_version() else {
        if manual {
            show_info(&app, "无法读取当前安装的 dsh 版本。");
        }
        return;
    };
    let Some(latest) = registry_latest() else {
        if manual {
            show_info(&app, "检查失败：无法访问 npm registry，请检查网络。");
        }
        return;
    };
    match compare(&installed, &latest) {
        Ordering::Less => {
            let (tx, rx) = oneshot::channel();
            app.dialog()
                .message(format!(
                    "发现新版本：{installed} → {latest}\n\n升级将重启 dsh 服务，进行中的会话会中断。"
                ))
                .title("DSH Desktop 更新")
                .buttons(MessageDialogButtons::OkCancelCustom(
                    "立即升级".into(),
                    "暂不".into(),
                ))
                .show(move |ok| {
                    let _ = tx.send(ok);
                });
            if rx.await.unwrap_or(false) {
                upgrade(&app, &latest).await;
            }
        }
        Ordering::Equal | Ordering::Greater => {
            if manual {
                show_info(&app, &format!("已是最新版本（{installed}）。"));
            }
        }
    }
}

fn show_info(app: &AppHandle, text: &str) {
    app.dialog().message(text).show(|_| {});
}

/// Wait until nothing is listening on `host:port`. Killing the service tree
/// closes its listening socket and releases the executable images mapped from
/// the package directory npm is about to replace.
async fn wait_for_port_free(host: Ipv4Addr, port: u16, timeout_ms: u64) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        if !service::port_busy_on(host, port) {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(SHUTDOWN_POLL_MS)).await;
    }
}

/// Why an `npm i -g` run failed, as far as its captured output tells us.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FailureKind {
    Timeout,
    FileLock,
    Permission,
    Network,
    NotFound,
    DiskFull,
    Unknown,
}

fn classify_output(out: &CommandOutput) -> FailureKind {
    if out.timed_out {
        return FailureKind::Timeout;
    }
    let text = out.combined().to_ascii_lowercase();
    let has = |needle: &str| text.contains(needle);
    if has("ebusy") || has("resource busy or locked") {
        FailureKind::FileLock
    } else if has("eperm")
        || has("eacces")
        || has("access is denied")
        || has("operation not permitted")
    {
        FailureKind::Permission
    } else if has("etimedout")
        || has("enotfound")
        || has("eai_again")
        || has("econnreset")
        || has("econnrefused")
        || has("socket hang up")
        || has("getaddrinfo")
        || has("network")
        || (has("request to ") && has("failed"))
    {
        FailureKind::Network
    } else if has("e404") || has("etarget") || has("notarget") || has("no matching version") {
        FailureKind::NotFound
    } else if has("enospc") || has("no space left") {
        FailureKind::DiskFull
    } else {
        FailureKind::Unknown
    }
}

/// Windows file locks (and transient permission denials) are worth another
/// attempt: an external dsh process may still be winding down, or antivirus
/// may briefly hold a freshly written file.
fn is_retryable_lock_failure(out: &CommandOutput) -> bool {
    matches!(
        classify_output(out),
        FailureKind::FileLock | FailureKind::Permission
    )
}

/// Pick the lines that explain an npm failure: npm's own `npm error ...`
/// lines (or legacy `npm ERR! ...`) when present, otherwise the tail of the
/// whole output. Capped so the failure page stays readable.
fn failure_detail(out: &CommandOutput) -> Option<String> {
    let combined = service::strip_ansi(&out.combined());
    let lines: Vec<&str> = combined
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        return None;
    }
    let error_lines: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| line.starts_with("npm error") || line.starts_with("npm ERR!"))
        .collect();
    let pool = if error_lines.is_empty() {
        lines
    } else {
        error_lines
    };
    let start = pool.len().saturating_sub(DETAIL_MAX_LINES);
    let excerpt = pool[start..].join("\n");
    if excerpt.trim().is_empty() {
        None
    } else {
        Some(service::truncate_chars(&excerpt, DETAIL_MAX_CHARS))
    }
}

/// Build the failure-page headline and detail from the last npm result, so the
/// page names the actual cause (file lock, permission, network, ...) instead
/// of blaming the network for every failure.
pub fn explain_failure(
    target: &str,
    out: Option<&CommandOutput>,
    port_freed: bool,
) -> (String, Option<String>) {
    let Some(out) = out else {
        return (
            format!("dsh 升级到 {target} 失败：无法启动 npm，请确认 Node.js 已安装并在 PATH 中。"),
            None,
        );
    };
    let mut message = match classify_output(out) {
        FailureKind::Timeout => format!(
            "dsh 升级到 {target} 失败：npm 安装超过 {} 分钟仍未完成，已终止。请检查网络后重试。",
            INSTALL_TIMEOUT_SECS / 60
        ),
        FailureKind::FileLock => format!(
            "dsh 升级到 {target} 失败：安装文件被其他进程占用（EBUSY）。请关闭其他正在运行的 dsh / dsh-cua-windows 进程后重试。"
        ),
        FailureKind::Permission => format!(
            "dsh 升级到 {target} 失败：没有权限改写全局安装目录（EPERM/EACCES）。请检查 npm 全局目录的权限后重试。"
        ),
        FailureKind::Network => format!(
            "dsh 升级到 {target} 失败：无法访问 npm registry，请检查网络或代理后重试。"
        ),
        FailureKind::NotFound => {
            format!("dsh 升级到 {target} 失败：npm registry 上没有该版本。")
        }
        FailureKind::DiskFull => format!("dsh 升级到 {target} 失败：磁盘空间不足（ENOSPC）。"),
        FailureKind::Unknown => match out.exit_code {
            Some(code) => format!("dsh 升级到 {target} 失败：npm 退出码 {code}，详见下方输出。"),
            None => format!("dsh 升级到 {target} 失败，详见下方输出。"),
        },
    };
    if !port_freed {
        message.push_str(
            "\n注意：旧 dsh 服务在 10 秒内没有释放端口 3080，可能仍有残留进程占用安装目录。",
        );
    }
    (message, failure_detail(out))
}

/// User-confirmed upgrade: stop the running service first, install the target
/// version, then restart the service so the new version takes effect.
pub async fn upgrade(app: &AppHandle, target: &str) {
    let state = app.state::<crate::state::AppState>();
    state
        .upgrading
        .store(true, std::sync::atomic::Ordering::SeqCst);

    crate::emit(
        app,
        "loading",
        None,
        Some("正在升级 dsh，请稍候…".to_string()),
    );
    crate::navigate_shell(app, "upgrading");

    // Stop the old dsh service BEFORE `npm i -g`. npm installs a package by
    // retiring the old tree with a directory rename, and Windows refuses to
    // rename a directory that contains an executable image still in use: the
    // running service spawns dsh-cua-windows.exe from inside the very package
    // directory npm has to replace, which made every in-app upgrade fail with
    // EBUSY. The `upgrading` flag stays set so the old child's watchdog exit
    // is not mistaken for a crash while the install is in flight.
    let bind = *state.bind_addr.lock().unwrap();
    crate::shutdown_service(app);
    let port_freed = wait_for_port_free(bind, service::PORT, SHUTDOWN_WAIT_MS).await;

    let spec = format!("@deepseek-ai/dsh@{target}");
    let mut last: Option<CommandOutput> = None;
    let mut installed = false;
    let mut attempts = 0u32;
    for attempt in 0..=MAX_LOCK_RETRIES {
        attempts = attempt + 1;
        match service::run_capture("npm", &["i", "-g", spec.as_str()], INSTALL_TIMEOUT_SECS) {
            Some(out) if out.success => {
                installed = true;
                break;
            }
            Some(out) => {
                let retry = attempt < MAX_LOCK_RETRIES && is_retryable_lock_failure(&out);
                if retry {
                    eprintln!(
                        "[shell] npm install attempt {} failed on a file lock; retrying",
                        attempts
                    );
                }
                last = Some(out);
                if !retry {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(LOCK_RETRY_DELAY_MS)).await;
            }
            None => break, // npm could not be spawned at all
        }
    }

    if !installed {
        state
            .upgrading
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let (mut message, detail) = explain_failure(target, last.as_ref(), port_freed);
        if attempts > 1 {
            message.push_str(&format!("\n已自动重试 {} 次。", attempts - 1));
        }
        eprintln!("[shell] upgrade failed: {message}");
        crate::navigate_shell_error(app, "upgrade-failed", &message, detail.as_deref());
        return;
    }

    // The old service was already stopped above; start the freshly installed
    // one. Keep `upgrading` set until it is up, then clear it.
    crate::startup_sequence(app, crate::StartKind::Upgrade).await;
    state
        .upgrading
        .store(false, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_rc_versions() {
        assert_eq!(compare("0.1.0-rc.7", "0.1.0-rc.8"), Ordering::Less);
        assert_eq!(compare("0.1.0-rc.8", "0.1.0-rc.7"), Ordering::Greater);
        assert_eq!(compare("0.1.0-rc.7", "0.1.0-rc.7"), Ordering::Equal);
    }

    #[test]
    fn release_beats_prerelease() {
        assert_eq!(compare("0.1.0-rc.8", "0.1.0"), Ordering::Less);
        assert_eq!(compare("0.1.0", "0.1.0-rc.8"), Ordering::Greater);
    }

    #[test]
    fn handles_v_prefix() {
        assert_eq!(compare("v0.1.0-rc.7", "0.1.0-rc.8"), Ordering::Less);
    }

    fn out(exit_code: Option<i32>, stderr: &str) -> CommandOutput {
        CommandOutput {
            success: exit_code == Some(0),
            stdout: String::new(),
            stderr: stderr.to_string(),
            timed_out: false,
            exit_code,
        }
    }

    const EBUSY_LOG: &str = "\
npm warn EBADENGINE Unsupported engine {
npm error code EBUSY
npm error syscall rename
npm error path D:\\nvm\\v24.15.0\\node_modules\\@deepseek-ai\\dsh\\node_modules\\@deepseek-ai\\dsh-cua-windows\\native\\bin\\win-x64
npm error errno -4082
npm error EBUSY: resource busy or locked, rename 'D:\\a' -> 'D:\\b'
npm error A complete log of this run can be found in: C:\\Users\\x\\npm-cache\\_logs\\debug-0.log
";

    /// The original bug: npm could not rename the package directory while
    /// dsh-cua-windows.exe was running. That is a file lock, not a network
    /// problem, and it is worth retrying.
    #[test]
    fn explains_busy_install_failure_as_file_lock() {
        let o = out(Some(1), EBUSY_LOG);
        assert_eq!(classify_output(&o), FailureKind::FileLock);
        assert!(is_retryable_lock_failure(&o));
        let (msg, detail) = explain_failure("0.3.0-rc.5", Some(&o), true);
        assert!(msg.contains("0.3.0-rc.5"));
        assert!(msg.contains("EBUSY"));
        assert!(!msg.contains("网络"), "a file lock must not be blamed on the network: {msg}");
        let detail = detail.expect("detail");
        assert!(detail.contains("npm error code EBUSY"));
        assert!(!detail.contains("EBADENGINE"), "warnings must not crowd out errors: {detail}");
    }

    #[test]
    fn explains_network_failure_and_does_not_retry_it() {
        let o = out(
            Some(1),
            "npm error code ETIMEDOUT\nnpm error errno ETIMEDOUT\nnpm error network request to https://registry.npmjs.org/@deepseek-ai%2fdsh failed, reason: connect ETIMEDOUT 104.16.0.35:443\n",
        );
        assert_eq!(classify_output(&o), FailureKind::Network);
        assert!(!is_retryable_lock_failure(&o));
        let (msg, detail) = explain_failure("0.3.0-rc.5", Some(&o), true);
        assert!(msg.contains("registry"));
        assert!(detail.unwrap().contains("ETIMEDOUT"));
    }

    #[test]
    fn explains_permission_failure_and_retries_it() {
        let o = out(
            Some(1),
            "npm error code EPERM\nnpm error syscall unlink\nnpm error EPERM: operation not permitted, unlink 'D:\\x'\n",
        );
        assert_eq!(classify_output(&o), FailureKind::Permission);
        assert!(is_retryable_lock_failure(&o));
        let (msg, _) = explain_failure("0.3.0-rc.5", Some(&o), true);
        assert!(msg.contains("权限"));
    }

    #[test]
    fn explains_timeouts_and_missing_versions_and_disk_full() {
        let mut o = out(None, "npm warn deprecated something\n");
        o.timed_out = true;
        assert_eq!(classify_output(&o), FailureKind::Timeout);
        let (msg, _) = explain_failure("0.3.0-rc.5", Some(&o), true);
        assert!(msg.contains("10 分钟"));

        let missing = out(
            Some(1),
            "npm error code ETARGET\nnpm error notarget No matching version found for @deepseek-ai/dsh@9.9.9.\n",
        );
        assert_eq!(classify_output(&missing), FailureKind::NotFound);
        let (msg, _) = explain_failure("9.9.9", Some(&missing), true);
        assert!(msg.contains("没有该版本"));

        let disk = out(Some(1), "npm error code ENOSPC\nnpm error ENOSPC: no space left on device\n");
        assert_eq!(classify_output(&disk), FailureKind::DiskFull);
        let (msg, _) = explain_failure("0.3.0-rc.5", Some(&disk), true);
        assert!(msg.contains("磁盘空间不足"));
    }

    #[test]
    fn reports_unfreed_port_and_unknown_exit_code_and_spawn_failure() {
        let busy = out(Some(1), "npm error code EBUSY\n");
        let (msg, _) = explain_failure("0.3.0-rc.5", Some(&busy), false);
        assert!(msg.contains("3080"));

        let odd = out(Some(7), "something odd happened\n");
        assert_eq!(classify_output(&odd), FailureKind::Unknown);
        let (msg, detail) = explain_failure("0.3.0-rc.5", Some(&odd), true);
        assert!(msg.contains("退出码 7"));
        assert_eq!(detail.as_deref(), Some("something odd happened"));

        let (msg, detail) = explain_failure("0.3.0-rc.5", None, true);
        assert!(msg.contains("npm"));
        assert!(detail.is_none());
    }

    #[test]
    fn detail_is_capped_for_the_failure_page() {
        let long = format!("npm error {}", "x".repeat(5000));
        let o = out(Some(1), &long);
        let (_, detail) = explain_failure("0.3.0-rc.5", Some(&o), true);
        let detail = detail.expect("detail");
        assert!(detail.chars().count() <= DETAIL_MAX_CHARS + 1);
        assert!(detail.ends_with('…'));
    }
}
