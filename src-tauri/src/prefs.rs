use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

/// What happens when the user closes the main window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CloseAction {
    /// Ask every time (default).
    #[default]
    Ask,
    /// Minimize to tray.
    Tray,
    /// Exit the application.
    Exit,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Prefs {
    #[serde(default)]
    pub close_action: CloseAction,
    /// Expose the dsh web UI on the machine's LAN IPv4 address (default on).
    #[serde(default = "default_true")]
    pub lan_access: bool,
}

fn default_true() -> bool {
    true
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            close_action: CloseAction::Ask,
            lan_access: true,
        }
    }
}

fn prefs_path(app: &AppHandle) -> Option<std::path::PathBuf> {
    app.path()
        .app_config_dir()
        .ok()
        .map(|d| d.join("prefs.json"))
}

/// Load preferences from disk; falls back to defaults on any error.
pub fn load(app: &AppHandle) -> Prefs {
    let Some(path) = prefs_path(app) else {
        return Prefs::default();
    };
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Persist preferences to disk (best effort).
pub fn save(app: &AppHandle, prefs: &Prefs) {
    if let Some(path) = prefs_path(app) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(
            path,
            serde_json::to_string_pretty(prefs).unwrap_or_default(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lan_access_defaults_true_for_old_prefs_json() {
        let p: Prefs = serde_json::from_str(r#"{"close_action":"tray"}"#).unwrap();
        assert!(p.lan_access);
        assert_eq!(p.close_action, CloseAction::Tray);
    }

    #[test]
    fn lan_access_false_is_respected() {
        let p: Prefs =
            serde_json::from_str(r#"{"close_action":"ask","lan_access":false}"#).unwrap();
        assert!(!p.lan_access);
    }
}
