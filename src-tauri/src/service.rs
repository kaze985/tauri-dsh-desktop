//! Process management for the dsh web service.
//!
//! dsh and npm are installed as npm globals, i.e. dsh.cmd / npm.cmd wrappers.
//! std::process::Command uses CreateProcess directly and does not resolve
//! PATHEXT, so all invocations go through cmd /C. The spawned cmd.exe is the
//! root of the process tree; killing it with taskkill /T /F also kills the
//! node/dsh grandchildren (plain child.kill() would orphan them and leave
//! port 3080 held).

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

pub const LOOPBACK: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 1);
pub const PORT: u16 = 3080;
pub const READY_TIMEOUT_SECS: u64 = 30;
pub const POLL_INTERVAL_MS: u64 = 300;

/// CREATE_NO_WINDOW: keep spawned processes from flashing console windows.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// True if something is already listening at the given IPv4 address and port.
pub fn port_busy_on(host: Ipv4Addr, port: u16) -> bool {
    TcpStream::connect((host, port)).is_ok()
}

/// True if something is already listening on the service port at `host`.
pub fn port_busy_at(host: Ipv4Addr) -> bool {
    port_busy_on(host, PORT)
}

/// True when the address is a private (RFC1918) IPv4 address fit for LAN binding.
pub fn is_usable_lan_ipv4(ip: Ipv4Addr) -> bool {
    if ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
    {
        return false;
    }
    let o = ip.octets();
    o[0] == 10
        || (o[0] == 172 && (16..=31).contains(&o[1]))
        || (o[0] == 192 && o[1] == 168)
}

/// Pick the first usable LAN IPv4 address from candidates, preserving order.
pub fn pick_lan_ipv4(candidates: &[Ipv4Addr]) -> Option<Ipv4Addr> {
    candidates.iter().copied().find(|ip| is_usable_lan_ipv4(*ip))
}

/// Discover this machine's primary LAN IPv4 address via the default route.
/// A connected UDP socket sends nothing; the OS route lookup only tells us
/// which local interface address would carry outbound traffic.
pub fn discover_lan_ipv4() -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    let mut candidates = Vec::new();
    for target in [("8.8.8.8", 80u16), ("1.1.1.1", 80u16)] {
        if sock.connect(target).is_ok() {
            if let Ok(local) = sock.local_addr() {
                if let std::net::IpAddr::V4(v4) = local.ip() {
                    candidates.push(v4);
                }
            }
        }
    }
    pick_lan_ipv4(&candidates)
}

/// Run a command, wait up to timeout_secs, return trimmed stdout on success.
pub fn run_out(cmd: &str, args: &[&str], timeout_secs: u64) -> Option<String> {
    let mut child = Command::new("cmd")
        .args(["/C", cmd])
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .stdin(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                break;
            }
            Ok(None) => {
                if Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(_) => return None,
        }
    }
    let mut out = String::new();
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    Some(out.trim().to_string())
}

/// Run a command discarding output; true if it exited successfully in time.
pub fn run_wait(cmd: &str, args: &[&str], timeout_secs: u64) -> bool {
    let mut child = match Command::new("cmd")
        .args(["/C", cmd])
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .stdin(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return false,
    };
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {
                if Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(_) => return false,
        }
    }
}

/// Captured result of one command run through `cmd /C`.
pub struct CommandOutput {
    /// True only when the process exited with code 0 before the timeout.
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
    /// True when the process was killed because it exceeded the timeout.
    pub timed_out: bool,
    /// Exit code when the process exited on its own (None on timeout or when
    /// the code is unavailable).
    pub exit_code: Option<i32>,
}

impl CommandOutput {
    /// Stdout and stderr joined in order, for diagnostics.
    pub fn combined(&self) -> String {
        let mut s = String::new();
        if !self.stdout.trim().is_empty() {
            s.push_str(self.stdout.trim_end());
        }
        if !self.stderr.trim().is_empty() {
            if !s.is_empty() {
                s.push('\n');
            }
            s.push_str(self.stderr.trim_end());
        }
        s
    }
}

/// Run a command like `run_wait`, but capture stdout/stderr and the exit
/// status instead of discarding them. Failures can then be explained from
/// the tool's own output (npm prints `npm error ...` lines) instead of being
/// reduced to a generic "check your network" message. Returns None only when
/// the process could not be spawned at all. On timeout the whole process tree
/// is killed so no npm node child outlives the call.
pub fn run_capture(cmd: &str, args: &[&str], timeout_secs: u64) -> Option<CommandOutput> {
    let mut child = Command::new("cmd")
        .args(["/C", cmd])
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout_pipe = child.stdout.take()?;
    let mut stderr_pipe = child.stderr.take()?;
    // Drain both pipes on their own threads so a full pipe buffer can never
    // block the child (npm writes a lot of progress and warnings to stderr).
    let stdout_reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stdout_pipe.read_to_string(&mut s);
        s
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr_pipe.read_to_string(&mut s);
        s
    });
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let mut timed_out = false;
    let mut exit_code = None;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                exit_code = status.code();
                break;
            }
            Ok(None) => {
                if Instant::now() > deadline {
                    timed_out = true;
                    kill_tree_by_pid(child.id());
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(_) => {
                kill_tree_by_pid(child.id());
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    Some(CommandOutput {
        success: !timed_out && exit_code == Some(0),
        stdout,
        stderr,
        timed_out,
        exit_code,
    })
}

/// Installed dsh version, read from dsh --version (None if dsh is missing).
pub fn dsh_version() -> Option<String> {
    run_out("dsh", &["--version"], 15)
}

/// Build the `dsh web` argument vector used to launch the service. When a
/// fallback overlay is needed, `--patch` must precede the web app's own flags
/// so the dsh launcher consumes it before passing the rest to the app.
pub fn spawn_args(host: Ipv4Addr, port: u16, overlay: Option<&Path>) -> Vec<String> {
    let mut args: Vec<String> = vec!["dsh".into(), "web".into()];
    if let Some(path) = overlay {
        args.push("--patch".into());
        args.push(path.to_string_lossy().into_owned());
    }
    args.push("--host".into());
    args.push(host.to_string());
    args.push("--port".into());
    args.push(port.to_string());
    args.push("--no-open".into());
    args
}

/// Spawn dsh web hidden on the given address and port; returns the cmd.exe
/// wrapper child that roots the whole process tree.
pub fn spawn_dsh_on(host: Ipv4Addr, port: u16, overlay: Option<&Path>) -> std::io::Result<Child> {
    Command::new("cmd")
        .arg("/C")
        .args(spawn_args(host, port, overlay))
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::null())
        .spawn()
}

/// Kill a process tree by its root PID (taskkill /T /F), then reap the handle.
pub fn kill_tree_by_pid(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}

// ---------------------------------------------------------------------------
// LAN access: bind-address selection, dsh web profile sync, URL derivation.
// ---------------------------------------------------------------------------

const OLD_BLOCK_START: &str = "# --- remote-web-ui lan-bind block (managed - do not edit) ---";
const OLD_BLOCK_END: &str = "# --- end remote-web-ui lan-bind block ---";
const NEW_BLOCK_START: &str = "# --- dsh-desktop lan-bind block (managed by DSH Desktop) ---";
const NEW_BLOCK_END: &str = "# --- end dsh-desktop lan-bind block ---";

fn indent_width(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn yaml_scalar(value: &str) -> &str {
    let trimmed = value.trim();
    let no_comment = trimmed.split(" #").next().unwrap_or(trimmed).trim();
    no_comment.trim_matches(|c| c == '\'' || c == '"')
}

fn managed_block_lines(host: Ipv4Addr, port: u16) -> Vec<String> {
    vec![
        NEW_BLOCK_START.to_string(),
        "- id: webserver".to_string(),
        "  name: '@deepseek-ai/dsh-host-webserver'".to_string(),
        "  config:".to_string(),
        format!("    host: '{host}'"),
        format!("    port: {port}"),
        NEW_BLOCK_END.to_string(),
    ]
}

fn entry_is_webserver(block: &[String]) -> bool {
    block.iter().any(|line| {
        let trimmed = line.trim_start();
        let candidate = trimmed.strip_prefix("- ").unwrap_or(trimmed);
        candidate
            .strip_prefix("id:")
            .map(|value| yaml_scalar(value) == "webserver")
            .unwrap_or(false)
    })
}

fn rewrite_webserver_entry(block: &[String], host: Ipv4Addr, port: u16) -> Option<Vec<String>> {
    let cfg_idx = block
        .iter()
        .position(|line| indent_width(line) > 0 && line.trim_start().starts_with("config:"))?;
    if block[cfg_idx].trim() != "config:" {
        // Inline config maps are left to the --patch overlay fallback.
        return None;
    }
    let cfg_indent = indent_width(&block[cfg_idx]);
    let mut cfg_end = block.len();
    for (i, line) in block.iter().enumerate().skip(cfg_idx + 1) {
        if line.trim().is_empty() {
            continue;
        }
        if indent_width(line) <= cfg_indent {
            cfg_end = i;
            break;
        }
    }
    let child_indent = block[cfg_idx + 1..cfg_end]
        .iter()
        .find(|line| !line.trim().is_empty())
        .map(|line| indent_width(line))
        .unwrap_or(cfg_indent + 2);
    let mut host_idx = None;
    let mut port_idx = None;
    for (i, line) in block.iter().enumerate().take(cfg_end).skip(cfg_idx + 1) {
        let trimmed = line.trim_start();
        if trimmed.starts_with("host:") && host_idx.is_none() {
            host_idx = Some(i);
        }
        if trimmed.starts_with("port:") && port_idx.is_none() {
            port_idx = Some(i);
        }
    }
    let mut out = block.to_vec();
    if let Some(i) = host_idx {
        out[i] = format!("{}host: '{host}'", " ".repeat(indent_width(&out[i])));
    }
    if let Some(i) = port_idx {
        out[i] = format!("{}port: {port}", " ".repeat(indent_width(&out[i])));
    }
    let mut insert_at = cfg_idx + 1;
    if host_idx.is_none() {
        out.insert(
            insert_at,
            format!("{}host: '{host}'", " ".repeat(child_indent)),
        );
        insert_at += 1;
    }
    if port_idx.is_none() {
        out.insert(
            insert_at,
            format!("{}port: {port}", " ".repeat(child_indent)),
        );
    }
    Some(out)
}

/// Rewrite a profile `cordis.patch.yml` so its webserver entry binds
/// `host:port`. Returns None when the content cannot be safely edited.
pub fn apply_bind_to_profile_patch(content: &str, host: Ipv4Addr, port: u16) -> Option<String> {
    let eol = if content.contains("\r\n") { "\r\n" } else { "\n" };
    let lines: Vec<String> = content.lines().map(|l| l.to_string()).collect();
    let starts: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.starts_with("- ") || line.as_str() == "-")
        .map(|(i, _)| i)
        .collect();
    let first_code = lines.iter().find(|line| {
        let t = line.trim();
        !t.is_empty() && !t.starts_with('#')
    });
    let is_empty_list = match first_code {
        None => true,
        Some(first) => {
            first.trim() == "[]"
                && lines.iter().all(|line| {
                    let t = line.trim();
                    t.is_empty() || t.starts_with('#') || t == "[]"
                })
        }
    };
    if starts.is_empty() {
        if !is_empty_list {
            return None;
        }
        let mut out = managed_block_lines(host, port);
        out.extend(
            lines
                .iter()
                .filter(|line| !line.trim().is_empty() && line.trim() != "[]")
                .cloned(),
        );
        return Some(out.join(eol) + eol);
    }

    let mut ranges = Vec::new();
    for (k, &start) in starts.iter().enumerate() {
        let end = starts.get(k + 1).copied().unwrap_or(lines.len());
        ranges.push((start, end));
    }
    let mut out: Vec<String> = Vec::new();
    let mut cursor = 0usize;
    let mut found = false;
    for (start, end) in ranges {
        out.extend(lines[cursor..start].iter().cloned());
        let block = &lines[start..end];
        if entry_is_webserver(block) {
            out.extend(rewrite_webserver_entry(block, host, port)?);
            found = true;
        } else {
            out.extend(block.iter().cloned());
        }
        cursor = end;
    }
    out.extend(lines[cursor..].iter().cloned());
    if !found {
        let mut prefixed = managed_block_lines(host, port);
        prefixed.extend(out);
        out = prefixed;
    }
    for line in out.iter_mut() {
        let trimmed = line.trim();
        if trimmed == OLD_BLOCK_START {
            *line = NEW_BLOCK_START.to_string();
        } else if trimmed == OLD_BLOCK_END {
            *line = NEW_BLOCK_END.to_string();
        }
    }
    Some(out.join(eol) + eol)
}

/// YAML overlay passed through `--patch` when the profile file cannot be edited.
pub fn build_overlay(host: Ipv4Addr, port: u16) -> String {
    format!(
        "# dsh-desktop lan-bind overlay (managed by DSH Desktop)\n- id: webserver\n  name: '@deepseek-ai/dsh-host-webserver'\n  config:\n    host: '{host}'\n    port: {port}\n"
    )
}

/// Path to the dsh web profile patch file under the configured DSH home.
pub fn dsh_profile_patch_path() -> Option<PathBuf> {
    let home = std::env::var_os("DSH_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join(".dsh")))?;
    let path = home.join("profiles").join("web").join("cordis.patch.yml");
    path.exists().then_some(path)
}

/// Write the bind address into the user's dsh web profile. Returns true when
/// the profile file now holds the requested bind; false means the caller must
/// fall back to a `--patch` overlay.
pub fn apply_profile_bind(host: Ipv4Addr, port: u16) -> bool {
    let Some(path) = dsh_profile_patch_path() else {
        return false;
    };
    let Ok(content) = std::fs::read_to_string(&path) else {
        return false;
    };
    let Some(updated) = apply_bind_to_profile_patch(&content, host, port) else {
        return false;
    };
    if updated == content {
        return true;
    }
    let tmp = path.with_file_name("cordis.patch.yml.dsh-desktop.tmp");
    if std::fs::write(&tmp, updated.as_bytes()).is_ok() {
        if std::fs::rename(&tmp, &path).is_ok() {
            return true;
        }
        let _ = std::fs::remove_file(&tmp);
    }
    std::fs::write(&path, updated.as_bytes()).is_ok()
}

/// Write the fallback overlay into `dir` and return its path.
pub fn write_overlay(dir: &Path, host: Ipv4Addr, port: u16) -> Option<PathBuf> {
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join("dsh-lan-overlay.yml");
    let content = build_overlay(host, port);
    let unchanged = std::fs::read_to_string(&path)
        .map(|existing| existing == content)
        .unwrap_or(false);
    if !unchanged && std::fs::write(&path, content.as_bytes()).is_err() {
        return None;
    }
    Some(path)
}

/// The clean (tokenless) service URL for the given bind address.
pub fn service_url(host: Ipv4Addr, port: u16) -> String {
    format!("http://{host}:{port}/")
}

/// Replace the host of an authenticated dsh web URL with the bound LAN IPv4,
/// preserving scheme, port, path and query (including ?token=).
pub fn lan_url_from_auth_url(auth_url: &str, lan_ip: Ipv4Addr) -> Option<String> {
    let (scheme, rest) = auth_url.trim().split_once("://")?;
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let rest = rest.trim_end();
    let (authority, tail) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return None;
    }
    let port = authority
        .rsplit_once(':')
        .map(|(_, p)| p)
        .filter(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
    let new_authority = match port {
        Some(p) => format!("{lan_ip}:{p}"),
        None => lan_ip.to_string(),
    };
    Some(format!("{scheme}://{new_authority}{tail}"))
}

/// Copy text to the Windows clipboard via the built-in `clip` tool.
pub fn set_clipboard(text: &str) -> bool {
    let Ok(mut child) = Command::new("cmd")
        .args(["/C", "clip"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        if stdin.write_all(text.as_bytes()).is_err() {
            let _ = child.kill();
            return false;
        }
    }
    child.wait().map(|status| status.success()).unwrap_or(false)
}

/// Kill via the Child handle (used when we still own it).
pub fn kill_child_tree(child: &mut Child) {
    kill_tree_by_pid(child.id());
    let _ = child.kill();
    let _ = child.wait();
}

/// Extract the authenticated dsh web URL from a "dsh web: <url>" stdout
/// line. Newer dsh versions append ?token= to the printed URL; the client
/// must navigate to that exact URL or the UI shows an auth-required page.
pub fn parse_auth_url(line: &str) -> Option<String> {
    let line = line.trim();
    let rest = line.strip_prefix("dsh web:")?;
    let url = rest.trim().split_whitespace().next()?;
    if url.starts_with("http") {
        Some(url.to_string())
    } else {
        None
    }
}

/// Number of recent stderr lines kept in memory for crash reports.
pub const TAIL_LINES: usize = 80;
/// Longest failure summary placed in the stopped-page message.
const SUMMARY_MAX_CHARS: usize = 300;

/// Sink for one dsh service run. Every stdout/stderr line is appended to
/// `dsh-service.log` when a path is available, and the most recent stderr
/// lines are retained in memory so an unexpected exit can show why the
/// service died. DSH's fail-loud handlers write their only diagnostic to
/// stderr, which the shell used to discard.
pub struct ServiceLog {
    path: Option<PathBuf>,
    file: Mutex<Option<File>>,
    started: Instant,
    tail: Mutex<VecDeque<String>>,
}

impl ServiceLog {
    /// Create the log sink for one service run. An existing log file is
    /// rotated to `dsh-service.prev.log` so the previous run's output survives.
    pub fn create(path: Option<PathBuf>) -> Arc<Self> {
        let file = path.as_ref().and_then(|p| {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let prev = p.with_extension("prev.log");
            let _ = std::fs::remove_file(&prev);
            let _ = std::fs::rename(p, &prev);
            OpenOptions::new().create(true).append(true).open(p).ok()
        });
        Arc::new(Self {
            path,
            file: Mutex::new(file),
            started: Instant::now(),
            tail: Mutex::new(VecDeque::new()),
        })
    }

    /// Path of the log file for this run, when logging is available.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn write_line(&self, tag: &str, line: &str) {
        let mut guard = self.file.lock().unwrap();
        if let Some(file) = guard.as_mut() {
            let elapsed = self.started.elapsed().as_secs_f64();
            let _ = writeln!(file, "[+{elapsed:8.3}s] [{tag}] {line}");
            let _ = file.flush();
        }
    }

    /// Record a shell-side event (launch, exit, restart) in the log.
    pub fn note(&self, message: &str) {
        self.write_line("shell", &mask_tokens(message));
    }

    /// Record one dsh stdout line; token query values are masked first.
    pub fn record_stdout(&self, line: &str) {
        self.write_line("out", &mask_tokens(line));
    }

    /// Record one dsh stderr line: written to the log and kept in the
    /// in-memory crash tail with ANSI escapes stripped.
    pub fn record_stderr(&self, line: &str) {
        let clean = strip_ansi(line);
        self.write_line("err", &mask_tokens(&clean));
        let mut tail = self.tail.lock().unwrap();
        if tail.len() >= TAIL_LINES {
            tail.pop_front();
        }
        tail.push_back(clean);
    }

    /// Most recent stderr lines, oldest first.
    pub fn tail(&self) -> Vec<String> {
        self.tail.lock().unwrap().iter().cloned().collect()
    }
}

/// Replace `token=...` query values with `***` before writing to the log.
pub fn mask_tokens(line: &str) -> String {
    const NEEDLE: &str = "token=";
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(i) = rest.find(NEEDLE) {
        out.push_str(&rest[..i + NEEDLE.len()]);
        let after = &rest[i + NEEDLE.len()..];
        let end = after
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '&' | '"' | '\'' | ')' | '>' | ']')
            })
            .unwrap_or(after.len());
        if end > 0 {
            out.push_str("***");
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// Strip ANSI CSI/OSC escape sequences from a log line.
pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if next == '\u{07}' {
                            break;
                        }
                        if next == '\u{1b}' {
                            if chars.peek() == Some(&'\\') {
                                chars.next();
                            }
                            break;
                        }
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Truncate to at most `max` characters, appending an ellipsis when cut.
pub fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push('…');
        out
    }
}

/// Pick DSH's own fatal diagnostic from the stderr tail, when present.
/// DSH's fail-loud handler prints `dsh: fatal uncaught exception: ...` or
/// `dsh: fatal load failure: ...` before exiting with code 1. Any other
/// trailing line is just the last log message and must not be presented as
/// the crash cause: native crashes (e.g. 0xC0000409) print nothing there.
pub fn summarize_failure(tail: &[String]) -> Option<String> {
    tail.iter()
        .rev()
        .map(|line| line.trim())
        .find(|line| {
            line.starts_with("dsh: fatal ")
                || line.contains("fatal uncaught exception")
                || line.contains("fatal load failure")
        })
        .map(|line| truncate_chars(line, SUMMARY_MAX_CHARS))
}

/// Short human hint for well-known process exit codes. Windows NTSTATUS
/// codes arrive as signed i32 in Rust's `ExitStatus::code()`.
pub fn exit_code_hint(code: i32) -> Option<&'static str> {
    match code as u32 {
        0xC0000409 => Some(
            "原生层快速失败（0xC0000409 / STATUS_STACK_BUFFER_OVERRUN）：常见于 Node/libuv 等原生代码栈校验失败或 abort，不是 JS 异常，也不是系统内存不足",
        ),
        0xC0000005 => Some("访问冲突（0xC0000005）：原生代码非法内存访问"),
        0xC00000FD => Some("栈溢出（0xC00000FD）"),
        0xC000013A => Some("被 Ctrl+C 或外部终止（0xC000013A）"),
        1 => Some("退出码 1：通常是 dsh 捕获到未捕获异常或启动失败，诊断见 stderr 末尾"),
        _ => None,
    }
}

/// Read one line as raw bytes so a non-UTF-8 byte never stops the reader;
/// invalid sequences are replaced instead of dropping the rest of the stream.
fn read_lossy_line<R: BufRead>(reader: &mut R, buf: &mut Vec<u8>) -> std::io::Result<Option<String>> {
    buf.clear();
    let n = reader.read_until(b'\n', buf)?;
    if n == 0 {
        return Ok(None);
    }
    while matches!(buf.last(), Some(b'\n' | b'\r')) {
        buf.pop();
    }
    Ok(Some(String::from_utf8_lossy(buf).into_owned()))
}

/// Drain a dsh child stdout: store the authenticated web URL in the slot
/// once the "dsh web: <url>" line is seen, tee every line into the service
/// log, and run until stdout reaches EOF.
pub fn spawn_stdout_reader(
    stdout: std::process::ChildStdout,
    slot: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    log: Arc<ServiceLog>,
) {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut buf = Vec::new();
        while let Ok(Some(line)) = read_lossy_line(&mut reader, &mut buf) {
            log.record_stdout(&line);
            let mut guard = slot.lock().unwrap();
            if guard.is_none() {
                if let Some(url) = parse_auth_url(&line) {
                    *guard = Some(url);
                }
            }
        }
    });
}

/// Drain a dsh child stderr into the service log / crash tail until EOF.
pub fn spawn_stderr_reader(stderr: std::process::ChildStderr, log: Arc<ServiceLog>) {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut buf = Vec::new();
        while let Ok(Some(line)) = read_lossy_line(&mut reader, &mut buf) {
            log.record_stderr(&line);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Port precheck: a listening socket makes port_busy_on true, and
    /// releasing it makes it false again.
    #[test]
    fn port_precheck_detects_listener_at_given_host() {
        let port: u16 = 3099;
        assert!(
            !port_busy_on(Ipv4Addr::LOCALHOST, port),
            "port should be free before the test"
        );
        let listener =
            std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).expect("bind test port");
        assert!(
            port_busy_on(Ipv4Addr::LOCALHOST, port),
            "port_busy_on must see the listener"
        );
        drop(listener);
        assert!(
            !port_busy_on(Ipv4Addr::LOCALHOST, port),
            "port should be free after dropping the listener"
        );
    }

    /// A listener bound to the LAN address alone must not read as loopback-busy.
    #[test]
    fn port_precheck_is_per_bind_address() {
        let Some(lan) = discover_lan_ipv4() else {
            return;
        };
        let port: u16 = 3098;
        let listener = std::net::TcpListener::bind((lan, port)).expect("bind LAN test port");
        assert!(port_busy_on(lan, port));
        assert!(
            !port_busy_on(Ipv4Addr::LOCALHOST, port),
            "LAN-only listener must not read as loopback-busy"
        );
        drop(listener);
    }

    #[test]
    fn parses_auth_url_with_token() {
        assert_eq!(
            parse_auth_url("dsh web: http://127.0.0.1:3080/?token=abcdef").as_deref(),
            Some("http://127.0.0.1:3080/?token=abcdef")
        );
    }

    #[test]
    fn parses_auth_url_with_lan_suffix() {
        assert_eq!(
            parse_auth_url(
                "dsh web: http://127.0.0.1:3080/?token=abc (LAN: http://192.168.1.2:3080/?token=abc)"
            )
            .as_deref(),
            Some("http://127.0.0.1:3080/?token=abc")
        );
    }

    #[test]
    fn ignores_unrelated_lines() {
        assert!(parse_auth_url("some other log line").is_none());
    }


    #[test]
    fn pick_lan_ipv4_accepts_only_private_lan_addresses() {
        use std::net::Ipv4Addr;
        let cases = [
            ("192.168.7.210", Some("192.168.7.210")),
            ("10.0.0.5", Some("10.0.0.5")),
            ("172.16.3.4", Some("172.16.3.4")),
            ("172.31.255.254", Some("172.31.255.254")),
            ("172.32.0.1", None),
            ("172.15.0.1", None),
            ("127.0.0.1", None),
            ("169.254.10.2", None),
            ("8.8.8.8", None),
            ("0.0.0.0", None),
            ("255.255.255.255", None),
        ];
        for (input, expected) in cases {
            let ip: Ipv4Addr = input.parse().unwrap();
            let want = expected.map(|s| s.parse::<Ipv4Addr>().unwrap());
            assert_eq!(pick_lan_ipv4(&[ip]), want, "input {input}");
        }
    }

    #[test]
    fn pick_lan_ipv4_skips_unusable_and_keeps_order() {
        use std::net::Ipv4Addr;
        let candidates: Vec<Ipv4Addr> = ["169.254.1.2", "192.168.1.9", "10.1.2.3"]
            .iter()
            .map(|s| s.parse().unwrap())
            .collect();
        assert_eq!(
            pick_lan_ipv4(&candidates),
            Some("192.168.1.9".parse().unwrap())
        );
        assert_eq!(pick_lan_ipv4(&[]), None);
    }

    const STALE_PATCH: &str = concat!(
        "# --- remote-web-ui lan-bind block (managed - do not edit) ---\n",
        "- id: webserver\n",
        "  name: '@deepseek-ai/dsh-host-webserver'\n",
        "  config:\n",
        "    host: '127.0.0.1'\n",
        "    port: 3080\n",
        "    compression: gzip\n",
        "    compressionLevel: 1\n",
        "    compressionThresholdBytes: 1024\n",
        "# --- end remote-web-ui lan-bind block ---\n",
        "\n",
        "- id: web-ui-ssh\n",
        "  name: \"@linxin666/dsh-ssh\"\n",
        "  disabled: false\n",
    );

    #[test]
    fn applies_bind_to_existing_webserver_block_and_renames_stale_marker() {
        let host: Ipv4Addr = "192.168.7.210".parse().unwrap();
        let out = apply_bind_to_profile_patch(STALE_PATCH, host, 3080)
            .expect("stale lan-bind block should be rewritable");
        assert!(out.contains("# --- dsh-desktop lan-bind block (managed by DSH Desktop) ---"));
        assert!(out.contains("# --- end dsh-desktop lan-bind block ---"));
        assert!(out.contains("    host: '192.168.7.210'"));
        assert!(out.contains("    port: 3080"));
        assert!(out.contains("    compression: gzip"));
        assert!(out.contains("    compressionLevel: 1"));
        assert!(out.contains("    compressionThresholdBytes: 1024"));
        assert!(out.contains("- id: web-ui-ssh"));
        assert!(!out.contains("remote-web-ui"));
        assert!(!out.contains("127.0.0.1"));

        let back = apply_bind_to_profile_patch(&out, Ipv4Addr::LOCALHOST, 3080).unwrap();
        assert!(back.contains("    host: '127.0.0.1'"));
    }

    #[test]
    fn inserts_managed_block_when_no_webserver_entry_exists() {
        let src = "- id: web-ui-ssh\n  disabled: false\n";
        let out = apply_bind_to_profile_patch(src, "10.0.0.8".parse().unwrap(), 3080).unwrap();
        assert!(out.starts_with("# --- dsh-desktop lan-bind block (managed by DSH Desktop) ---"));
        assert!(out.contains("    host: '10.0.0.8'"));
        assert!(out.contains("    port: 3080"));
        assert!(out.contains("- id: web-ui-ssh"));
    }

    #[test]
    fn adds_host_and_port_to_webserver_config_missing_them() {
        let src = concat!(
            "- id: webserver\n",
            "  name: '@deepseek-ai/dsh-host-webserver'\n",
            "  config:\n",
            "    compression: gzip\n",
        );
        let out = apply_bind_to_profile_patch(src, "192.168.1.20".parse().unwrap(), 3080).unwrap();
        assert!(out.contains("    host: '192.168.1.20'"));
        assert!(out.contains("    port: 3080"));
        assert!(out.contains("    compression: gzip"));
    }

    #[test]
    fn refuses_non_list_profile_patch() {
        assert!(apply_bind_to_profile_patch("not-a-list: true\n", Ipv4Addr::LOCALHOST, 3080).is_none());
    }

    #[test]
    fn writes_managed_block_for_empty_or_empty_list_patch() {
        let out = apply_bind_to_profile_patch("[]\n", "10.1.1.1".parse().unwrap(), 3080).unwrap();
        assert!(out.contains("- id: webserver"));
        assert!(out.contains("    host: '10.1.1.1'"));
        assert!(!out.contains("[]"));
        let out2 = apply_bind_to_profile_patch("", "10.1.1.1".parse().unwrap(), 3080).unwrap();
        assert!(out2.contains("host: '10.1.1.1'"));
    }

    #[test]
    fn builds_overlay_pinning_host_and_port() {
        let y = build_overlay("192.168.7.210".parse().unwrap(), 3080);
        assert!(y.contains("- id: webserver"));
        assert!(y.contains("    host: '192.168.7.210'"));
        assert!(y.contains("    port: 3080"));
    }

    #[test]
    fn derives_lan_url_preserving_port_and_token() {
        let ip: Ipv4Addr = "192.168.7.210".parse().unwrap();
        assert_eq!(
            lan_url_from_auth_url("http://127.0.0.1:3080/?token=abc", ip).as_deref(),
            Some("http://192.168.7.210:3080/?token=abc")
        );
        assert_eq!(
            lan_url_from_auth_url("http://127.0.0.1:3080/ui?token=abc&x=1", ip).as_deref(),
            Some("http://192.168.7.210:3080/ui?token=abc&x=1")
        );
        assert_eq!(
            lan_url_from_auth_url("http://192.168.7.210:3099/?token=zzz", ip).as_deref(),
            Some("http://192.168.7.210:3099/?token=zzz")
        );
        assert_eq!(lan_url_from_auth_url("not a url", ip), None);
    }

    #[test]
    fn spawn_args_place_overlay_before_app_flags() {
        let ip: Ipv4Addr = "192.168.7.210".parse().unwrap();
        let args = spawn_args(ip, 3080, Some(std::path::Path::new("C:/tmp/overlay.yml")));
        assert_eq!(
            args,
            vec![
                "dsh",
                "web",
                "--patch",
                "C:/tmp/overlay.yml",
                "--host",
                "192.168.7.210",
                "--port",
                "3080",
                "--no-open"
            ]
        );
        let args_no_overlay = spawn_args(Ipv4Addr::LOCALHOST, 3080, None);
        assert_eq!(
            args_no_overlay,
            vec!["dsh", "web", "--host", "127.0.0.1", "--port", "3080", "--no-open"]
        );
    }

    /// Tree kill: cmd /C ping -t builds a cmd.exe -> ping.exe tree that never
    /// exits on its own; kill_tree_by_pid must take down the whole tree.
    #[test]
    fn tree_kill_takes_down_grandchildren() {
        let mut root = Command::new("cmd")
            .args(["/C", "ping", "-t", "127.0.0.1"])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .expect("spawn ping tree");
        let pid = root.id();
        std::thread::sleep(Duration::from_millis(500));

        kill_tree_by_pid(pid);

        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(Some(_)) = root.try_wait() {
                break;
            }
            assert!(Instant::now() < deadline, "root process was not killed");
            std::thread::sleep(Duration::from_millis(100));
        }
        // No orphaned ping.exe may remain anywhere in the tree we killed.
        let out = Command::new("tasklist")
            .args(["/FI", "IMAGENAME eq PING.EXE", "/NH"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .expect("run tasklist");
        let listing = String::from_utf8_lossy(&out.stdout);
        assert!(
            !listing.to_ascii_lowercase().contains("ping.exe"),
            "orphaned ping.exe survived the tree kill: {listing}"
        );
    }

    #[test]
    fn masks_token_query_values() {
        assert_eq!(
            mask_tokens("dsh web: http://127.0.0.1:3080/?token=abcdef"),
            "dsh web: http://127.0.0.1:3080/?token=***"
        );
        assert_eq!(
            mask_tokens("open http://h/?token=abc&x=1 now"),
            "open http://h/?token=***&x=1 now"
        );
        assert_eq!(mask_tokens("no secret here"), "no secret here");
    }

    #[test]
    fn strips_ansi_color_sequences() {
        let line = "\u{1b}[31mdsh: fatal uncaught exception: Error: boom\u{1b}[0m";
        assert_eq!(
            strip_ansi(line),
            "dsh: fatal uncaught exception: Error: boom"
        );
        assert_eq!(strip_ansi("plain text"), "plain text");
    }

    #[test]
    fn summarizes_fatal_dsh_line() {
        let tail = vec![
            "    at foo (file:///x.js:1:1)".to_string(),
            "dsh: fatal uncaught exception: Error: boom".to_string(),
            "{".to_string(),
            "  stack: ...".to_string(),
        ];
        let got = summarize_failure(&tail).unwrap();
        assert!(got.contains("fatal uncaught exception"));
        assert!(got.contains("Error: boom"));

        // A trailing warning is just the last log line, not a crash cause.
        let warn_only = vec![
            "[dsh-cost-meter] OpenRouter 价格刷新失败(保留本地价格): timed out".to_string(),
            "{\"level\":\"warn\",\"msg\":\"自动同步连续失败 8 次\"}".to_string(),
        ];
        assert_eq!(summarize_failure(&warn_only), None);
        assert_eq!(summarize_failure(&[]), None);
    }

    #[test]
    fn explains_common_exit_codes() {
        assert!(exit_code_hint(-1073740791).unwrap().contains("0xC0000409"));
        assert!(exit_code_hint(1).is_some());
        assert_eq!(exit_code_hint(0), None);
        assert_eq!(exit_code_hint(42), None);
    }

    #[test]
    fn lossy_line_reader_survives_invalid_utf8() {
        let input: &[u8] = b"ok\n\xff\xfe bad\nnext\n";
        let mut reader = BufReader::new(input);
        let mut buf = Vec::new();
        assert_eq!(
            read_lossy_line(&mut reader, &mut buf).unwrap().as_deref(),
            Some("ok")
        );
        let second = read_lossy_line(&mut reader, &mut buf).unwrap().unwrap();
        assert!(second.contains("bad"));
        assert_eq!(
            read_lossy_line(&mut reader, &mut buf).unwrap().as_deref(),
            Some("next")
        );
        assert_eq!(read_lossy_line(&mut reader, &mut buf).unwrap(), None);
    }

    #[test]
    fn service_log_writes_rotates_and_keeps_tail() {
        let dir = std::env::temp_dir().join(format!(
            "dsh-service-log-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dsh-service.log");
        std::fs::write(&path, "previous run\n").unwrap();

        let log = ServiceLog::create(Some(path.clone()));
        log.note("launch: dsh web");
        log.record_stdout("dsh web: http://127.0.0.1:3080/?token=secret");
        log.record_stderr("\u{1b}[31mfatal: boom\u{1b}[0m");

        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.contains("[shell] launch: dsh web"));
        assert!(content.contains("token=***"));
        assert!(!content.contains("secret"));
        assert!(content.contains("[err] fatal: boom"));
        assert_eq!(log.tail(), vec!["fatal: boom".to_string()]);
        let prev = std::fs::read_to_string(dir.join("dsh-service.prev.log")).unwrap();
        assert_eq!(prev, "previous run\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// run_capture keeps stdout, stderr and the exit code so callers can
    /// explain a failure from the tool's own output instead of discarding it.
    #[test]
    fn run_capture_captures_stdout_stderr_and_exit_code() {
        let dir = std::env::temp_dir().join(format!(
            "dsh-run-capture-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let probe = dir.join("probe.bat");
        std::fs::write(
            &probe,
            "@echo off\r\necho hello-from-stdout\r\necho oops-from-stderr 1>&2\r\nexit /b 3\r\n",
        )
        .unwrap();

        let out = run_capture(probe.to_str().unwrap(), &[], 15).expect("spawn probe.bat");
        assert!(!out.success);
        assert!(!out.timed_out);
        assert_eq!(out.exit_code, Some(3));
        assert!(out.stdout.contains("hello-from-stdout"), "stdout={}", out.stdout);
        assert!(out.stderr.contains("oops-from-stderr"), "stderr={}", out.stderr);
        let combined = out.combined();
        assert!(combined.contains("hello-from-stdout"));
        assert!(combined.contains("oops-from-stderr"));

        let ok = run_capture("echo", &["capture-ok"], 15).expect("spawn echo");
        assert!(ok.success, "exit={:?}", ok.exit_code);
        assert!(!ok.timed_out);
        assert_eq!(ok.stdout.trim(), "capture-ok");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A hung command is killed as a tree and reported as timed out instead
    /// of blocking the caller forever. Uses `node` (not `ping`) because the
    /// tree-kill test asserts that no ping.exe exists anywhere while tests
    /// run concurrently.
    #[test]
    fn run_capture_times_out() {
        let dir = std::env::temp_dir().join(format!(
            "dsh-run-capture-hang-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let hang = dir.join("hang.bat");
        std::fs::write(
            &hang,
            "@echo off\r\nnode -e \"setTimeout(function () {}, 20000)\"\r\n",
        )
        .unwrap();
        let started = Instant::now();
        let out = run_capture(hang.to_str().unwrap(), &[], 1).expect("spawn hang.bat");
        assert!(out.timed_out, "exit={:?} stderr={}", out.exit_code, out.stderr);
        assert!(!out.success);
        assert!(out.exit_code.is_none());
        assert!(started.elapsed() < Duration::from_secs(10));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
