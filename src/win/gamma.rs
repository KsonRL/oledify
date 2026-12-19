//! Read and write a monitor's GDI gamma ramp.

use super::monitors::to_wide;
use crate::curve::Ramp;
use windows::Win32::Graphics::Gdi::{CreateDCW, DeleteDC, HDC};
use windows::Win32::UI::ColorSystem::{GetDeviceGammaRamp, SetDeviceGammaRamp};
use windows::core::PCWSTR;

struct Dc(HDC);
impl Drop for Dc {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.0);
        }
    }
}

fn open(gdi_name: &str) -> Option<Dc> {
    let name = to_wide(gdi_name);
    let hdc = unsafe {
        CreateDCW(
            PCWSTR(name.as_ptr()),
            PCWSTR(name.as_ptr()),
            PCWSTR::null(),
            None,
        )
    };
    if hdc.is_invalid() {
        None
    } else {
        Some(Dc(hdc))
    }
}

pub fn get(gdi_name: &str) -> Option<Ramp> {
    let dc = open(gdi_name)?;
    let mut ramp: Ramp = [[0; 256]; 3];
    let ok = unsafe { GetDeviceGammaRamp(dc.0, ramp.as_mut_ptr() as *mut _) };
    ok.as_bool().then_some(ramp)
}

/// Returns false when Windows rejects the ramp (e.g. outside its default allowed range).
pub fn set(gdi_name: &str, ramp: &Ramp) -> bool {
    let Some(dc) = open(gdi_name) else {
        return false;
    };
    unsafe { SetDeviceGammaRamp(dc.0, ramp.as_ptr() as *const _) }.as_bool()
}
