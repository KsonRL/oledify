//! Oledify — make an IPS monitor look closer to an OLED.
//!
//! `oledify`            tray app (engine + tray icon + hotkey)
//! `oledify --settings` settings window (separate process, talks via config.toml)
//! `oledify --restore`  put the screen back to how it was and exit
#![cfg_attr(not(test), windows_subsystem = "windows")]

mod config;
mod curve;
mod dimming;
mod engine;
mod probe;
mod restore;
mod settings;
mod tray;
mod win;

use simplelog::{ConfigBuilder, LevelFilter, WriteLogger};

fn init_logging(tag: &str) {
    let path = config::log_path();
    // keep the log small: start fresh once it passes 1 MB
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1_000_000) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let cfg = ConfigBuilder::new()
            .set_time_format_rfc3339()
            .add_filter_allow_str("oledify")
            .build();
        let _ = WriteLogger::init(LevelFilter::Info, cfg, file);
    }
    log::info!("--- oledify {} {tag} ---", env!("CARGO_PKG_VERSION"));
}

fn main() {
    let arg = std::env::args().nth(1).unwrap_or_default();
    match arg.as_str() {
        "--restore" => {
            init_logging("restore");
            restore::restore_from_file();
        }
        "--quit" => {
            if let Some(q) = win::system::quit_event() {
                q.set(true);
            }
        }
        "--probe" => {
            init_logging("probe");
            probe::run();
        }
        "--settings" => {
            init_logging("settings");
            settings::run();
        }
        _ => {
            init_logging("tray");
            tray::run();
        }
    }
}
