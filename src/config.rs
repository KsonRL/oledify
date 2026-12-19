//! Settings (config.toml), engine status (status.json) and app paths.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum VibranceBackendChoice {
    #[default]
    Auto,
    Nvidia,
    Windows,
    Off,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    /// 0.0..=0.10
    pub black_crush: f64,
    /// 0.0..=1.0
    pub shadow_contrast: f64,
    /// 0.0..=1.0 extra saturation
    pub vibrance: f64,
    pub vibrance_backend: VibranceBackendChoice,
    pub dimming: bool,
    /// 0.3..=1.0
    pub min_backlight: f64,
    /// 0.5..=1.5
    pub compensation: f64,
    pub start_with_windows: bool,
    /// Per-monitor on/off, keyed by the monitor's stable device path.
    pub monitors: BTreeMap<String, bool>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            enabled: true,
            black_crush: 0.03,
            shadow_contrast: 0.3,
            vibrance: 0.3,
            vibrance_backend: VibranceBackendChoice::Auto,
            dimming: false,
            min_backlight: 0.6,
            compensation: 1.0,
            start_with_windows: true,
            monitors: BTreeMap::new(),
        }
    }
}

impl Config {
    pub fn sanitized(mut self) -> Self {
        let fix =
            |v: f64, lo: f64, hi: f64, d: f64| if v.is_finite() { v.clamp(lo, hi) } else { d };
        let d = Config::default();
        self.black_crush = fix(self.black_crush, 0.0, 0.10, d.black_crush);
        self.shadow_contrast = fix(self.shadow_contrast, 0.0, 1.0, d.shadow_contrast);
        self.vibrance = fix(self.vibrance, 0.0, 1.0, d.vibrance);
        self.min_backlight = fix(self.min_backlight, 0.3, 1.0, d.min_backlight);
        self.compensation = fix(self.compensation, 0.5, 1.5, d.compensation);
        self
    }

    /// Monitors are on unless the user switched them off.
    pub fn monitor_enabled(&self, key: &str) -> bool {
        self.monitors.get(key).copied().unwrap_or(true)
    }

    pub fn load() -> Config {
        match std::fs::read_to_string(config_path()) {
            Ok(text) => toml::from_str::<Config>(&text).unwrap_or_else(|e| {
                log::warn!("config.toml is invalid, using defaults: {e}");
                Config::default()
            }),
            Err(_) => Config::default(),
        }
        .sanitized()
    }

    pub fn save(&self) -> anyhow::Result<()> {
        write_atomic(&config_path(), toml::to_string_pretty(self)?.as_bytes())
    }
}

/// What the engine reports back to the settings window.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Status {
    pub running: bool,
    pub vibrance_backend: String,
    pub monitors: Vec<MonitorStatus>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MonitorStatus {
    pub key: String,
    pub name: String,
    pub gdi_name: String,
    pub enabled: bool,
    pub hdr: bool,
    pub ddc: bool,
    /// Why dimming can't run on this monitor, if it can't.
    #[serde(default)]
    pub dim_note: String,
    /// 1.0 when the full curve was accepted; lower when Windows' ramp limit forced a weaker one.
    pub gamma_strength: f64,
    pub gamma_error: bool,
    /// Current backlight as a fraction of normal (1.0 when not dimming).
    pub backlight: f64,
}

impl Status {
    pub fn load() -> Option<Status> {
        serde_json::from_str(&std::fs::read_to_string(status_path()).ok()?).ok()
    }
    pub fn save(&self) -> anyhow::Result<()> {
        write_atomic(
            &status_path(),
            serde_json::to_string_pretty(self)?.as_bytes(),
        )
    }
}

pub fn app_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("Oledify");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn config_path() -> PathBuf {
    app_dir().join("config.toml")
}
pub fn status_path() -> PathBuf {
    app_dir().join("status.json")
}
pub fn restore_path() -> PathBuf {
    app_dir().join("restore.json")
}
pub fn log_path() -> PathBuf {
    app_dir().join("oledify.log")
}

pub fn modified(path: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

pub fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> anyhow::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_partial_files() {
        let mut c = Config::default();
        c.monitors.insert("x".into(), false);
        let back: Config = toml::from_str(&toml::to_string_pretty(&c).unwrap()).unwrap();
        assert_eq!(back, c);
        let partial: Config = toml::from_str("vibrance = 0.8").unwrap();
        assert_eq!(partial.vibrance, 0.8);
        assert_eq!(partial.black_crush, Config::default().black_crush);
    }

    #[test]
    fn sanitize_clamps() {
        let c = Config {
            black_crush: 5.0,
            min_backlight: 0.0,
            vibrance: f64::NAN,
            ..Config::default()
        }
        .sanitized();
        assert_eq!(c.black_crush, 0.10);
        assert_eq!(c.min_backlight, 0.3);
        assert_eq!(c.vibrance, Config::default().vibrance);
    }

    #[test]
    fn monitors_default_on() {
        let mut c = Config::default();
        assert!(c.monitor_enabled("a"));
        c.monitors.insert("a".into(), false);
        assert!(!c.monitor_enabled("a"));
    }
}
