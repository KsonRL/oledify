//! The settings window (its own process). Edits config.toml live; the tray
//! process picks changes up within a fraction of a second.

use crate::config::{Config, Status, VibranceBackendChoice, config_path, modified};
use crate::win::system::{self, CompareSignal, SingleInstance};
use eframe::egui::{self, Color32, RichText, Sense, Stroke, Vec2};
use std::time::{Duration, Instant, SystemTime};

const ACCENT: Color32 = Color32::from_rgb(0, 200, 255);

pub fn run() {
    let Some(_instance) = SingleInstance::acquire("Local\\OledifySettings") else {
        return;
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Oledify")
            .with_inner_size([560.0, 860.0])
            .with_min_inner_size([480.0, 500.0])
            .with_icon(egui::IconData {
                rgba: crate::tray::icon_rgba(false),
                width: 32,
                height: 32,
            }),
        ..Default::default()
    };
    if let Err(e) = eframe::run_native(
        "Oledify",
        options,
        Box::new(|cc| Ok(Box::new(SettingsApp::new(&cc.egui_ctx)))),
    ) {
        log::error!("settings window failed: {e}");
    }
}

struct SettingsApp {
    cfg: Config,
    saved: Config,
    cfg_mtime: Option<SystemTime>,
    changed_at: Option<Instant>,
    status: Option<Status>,
    status_at: Instant,
    compare: Option<CompareSignal>,
    comparing: bool,
    unlock_requested: bool,
}

impl SettingsApp {
    fn new(ctx: &egui::Context) -> Self {
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = Color32::BLACK;
        visuals.window_fill = Color32::BLACK;
        visuals.extreme_bg_color = Color32::from_gray(12);
        visuals.selection.bg_fill = ACCENT.linear_multiply(0.6);
        visuals.widgets.inactive.bg_fill = Color32::from_gray(28);
        ctx.all_styles_mut(|s| {
            s.visuals = visuals.clone();
            s.spacing.slider_width = 260.0;
        });
        let cfg = Config::load();
        SettingsApp {
            saved: cfg.clone(),
            cfg,
            cfg_mtime: modified(&config_path()),
            changed_at: None,
            status: Status::load(),
            status_at: Instant::now(),
            compare: CompareSignal::open(),
            comparing: false,
            unlock_requested: false,
        }
    }

    fn sync_files(&mut self) {
        // Save our edits shortly after the last change.
        if self.cfg != self.saved {
            let at = *self.changed_at.get_or_insert_with(Instant::now);
            if at.elapsed() > Duration::from_millis(120) {
                if self.cfg.start_with_windows != self.saved.start_with_windows {
                    system::set_start_with_windows(self.cfg.start_with_windows);
                }
                match self.cfg.save() {
                    Ok(()) => {
                        self.saved = self.cfg.clone();
                        self.cfg_mtime = modified(&config_path());
                    }
                    Err(e) => log::error!("could not save config: {e}"),
                }
                self.changed_at = None;
            }
        } else {
            self.changed_at = None;
            // Pick up changes made elsewhere (tray menu, hotkey).
            let mt = modified(&config_path());
            if mt != self.cfg_mtime {
                self.cfg_mtime = mt;
                self.cfg = Config::load();
                self.saved = self.cfg.clone();
            }
        }
        if self.status_at.elapsed() > Duration::from_millis(500) {
            self.status_at = Instant::now();
            self.status = Status::load();
        }
    }
}

fn pct_slider(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f64,
    range: std::ops::RangeInclusive<f64>,
    help: &str,
) {
    ui.horizontal(|ui| {
        ui.add_sized([150.0, 20.0], egui::Label::new(label));
        let mut p = *value * 100.0;
        let r = (*range.start() * 100.0)..=(*range.end() * 100.0);
        if ui
            .add(egui::Slider::new(&mut p, r).suffix(" %").fixed_decimals(0))
            .on_hover_text(help)
            .changed()
        {
            *value = p / 100.0;
        }
    });
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(14.0);
    ui.label(RichText::new(title).strong().size(16.0).color(ACCENT));
    ui.add_space(4.0);
}

fn badge(ui: &mut egui::Ui, text: &str, color: Color32) {
    ui.label(RichText::new(text).small().color(color));
}

/// Near-black steps, a grey ramp and color swatches. Drawn through the normal
/// display path, so it shows exactly what Oledify does to the screen.
fn test_pattern(ui: &mut egui::Ui) {
    let width = ui.available_width().min(520.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 190.0), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 4.0, Color32::BLACK);

    // Row 1: 0%..10% near-black steps.
    let steps = 11;
    let h1 = 50.0;
    let sw = width / steps as f32;
    for i in 0..steps {
        let v = (i as f32 / 100.0 * 255.0).round() as u8;
        let r =
            egui::Rect::from_min_size(rect.min + Vec2::new(i as f32 * sw, 0.0), Vec2::new(sw, h1));
        p.rect_filled(r.shrink(1.0), 0.0, Color32::from_gray(v));
        p.text(
            r.center_bottom() + Vec2::new(0.0, 10.0),
            egui::Align2::CENTER_CENTER,
            format!("{i}%"),
            egui::FontId::proportional(10.0),
            Color32::from_gray(140),
        );
    }

    // Row 2: smooth grey ramp.
    let y2 = rect.top() + h1 + 22.0;
    let cols = 128;
    let cw = width / cols as f32;
    for i in 0..cols {
        let v = (i as f32 / (cols - 1) as f32 * 255.0) as u8;
        let r = egui::Rect::from_min_size(
            egui::pos2(rect.left() + i as f32 * cw, y2),
            Vec2::new(cw + 0.5, 34.0),
        );
        p.rect_filled(r, 0.0, Color32::from_gray(v));
    }

    // Row 3: color swatches, bright and dark.
    let y3 = y2 + 44.0;
    let colors = [
        Color32::from_rgb(220, 40, 40),
        Color32::from_rgb(240, 140, 30),
        Color32::from_rgb(230, 210, 40),
        Color32::from_rgb(40, 190, 70),
        Color32::from_rgb(30, 170, 200),
        Color32::from_rgb(40, 70, 220),
        Color32::from_rgb(160, 50, 200),
        Color32::from_rgb(220, 170, 140),
    ];
    let cw = width / colors.len() as f32;
    for (i, c) in colors.iter().enumerate() {
        let x = rect.left() + i as f32 * cw;
        p.rect_filled(
            egui::Rect::from_min_size(egui::pos2(x, y3), Vec2::new(cw, 36.0)).shrink(2.0),
            2.0,
            *c,
        );
        let dark = Color32::from_rgb(c.r() / 4, c.g() / 4, c.b() / 4);
        p.rect_filled(
            egui::Rect::from_min_size(egui::pos2(x, y3 + 36.0), Vec2::new(cw, 30.0)).shrink(2.0),
            2.0,
            dark,
        );
    }
    p.rect_stroke(
        rect,
        4.0,
        Stroke::new(1.0, Color32::from_gray(40)),
        egui::StrokeKind::Outside,
    );
}

impl eframe::App for SettingsApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.sync_files();
        let ctx = ui.ctx().clone();
        ctx.request_repaint_after(Duration::from_millis(250));
        let tray_running = system::is_running("Local\\OledifyTray");

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Oledify").size(26.0).strong().color(Color32::WHITE));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let label = if self.cfg.enabled { "On" } else { "Paused" };
                    ui.toggle_value(&mut self.cfg.enabled, RichText::new(label).size(15.0));
                });
            });
            ui.label(RichText::new("Deeper blacks and richer colors for IPS screens.").color(Color32::GRAY));

            if !tray_running {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.colored_label(Color32::from_rgb(255, 170, 60), "Oledify isn't running, so changes won't apply.");
                    if ui.button("Start it").clicked() {
                        system::launch_self("");
                    }
                });
            }

            section(ui, "Black depth");
            pct_slider(ui, "Black crush", &mut self.cfg.black_crush, 0.0..=0.10, "Tones at or below this level become pure black.");
            pct_slider(ui, "Shadow contrast", &mut self.cfg.shadow_contrast, 0.0..=1.0, "Deepens dark tones without touching mid-tones or highlights.");

            section(ui, "Color");
            pct_slider(ui, "Vibrance", &mut self.cfg.vibrance, 0.0..=1.0, "Extra color saturation.");
            ui.horizontal(|ui| {
                ui.add_sized([150.0, 20.0], egui::Label::new("Method"));
                egui::ComboBox::from_id_salt("vib")
                    .selected_text(match self.cfg.vibrance_backend {
                        VibranceBackendChoice::Auto => "Automatic",
                        VibranceBackendChoice::Nvidia => "NVIDIA",
                        VibranceBackendChoice::Windows => "Windows color filter",
                        VibranceBackendChoice::Off => "Off",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.cfg.vibrance_backend, VibranceBackendChoice::Auto, "Automatic");
                        ui.selectable_value(&mut self.cfg.vibrance_backend, VibranceBackendChoice::Nvidia, "NVIDIA");
                        ui.selectable_value(&mut self.cfg.vibrance_backend, VibranceBackendChoice::Windows, "Windows color filter");
                        ui.selectable_value(&mut self.cfg.vibrance_backend, VibranceBackendChoice::Off, "Off");
                    });
            });
            if let Some(s) = &self.status {
                ui.label(RichText::new(format!("Using: {}", s.vibrance_backend)).small().color(Color32::GRAY));
            }

            section(ui, "Dark-scene dimming");
            ui.checkbox(&mut self.cfg.dimming, "Lower the backlight when the picture is mostly dark");
            ui.add_enabled_ui(self.cfg.dimming, |ui| {
                pct_slider(ui, "Lowest backlight", &mut self.cfg.min_backlight, 0.3..=1.0, "How far the backlight may drop. Lower = darker blacks, but more risk of banding.");
                pct_slider(ui, "Compensation", &mut self.cfg.compensation, 0.5..=1.5, "If dimmed scenes look darker or brighter than normal, trim this until they match.");
            });
            ui.label(
                RichText::new("Needs a monitor with DDC/CI turned on in its own menu. Pauses itself where it can't see the screen (some full-screen games, lock screen).")
                    .small()
                    .color(Color32::GRAY),
            );

            section(ui, "Monitors");
            let mut needs_unlock = false;
            if let Some(s) = self.status.clone() {
                if s.monitors.is_empty() {
                    ui.label(RichText::new("No monitor info yet.").color(Color32::GRAY));
                }
                for m in &s.monitors {
                    ui.horizontal(|ui| {
                        let mut on = self.cfg.monitor_enabled(&m.key);
                        if ui.checkbox(&mut on, format!("{}  ({})", m.name, m.gdi_name.trim_start_matches(r"\\.\"))).changed() {
                            self.cfg.monitors.insert(m.key.clone(), on);
                        }
                        if m.hdr {
                            badge(ui, "HDR on: black depth & dimming unavailable", Color32::from_rgb(255, 170, 60));
                        } else if m.gamma_error {
                            badge(ui, "Windows blocked the color curve", Color32::from_rgb(255, 100, 100));
                        } else if m.gamma_strength < 1.0 && on && self.cfg.enabled {
                            badge(ui, &format!("limited by Windows ({:.0}%)", m.gamma_strength * 100.0), Color32::from_rgb(255, 170, 60));
                        }
                        if self.cfg.dimming && on && !m.hdr {
                            if m.ddc {
                                badge(ui, &format!("backlight {:.0}%", m.backlight * 100.0), Color32::GRAY);
                            } else {
                                badge(ui, if m.dim_note.is_empty() { "no DDC/CI" } else { &m.dim_note }, Color32::GRAY);
                            }
                        }
                    });
                    needs_unlock |= m.gamma_error || (m.gamma_strength < 1.0 && !m.hdr);
                }
            }
            if needs_unlock {
                ui.add_space(6.0);
                ui.label("Windows limits how strong a color curve apps may set. You can lift that limit once (needs admin, then a restart).");
                if ui.button("Allow stronger settings…").clicked() {
                    system::request_gamma_unlock();
                    self.unlock_requested = true;
                }
                if self.unlock_requested {
                    ui.label(RichText::new("If you approved the prompt, restart Windows to finish.").small().color(ACCENT));
                }
            }

            section(ui, "Preview");
            ui.label(RichText::new("Each step below 10% should look distinct before Oledify and darker after.").small().color(Color32::GRAY));
            test_pattern(ui);
            ui.add_space(6.0);
            let btn = ui.add(egui::Button::new(RichText::new("  Hold to compare with the original  ").size(14.0)).sense(Sense::click_and_drag()));
            let down = btn.is_pointer_button_down_on();
            if down != self.comparing {
                self.comparing = down;
                if let Some(c) = &self.compare {
                    c.set(down);
                }
            }
            if down {
                ctx.request_repaint_after(Duration::from_millis(30));
            }

            section(ui, "General");
            ui.checkbox(&mut self.cfg.start_with_windows, "Start with Windows");
            ui.label(RichText::new("Pause / resume anywhere: Ctrl+Alt+O. Quitting from the tray always restores your screen.").small().color(Color32::GRAY));
            ui.horizontal(|ui| {
                if ui.button("Reset to defaults").clicked() {
                    let monitors = std::mem::take(&mut self.cfg.monitors);
                    self.cfg = Config { monitors, start_with_windows: self.cfg.start_with_windows, ..Config::default() };
                }
                if ui.button("Open log folder").clicked() {
                    let _ = std::process::Command::new("explorer").arg(crate::config::app_dir()).spawn();
                }
            });
            ui.add_space(12.0);
        });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(c) = &self.compare {
            c.set(false);
        }
        if self.cfg != self.saved {
            let _ = self.cfg.save();
        }
    }
}
