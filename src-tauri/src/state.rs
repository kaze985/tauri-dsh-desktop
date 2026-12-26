use std::net::Ipv4Addr;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use serde::Serialize;

use crate::prefs::Prefs;
use crate::service::ServiceLog;

/// Snapshot shown on the stopped page when the dsh service exited unexpectedly.
#[derive(Clone, Serialize)]
pub struct StoppedInfo {
    pub message: String,
    pub detail: Option<String>,
    pub log_path: Option<String>,
}

/// Shared application state managed by Tauri.
pub struct AppState {
    /// PID of the spawned dsh service process tree (the cmd.exe wrapper).
    pub pid: Mutex<Option<u32>>,
    /// The authenticated dsh web URL (carries ?token=) parsed from stdout.
    pub web_url: Arc<Mutex<Option<String>>>,
    /// True once the user chose to exit; suppresses crash UI during shutdown.
    pub shutting_down: AtomicBool,
    /// True while an upgrade is in flight; suppresses crash UI during restarts.
    pub upgrading: AtomicBool,
    /// True while a restart (retry/toggle/close-page) is in flight; suppresses the
    /// watchdog's "service stopped" page while the old process tree is killed.
    pub restarting: AtomicBool,
    /// IPv4 address the current dsh web service is bound to.
    pub bind_addr: Mutex<Ipv4Addr>,
    /// Tokenized LAN access URL for the current run (None when LAN access is inactive).
    pub lan_url: Mutex<Option<String>>,
    /// Log sink for the current (or most recent) dsh service run.
    pub service_log: Mutex<Option<Arc<ServiceLog>>>,
    /// Last unexpected-exit report, read back by the stopped page after navigation.
    pub last_stopped: Mutex<Option<StoppedInfo>>,
    /// Persisted user preferences (close behavior, LAN access).
    pub prefs: Mutex<Prefs>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            pid: Mutex::new(None),
            web_url: Arc::new(Mutex::new(None)),
            shutting_down: AtomicBool::new(false),
            upgrading: AtomicBool::new(false),
            restarting: AtomicBool::new(false),
            bind_addr: Mutex::new(Ipv4Addr::LOCALHOST),
            lan_url: Mutex::new(None),
            service_log: Mutex::new(None),
            last_stopped: Mutex::new(None),
            prefs: Mutex::new(Prefs::default()),
        }
    }
}
