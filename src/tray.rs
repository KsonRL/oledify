//! The tray process: crash-safe startup, the engine thread, tray icon, menu and hotkey.

use crate::config::Config;
use crate::engine::{Cmd, Engine};
use crate::restore;
use crate::win::system::{self, SingleInstance};
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, TrayIconBuilder, TrayIconEvent};

/// A 32x32 icon: black disc with a cyan-to-magenta ring.
pub fn icon_rgba(dim: bool) -> Vec<u8> {
    let n = 32usize;
    let mut px = vec![0u8; n * n * 4];
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = (x as f32 - 15.5, y as f32 - 15.5);
            let r = (dx * dx + dy * dy).sqrt();
            let i = (y * n + x) * 4;
            let a = (15.5 - r).clamp(0.0, 1.0);
            let (mut cr, mut cg, mut cb) = (0u8, 0u8, 0u8);
            if r > 11.0 {
                let t = (dy.atan2(dx) / std::f32::consts::TAU + 0.5).clamp(0.0, 1.0);
                cr = (40.0 + 215.0 * t) as u8;
                cg = (220.0 - 170.0 * t) as u8;
                cb = 255;
                if dim {
                    (cr, cg, cb) = (110, 110, 110);
                }
            }
            px[i..i + 4].copy_from_slice(&[cr, cg, cb, (a * 255.0) as u8]);
        }
    }
    px
}

fn icon(dim: bool) -> Option<Icon> {
    Icon::from_rgba(icon_rgba(dim), 32, 32).ok()
}

fn set_enabled(on: bool) {
    let mut cfg = Config::load();
    if cfg.enabled != on {
        cfg.enabled = on;
        if let Err(e) = cfg.save() {
            log::error!("could not save config: {e}");
        }
    }
}

pub fn run() {
    let Some(_instance) = SingleInstance::acquire("Local\\OledifyTray") else {
        // Already running: opening it again means "show me the settings".
        system::launch_self("--settings");
        return;
    };

    // If the last run crashed, put the screen back before anything else.
    if restore::restore_from_file() {
        log::warn!("previous run did not exit cleanly; screen restored");
    }
    std::panic::set_hook(Box::new(|info| {
        log::error!("panic: {info}");
        restore::restore_from_file();
        std::process::exit(1);
    }));

    let mut cfg = Config::load();
    if !crate::config::config_path().exists() {
        let _ = cfg.save();
    }
    if cfg.start_with_windows != system::is_start_with_windows() {
        system::set_start_with_windows(cfg.start_with_windows);
    }

    let (tx, rx) = channel();
    let engine = std::thread::Builder::new()
        .name("oledify-engine".into())
        .spawn(move || Engine::new().run(rx))
        .expect("engine thread");

    system::watch_session_end(|| {
        log::info!("session ending: restoring screen");
        restore::restore_from_file();
    });

    let menu = Menu::new();
    let enabled = CheckMenuItem::new("Enabled  (Ctrl+Alt+O)", true, cfg.enabled, None);
    let settings = MenuItem::new("Settings…", true, None);
    let startup = CheckMenuItem::new("Start with Windows", true, cfg.start_with_windows, None);
    let quit = MenuItem::new("Quit (restores screen)", true, None);
    let _ = menu.append_items(&[
        &enabled,
        &settings,
        &PredefinedMenuItem::separator(),
        &startup,
        &quit,
    ]);

    let mut builder = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("Oledify");
    if let Some(i) = icon(!cfg.enabled) {
        builder = builder.with_icon(i);
    }
    let tray = match builder.build() {
        Ok(t) => t,
        Err(e) => {
            log::error!("could not create tray icon: {e}");
            let _ = tx.send(Cmd::Quit);
            let _ = engine.join();
            return;
        }
    };

    let hotkeys = GlobalHotKeyManager::new().ok();
    let hotkey = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyO);
    if let Some(m) = &hotkeys
        && m.register(hotkey).is_err()
    {
        log::warn!("Ctrl+Alt+O is taken by another app");
    }

    let quit_signal = system::quit_event();
    if let Some(q) = &quit_signal {
        q.set(false);
    }
    let mut last_sync = Instant::now();
    let mut shown_enabled = cfg.enabled;
    loop {
        if !system::pump_messages(100) || quit_signal.as_ref().is_some_and(|q| q.is_set()) {
            break;
        }
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            if ev.id == enabled.id() {
                set_enabled(enabled.is_checked());
            } else if ev.id == settings.id() {
                system::launch_self("--settings");
            } else if ev.id == startup.id() {
                let mut c = Config::load();
                c.start_with_windows = startup.is_checked();
                let _ = c.save();
                system::set_start_with_windows(c.start_with_windows);
            } else if ev.id == quit.id() {
                let _ = tx.send(Cmd::Quit);
                let _ = engine.join();
                return;
            }
        }
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } = ev
            {
                system::launch_self("--settings");
            }
        }
        while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
            if ev.id == hotkey.id() && ev.state == HotKeyState::Pressed {
                set_enabled(!Config::load().enabled);
                last_sync = Instant::now() - Duration::from_secs(1);
            }
        }
        // Keep the tray in step with changes made in the settings window.
        if last_sync.elapsed() > Duration::from_millis(500) {
            last_sync = Instant::now();
            cfg = Config::load();
            enabled.set_checked(cfg.enabled);
            startup.set_checked(cfg.start_with_windows);
            if shown_enabled != cfg.enabled {
                shown_enabled = cfg.enabled;
                let _ = tray.set_icon(icon(!cfg.enabled));
                let _ = tray.set_tooltip(Some(if cfg.enabled {
                    "Oledify"
                } else {
                    "Oledify (paused)"
                }));
            }
        }
    }
    let _ = tx.send(Cmd::Quit);
    let _ = engine.join();
}
