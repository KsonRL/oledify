//! Enumerate active monitors: GDI name, stable key, friendly name, HDR state, HMONITOR.

use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::core::BOOL;

#[derive(Debug, Clone)]
pub struct Monitor {
    /// e.g. `\\.\DISPLAY1` (can change between boots).
    pub gdi_name: String,
    /// Stable per monitor+port: the target device path.
    pub key: String,
    pub name: String,
    pub hdr: bool,
    /// HMONITOR as an integer so the struct is Send.
    pub hmonitor: isize,
}

pub fn wide_to_string(w: &[u16]) -> String {
    let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..end])
}

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn enumerate() -> Vec<Monitor> {
    let handles = gdi_handles();
    let mut out: Vec<Monitor> = Vec::new();
    for path in active_paths() {
        unsafe {
            let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            src.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            src.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
            src.header.adapterId = path.sourceInfo.adapterId;
            src.header.id = path.sourceInfo.id;
            if DisplayConfigGetDeviceInfo(&mut src.header) != 0 {
                continue;
            }
            let gdi_name = wide_to_string(&src.viewGdiDeviceName);

            let mut tgt = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            tgt.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
            tgt.header.size = size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
            tgt.header.adapterId = path.targetInfo.adapterId;
            tgt.header.id = path.targetInfo.id;
            let (name, key) = if DisplayConfigGetDeviceInfo(&mut tgt.header) == 0 {
                (
                    wide_to_string(&tgt.monitorFriendlyDeviceName),
                    wide_to_string(&tgt.monitorDevicePath),
                )
            } else {
                (String::new(), gdi_name.clone())
            };

            let mut color = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO::default();
            color.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO;
            color.header.size = size_of::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>() as u32;
            color.header.adapterId = path.targetInfo.adapterId;
            color.header.id = path.targetInfo.id;
            // bit 1 = advancedColorEnabled (HDR on)
            let hdr = DisplayConfigGetDeviceInfo(&mut color.header) == 0
                && (color.Anonymous.value & 0x2) != 0;

            let Some(&(_, hmon)) = handles
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(&gdi_name))
            else {
                continue;
            };
            if out.iter().any(|m| m.gdi_name == gdi_name) {
                continue; // cloned/duplicated output: one entry per GDI device
            }
            let name = if name.is_empty() {
                gdi_name.clone()
            } else {
                name
            };
            out.push(Monitor {
                gdi_name,
                key,
                name,
                hdr,
                hmonitor: hmon,
            });
        }
    }
    out.sort_by(|a, b| a.gdi_name.cmp(&b.gdi_name));
    out
}

fn active_paths() -> Vec<DISPLAYCONFIG_PATH_INFO> {
    unsafe {
        for _ in 0..3 {
            let (mut np, mut nm) = (0u32, 0u32);
            if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm).is_err() {
                return vec![];
            }
            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
            let r = QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut np,
                paths.as_mut_ptr(),
                &mut nm,
                modes.as_mut_ptr(),
                None,
            );
            if r.is_ok() {
                paths.truncate(np as usize);
                return paths;
            }
            // ERROR_INSUFFICIENT_BUFFER: topology changed between calls, retry
        }
        vec![]
    }
}

fn gdi_handles() -> Vec<(String, isize)> {
    unsafe extern "system" fn cb(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        unsafe {
            let list = &mut *(data.0 as *mut Vec<(String, isize)>);
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(h, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
                list.push((wide_to_string(&info.szDevice), h.0 as isize));
            }
        }
        BOOL(1)
    }
    let mut list: Vec<(String, isize)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut list as *mut _ as isize));
    }
    list
}
