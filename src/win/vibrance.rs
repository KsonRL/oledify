//! Saturation boost: NVIDIA Digital Vibrance (NVAPI) first, Windows Magnification
//! API color matrix as the fallback for other GPUs.

use std::ffi::{CString, c_void};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::Magnification::{
    MAGCOLOREFFECT, MagInitialize, MagSetFullscreenColorEffect, MagUninitialize,
};
use windows::core::{s, w};

// NVAPI function IDs, from NVIDIA's public NVAPI SDK (nvapi_interface.h).
const ID_INITIALIZE: u32 = 0x0150_E828;
const ID_GET_ASSOCIATED_DISPLAY_HANDLE: u32 = 0x35C2_9134;
const ID_GET_DVC_INFO: u32 = 0x4085_DE45;
const ID_SET_DVC_LEVEL: u32 = 0x1724_09B4;

type QueryInterface = unsafe extern "C" fn(u32) -> *mut c_void;
type Initialize = unsafe extern "C" fn() -> i32;
type GetAssociated = unsafe extern "C" fn(*const i8, *mut *mut c_void) -> i32;
type GetDvcInfo = unsafe extern "C" fn(*mut c_void, u32, *mut DvcInfo) -> i32;
type SetDvcLevel = unsafe extern "C" fn(*mut c_void, u32, i32) -> i32;

#[repr(C)]
#[derive(Default, Debug, Clone, Copy)]
struct DvcInfo {
    version: u32,
    current: u32,
    min: u32,
    max: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DvcLevel {
    pub current: i32,
    pub min: i32,
    pub max: i32,
}

pub struct Nvapi {
    get_handle: GetAssociated,
    get_info: GetDvcInfo,
    set_level: SetDvcLevel,
}

// The function pointers are plain C entry points; NVAPI is thread-safe for these calls.
unsafe impl Send for Nvapi {}

impl Nvapi {
    pub fn load() -> Option<Nvapi> {
        unsafe {
            let lib = LoadLibraryW(w!("nvapi64.dll")).ok()?;
            let qi = GetProcAddress(lib, s!("nvapi_QueryInterface"))?;
            let qi: QueryInterface = std::mem::transmute(qi);
            let f = |id: u32| {
                let p = qi(id);
                (!p.is_null()).then_some(p)
            };
            let init: Initialize = std::mem::transmute(f(ID_INITIALIZE)?);
            if init() != 0 {
                return None;
            }
            Some(Nvapi {
                get_handle: std::mem::transmute::<*mut c_void, GetAssociated>(f(
                    ID_GET_ASSOCIATED_DISPLAY_HANDLE,
                )?),
                get_info: std::mem::transmute::<*mut c_void, GetDvcInfo>(f(ID_GET_DVC_INFO)?),
                set_level: std::mem::transmute::<*mut c_void, SetDvcLevel>(f(ID_SET_DVC_LEVEL)?),
            })
        }
    }

    fn handle(&self, gdi_name: &str) -> Option<*mut c_void> {
        let name = CString::new(gdi_name).ok()?;
        let mut h = std::ptr::null_mut();
        let r = unsafe { (self.get_handle)(name.as_ptr(), &mut h) };
        (r == 0 && !h.is_null()).then_some(h)
    }

    pub fn level(&self, gdi_name: &str) -> Option<DvcLevel> {
        let h = self.handle(gdi_name)?;
        let mut info = DvcInfo {
            version: size_of::<DvcInfo>() as u32 | (1 << 16),
            ..Default::default()
        };
        let r = unsafe { (self.get_info)(h, 0, &mut info) };
        (r == 0).then_some(DvcLevel {
            current: info.current as i32,
            min: info.min as i32,
            max: info.max as i32,
        })
    }

    pub fn set(&self, gdi_name: &str, level: i32) -> bool {
        let Some(h) = self.handle(gdi_name) else {
            return false;
        };
        unsafe { (self.set_level)(h, 0, level) == 0 }
    }
}

/// Map a 0..1 boost onto the driver range, starting from the user's own level.
pub fn nv_level_for(boost: f64, original: DvcLevel) -> i32 {
    let base = original.current.clamp(original.min, original.max);
    let lvl = base as f64 + (original.max - base) as f64 * boost.clamp(0.0, 1.0);
    lvl.round() as i32
}

/// Row-vector 5x5 saturation matrix for MAGCOLOREFFECT (out = in * M).
pub fn saturation_matrix(boost: f64) -> [f32; 25] {
    let s = 1.0 + boost.clamp(0.0, 1.0);
    let w = [0.2126, 0.7152, 0.0722];
    let mut m = [0f32; 25];
    for i in 0..3 {
        for j in 0..3 {
            m[i * 5 + j] = ((1.0 - s) * w[i] + if i == j { s } else { 0.0 }) as f32;
        }
    }
    m[3 * 5 + 3] = 1.0;
    m[4 * 5 + 4] = 1.0;
    m
}

/// Whole-desktop saturation via the Magnification API. Must be used from one thread.
pub struct Magnifier {
    active: bool,
}

impl Magnifier {
    pub fn init() -> Option<Magnifier> {
        unsafe {
            MagInitialize()
                .as_bool()
                .then_some(Magnifier { active: false })
        }
    }

    pub fn apply(&mut self, boost: f64) -> bool {
        let effect = MAGCOLOREFFECT {
            transform: saturation_matrix(boost),
        };
        self.active = boost > 0.0;
        unsafe { MagSetFullscreenColorEffect(&effect).as_bool() }
    }

    pub fn clear(&mut self) {
        if self.active {
            self.apply(0.0);
        }
    }
}

impl Drop for Magnifier {
    fn drop(&mut self) {
        self.clear();
        unsafe {
            let _ = MagUninitialize();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrix_is_identity_at_zero_and_keeps_grey() {
        let m = saturation_matrix(0.0);
        for i in 0..5 {
            for j in 0..5 {
                assert!((m[i * 5 + j] - if i == j { 1.0 } else { 0.0 }).abs() < 1e-6);
            }
        }
        let m = saturation_matrix(0.5);
        // a grey input (1,1,1) stays grey: each output column sums to 1 over rgb rows
        for j in 0..3 {
            let col: f32 = (0..3).map(|i| m[i * 5 + j]).sum();
            assert!((col - 1.0).abs() < 1e-6);
        }
    }

    #[test]
    fn nv_level_mapping() {
        let o = DvcLevel {
            current: 0,
            min: 0,
            max: 63,
        };
        assert_eq!(nv_level_for(0.0, o), 0);
        assert_eq!(nv_level_for(1.0, o), 63);
        assert_eq!(nv_level_for(0.5, o), 32);
        let o = DvcLevel {
            current: 20,
            min: 0,
            max: 63,
        };
        assert_eq!(nv_level_for(0.0, o), 20);
    }
}
