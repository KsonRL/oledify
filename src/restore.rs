//! The screen's original state, saved to restore.json *before* Oledify changes
//! anything, so it can always be put back: on quit, pause, panic, session end,
//! `--restore`, or on the next launch after a crash.

use crate::config::{restore_path, write_atomic};
use crate::curve::Ramp;
use crate::win::{ddc, gamma, monitors, vibrance::Nvapi};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MonitorOriginal {
    /// 768 entries: R, G, B ramps of 256 each.
    pub ramp: Option<Vec<u16>>,
    pub vibrance: Option<i32>,
    pub brightness: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RestoreState {
    /// Keyed by GDI device name (\\.\DISPLAYn).
    pub monitors: BTreeMap<String, MonitorOriginal>,
}

pub fn ramp_to_vec(r: &Ramp) -> Vec<u16> {
    r.iter().flatten().copied().collect()
}

pub fn vec_to_ramp(v: &[u16]) -> Option<Ramp> {
    if v.len() != 768 {
        return None;
    }
    let mut r: Ramp = [[0; 256]; 3];
    for (c, ch) in r.iter_mut().enumerate() {
        ch.copy_from_slice(&v[c * 256..(c + 1) * 256]);
    }
    Some(r)
}

impl RestoreState {
    pub fn load() -> Option<RestoreState> {
        serde_json::from_str(&std::fs::read_to_string(restore_path()).ok()?).ok()
    }

    pub fn save(&self) {
        if self
            .monitors
            .values()
            .all(|m| *m == MonitorOriginal::default())
        {
            Self::delete();
            return;
        }
        match serde_json::to_vec(self) {
            Ok(bytes) => {
                if let Err(e) = write_atomic(&restore_path(), &bytes) {
                    log::error!("could not save restore.json: {e}");
                }
            }
            Err(e) => log::error!("could not encode restore state: {e}"),
        }
    }

    pub fn delete() {
        let _ = std::fs::remove_file(restore_path());
    }
}

/// Put one monitor back. `nv` is optional so this also works from a panic hook.
pub fn restore_monitor(
    gdi_name: &str,
    orig: &MonitorOriginal,
    hmonitor: Option<isize>,
    nv: Option<&Nvapi>,
) {
    if let Some(r) = orig.ramp.as_deref().and_then(vec_to_ramp)
        && !gamma::set(gdi_name, &r)
    {
        log::warn!("could not restore gamma on {gdi_name}");
    }
    if let (Some(level), Some(nv)) = (orig.vibrance, nv)
        && !nv.set(gdi_name, level)
    {
        log::warn!("could not restore vibrance on {gdi_name}");
    }
    if let (Some(b), Some(h)) = (orig.brightness, hmonitor)
        && !ddc::write(h, b)
    {
        log::warn!("could not restore brightness on {gdi_name}");
    }
}

/// Restore everything recorded in restore.json, then delete it.
/// Safe to call from anywhere, including a panic hook.
pub fn restore_from_file() -> bool {
    let Some(state) = RestoreState::load() else {
        return false;
    };
    log::info!("restoring screen state from restore.json");
    let mons = monitors::enumerate();
    let nv = state
        .monitors
        .values()
        .any(|m| m.vibrance.is_some())
        .then(Nvapi::load)
        .flatten();
    for (gdi, orig) in &state.monitors {
        let h = mons.iter().find(|m| &m.gdi_name == gdi).map(|m| m.hmonitor);
        restore_monitor(gdi, orig, h, nv.as_ref());
    }
    RestoreState::delete();
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::curve::identity_ramp;

    #[test]
    fn ramp_vec_roundtrip() {
        let mut r = identity_ramp();
        r[2][10] = 7;
        assert_eq!(vec_to_ramp(&ramp_to_vec(&r)), Some(r));
        assert_eq!(vec_to_ramp(&[0; 5]), None);
    }
}
