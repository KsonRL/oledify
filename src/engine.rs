//! The engine thread: watches config.toml, keeps every enabled monitor's gamma
//! ramp, vibrance and (optionally) backlight where they should be, re-applies
//! when Windows resets them, and restores everything when told to stop.

use crate::config::{Config, MonitorStatus, Status, VibranceBackendChoice, config_path, modified};
use crate::curve::{CurveParams, Ramp, build_ramp};
use crate::dimming::{Controller, DimSettings, FrameStats};
use crate::restore::{MonitorOriginal, RestoreState, ramp_to_vec, restore_monitor, vec_to_ramp};
use crate::win::capture::Capturer;
use crate::win::ddc::DdcWorker;
use crate::win::monitors::{self, Monitor};
use crate::win::system::CompareSignal;
use crate::win::vibrance::{Magnifier, Nvapi, nv_level_for};
use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime};

pub enum Cmd {
    Quit,
}

const GAMMA_FALLBACK_STRENGTHS: [f64; 5] = [1.0, 0.75, 0.5, 0.3, 0.15];

struct Dimmer {
    ddc: DdcWorker,
    /// The user's normal brightness (DDC units) — what 100% means.
    normal: u32,
    controller: Controller,
    capturer: Option<Capturer>,
    capture_retry: Instant,
    stats: FrameStats,
    last_grab: Instant,
    last_tick: Instant,
}

#[derive(Default)]
struct MonState {
    mon: Option<Monitor>,
    applied_ramp: Option<Ramp>,
    gamma_strength: f64,
    gamma_error: bool,
    applied_vibrance: Option<i32>,
    dimmer: Option<Dimmer>,
    /// DDC probe failed or no headroom: don't retry every tick.
    no_ddc: bool,
    dim_note: String,
    lift: f64,
}

enum VibranceBackend {
    None,
    Nvidia(Nvapi),
    Windows(Option<Magnifier>, Option<f64>),
}

impl VibranceBackend {
    fn name(&self) -> &'static str {
        match self {
            VibranceBackend::None => "Off",
            VibranceBackend::Nvidia(_) => "NVIDIA Digital Vibrance",
            VibranceBackend::Windows(Some(_), _) => "Windows color filter (whole desktop)",
            VibranceBackend::Windows(None, _) => "Unavailable",
        }
    }
    fn nv(&self) -> Option<&Nvapi> {
        match self {
            VibranceBackend::Nvidia(n) => Some(n),
            _ => None,
        }
    }
    fn create(choice: VibranceBackendChoice) -> VibranceBackend {
        let nv = || Nvapi::load().map(VibranceBackend::Nvidia);
        let win = || VibranceBackend::Windows(Magnifier::init(), None);
        match choice {
            VibranceBackendChoice::Off => VibranceBackend::None,
            VibranceBackendChoice::Nvidia => nv().unwrap_or(VibranceBackend::None),
            VibranceBackendChoice::Windows => win(),
            VibranceBackendChoice::Auto => nv().unwrap_or_else(win),
        }
    }
}

pub struct Engine {
    cfg: Config,
    cfg_mtime: Option<SystemTime>,
    restore: RestoreState,
    mons: BTreeMap<String, MonState>,
    vib: VibranceBackend,
    vib_choice: VibranceBackendChoice,
    compare: Option<CompareSignal>,
    last_enum: Instant,
    last_verify: Instant,
    last_status: Instant,
    status_dirty: bool,
}

impl Engine {
    pub fn new() -> Engine {
        let cfg = Config::load();
        let vib = VibranceBackend::create(cfg.vibrance_backend);
        log::info!("vibrance backend: {}", vib.name());
        let past = Instant::now() - Duration::from_secs(60);
        Engine {
            vib_choice: cfg.vibrance_backend,
            cfg,
            cfg_mtime: modified(&config_path()),
            restore: RestoreState::default(),
            mons: BTreeMap::new(),
            vib,
            compare: CompareSignal::open(),
            last_enum: past,
            last_verify: past,
            last_status: past,
            status_dirty: true,
        }
    }

    pub fn run(mut self, rx: Receiver<Cmd>) {
        loop {
            self.tick();
            let fast = self.mons.values().any(|m| m.dimmer.is_some());
            match rx.recv_timeout(Duration::from_millis(if fast { 33 } else { 150 })) {
                Ok(Cmd::Quit) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        self.restore_all();
        let _ = Status {
            running: false,
            vibrance_backend: self.vib.name().into(),
            monitors: vec![],
        }
        .save();
        log::info!("engine stopped, screen restored");
    }

    fn active(&self) -> bool {
        self.cfg.enabled && !self.compare.as_ref().is_some_and(|c| c.is_set())
    }

    fn tick(&mut self) {
        let now = Instant::now();
        // 1. config changes
        let mt = modified(&config_path());
        if mt != self.cfg_mtime {
            self.cfg_mtime = mt;
            let new = Config::load();
            if new.vibrance_backend != self.vib_choice {
                self.restore_vibrance_all();
                self.vib = VibranceBackend::create(new.vibrance_backend);
                self.vib_choice = new.vibrance_backend;
                log::info!("vibrance backend: {}", self.vib.name());
            }
            self.cfg = new;
            self.status_dirty = true;
        }

        // 2. monitor hot-plug / HDR changes
        if now - self.last_enum > Duration::from_secs(2) {
            self.last_enum = now;
            self.refresh_monitors();
        }
        let verify = now - self.last_verify > Duration::from_secs(2);
        if verify {
            self.last_verify = now;
        }

        // 3. per-monitor work
        let active = self.active();
        let keys: Vec<String> = self.mons.keys().cloned().collect();
        for gdi in keys {
            let mon = self.mons[&gdi].mon.clone().expect("monitor");
            let on = active && self.cfg.monitor_enabled(&mon.key);
            if on {
                self.apply_monitor(&mon, verify);
            } else {
                self.release_monitor(&gdi);
            }
        }

        // 4. whole-desktop vibrance fallback
        let want = active.then_some(self.cfg.vibrance);
        if let VibranceBackend::Windows(Some(mag), applied) = &mut self.vib
            && (*applied != want || verify)
        {
            if !mag.apply(want.unwrap_or(0.0)) {
                log::warn!("MagSetFullscreenColorEffect failed");
            }
            *applied = want;
        }

        if self.status_dirty || now - self.last_status > Duration::from_secs(1) {
            self.write_status();
        }
    }

    fn refresh_monitors(&mut self) {
        let list = monitors::enumerate();
        // removed monitors: forget them (their DC is gone; Windows resets them)
        let gone: Vec<String> = self
            .mons
            .keys()
            .filter(|g| !list.iter().any(|m| &m.gdi_name == *g))
            .cloned()
            .collect();
        for g in gone {
            self.mons.remove(&g);
            self.restore.monitors.remove(&g);
            self.restore.save();
            self.status_dirty = true;
        }
        for m in list {
            let st = self
                .mons
                .entry(m.gdi_name.clone())
                .or_insert_with(|| MonState {
                    gamma_strength: 1.0,
                    lift: 1.0,
                    ..Default::default()
                });
            if st
                .mon
                .as_ref()
                .is_none_or(|old| old.hdr != m.hdr || old.key != m.key)
            {
                self.status_dirty = true;
                if st.mon.as_ref().is_some_and(|old| old.hdr != m.hdr) {
                    log::info!("{}: HDR {}", m.name, if m.hdr { "on" } else { "off" });
                    st.applied_ramp = None;
                    st.dimmer = None;
                }
            }
            st.mon = Some(m);
        }
    }

    fn original(&mut self, gdi: &str) -> &mut MonitorOriginal {
        self.restore.monitors.entry(gdi.to_string()).or_default()
    }

    fn apply_monitor(&mut self, mon: &Monitor, verify: bool) {
        let gdi = mon.gdi_name.as_str();
        let cfg = self.cfg.clone();

        // --- backlight dimming ---
        let mut lift = 1.0;
        let want_dim = cfg.dimming && !mon.hdr;
        if want_dim {
            lift = self.dim_step(mon, &cfg);
        } else {
            self.stop_dimming(gdi);
            let st = self.mons.get_mut(gdi).unwrap();
            st.no_ddc = false;
            st.dim_note.clear();
        }

        // --- gamma (black depth + lift) ---
        if !mon.hdr {
            if self.original(gdi).ramp.is_none() {
                match crate::win::gamma::get(gdi) {
                    Some(r) => {
                        self.original(gdi).ramp = Some(ramp_to_vec(&r));
                        self.restore.save();
                    }
                    None => {
                        let st = self.mons.get_mut(gdi).unwrap();
                        st.gamma_error = true;
                        return;
                    }
                }
            }
            let orig = vec_to_ramp(self.restore.monitors[gdi].ramp.as_ref().unwrap()).unwrap();
            let params = CurveParams {
                black_crush: cfg.black_crush,
                shadow_contrast: cfg.shadow_contrast,
                lift,
            };
            let st = self.mons.get_mut(gdi).unwrap();
            st.lift = lift;
            let current_strength = st.gamma_strength;
            let desired = build_ramp(&orig, &params.scaled(current_strength));
            let reset_by_windows = verify
                && st.applied_ramp.is_some()
                && crate::win::gamma::get(gdi).is_some_and(|r| Some(r) != st.applied_ramp);
            if st.applied_ramp != Some(desired)
                || reset_by_windows
                || (verify && st.gamma_strength < 1.0)
            {
                // Try full strength first (the limit may have been unlocked), then weaker.
                let mut done = false;
                for &s in GAMMA_FALLBACK_STRENGTHS.iter() {
                    let r = build_ramp(&orig, &params.scaled(s));
                    if crate::win::gamma::set(gdi, &r) {
                        if s != st.gamma_strength {
                            log::info!("{}: gamma applied at strength {s}", mon.name);
                            self.status_dirty = true;
                        }
                        st.gamma_strength = s;
                        st.applied_ramp = Some(r);
                        st.gamma_error = false;
                        done = true;
                        break;
                    }
                }
                if !done && !st.gamma_error {
                    log::warn!("{}: Windows rejected every gamma ramp", mon.name);
                    st.gamma_error = true;
                    self.status_dirty = true;
                }
            }
        }

        // --- NVIDIA vibrance ---
        if let VibranceBackend::Nvidia(nv) = &self.vib {
            let st = self.mons.get_mut(gdi).unwrap();
            if st.applied_vibrance.is_none() || verify {
                let orig_level = self.restore.monitors.get(gdi).and_then(|o| o.vibrance);
                let level = nv.level(gdi);
                if let Some(level) = level {
                    let base = match orig_level {
                        Some(o) => crate::win::vibrance::DvcLevel {
                            current: o,
                            ..level
                        },
                        None => {
                            self.restore
                                .monitors
                                .entry(gdi.to_string())
                                .or_default()
                                .vibrance = Some(level.current);
                            self.restore.save();
                            level
                        }
                    };
                    let target = nv_level_for(cfg.vibrance, base);
                    if level.current != target || st.applied_vibrance != Some(target) {
                        if nv.set(gdi, target) {
                            st.applied_vibrance = Some(target);
                        } else {
                            log::warn!("{}: NvAPI_SetDVCLevel failed", mon.name);
                        }
                    }
                }
            }
        }
    }

    /// One dimming step for a monitor; returns the lift to apply.
    fn dim_step(&mut self, mon: &Monitor, cfg: &Config) -> f64 {
        let gdi = mon.gdi_name.as_str();
        let now = Instant::now();
        let st = self.mons.get_mut(gdi).unwrap();
        if st.dimmer.is_none() {
            if st.no_ddc {
                return 1.0;
            }
            match DdcWorker::spawn(mon.hmonitor) {
                Some(ddc) if ddc.initial.current < ddc.initial.min + 10 => {
                    log::info!(
                        "{}: brightness already near minimum ({:?}), nothing to dim",
                        mon.name,
                        ddc.initial
                    );
                    st.no_ddc = true;
                    st.dim_note = "brightness already at its lowest".into();
                    self.status_dirty = true;
                    return 1.0;
                }
                Some(ddc) => {
                    let normal = self
                        .restore
                        .monitors
                        .get(gdi)
                        .and_then(|o| o.brightness)
                        .unwrap_or(ddc.initial.current)
                        .max(ddc.initial.min + 1);
                    log::info!(
                        "{}: DDC/CI ok, normal brightness {normal} ({:?})",
                        mon.name,
                        ddc.initial
                    );
                    let mut controller = Controller::new();
                    controller.on_written(ddc.initial.current as f64 / normal as f64);
                    st.dimmer = Some(Dimmer {
                        ddc,
                        normal,
                        controller,
                        capturer: None,
                        capture_retry: now,
                        stats: FrameStats::BRIGHT,
                        last_grab: now,
                        last_tick: now,
                    });
                    self.status_dirty = true;
                    let o = self.restore.monitors.entry(gdi.to_string()).or_default();
                    if o.brightness.is_none() {
                        o.brightness = Some(normal);
                        self.restore.save();
                    }
                }
                None => {
                    log::info!("{}: no DDC/CI brightness control", mon.name);
                    st.no_ddc = true;
                    st.dim_note = "no DDC/CI".into();
                    self.status_dirty = true;
                    return 1.0;
                }
            }
        }
        let st = self.mons.get_mut(gdi).unwrap();
        let d = st.dimmer.as_mut().unwrap();

        if let Some(v) = d.ddc.poll_confirmed() {
            d.controller.on_written(v as f64 / d.normal as f64);
        }
        if d.capturer.is_none() && now >= d.capture_retry {
            match Capturer::new(gdi) {
                Ok(c) => d.capturer = Some(c),
                Err(e) => {
                    log::debug!("{}: capture unavailable: {e}", mon.name);
                    d.capture_retry = now + Duration::from_secs(3);
                }
            }
        }
        if now - d.last_grab >= Duration::from_millis(100) {
            d.last_grab = now;
            match d.capturer.as_mut().map(|c| c.grab()) {
                Some(Ok(Some(s))) => d.stats = s,
                Some(Ok(None)) => {}
                Some(Err(e)) => {
                    log::debug!("{}: capture lost: {e}", mon.name);
                    d.capturer = None;
                    d.capture_retry = now + Duration::from_millis(500);
                    d.stats = FrameStats::BRIGHT; // can't see the screen: go back to normal brightness
                }
                None => d.stats = FrameStats::BRIGHT,
            }
        }
        let dt = (now - d.last_tick).as_secs_f64();
        d.last_tick = now;
        let settings = DimSettings {
            min_backlight: cfg.min_backlight,
            compensation: cfg.compensation,
        };
        let t = process_seconds();
        let decision = d.controller.update(d.stats, &settings, t, dt);
        if let Some(frac) = decision.write {
            let min = d.ddc.initial.min;
            let value = ((d.normal as f64 * frac).round() as u32).clamp(min, d.normal);
            d.ddc.request(value);
        }
        decision.lift
    }

    fn stop_dimming(&mut self, gdi: &str) {
        let Some(st) = self.mons.get_mut(gdi) else {
            return;
        };
        if let Some(d) = st.dimmer.take() {
            d.ddc.request(d.normal);
            drop(d); // worker finishes the write, then exits
            if let Some(o) = self.restore.monitors.get_mut(gdi) {
                o.brightness = None;
            }
            self.restore.save();
            self.status_dirty = true;
        }
        st.lift = 1.0;
    }

    /// Put one monitor back to how it was and forget its originals.
    fn release_monitor(&mut self, gdi: &str) {
        self.stop_dimming(gdi);
        let st = self.mons.get_mut(gdi).unwrap();
        let changed = st.applied_ramp.is_some() || st.applied_vibrance.is_some();
        if !changed {
            return;
        }
        if let Some(orig) = self.restore.monitors.remove(gdi) {
            let orig = MonitorOriginal {
                brightness: None,
                ..orig
            };
            restore_monitor(gdi, &orig, None, self.vib.nv());
        }
        st.applied_ramp = None;
        st.applied_vibrance = None;
        self.restore.save();
        self.status_dirty = true;
    }

    fn restore_vibrance_all(&mut self) {
        if let VibranceBackend::Nvidia(nv) = &self.vib {
            for (gdi, o) in self.restore.monitors.iter_mut() {
                if let Some(level) = o.vibrance.take() {
                    nv.set(gdi, level);
                }
            }
        }
        if let VibranceBackend::Windows(Some(m), applied) = &mut self.vib {
            m.clear();
            *applied = None;
        }
        for st in self.mons.values_mut() {
            st.applied_vibrance = None;
        }
        self.restore.save();
    }

    fn restore_all(&mut self) {
        for st in self.mons.values_mut() {
            st.dimmer = None; // stop workers before writing synchronously
        }
        let hmons: BTreeMap<String, isize> = self
            .mons
            .iter()
            .filter_map(|(g, s)| s.mon.as_ref().map(|m| (g.clone(), m.hmonitor)))
            .collect();
        for (gdi, orig) in &self.restore.monitors {
            restore_monitor(gdi, orig, hmons.get(gdi).copied(), self.vib.nv());
        }
        if let VibranceBackend::Windows(Some(m), _) = &mut self.vib {
            m.clear();
        }
        self.restore.monitors.clear();
        RestoreState::delete();
    }

    fn write_status(&mut self) {
        self.status_dirty = false;
        self.last_status = Instant::now();
        let monitors = self
            .mons
            .values()
            .filter_map(|st| {
                let m = st.mon.as_ref()?;
                Some(MonitorStatus {
                    key: m.key.clone(),
                    name: m.name.clone(),
                    gdi_name: m.gdi_name.clone(),
                    enabled: self.cfg.monitor_enabled(&m.key),
                    hdr: m.hdr,
                    ddc: !st.no_ddc,
                    dim_note: st.dim_note.clone(),
                    gamma_strength: st.gamma_strength,
                    gamma_error: st.gamma_error,
                    backlight: st
                        .dimmer
                        .as_ref()
                        .map(|d| d.controller.written())
                        .unwrap_or(1.0),
                })
            })
            .collect();
        let s = Status {
            running: self.active(),
            vibrance_backend: self.vib.name().into(),
            monitors,
        };
        if let Err(e) = s.save() {
            log::warn!("could not write status: {e}");
        }
    }
}

fn process_seconds() -> f64 {
    use std::sync::OnceLock;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}
